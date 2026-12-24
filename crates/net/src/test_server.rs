//! A tiny HTTP/1.1 server for tests (Chromium's `EmbeddedTestServer`), so
//! network tests never leave the machine. Standard library only, but
//! rustls for HTTPS; one thread per connection; every response closes the
//! connection, unless it keeps connections alive
//! ([`start_keep_alive`](TestServer::start_keep_alive)). It serves fixed
//! routes. Over HTTP/2 ([`start_h2`](TestServer::start_h2)) it is hyper's,
//! on tokio, and answers with fewer of a route's parts.

// A test's server, which machopo never starts and no page reaches: it
// panics when the test is wrong.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    reason = "a test's server"
)]

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::http_cache::range::{ByteRange, content_range};

/// Holds the answers of the routes it is given to ([`Route::held`]) until
/// it is opened: their requests reach the server, which records them, and
/// waits; one the client gives up meanwhile (over HTTP) is recorded
/// abandoned as it does. Shared by its clones.
#[derive(Debug, Clone, Default)]
pub struct Gate(Arc<(Mutex<bool>, Condvar)>);

impl Gate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Lets every request it holds be answered, and those after.
    pub fn open(&self) {
        let (open, opened) = &*self.0;
        *open.lock().unwrap() = true;
        opened.notify_all();
    }

    fn is_open(&self) -> bool {
        *self.0.0.lock().unwrap()
    }

    /// Waits till it is open, unless `given_up` says so first, looked at
    /// every 20 ms: whether it opened.
    fn wait_unless(&self, given_up: &dyn Fn() -> bool) -> bool {
        let (open, opened) = &*self.0;
        let mut open = open.lock().unwrap();
        while !*open {
            if given_up() {
                return false;
            }
            open = opened
                .wait_timeout(open, Duration::from_millis(20))
                .unwrap()
                .0;
        }
        true
    }
}

/// What the server answers for one path.
#[derive(Debug, Clone)]
pub struct Route {
    pub status: u16,
    /// Optional raw HTTP/1.1 reason phrase bytes; when `None`, writes the
    /// status code's canonical reason phrase (or empty if unknown).
    pub reason: Option<Vec<u8>>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// How long to wait before answering.
    pub delay: Duration,
    /// How long to wait between the head and the body.
    pub body_delay: Duration,
    /// How far into the body to stop for a while, and for how long.
    pub body_pause: Option<(usize, Duration)>,
    /// No `Content-Length`: the body ends where the connection does,
    /// closed (over HTTPS) without TLS's close_notify, as Python's `ssl`
    /// (wptserve) does.
    pub close_delimited: bool,
    /// Over HTTPS, bytes that aren't TLS after the body: the client's read
    /// fails, but not because the connection ended.
    pub corrupt_after_body: bool,
    /// Over HTTP, when the server reads the request and closes the
    /// connection without answering.
    pub unanswered: Unanswered,
    /// Answers a request whose `If-None-Match` is the route's `ETag`, or
    /// whose `If-Modified-Since` is its `Last-Modified`, with a `304`: its
    /// headers, no body.
    pub revalidates: bool,
    /// What its `304` says in place of the route's headers of the same
    /// names (a server telling a new freshness, say).
    pub not_modified_headers: Vec<(String, String)>,
    /// Answers a request for one range of the body's bytes with that part of
    /// it, a `206` ([`with_ranges`](Self::with_ranges)); not if it has an
    /// `If-Range` that is neither the route's `ETag` nor its
    /// `Last-Modified`.
    pub ranges: bool,
    /// Answers with the part whatever the `If-Range` says
    /// ([`with_careless_ranges`](Self::with_careless_ranges)).
    pub careless: bool,
    /// Its `206`s don't say which version they are of
    /// ([`with_silent_ranges`](Self::with_silent_ranges)).
    pub silent: bool,
    /// What answers every request after the first: a page that moved
    /// meanwhile, say ([`then`](Self::then)). Shared by the route's clones.
    pub next: Option<(Arc<AtomicBool>, Box<Route>)>,
    /// Answers once this is open ([`held`](Self::held)), before `delay`.
    pub gate: Option<Gate>,
    /// On a connection kept alive that answered a request before, these
    /// bytes before the answer: what a server left there after an answer
    /// with no body (a body sent with a `304`), read as this one's start.
    pub stray_on_reused_connection: Vec<u8>,
}

/// When a route's request is read and its connection closed without an
/// answer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Unanswered {
    #[default]
    Never,
    /// On a connection kept alive that answered a request before: a server
    /// that closed it as the request came (wptserve closes one after a
    /// response without a length, and doesn't say so).
    OnReusedConnection,
    /// Like `OnReusedConnection`, the request left unread: the connection
    /// is reset, not closed (closing a socket with data yet to be read
    /// resets it), as when a request reaches a connection the server has
    /// closed. The request isn't recorded.
    ResetOnReusedConnection,
    Always,
}

impl Route {
    /// `status` with no headers.
    pub fn new(status: u16, body: impl Into<Vec<u8>>) -> Self {
        Self {
            status,
            reason: None,
            headers: Vec::new(),
            body: body.into(),
            delay: Duration::ZERO,
            body_delay: Duration::ZERO,
            body_pause: None,
            close_delimited: false,
            corrupt_after_body: false,
            unanswered: Unanswered::Never,
            revalidates: false,
            not_modified_headers: Vec::new(),
            ranges: false,
            careless: false,
            silent: false,
            next: None,
            gate: None,
            stray_on_reused_connection: Vec::new(),
        }
    }

    /// 200 with a `Content-Type`.
    pub fn ok(content_type: &str, body: impl Into<Vec<u8>>) -> Self {
        Self::new(200, body).with_header("Content-Type", content_type)
    }

    /// A redirect to `location` (absolute or relative).
    pub fn redirect(status: u16, location: &str) -> Self {
        Self::new(status, Vec::new()).with_header("Location", location)
    }

    pub fn with_header(mut self, name: &str, value: &str) -> Self {
        self.headers.push((name.into(), value.into()));
        self
    }

    pub fn with_reason(mut self, reason: impl Into<Vec<u8>>) -> Self {
        self.reason = Some(reason.into());
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    /// See [`body_delay`](Self::body_delay).
    pub fn with_body_delay(mut self, delay: Duration) -> Self {
        self.body_delay = delay;
        self
    }

    /// See [`body_pause`](Self::body_pause).
    pub fn with_pause_in_body(mut self, at: usize, pause: Duration) -> Self {
        self.body_pause = Some((at, pause));
        self
    }

    /// See [`close_delimited`](Self::close_delimited).
    pub fn close_delimited(mut self) -> Self {
        self.close_delimited = true;
        self
    }

    /// See [`corrupt_after_body`](Self::corrupt_after_body).
    pub fn corrupt_after_body(mut self) -> Self {
        self.corrupt_after_body = true;
        self
    }

    /// See [`unanswered`](Self::unanswered).
    pub fn unanswered(mut self, when: Unanswered) -> Self {
        self.unanswered = when;
        self
    }

    /// See [`revalidates`](Self::revalidates).
    pub fn revalidated(mut self) -> Self {
        self.revalidates = true;
        self
    }

    /// See [`ranges`](Self::ranges); says so, too.
    pub fn with_ranges(mut self) -> Self {
        self.ranges = true;
        self.with_header("Accept-Ranges", "bytes")
    }

    /// See [`careless`](Self::careless).
    pub fn with_careless_ranges(mut self) -> Self {
        self.careless = true;
        self.with_ranges()
    }

    /// See [`silent`](Self::silent), and [`careless`](Self::careless).
    pub fn with_silent_ranges(mut self) -> Self {
        self.silent = true;
        self.with_careless_ranges()
    }

    /// What answers a request of `headers` (names lowercase) that asks for a
    /// part of the body, as [`ranges`](Self::ranges) says.
    fn part(&self, headers: &[(String, String)]) -> Option<Route> {
        let asked = |name: &str| headers.iter().find(|(n, _)| n == name).map(|(_, v)| v);
        let range = asked("range")?;
        let is_validator = |name: &str| {
            name.eq_ignore_ascii_case("etag") || name.eq_ignore_ascii_case("last-modified")
        };
        let is_still = asked("if-range").is_none_or(|version| {
            self.headers
                .iter()
                .any(|(name, value)| is_validator(name) && value == version)
        });
        if !self.ranges || !(is_still || self.careless) {
            return None;
        }
        let len = u64::try_from(self.body.len()).ok()?;
        let of_it = ByteRange::parse(range)?.of(len)?;
        let bytes = usize::try_from(of_it.start).ok()?..usize::try_from(of_it.end).ok()?;
        let mut part = self.clone();
        part.status = 206;
        part.body = self.body.get(bytes)?.to_vec();
        if self.silent {
            part.headers.retain(|(name, _)| !is_validator(name));
        }
        Some(part.with_header("Content-Range", &content_range(&of_it, len)))
    }

    /// This route for the first request, `next` for those after.
    pub fn then(mut self, next: Route) -> Self {
        self.next = Some((Arc::default(), Box::new(next)));
        self
    }

    /// The route that answers a request now: this one the first time, its
    /// `next` (as it answers) after.
    fn answering(&self) -> &Route {
        match &self.next {
            Some((answered, next)) if answered.swap(true, Ordering::Relaxed) => next.answering(),
            _ => self,
        }
    }

    /// On a reused connection, `stray` before the answer (see
    /// [`stray_on_reused_connection`](Self::stray_on_reused_connection)).
    pub fn with_stray_bytes_on_reused_connection(mut self, stray: &[u8]) -> Self {
        self.stray_on_reused_connection = stray.to_vec();
        self
    }

    /// Answered once `gate` is open.
    pub fn held(mut self, gate: &Gate) -> Self {
        self.gate = Some(gate.clone());
        self
    }

    /// Revalidated (see [`revalidated`](Self::revalidated)), its `304`
    /// saying `name: value` in place of the route's `name`.
    pub fn with_304_header(mut self, name: &str, value: &str) -> Self {
        self.revalidates = true;
        self.not_modified_headers.push((name.into(), value.into()));
        self
    }

    /// Whether a request of `headers` (names lowercase) is answered with a
    /// `304`, as [`revalidates`](Self::revalidates) says.
    fn not_modified(&self, headers: &[(String, String)]) -> bool {
        let header = |list: &[(String, String)], name: &str| {
            list.iter()
                .find(|(n, _)| n.eq_ignore_ascii_case(name))
                .map(|(_, v)| v.clone())
        };
        let same = |asked: &str, ours: &str| {
            header(headers, asked).is_some_and(|value| header(&self.headers, ours) == Some(value))
        };
        self.revalidates
            && (same("if-none-match", "etag") || same("if-modified-since", "last-modified"))
    }
}

/// A request as the server saw it.
#[derive(Debug, Clone)]
pub struct Request {
    pub method: String,
    /// The path and query, as sent (`/a/b?c`).
    pub target: String,
    /// Names lowercase.
    pub headers: Vec<(String, String)>,
    /// As long as its `Content-Length` says (none without one).
    pub body: Vec<u8>,
    /// Over HTTP, the client closed the connection before the server
    /// answered (once the route's delay was over), or had sent it the body: it
    /// gave the request up.
    pub abandoned: bool,
    /// Which connection it came on, numbered from 1 as they were accepted.
    pub connection: u64,
}

impl Request {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

/// What each path is answered with, which a test may change.
type Routes = Arc<Mutex<HashMap<String, Route>>>;

/// What a server answers with.
struct Site {
    routes: Routes,
    /// Serves HTTPS with this, or HTTP without.
    tls: Option<Arc<rustls::ServerConfig>>,
    /// Over HTTP, a connection stays open for the next request after a
    /// response with a length.
    keep_alive: bool,
}

/// The requests a server has had, in arrival order, unless it forgets
/// them.
struct Record {
    requests: Vec<Request>,
    /// Set by [`TestServer::forget_requests`]: none is kept from then on.
    forgetting: bool,
}

/// Marks request `index` abandoned, if it is still kept.
fn mark_abandoned(requests: &Mutex<Record>, index: usize) {
    if let Ok(mut record) = requests.lock()
        && let Some(entry) = record.requests.get_mut(index)
    {
        entry.abandoned = true;
    }
}

/// Serves `routes` on `127.0.0.1` until dropped. Unknown paths get a 404.
pub struct TestServer {
    addr: SocketAddr,
    https: bool,
    routes: Routes,
    requests: Arc<Mutex<Record>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    /// A server started over HTTP/2's.
    switch: Option<Arc<Switch>>,
}

/// Whether a server started over HTTP/2 speaks HTTP/1.1 instead now
/// ([`speak_http1`](TestServer::speak_http1)); its HTTP/2 connections
/// close as it starts to.
#[derive(Default)]
struct Switch {
    http1: AtomicBool,
    switched: tokio::sync::Notify,
}

impl TestServer {
    /// `routes` maps a path (without the query) to its response, or a
    /// method and a path (`OPTIONS /a`) to its response for that method.
    pub fn start(routes: HashMap<String, Route>) -> std::io::Result<Self> {
        Self::serve_site(Site {
            routes: Arc::new(Mutex::new(routes)),
            tls: None,
            keep_alive: false,
        })
    }

    /// Like [`start`](Self::start), keeping each connection open for more
    /// requests (`Connection: keep-alive`) unless a route's body ends with
    /// the connection, so a client can reuse it.
    pub fn start_keep_alive(routes: HashMap<String, Route>) -> std::io::Result<Self> {
        Self::serve_site(Site {
            routes: Arc::new(Mutex::new(routes)),
            tls: None,
            keep_alive: true,
        })
    }

    /// Like [`start`](Self::start), over HTTPS: `certificate_chain` and
    /// `private_key` are PEM, the server's certificate first.
    pub fn start_https(
        routes: HashMap<String, Route>,
        certificate_chain: &[u8],
        private_key: &[u8],
    ) -> std::io::Result<Self> {
        Self::serve_site(Site {
            routes: Arc::new(Mutex::new(routes)),
            tls: Some(Arc::new(tls_config(certificate_chain, private_key)?)),
            keep_alive: false,
        })
    }

    /// Like [`start_https`](Self::start_https), over HTTP/2 only (ALPN
    /// `h2`) until [`speak_http1`](Self::speak_http1), its connections
    /// kept open. A route's status, headers, body, gate and delay answer;
    /// a request's body isn't read, nor recorded.
    pub fn start_h2(
        routes: HashMap<String, Route>,
        certificate_chain: &[u8],
        private_key: &[u8],
    ) -> std::io::Result<Self> {
        let mut h2 = tls_config(certificate_chain, private_key)?;
        h2.alpn_protocols = vec![b"h2".to_vec()];
        let mut http1 = tls_config(certificate_chain, private_key)?;
        http1.alpn_protocols = vec![b"http/1.1".to_vec()];
        let acceptors = Acceptors {
            h2: tokio_rustls::TlsAcceptor::from(Arc::new(h2)),
            http1: tokio_rustls::TlsAcceptor::from(Arc::new(http1)),
        };
        let routes = Arc::new(Mutex::new(routes));
        let site = Arc::new(Site {
            routes: routes.clone(),
            tls: None,
            keep_alive: true,
        });
        let switch = Arc::new(Switch::default());
        let listener = TcpListener::bind("127.0.0.1:0")?;
        listener.set_nonblocking(true)?;
        let addr = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Record {
            requests: Vec::new(),
            forgetting: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let requests = requests.clone();
            let stop = stop.clone();
            let switch = switch.clone();
            std::thread::Builder::new()
                .name("TestServerH2".into())
                .spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .unwrap();
                    runtime.block_on(serve_h2(listener, acceptors, site, requests, stop, switch));
                    // Without waiting for the connections' tasks.
                    runtime.shutdown_background();
                })?
        };
        Ok(Self {
            addr,
            https: true,
            routes,
            requests,
            stop,
            thread: Some(thread),
            switch: Some(switch),
        })
    }

    /// A server started over HTTP/2 speaks HTTP/1.1 from now on (ALPN
    /// `http/1.1`, its connections kept alive): those over HTTP/2 close
    /// once their requests are answered, refusing others (`GOAWAY`).
    pub fn speak_http1(&self) {
        let switch = self.switch.as_ref().expect("a server started over HTTP/2");
        switch.http1.store(true, Ordering::Relaxed);
        switch.switched.notify_waiters();
    }

    fn serve_site(site: Site) -> std::io::Result<Self> {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let requests = Arc::new(Mutex::new(Record {
            requests: Vec::new(),
            forgetting: false,
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let https = site.tls.is_some();
        let routes = site.routes.clone();
        let site = Arc::new(site);
        let thread = {
            let requests = requests.clone();
            let stop = stop.clone();
            std::thread::Builder::new()
                .name("TestServer".into())
                .spawn(move || {
                    let mut connection: u64 = 0;
                    for stream in listener.incoming() {
                        if stop.load(Ordering::Relaxed) {
                            break;
                        }
                        let Ok(stream) = stream else { continue };
                        connection = connection.saturating_add(1);
                        let site = site.clone();
                        let requests = requests.clone();
                        std::thread::spawn(move || accept(stream, &site, &requests, connection));
                    }
                })?
        };
        Ok(Self {
            addr,
            https,
            routes,
            requests,
            stop,
            thread: Some(thread),
            switch: None,
        })
    }

    /// `http://127.0.0.1:PORT` + `path` (`https:` for
    /// [`start_https`](Self::start_https)).
    pub fn url(&self, path: &str) -> String {
        self.url_for_host(&self.addr.ip().to_string(), path)
    }

    /// Like [`url`](Self::url), with `host` for `127.0.0.1`: a name that
    /// resolves here (host mapping rules), or that a certificate names.
    pub fn url_for_host(&self, host: &str, path: &str) -> String {
        let scheme = if self.https { "https" } else { "http" };
        format!("{scheme}://{host}:{}{path}", self.addr.port())
    }

    /// Answers `path` with `route` from now on: the resource changed.
    pub fn serve(&self, path: &str, route: Route) {
        self.routes.lock().unwrap().insert(path.to_owned(), route);
    }

    /// Every request so far, in arrival order.
    pub fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().requests.clone()
    }

    /// Forgets the requests so far, and keeps none from now on
    /// ([`requests`](Self::requests) is empty after): for a server that
    /// answers for long, such as one a fuzzer's inputs share, whose record
    /// would grow with every request.
    pub fn forget_requests(&self) {
        let mut record = self.requests.lock().unwrap();
        record.forgetting = true;
        record.requests = Vec::new();
    }

    /// Whether a request of `target` was abandoned, waiting up to
    /// `timeout` for it to be (the server finds out once its route's delay
    /// is over; while a gate holds it, as the client gives it up).
    pub fn wait_for_abandoned(&self, target: &str, timeout: Duration) -> bool {
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "a test's timeout from now: seconds, within any clock's range"
        )]
        let deadline = std::time::Instant::now() + timeout;
        loop {
            if self
                .requests()
                .iter()
                .any(|r| r.target == target && r.abandoned)
            {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // Wake the accept loop so it sees `stop`.
        let _ = TcpStream::connect(self.addr);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// A port of this machine that no server listens on, nor can while it is
/// kept: bound and not listening, so a connection to it is refused at once
/// (Chromium's `EmbeddedTestServer` holds its port the same way before it
/// listens). Kept for as long as the test that wants a refused connection
/// runs: a port let go is another test's server's to take, as Linux hands
/// out a free port from a random place in its range.
///
/// On macOS it isn't kept: its TCP (BSD's) drops a connection's first
/// segment to a socket that is bound and not listening, without a reset,
/// so the connection would wait for its timeout instead of being refused.
/// There a port let go is safe enough: macOS hands out free ports in turn
/// (from 49152 up), so one comes back only once the range has gone round.
pub struct RefusedPort {
    // Bound, never listening: what keeps the port (none on macOS).
    _socket: Option<tokio::net::TcpSocket>,
    port: u16,
}

impl RefusedPort {
    pub fn port(&self) -> u16 {
        self.port
    }
}

/// A port connections to are refused, kept till the guard goes.
pub fn refused_port() -> RefusedPort {
    let socket = tokio::net::TcpSocket::new_v4().expect("a socket");
    socket
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .expect("bind a free port");
    let port = socket.local_addr().expect("local address").port();
    // macOS: let go, to be refused (above).
    let socket = (!cfg!(target_os = "macos")).then_some(socket);
    RefusedPort {
        _socket: socket,
        port,
    }
}

/// Serves HTTPS with the certificate chain and the key, PEM.
fn tls_config(
    certificate_chain: &[u8],
    private_key: &[u8],
) -> std::io::Result<rustls::ServerConfig> {
    use rustls::pki_types::pem::PemObject;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    let invalid = |e: &dyn std::fmt::Display| {
        std::io::Error::new(std::io::ErrorKind::InvalidInput, e.to_string())
    };
    let chain = CertificateDer::pem_slice_iter(certificate_chain)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| invalid(&e))?;
    let key = PrivateKeyDer::from_pem_slice(private_key).map_err(|e| invalid(&e))?;
    rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::aws_lc_rs::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .map_err(|e| invalid(&e))?
    .with_no_client_auth()
    .with_single_cert(chain, key)
    .map_err(|e| invalid(&e))
}

/// Keeps `request`, unless the server forgets them; its index.
fn record(requests: &Mutex<Record>, request: Request) -> usize {
    let mut record = requests.lock().unwrap();
    let index = record.requests.len();
    if !record.forgetting {
        record.requests.push(request);
    }
    index
}

/// The route for `method` and `path` (the method's first), or a 404.
fn route_for(site: &Site, method: &str, path: &str) -> Route {
    let routes = site.routes.lock().unwrap();
    routes
        .get(&format!("{method} {path}"))
        .or_else(|| routes.get(path))
        .map_or_else(
            || Route::new(404, "not found").with_header("Content-Type", "text/plain"),
            |route| route.answering().clone(),
        )
}

/// The TLS of a server started over HTTP/2: ALPN `h2`, or `http/1.1`
/// once it speaks that.
#[derive(Clone)]
struct Acceptors {
    h2: tokio_rustls::TlsAcceptor,
    http1: tokio_rustls::TlsAcceptor,
}

/// Accepts connections until stopped, each served on a task of its own.
async fn serve_h2(
    listener: TcpListener,
    acceptors: Acceptors,
    site: Arc<Site>,
    requests: Arc<Mutex<Record>>,
    stop: Arc<AtomicBool>,
    switch: Arc<Switch>,
) {
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    let mut connection: u64 = 0;
    loop {
        let Ok((stream, _)) = listener.accept().await else {
            continue;
        };
        if stop.load(Ordering::Relaxed) {
            break;
        }
        connection = connection.saturating_add(1);
        let acceptors = acceptors.clone();
        let site = site.clone();
        let requests = requests.clone();
        let switch = switch.clone();
        tokio::spawn(async move {
            // Told of a switch from here on, so one as it starts isn't
            // missed.
            let mut switched = std::pin::pin!(switch.switched.notified());
            switched.as_mut().enable();
            let http1 = switch.http1.load(Ordering::Relaxed);
            let acceptor = if http1 {
                &acceptors.http1
            } else {
                &acceptors.h2
            };
            let Ok(stream) = acceptor.accept(stream).await else {
                return;
            };
            let service = hyper::service::service_fn(move |request| {
                let site = site.clone();
                let requests = requests.clone();
                async move {
                    Ok::<_, std::convert::Infallible>(
                        answer_h2(request, &site, &requests, connection).await,
                    )
                }
            });
            let io = hyper_util::rt::TokioIo::new(stream);
            if http1 {
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, service)
                    .await;
                return;
            }
            let mut connection = std::pin::pin!(
                hyper::server::conn::http2::Builder::new(hyper_util::rt::TokioExecutor::new())
                    .serve_connection(io, service)
            );
            if let futures_util::future::Either::Right(_) =
                futures_util::future::select(connection.as_mut(), switched).await
            {
                connection.as_mut().graceful_shutdown();
                let _ = connection.await;
            }
        });
    }
}

async fn answer_h2(
    request: hyper::Request<hyper::body::Incoming>,
    site: &Site,
    requests: &Mutex<Record>,
    connection: u64,
) -> hyper::Response<http_body_util::Full<bytes::Bytes>> {
    let method = request.method().to_string();
    let target = request
        .uri()
        .path_and_query()
        .map_or("/", |target| target.as_str())
        .to_owned();
    let path = target.split('?').next().unwrap_or("/").to_owned();
    let headers = request
        .headers()
        .iter()
        .map(|(name, value)| {
            (
                name.as_str().to_owned(),
                value.as_bytes().iter().map(|&b| char::from(b)).collect(),
            )
        })
        .collect();
    let route = route_for(site, &method, &path);
    record(
        requests,
        Request {
            method,
            target,
            headers,
            body: Vec::new(),
            abandoned: false,
            connection,
        },
    );
    if let Some(gate) = &route.gate {
        // Not blocking the connection's thread, which serves the others.
        while !gate.is_open() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    tokio::time::sleep(route.delay).await;
    let mut response = hyper::Response::builder().status(route.status);
    for (name, value) in &route.headers {
        response = response.header(name, value);
    }
    response
        .body(http_body_util::Full::new(route.body.into()))
        .unwrap()
}

fn accept(mut stream: TcpStream, site: &Site, requests: &Mutex<Record>, connection: u64) {
    let Some(tls) = &site.tls else {
        let probe = stream.try_clone().ok();
        // The client closed its end: a read finds the end at once.
        let closed = move || {
            let Some(probe) = &probe else {
                return false;
            };
            if probe.set_nonblocking(true).is_err() {
                return false;
            }
            let closed = matches!(probe.peek(&mut [0]), Ok(0));
            let _ = probe.set_nonblocking(false);
            closed
        };
        let mut reused = false;
        while let Some(route) = serve(&mut stream, site, requests, connection, reused, &closed) {
            if !site.keep_alive || route.close_delimited || resets_next(&stream, site) {
                break;
            }
            reused = true;
        }
        return;
    };
    let Ok(tls_connection) = rustls::ServerConnection::new(tls.clone()) else {
        return;
    };
    let mut stream = rustls::StreamOwned::new(tls_connection, stream);
    // A handshake the client gives up on (a certificate it doesn't trust)
    // fails the first read, and nothing is recorded.
    match serve(&mut stream, site, requests, connection, false, &|| false) {
        Some(route) if route.corrupt_after_body => {
            // A whole application data record that doesn't decrypt, after
            // the client has had the head and the body: it fails reading
            // on, not reading the head.
            std::thread::sleep(Duration::from_millis(200));
            let mut record = vec![0x17, 0x03, 0x03, 0x00, 0x20];
            record.extend([0xab; 0x20]);
            let _ = stream.sock.write_all(&record);
            let _ = stream.sock.flush();
        }
        Some(route) if route.close_delimited => {}
        _ => {
            stream.conn.send_close_notify();
            let _ = stream.flush();
        }
    }
}

/// Whether the next request on `stream`, which answered one before, is of
/// a route that resets it: looked at without reading it, so that it stays
/// unread as the connection is dropped. Waits for it to come.
fn resets_next(stream: &TcpStream, site: &Site) -> bool {
    let mut head = [0; 4096];
    loop {
        let Ok(length) = stream.peek(&mut head) else {
            return false;
        };
        let peeked = &head[..length];
        if length == 0 {
            return false;
        }
        let Some(end) = peeked.iter().position(|&b| b == b'\n') else {
            if length == head.len() {
                return false;
            }
            // The rest of its line is still to come.
            std::thread::sleep(Duration::from_millis(1));
            continue;
        };
        let line = String::from_utf8_lossy(&peeked[..end]);
        let mut words = line.split_whitespace();
        let method = words.next().unwrap_or("GET");
        let path = words.next().unwrap_or("/").split('?').next().unwrap_or("/");
        let routes = site.routes.lock().unwrap();
        let route = routes
            .get(&format!("{method} {path}"))
            .or_else(|| routes.get(path));
        return route.is_some_and(|route| route.unanswered == Unanswered::ResetOnReusedConnection);
    }
}

/// Writes `body` as its reader takes it. Windows takes one write whole,
/// however long: the server would be done with a body whose reader gives it
/// up, and not know that it did.
fn write_in_pieces(stream: &mut impl Write, body: &[u8]) -> std::io::Result<()> {
    body.chunks(64 * 1024)
        .try_for_each(|piece| stream.write_all(piece))
}

/// Answers one request, which came on `connection` (`reused`: it answered
/// one before), with its route, which it returns (`None` if no request
/// came, or the route leaves it unanswered): how the connection ends
/// depends on it. Unless `closed` says the client gave up meanwhile: the
/// request is then abandoned.
fn serve(
    stream: &mut (impl Read + Write),
    site: &Site,
    requests: &Mutex<Record>,
    connection: u64,
    reused: bool,
    closed: &dyn Fn() -> bool,
) -> Option<Route> {
    // A request's body is as long as its `Content-Length` says; once it is
    // read, the rest of the stream is only written.
    let mut reader = BufReader::new(stream);
    // A line of the head, each byte a character (HTTP's header values are
    // bytes, which `ByteString`s give as Latin-1).
    let mut read_line = || {
        let mut bytes = Vec::new();
        match reader.read_until(b'\n', &mut bytes) {
            Ok(0) | Err(_) => None,
            Ok(_) => Some(bytes.iter().map(|&b| char::from(b)).collect::<String>()),
        }
    };
    let line = read_line()?;
    let mut words = line.split_whitespace();
    let method = words.next().unwrap_or("GET").to_owned();
    let target = words.next().unwrap_or("/").to_owned();
    let mut headers = Vec::new();
    while let Some(line) = read_line() {
        let line = line.trim_end();
        if line.is_empty() {
            break;
        }
        if let Some((name, value)) = line.split_once(':') {
            headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
        }
    }
    let length = headers
        .iter()
        .find(|(name, _)| name == "content-length")
        .and_then(|(_, value)| value.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;
    let path = target.split('?').next().unwrap_or("/").to_owned();
    let head_only = method == "HEAD";
    let asked = headers.clone();
    // A route for the method (`OPTIONS /a`) before the path's.
    let route = route_for(site, &method, &path);
    let index = record(
        requests,
        Request {
            method,
            target,
            headers,
            body,
            abandoned: false,
            connection,
        },
    );
    let route = &route;
    match route.unanswered {
        Unanswered::Always => return None,
        Unanswered::OnReusedConnection if reused => return None,
        _ => {}
    }
    // A client that gives a held request up is seen to as it does: a test
    // waits for that, not for a time.
    if let Some(gate) = &route.gate
        && !gate.wait_unless(closed)
    {
        mark_abandoned(requests, index);
        return None;
    }
    std::thread::sleep(route.delay);
    if closed() {
        mark_abandoned(requests, index);
        return None;
    }
    let part = route.part(&asked);
    let route = part.as_ref().unwrap_or(route);
    let not_modified = route.not_modified(&asked);
    let status = if not_modified { 304 } else { route.status };
    let head_only = head_only || not_modified;
    let keep_alive = site.keep_alive && !route.close_delimited;
    let connection = if keep_alive { "keep-alive" } else { "close" };
    let mut head = format!("HTTP/1.1 {status} ").into_bytes();
    if let Some(reason) = &route.reason {
        head.extend_from_slice(reason);
    } else if let Some(canonical) = reqwest::StatusCode::from_u16(status)
        .ok()
        .and_then(|code| code.canonical_reason())
    {
        head.extend_from_slice(canonical.as_bytes());
    }
    head.extend_from_slice(format!("\r\nConnection: {connection}\r\n").as_bytes());
    if !route.close_delimited && !not_modified {
        head.extend_from_slice(format!("Content-Length: {}\r\n", route.body.len()).as_bytes());
    }
    let replaced = |name: &str| {
        not_modified
            && route
                .not_modified_headers
                .iter()
                .any(|(other, _)| other.eq_ignore_ascii_case(name))
    };
    for (name, value) in route.headers.iter().filter(|(name, _)| !replaced(name)) {
        head.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
    }
    if not_modified {
        for (name, value) in &route.not_modified_headers {
            head.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
        }
    }
    head.extend_from_slice(b"\r\n");
    let stream = reader.get_mut();
    if reused {
        let _ = stream.write_all(&route.stray_on_reused_connection);
    }
    let _ = stream.write_all(&head);
    if !route.body_delay.is_zero() {
        let _ = stream.flush();
        std::thread::sleep(route.body_delay);
    }
    if !head_only {
        let (first, rest) = match route.body_pause {
            Some((at, _)) => route.body.split_at(at.min(route.body.len())),
            None => (&route.body[..], &[][..]),
        };
        let mut sent = write_in_pieces(stream, first);
        if let Some((_, pause)) = route.body_pause {
            let _ = stream.flush();
            std::thread::sleep(pause);
            if closed() {
                mark_abandoned(requests, index);
                return None;
            }
        }
        sent = sent.and_then(|()| write_in_pieces(stream, rest));
        if sent.is_err() {
            mark_abandoned(requests, index);
        }
    }
    let _ = stream.flush();
    Some(route.clone())
}
