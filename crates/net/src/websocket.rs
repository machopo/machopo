//! Client-side RFC 6455 WebSocket transport (Chromium's `//net/websockets/`),
//! built on a pure safe Rust streaming RFC 6455 codec ([`codec`]),
//! `tokio-rustls`, and `rustls-platform-verifier` using `aws-lc-rs`.
//!
//! Each connection executes on the owning `NetworkContext`'s Tokio runtime:
//! - enforces Fetch §2.9 bad-port blocking and Mixed Content Level 2 checks,
//! - resolves hostnames through [`HostMappingRules`],
//! - wraps `wss:` streams via `rustls` with OS trust roots merged with
//!   `additional_trust_anchors` and ALPN pinned to `http/1.1`,
//! - reads and writes cookies on the shared [`CookieJar`] (including `Set-Cookie`
//!   returned on non-`101` HTTP responses) using the `http:`/`https:`-mapped URL,
//! - emits `Origin`, `User-Agent`, `Cache-Control`, `Pragma`, and `Sec-Fetch-*`,
//! - rejects HTTP redirects and validates `Sec-WebSocket-Protocol` and
//!   unsolicited `Sec-WebSocket-Extensions` strictly on `101`,
//! - streams inbound frames through a fixed 64 KiB read buffer with incremental
//!   RFC 6455 §8.1 UTF-8 validation directly into a per-connection `128 KiB`
//!   `ipc::data_pipe` using 4-byte in-band record headers so socket reads pause
//!   naturally whenever the pipe fills.

mod codec;

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex as StdMutex, OnceLock, PoisonError, Weak};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::Bytes;
use ipc::data_pipe::{Closed as PipeClosed, Producer, TryWriteError};
use protocol::network::TrustedParams;
use protocol::websocket::{
    BoundedWebSocketCloseReason, BoundedWebSocketProtocol, WEBSOCKET_DATA_PIPE_BYTES,
    WEBSOCKET_FLOW_WINDOW_BYTES, WebSocketClientEvent, WebSocketMessageKind,
    is_valid_subprotocol_list,
};
use rustls::pki_types::ServerName;
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt as _, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::{Mutex as AsyncMutex, mpsc, watch};
use tokio::time::Sleep;
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::handshake::client::generate_key;
use tokio_tungstenite::tungstenite::http::{self, HeaderMap};
use url::{Origin, Url};

use self::codec::{FrameWriter, HandshakeError, PipeOrControl, ReadError};
use crate::NetworkContextParams;
use crate::cookies::CookieJar;
use crate::host_mapping::{HostMapping, HostMappingRules};
use crate::sec_fetch;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const CLOSE_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(5);

#[cfg(test)]
use crate::security::BLOCKED_PORTS;
pub use crate::security::is_blocked_port;

/// Whether opening a WebSocket to `target` from `(origin, top_frame_origin)`
/// violates Mixed Content Level 2: any potentially trustworthy context or
/// ancestor blocks insecure `ws:` targets unless the target itself is
/// potentially trustworthy (e.g. `localhost`, `*.localhost`, loopback).
#[must_use]
pub fn is_mixed_content_websocket(
    origin: &Origin,
    top_frame_origin: Option<&Origin>,
    target: &Url,
) -> bool {
    crate::security::is_mixed_content(origin, top_frame_origin, target)
}

/// Shared, lazily initialized WebSocket transport configuration cloned into
/// each connection task on the `NetworkService` thread.
#[derive(Clone)]
pub(crate) struct WebSocketContext {
    inner: Arc<WebSocketContextInner>,
}

type HandshakeLockMap = HashMap<(String, u16), Weak<AsyncMutex<()>>>;

struct WebSocketContextInner {
    rules: HostMappingRules,
    blocked_loopback: crate::blocked_loopback::BlockedLoopbackPorts,
    user_agent: String,
    additional_trust_anchors: Vec<Vec<u8>>,
    tls_config: OnceLock<Result<Arc<rustls::ClientConfig>, String>>,
    /// Per-`(host, port)` locks serializing in-flight RFC 6455 opening
    /// handshakes (RFC 6455 §4.1; Chromium's `WebSocketEndpointLockManager`).
    handshake_locks: StdMutex<HandshakeLockMap>,
}

impl WebSocketContext {
    pub(crate) fn new(
        params: &NetworkContextParams,
        blocked_loopback: crate::blocked_loopback::BlockedLoopbackPorts,
    ) -> Self {
        Self {
            inner: Arc::new(WebSocketContextInner {
                rules: params.host_resolver_rules.clone(),
                blocked_loopback,
                user_agent: params.user_agent.clone(),
                additional_trust_anchors: params.additional_trust_anchors.clone(),
                tls_config: OnceLock::new(),
                handshake_locks: StdMutex::new(HashMap::new()),
            }),
        }
    }

    fn host_handshake_lock(&self, host: &str, port: u16) -> Arc<AsyncMutex<()>> {
        let mut locks = self
            .inner
            .handshake_locks
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        locks.retain(|_, entry| entry.strong_count() > 0);
        let key = (host.to_ascii_lowercase(), port);
        if let Some(existing) = locks.get(&key).and_then(Weak::upgrade) {
            return existing;
        }
        let created = Arc::new(AsyncMutex::new(()));
        locks.insert(key, Arc::downgrade(&created));
        created
    }

    fn tls_config(&self) -> Result<Arc<rustls::ClientConfig>, String> {
        self.inner
            .tls_config
            .get_or_init(|| {
                // RFC 6455's opening handshake is HTTP/1.1's.
                let protocols: &[&[u8]] = &[b"http/1.1"];
                crate::tls::client_config(&self.inner.additional_trust_anchors, protocols)
                    .map(Arc::new)
            })
            .clone()
    }
}

/// Authoritative connection request constructed by the browser IO thread.
#[derive(Debug, Clone)]
pub struct WebSocketOpenParams {
    pub socket_id: u64,
    pub url: Url,
    pub protocols: Vec<String>,
    /// Authoritative caller origin serialized into the HTTP `Origin` header.
    pub origin: Origin,
    /// Authoritative top-level document origin, when known, used for Mixed
    /// Content Level 2 ancestor checks.
    pub top_frame_origin: Option<Origin>,
    /// Whether the requesting context prohibits mixed security contexts
    /// (Mixed Content Level 2 §3.1, OR'd across all ancestors).
    pub prohibits_mixed_security_contexts: bool,
    /// Trusted cookie and initiator isolation metadata from the caller's loader.
    pub trusted: TrustedParams,
}

/// Lock-free cross-thread accounting shared between [`WebSocketHandle`] (owned
/// on the browser IO thread) and the active connection task running on the
/// `NetworkService` thread.
///
/// The task updates each flag/counter with `Ordering::Release` strictly before
/// emitting the matching [`WebSocketClientEvent`] to the renderer, so the IO
/// thread's `Ordering::Acquire` observations never lag behind messages sent by
/// an honest renderer in reaction to those events.
#[derive(Debug, Default)]
pub(crate) struct SharedFlowState {
    opened: AtomicBool,
    terminated: AtomicBool,
    send_inflight: AtomicU32,
}

/// What a connection's owner last asked of it, which its task sees even
/// while a write waits for the other end (it reads its commands only
/// between writes). Chromium's network service drops a `WebSocket` as its
/// renderer's pipe goes, whatever it is writing, and starts `close()`'s
/// timer as it is called.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ending {
    /// Nothing: a write takes as long as the other end makes it.
    Open,
    /// `close()`: what is being written has till then, the closing
    /// handshake too.
    Closing(tokio::time::Instant),
    /// Aborted, or the handle gone: the stream is let go of at once.
    Aborted,
}

/// Browser-side handle to one in-flight or open WebSocket connection hosted on
/// the `NetworkService` runtime. Dropped, the connection is aborted.
pub struct WebSocketHandle {
    commands: mpsc::UnboundedSender<NetWsCommand>,
    ending: watch::Sender<Ending>,
    flow: Arc<SharedFlowState>,
}

impl WebSocketHandle {
    pub(crate) fn new(
        commands: mpsc::UnboundedSender<NetWsCommand>,
        ending: watch::Sender<Ending>,
        flow: Arc<SharedFlowState>,
    ) -> Self {
        Self {
            commands,
            ending,
            flow,
        }
    }

    /// Whether `Opened` has already been handed off toward the renderer.
    #[must_use]
    pub fn is_opened(&self) -> bool {
        self.flow.opened.load(Ordering::Acquire)
    }

    /// Whether the terminal `Closed` event has already been handed off.
    #[must_use]
    pub fn is_terminated(&self) -> bool {
        self.flow.terminated.load(Ordering::Acquire)
    }

    /// Attempts to reserve `len` bytes inside [`WEBSOCKET_FLOW_WINDOW_BYTES`]
    /// for an outbound chunk and forwards it when permitted. Returns `false`
    /// if the reservation would overflow or exceed the flow window.
    pub fn try_send_chunk(
        &self,
        kind: WebSocketMessageKind,
        first: bool,
        fin: bool,
        data: Bytes,
    ) -> bool {
        let Ok(len) = u32::try_from(data.len()) else {
            return false;
        };
        if len > 0
            && self
                .flow
                .send_inflight
                .try_update(Ordering::AcqRel, Ordering::Acquire, |current| {
                    let next = current.checked_add(len)?;
                    (next <= WEBSOCKET_FLOW_WINDOW_BYTES).then_some(next)
                })
                .is_err()
        {
            return false;
        }
        let _ = self.commands.send(NetWsCommand::SendChunk {
            kind,
            first,
            fin,
            data,
        });
        true
    }

    /// Requests an RFC 6455 closing handshake after previously queued chunks,
    /// given [`CLOSE_HANDSHAKE_TIMEOUT`] from now, the chunks' writing too.
    pub fn close(&self, code: Option<u16>, reason: String) {
        self.ending.send_if_modified(|ending| {
            let open = *ending == Ending::Open;
            if open {
                let now = tokio::time::Instant::now();
                *ending = Ending::Closing(now.checked_add(CLOSE_HANDSHAKE_TIMEOUT).unwrap_or(now));
            }
            open
        });
        let _ = self.commands.send(NetWsCommand::Close { code, reason });
    }

    /// Immediately aborts the handshake or underlying socket, even one
    /// whose write the other end holds up.
    pub fn abort(&self) {
        self.ending.send_replace(Ending::Aborted);
        let _ = self.commands.send(NetWsCommand::Abort);
    }

    /// Creates a pending handle backed by an in-memory channel without opening
    /// an OS socket so callers' unit tests can exercise the 255-connection cap
    /// even when `RLIMIT_NOFILE` is 256. Drop the returned guard to release the
    /// channel.
    #[doc(hidden)]
    #[must_use]
    pub fn pending_for_test() -> (Self, impl Send + 'static) {
        let (commands_tx, commands_rx) = mpsc::unbounded_channel();
        let (ending_tx, ending_rx) = watch::channel(Ending::Open);
        (
            Self::new(commands_tx, ending_tx, Arc::new(SharedFlowState::default())),
            (commands_rx, ending_rx),
        )
    }
}

pub(crate) enum NetWsCommand {
    SendChunk {
        kind: WebSocketMessageKind,
        first: bool,
        fin: bool,
        data: Bytes,
    },
    Close {
        code: Option<u16>,
        reason: String,
    },
    Abort,
}

/// Where a connection's events go: to the renderer that opened it, as the
/// parts of its answer, `Closed` the last (Chromium's `WebSocket` holds its
/// `WebSocketClient` remote the same way).
pub trait WebSocketEvents: Send {
    /// Delivers the connection's next event. Returns `false` if the channel
    /// refused the event (for example when `RING_LIMIT` prevented attaching
    /// `Opened`'s data pipe) or the peer is gone, telling the transport task to
    /// shut down its socket immediately.
    fn event(&mut self, event: WebSocketClientEvent) -> bool;

    /// The connection ended without its `Closed`, as its owner aborted it
    /// or let go of its handle: no one waits for the rest.
    fn aborted(&mut self) {}
}

impl<F: FnMut(WebSocketClientEvent) + Send> WebSocketEvents for F {
    fn event(&mut self, event: WebSocketClientEvent) -> bool {
        self(event);
        true
    }
}

pub(crate) struct WebSocketJob {
    pub(crate) open: WebSocketOpenParams,
    pub(crate) commands: mpsc::UnboundedReceiver<NetWsCommand>,
    pub(crate) ending: watch::Receiver<Ending>,
    pub(crate) flow: Arc<SharedFlowState>,
    pub(crate) on_event: Box<dyn WebSocketEvents>,
}

enum MaybeTlsStream {
    Plain(TcpStream),
    Tls(Box<tokio_rustls::client::TlsStream<TcpStream>>),
}

impl AsyncRead for MaybeTlsStream {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_read(cx, buf),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_read(cx, buf),
        }
    }
}

impl AsyncWrite for MaybeTlsStream {
    fn poll_write(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<io::Result<usize>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_write(cx, buf),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_write(cx, buf),
        }
    }

    fn poll_flush(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_flush(cx),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_flush(cx),
        }
    }

    fn poll_shutdown(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        match self.get_mut() {
            Self::Plain(stream) => Pin::new(stream).poll_shutdown(cx),
            Self::Tls(stream) => Pin::new(&mut **stream).poll_shutdown(cx),
        }
    }
}

pub(crate) fn emit_closed(
    flow: &SharedFlowState,
    on_event: &mut dyn WebSocketEvents,
    socket_id: u64,
    failed: bool,
    was_clean: bool,
    code: u16,
    reason: String,
) {
    let bounded_reason = BoundedWebSocketCloseReason::try_new(reason).unwrap_or_default();
    let _ = on_event.event(WebSocketClientEvent::Closed {
        socket_id,
        failed,
        was_clean,
        code,
        reason: bounded_reason,
        retire_epoch: 0,
    });
    flow.terminated.store(true, Ordering::Release);
}

fn header_pairs(headers: &HeaderMap) -> Vec<(String, String)> {
    headers
        .iter()
        .map(|(name, value)| {
            // Decode HTTP field values isomorphically (one byte to one Unicode
            // scalar value), matching Fetch and `http.rs`.
            let text: String = value.as_bytes().iter().map(|&b| char::from(b)).collect();
            (name.as_str().to_ascii_lowercase(), text)
        })
        .collect()
}

/// Validates RFC 6455 §4.1 response header invariants on top of `101` and
/// `Sec-WebSocket-Accept` verification and returns the negotiated subprotocol
/// (empty when none was requested).
pub(crate) fn validate_handshake_response(
    headers: &HeaderMap,
    requested_protocols: &[String],
) -> Result<String, ()> {
    if headers
        .get_all("sec-websocket-extensions")
        .iter()
        .next()
        .is_some()
    {
        return Err(());
    }
    let upgrade_values: Vec<&[u8]> = headers
        .get_all(http::header::UPGRADE)
        .iter()
        .map(|v| v.as_bytes().trim_ascii())
        .collect();
    if upgrade_values.len() != 1
        || !upgrade_values
            .first()
            .is_some_and(|v| v.eq_ignore_ascii_case(b"websocket"))
    {
        return Err(());
    }
    let has_connection_upgrade = headers.get_all(http::header::CONNECTION).iter().any(|v| {
        v.as_bytes()
            .split(|&b| b == b',')
            .any(|token| token.trim_ascii().eq_ignore_ascii_case(b"upgrade"))
    });
    if !has_connection_upgrade {
        return Err(());
    }
    let mut proto_iter = headers.get_all("sec-websocket-protocol").iter();
    match (
        requested_protocols.is_empty(),
        proto_iter.next(),
        proto_iter.next(),
    ) {
        (true, None, _) => Ok(String::new()),
        (true, Some(_), _) | (false, None, _) | (false, Some(_), Some(_)) => Err(()),
        (false, Some(value), None) => {
            let text = value.to_str().map_err(|_| ())?.trim_matches([' ', '\t']);
            if requested_protocols
                .iter()
                .any(|candidate| candidate == text)
            {
                Ok(text.to_owned())
            } else {
                Err(())
            }
        }
    }
}

fn prepare_urls(raw: &Url) -> Option<(bool, Url, Url, String, String, u16)> {
    let is_tls = match raw.scheme() {
        "ws" => false,
        "wss" => true,
        _ => return None,
    };
    if raw.fragment().is_some() {
        return None;
    }
    let port = raw.port_or_known_default()?;
    let host_str = raw.host_str()?.to_owned();
    let unbracketed = host_str
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(&host_str)
        .to_owned();
    let host_header = match raw.port() {
        Some(explicit) => format!("{host_str}:{explicit}"),
        None => host_str,
    };
    let mut ws_wire = raw.clone();
    ws_wire.set_username("").ok()?;
    ws_wire.set_password(None).ok()?;
    ws_wire.set_fragment(None);

    let mut http_url = ws_wire.clone();
    http_url
        .set_scheme(if is_tls { "https" } else { "http" })
        .ok()?;
    Some((is_tls, ws_wire, http_url, unbracketed, host_header, port))
}

async fn connect_tcp(
    rules: &HostMappingRules,
    blocked_loopback: &crate::blocked_loopback::BlockedLoopbackPorts,
    host: &str,
    port: u16,
    names_port: bool,
) -> io::Result<TcpStream> {
    if blocked_loopback.contains_port(port) && crate::blocked_loopback::is_localhost_domain(host) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "blocked loopback port",
        ));
    }
    let mapped = rules.map(host);
    let addrs: Vec<SocketAddr> = match mapped {
        // The rule's port only for a URL that names none, as the requests'
        // connector does.
        Some(HostMapping::Address(address)) if address.port() != 0 && !names_port => {
            vec![address]
        }
        Some(HostMapping::Address(address)) => vec![SocketAddr::new(address.ip(), port)],
        Some(HostMapping::NotFound) => {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "host blocked by mapping rules",
            ));
        }
        None => tokio::net::lookup_host((host, port)).await?.collect(),
    };
    if addrs
        .iter()
        .any(|addr| blocked_loopback.blocks_ip_port(addr.ip(), addr.port()))
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "blocked loopback port",
        ));
    }
    let mut last_err = None;
    for addr in addrs {
        #[cfg(windows)]
        let connected = {
            let socket = if addr.is_ipv4() {
                tokio::net::TcpSocket::new_v4()
            } else {
                tokio::net::TcpSocket::new_v6()
            };
            match socket {
                Ok(socket) => {
                    // Windows defaults SO_RCVBUF to 64 KiB, which stalls high-throughput
                    // streams on 15.6 ms TCP ticks whenever data_pipe backpressure briefly
                    // pauses socket reads. Linux and macOS auto-tune SO_RCVBUF (setting it
                    // explicitly disables kernel autotuning there), so only raise it on Windows.
                    let _ = socket.set_recv_buffer_size(WEBSOCKET_FLOW_WINDOW_BYTES);
                    socket.connect(addr).await
                }
                Err(err) => Err(err),
            }
        };
        #[cfg(not(windows))]
        let connected = TcpStream::connect(addr).await;

        match connected {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(err) => last_err = Some(err),
        }
    }
    Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::AddrNotAvailable, "no addresses")))
}

async fn wait_for_handshake_cancel(commands: &mut mpsc::UnboundedReceiver<NetWsCommand>) {
    while let Some(cmd) = commands.recv().await {
        match cmd {
            NetWsCommand::Close { .. } | NetWsCommand::Abort => return,
            NetWsCommand::SendChunk { .. } => {}
        }
    }
}

/// Why the connection stopped waiting for a write.
enum Ended {
    /// Its owner aborted it, or let its handle go.
    Aborted,
    /// `close()`'s deadline passed.
    TimedOut,
}

/// `work` (a write or a shutdown, which the other end holds up by not
/// reading), unless the connection's owner aborts it, or `close()`'s
/// deadline passes, first.
async fn unless_ended<T>(
    ending: &mut watch::Receiver<Ending>,
    work: impl Future<Output = T>,
) -> Result<T, Ended> {
    enum Step<T> {
        Done(T),
        Asked,
        HandleGone,
        TimedOut,
    }
    let mut work = std::pin::pin!(work);
    loop {
        let deadline = match *ending.borrow_and_update() {
            Ending::Aborted => return Err(Ended::Aborted),
            Ending::Closing(deadline) => Some(deadline),
            Ending::Open => None,
        };
        let mut timer = deadline.map(|deadline| Box::pin(tokio::time::sleep_until(deadline)));
        let mut asked = std::pin::pin!(ending.changed());
        let step = std::future::poll_fn(|cx| {
            if let Poll::Ready(changed) = asked.as_mut().poll(cx) {
                return Poll::Ready(if changed.is_ok() {
                    Step::Asked
                } else {
                    Step::HandleGone
                });
            }
            if let Some(timer) = timer.as_mut()
                && timer.as_mut().poll(cx).is_ready()
            {
                return Poll::Ready(Step::TimedOut);
            }
            work.as_mut().poll(cx).map(Step::Done)
        })
        .await;
        match step {
            Step::Done(done) => return Ok(done),
            Step::Asked => {}
            Step::HandleGone => return Err(Ended::Aborted),
            Step::TimedOut => return Err(Ended::TimedOut),
        }
    }
}

/// The connection ends without waiting for the other end any more: its
/// stream, dropped by the caller, is let go of unshut (a TLS stream's
/// `close_notify` would be a write the other end holds up too).
fn end_unwaited(
    ended: Ended,
    pipe_state: &mut PipeState,
    flow: &SharedFlowState,
    on_event: &mut dyn WebSocketEvents,
    socket_id: u64,
) {
    pipe_state.close();
    match ended {
        Ended::Aborted => on_event.aborted(),
        Ended::TimedOut => {
            emit_closed(flow, on_event, socket_id, false, false, 1006, String::new())
        }
    }
}

type PipeWriteFuture = Pin<Box<dyn Future<Output = (Producer, Result<(), PipeClosed>)> + Send>>;

enum PipeState {
    /// Ready to accept the next batch synchronously via `try_write`.
    Idle(Producer),
    /// Waiting asynchronously for ring space while keeping commands (`SendChunk`,
    /// `Close`, `Abort`) and `close_deadline` responsive without losing bytes.
    Writing(PipeWriteFuture),
    /// Producer dropped (either cleanly before `Closing`/`Closed` or because
    /// the renderer dropped its `Consumer`).
    Closed,
}

impl PipeState {
    fn close(&mut self) {
        *self = Self::Closed;
    }
}

pub(crate) async fn run_connection(
    ctx: WebSocketContext,
    cookies: CookieJar,
    transport_security: crate::transport_security::TransportSecurityState,
    mut job: WebSocketJob,
) {
    let socket_id = job.open.socket_id;
    let flow = job.flow;
    let mut ending = job.ending;
    let on_event = &mut *job.on_event;

    if !is_valid_subprotocol_list(&job.open.protocols) {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    }
    let Some((
        mut is_tls,
        mut ws_wire,
        mut http_url,
        mut unbracketed_host,
        mut host_header,
        mut port,
    )) = prepare_urls(&job.open.url)
    else {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };
    if is_blocked_port(port)
        || crate::security::is_mixed_content_for_context(
            job.open.prohibits_mixed_security_contexts,
            &job.open.url,
        )
        || is_mixed_content_websocket(
            &job.open.origin,
            job.open.top_frame_origin.as_ref(),
            &job.open.url,
        )
    {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    }
    // RFC 6797 §8.3: upgrade eligible plaintext `ws:` connections to `wss:`
    // when the target host (or an `includeSubDomains` ancestor) has an active
    // HSTS policy, clearing `:80` to default `443` and preserving custom ports.
    if !is_tls
        && crate::transport_security::allows_hsts_for_trusted(&http_url, Some(&job.open.trusted))
    {
        transport_security.wait_for_load().await;
        if transport_security.should_upgrade(&http_url) {
            let Some(upgraded_ws) = site::mixed_content::upgrade_insecure_url(&job.open.url) else {
                emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
                return;
            };
            let Some((
                next_tls,
                next_ws_wire,
                next_http_url,
                next_unbracketed,
                next_host_header,
                next_port,
            )) = prepare_urls(&upgraded_ws)
            else {
                emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
                return;
            };
            if is_blocked_port(next_port) {
                emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
                return;
            }
            is_tls = next_tls;
            ws_wire = next_ws_wire;
            http_url = next_http_url;
            unbracketed_host = next_unbracketed;
            host_header = next_host_header;
            port = next_port;
        }
    }

    let sa_status = cookies.storage_access_status(
        &http_url,
        Some(&job.open.trusted),
        &[],
        false,
        crate::cookies::StorageAccessHopKind::WebSocket,
    );
    let cookie_header = {
        cookies.wait_for_load().await;
        cookies.cookie_header(
            &http_url,
            Some(&job.open.trusted),
            "GET",
            &[],
            false,
            crate::cookies::StorageAccessHopKind::WebSocket,
        )
    };
    let request_target = match ws_wire.query() {
        Some(query) => format!("{}?{query}", ws_wire.path()),
        None => ws_wire.path().to_owned(),
    };
    let key = generate_key();
    let mut fetch_metadata = Vec::new();
    sec_fetch::add_websocket_headers(&job.open.origin, &http_url, sa_status, &mut fetch_metadata);
    let Ok(request_bytes) = codec::encode_handshake_request(
        &request_target,
        &host_header,
        &key,
        &job.open.origin.ascii_serialization(),
        &ctx.inner.user_agent,
        &job.open.protocols,
        &fetch_metadata,
        cookie_header.as_deref(),
    ) else {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };

    let names_port = http_url.port().is_some();
    let host_lock = ctx.host_handshake_lock(&unbracketed_host, port);
    let handshake = async move {
        let _permit = host_lock.lock_owned().await;
        tokio::time::timeout(CONNECT_TIMEOUT, async {
            let tcp = connect_tcp(
                &ctx.inner.rules,
                &ctx.inner.blocked_loopback,
                &unbracketed_host,
                port,
                names_port,
            )
            .await
            .map_err(|_| HandshakeError::Transport)?;
            let mut stream = if is_tls {
                let tls_cfg = ctx.tls_config().map_err(|err| {
                    tracing::error!(error = %err, "WebSocket TLS configuration failed");
                    HandshakeError::Transport
                })?;
                let server_name = ServerName::try_from(unbracketed_host.clone())
                    .map_err(|_| HandshakeError::Transport)?;
                let tls = TlsConnector::from(tls_cfg)
                    .connect(server_name, tcp)
                    .await
                    .map_err(|_| HandshakeError::Transport)?;
                MaybeTlsStream::Tls(Box::new(tls))
            } else {
                MaybeTlsStream::Plain(tcp)
            };
            let success = codec::perform_handshake(&mut stream, &request_bytes, &key).await?;
            Ok::<_, HandshakeError>((stream, success))
        })
        .await
    };

    let ws_outcome = {
        let mut cancel_fut = std::pin::pin!(wait_for_handshake_cancel(&mut job.commands));
        let mut handshake_fut = std::pin::pin!(handshake);
        std::future::poll_fn(|cx| {
            if cancel_fut.as_mut().poll(cx).is_ready() {
                return Poll::Ready(None);
            }
            handshake_fut.as_mut().poll(cx).map(Some)
        })
        .await
    };

    let Some(ws_outcome) = ws_outcome else {
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };

    let (mut stream, success) = match ws_outcome {
        Ok(Ok(pair)) => pair,
        Ok(Err(HandshakeError::Http(headers))) => {
            let pairs = header_pairs(&headers);
            cookies.set_from_response(
                &http_url,
                Some(&job.open.trusted),
                &pairs,
                &[],
                false,
                crate::cookies::StorageAccessHopKind::WebSocket,
            );
            emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
            return;
        }
        Ok(Err(HandshakeError::Protocol | HandshakeError::Transport)) | Err(_) => {
            emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
            return;
        }
    };

    let pairs = header_pairs(&success.headers);
    cookies.set_from_response(
        &http_url,
        Some(&job.open.trusted),
        &pairs,
        &[],
        false,
        crate::cookies::StorageAccessHopKind::WebSocket,
    );
    let Ok(protocol) = validate_handshake_response(&success.headers, &job.open.protocols)
        .and_then(|p| BoundedWebSocketProtocol::try_new(p).map_err(|_| ()))
    else {
        let _ = unless_ended(&mut ending, stream.shutdown()).await;
        emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
        return;
    };

    let (pipe_producer, pipe_consumer) = ipc::data_pipe::create(WEBSOCKET_DATA_PIPE_BYTES);
    flow.opened.store(true, Ordering::Release);
    if !on_event.event(WebSocketClientEvent::Opened {
        socket_id,
        protocol,
        extensions: BoundedWebSocketProtocol::default(),
        data_pipe: pipe_consumer,
    }) {
        drop(pipe_producer);
        let _ = unless_ended(&mut ending, stream.shutdown()).await;
        flow.terminated.store(true, Ordering::Release);
        return;
    }

    let mut reader = success.reader;
    let mut writer = FrameWriter::new();
    let mut pipe_state = PipeState::Idle(pipe_producer);
    let mut pending_pong: Option<Vec<u8>> = None;
    let mut client_close_sent = false;
    let mut close_deadline: Option<Pin<Box<Sleep>>> = None;

    enum LoopStep {
        Command(Option<NetWsCommand>),
        PipeWriteDone(Producer, Result<(), PipeClosed>),
        Incoming(Result<Option<PipeOrControl>, ReadError>),
        CloseTimeout,
    }

    loop {
        // RFC 6455 §5.5.2: answer the most recent pending Ping promptly before
        // blocking on further socket reads.
        if !client_close_sent && let Some(pong_payload) = pending_pong.take() {
            match unless_ended(&mut ending, writer.write_pong(&mut stream, &pong_payload)).await {
                Ok(Ok(())) => {}
                Ok(Err(_)) => {
                    pipe_state.close();
                    emit_closed(&flow, on_event, socket_id, true, false, 1006, String::new());
                    return;
                }
                Err(ended) => {
                    end_unwaited(ended, &mut pipe_state, &flow, on_event, socket_id);
                    return;
                }
            }
        }

        let step = std::future::poll_fn(|cx| {
            if let Poll::Ready(cmd) = job.commands.poll_recv(cx) {
                return Poll::Ready(LoopStep::Command(cmd));
            }
            match &mut pipe_state {
                PipeState::Writing(fut) => {
                    if let Poll::Ready((prod, res)) = fut.as_mut().poll(cx) {
                        return Poll::Ready(LoopStep::PipeWriteDone(prod, res));
                    }
                }
                PipeState::Idle(_) => {
                    if let Poll::Ready(incoming) = reader.poll_next_pipe_or_control(&mut stream, cx)
                    {
                        return Poll::Ready(LoopStep::Incoming(incoming));
                    }
                }
                PipeState::Closed => {}
            }
            if let Some(deadline) = close_deadline.as_mut()
                && deadline.as_mut().poll(cx).is_ready()
            {
                return Poll::Ready(LoopStep::CloseTimeout);
            }
            Poll::Pending
        })
        .await;

        match step {
            LoopStep::Command(cmd) => {
                // The handle gone: aborted.
                let Some(cmd) = cmd else {
                    end_unwaited(Ended::Aborted, &mut pipe_state, &flow, on_event, socket_id);
                    return;
                };
                match cmd {
                    NetWsCommand::SendChunk {
                        kind,
                        first,
                        fin,
                        data,
                    } => {
                        if client_close_sent {
                            continue;
                        }
                        let len = u32::try_from(data.len()).unwrap_or(0);
                        let written = unless_ended(
                            &mut ending,
                            writer.write_data(&mut stream, kind, first, fin, &data),
                        )
                        .await;
                        let written = match written {
                            Ok(written) => written,
                            Err(ended) => {
                                end_unwaited(ended, &mut pipe_state, &flow, on_event, socket_id);
                                return;
                            }
                        };
                        if written.is_err() {
                            pipe_state.close();
                            emit_closed(
                                &flow,
                                on_event,
                                socket_id,
                                true,
                                false,
                                1006,
                                String::new(),
                            );
                            return;
                        }
                        if len > 0 {
                            let _ = flow.send_inflight.try_update(
                                Ordering::Release,
                                Ordering::Relaxed,
                                |current| Some(current.saturating_sub(len)),
                            );
                            if !on_event.event(WebSocketClientEvent::SendAck {
                                socket_id,
                                bytes: len,
                            }) {
                                pipe_state.close();
                                let _ = unless_ended(&mut ending, stream.shutdown()).await;
                                flow.terminated.store(true, Ordering::Release);
                                return;
                            }
                        }
                    }
                    NetWsCommand::Close { code, reason } => {
                        if client_close_sent {
                            continue;
                        }
                        client_close_sent = true;
                        pending_pong = None;
                        // From `close()`'s call, not from now: the writes
                        // before took their time.
                        let deadline = match *ending.borrow() {
                            Ending::Closing(deadline) => deadline,
                            Ending::Open | Ending::Aborted => {
                                let now = tokio::time::Instant::now();
                                now.checked_add(CLOSE_HANDSHAKE_TIMEOUT).unwrap_or(now)
                            }
                        };
                        close_deadline = Some(Box::pin(tokio::time::sleep_until(deadline)));
                        let written = unless_ended(
                            &mut ending,
                            writer.write_close(&mut stream, code, &reason),
                        )
                        .await;
                        let written = match written {
                            Ok(written) => written,
                            Err(ended) => {
                                end_unwaited(ended, &mut pipe_state, &flow, on_event, socket_id);
                                return;
                            }
                        };
                        if written.is_err() {
                            pipe_state.close();
                            emit_closed(
                                &flow,
                                on_event,
                                socket_id,
                                false,
                                false,
                                1006,
                                String::new(),
                            );
                            return;
                        }
                    }
                    // Dropped at once: no closing handshake, no shutdown
                    // (Chromium drops the connection with its `WebSocket`).
                    NetWsCommand::Abort => {
                        end_unwaited(Ended::Aborted, &mut pipe_state, &flow, on_event, socket_id);
                        return;
                    }
                }
            }
            LoopStep::PipeWriteDone(prod, res) => match res {
                Ok(()) => {
                    pipe_state = PipeState::Idle(prod);
                }
                Err(PipeClosed) => {
                    drop(prod);
                    pipe_state = PipeState::Closed;
                }
            },
            LoopStep::Incoming(incoming) => match incoming {
                Ok(Some(PipeOrControl::DataBatch(batch))) => {
                    if let PipeState::Idle(mut prod) =
                        std::mem::replace(&mut pipe_state, PipeState::Closed)
                    {
                        match prod.try_write(batch.clone()) {
                            Ok(()) => {
                                pipe_state = PipeState::Idle(prod);
                            }
                            Err(TryWriteError::Full) => {
                                pipe_state = PipeState::Writing(Box::pin(async move {
                                    let res = prod.write(batch).await;
                                    (prod, res)
                                }));
                            }
                            Err(TryWriteError::Closed) => {
                                drop(prod);
                                pipe_state = PipeState::Closed;
                            }
                        }
                    }
                }
                Ok(Some(PipeOrControl::Ping(payload))) => {
                    if !client_close_sent {
                        pending_pong = Some(payload);
                    }
                }
                Ok(Some(PipeOrControl::Pong(_))) => {}
                Ok(Some(PipeOrControl::Close { code, reason })) => {
                    // Drop the data pipe producer strictly before emitting
                    // `Closing`/`Closed` so the renderer observes `Read::Done`
                    // after every preceding message record.
                    pipe_state.close();
                    if !client_close_sent {
                        let bounded = BoundedWebSocketCloseReason::try_new(reason.clone())
                            .unwrap_or_default();
                        if !on_event.event(WebSocketClientEvent::Closing {
                            socket_id,
                            code,
                            reason: bounded,
                        }) {
                            let _ = unless_ended(&mut ending, stream.shutdown()).await;
                            flow.terminated.store(true, Ordering::Release);
                            return;
                        }
                        let reply_code = (code != 1005).then_some(code);
                        let replied = unless_ended(&mut ending, async {
                            let _ = writer.write_close(&mut stream, reply_code, &reason).await;
                            let _ = stream.shutdown().await;
                        })
                        .await;
                        if let Err(ended) = replied {
                            end_unwaited(ended, &mut pipe_state, &flow, on_event, socket_id);
                            return;
                        }
                    }
                    emit_closed(&flow, on_event, socket_id, false, true, code, reason);
                    return;
                }
                Err(ReadError::Codec(err)) => {
                    pipe_state.close();
                    if !client_close_sent {
                        let replied = unless_ended(&mut ending, async {
                            let _ = writer
                                .write_close(&mut stream, Some(err.close_code()), "")
                                .await;
                            let _ = stream.shutdown().await;
                        })
                        .await;
                        if let Err(ended) = replied {
                            end_unwaited(ended, &mut pipe_state, &flow, on_event, socket_id);
                            return;
                        }
                    }
                    let failed = !client_close_sent || err.is_invalid_close();
                    emit_closed(
                        &flow,
                        on_event,
                        socket_id,
                        failed,
                        false,
                        1006,
                        String::new(),
                    );
                    return;
                }
                Ok(None) | Err(ReadError::Io) => {
                    pipe_state.close();
                    emit_closed(
                        &flow,
                        on_event,
                        socket_id,
                        !client_close_sent,
                        false,
                        1006,
                        String::new(),
                    );
                    return;
                }
            },
            LoopStep::CloseTimeout => {
                end_unwaited(Ended::TimedOut, &mut pipe_state, &flow, on_event, socket_id);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc as std_mpsc;

    use futures_util::{SinkExt as _, StreamExt as _};
    use rustls::pki_types::pem::PemObject as _;
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use tokio::io::AsyncReadExt as _;
    use tokio::net::TcpListener;
    use tokio_tungstenite::tungstenite::Message;
    use tokio_tungstenite::tungstenite::handshake::derive_accept_key;
    use tokio_tungstenite::tungstenite::handshake::server::{
        Callback, ErrorResponse, Request as ServerRequest, Response as ServerResponse,
    };

    use super::*;
    use crate::NetworkContext;

    #[test]
    fn blocked_ports_and_mixed_content_match_fetch_rules() {
        assert_eq!(BLOCKED_PORTS.len(), 83);
        for pair in BLOCKED_PORTS.windows(2) {
            assert!(pair[0] < pair[1], "BLOCKED_PORTS must stay strictly sorted");
        }
        for port in [0, 1, 22, 25, 87, 465, 993, 2049, 6000, 6697, 10080] {
            assert!(is_blocked_port(port), "port {port} should be blocked");
        }
        for port in [80, 443, 8000, 8080, 8443, 8888, 8889, 10081] {
            assert!(!is_blocked_port(port), "port {port} should be allowed");
        }

        let https_origin = Url::parse("https://example.test/").unwrap().origin();
        let http_origin = Url::parse("http://example.test/").unwrap().origin();
        let localhost_http = Url::parse("http://localhost:8000/").unwrap().origin();
        let opaque = Origin::new_opaque();
        let ws_remote = Url::parse("ws://example.test:8888/ws").unwrap();
        let wss_remote = Url::parse("wss://example.test:8889/ws").unwrap();
        let ws_loopback = Url::parse("ws://127.0.0.1:8888/ws").unwrap();
        let ws_localhost = Url::parse("ws://sub.localhost:8888/ws").unwrap();

        assert!(is_mixed_content_websocket(&https_origin, None, &ws_remote));
        assert!(!is_mixed_content_websocket(
            &https_origin,
            None,
            &wss_remote
        ));
        assert!(!is_mixed_content_websocket(
            &https_origin,
            None,
            &ws_loopback
        ));
        assert!(!is_mixed_content_websocket(
            &https_origin,
            None,
            &ws_localhost
        ));
        assert!(is_mixed_content_websocket(
            &opaque,
            Some(&https_origin),
            &ws_remote
        ));
        assert!(!is_mixed_content_websocket(&http_origin, None, &ws_remote));
        // Plain `http://localhost` does not restrict mixed content in Chromium,
        // Firefox, or WebKit (`DoesOriginSchemeRestrictMixedContent`,
        // w3c/webappsec-mixed-content#73).
        assert!(!is_mixed_content_websocket(
            &localhost_http,
            None,
            &ws_remote
        ));
        assert!(!is_mixed_content_websocket(
            &localhost_http,
            None,
            &ws_loopback
        ));
    }

    #[test]
    fn validate_handshake_response_enforces_subprotocol_and_extension_rules() {
        let base_headers = || {
            let mut map = HeaderMap::new();
            map.insert(http::header::UPGRADE, "websocket".parse().unwrap());
            map.insert(
                http::header::CONNECTION,
                "keep-alive, Upgrade".parse().unwrap(),
            );
            map
        };

        assert_eq!(
            validate_handshake_response(&base_headers(), &[]),
            Ok(String::new())
        );

        let mut unsolicited_proto = base_headers();
        unsolicited_proto.insert("sec-websocket-protocol", "chat".parse().unwrap());
        assert_eq!(
            validate_handshake_response(&unsolicited_proto, &[]),
            Err(())
        );

        let req = vec!["chat".to_owned(), "superchat".to_owned()];
        assert_eq!(validate_handshake_response(&base_headers(), &req), Err(()));

        let mut matched = base_headers();
        matched.insert("sec-websocket-protocol", "superchat".parse().unwrap());
        assert_eq!(
            validate_handshake_response(&matched, &req),
            Ok("superchat".to_owned())
        );

        let mut wrong_case = base_headers();
        wrong_case.insert("sec-websocket-protocol", "CHAT".parse().unwrap());
        assert_eq!(validate_handshake_response(&wrong_case, &req), Err(()));

        let mut duplicate = base_headers();
        duplicate.append("sec-websocket-protocol", "chat".parse().unwrap());
        duplicate.append("sec-websocket-protocol", "superchat".parse().unwrap());
        assert_eq!(validate_handshake_response(&duplicate, &req), Err(()));

        let mut unsolicited_ext = base_headers();
        unsolicited_ext.insert(
            "sec-websocket-extensions",
            "permessage-deflate".parse().unwrap(),
        );
        assert_eq!(validate_handshake_response(&unsolicited_ext, &[]), Err(()));

        let mut bad_upgrade = base_headers();
        bad_upgrade.insert(http::header::UPGRADE, "h2c".parse().unwrap());
        assert_eq!(validate_handshake_response(&bad_upgrade, &[]), Err(()));

        let mut no_conn = base_headers();
        no_conn.insert(http::header::CONNECTION, "keep-alive".parse().unwrap());
        assert_eq!(validate_handshake_response(&no_conn, &[]), Err(()));
    }

    use ipc::data_pipe::{Consumer, Read as PipeRead};
    use protocol::websocket::{
        WEBSOCKET_CHUNK_BYTES, WEBSOCKET_PIPE_HEADER_BYTES, decode_pipe_record_header,
    };

    /// Test helper reading one framed `[4B header][payload]` record from `pipe`.
    fn read_pipe_record(
        pipe: &mut Consumer,
        timeout: Duration,
    ) -> (WebSocketMessageKind, bool, Vec<u8>) {
        let deadline = std::time::Instant::now() + timeout;
        let read_exact = |pipe: &mut Consumer, n: usize| -> Vec<u8> {
            let mut out = Vec::with_capacity(n);
            while out.len() < n {
                match pipe.read(n - out.len()) {
                    PipeRead::Data(bytes) => out.extend_from_slice(&bytes),
                    PipeRead::Empty => {
                        assert!(
                            std::time::Instant::now() < deadline,
                            "timed out reading {n} bytes from data_pipe (got {})",
                            out.len()
                        );
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    PipeRead::Done => panic!(
                        "unexpected EOF reading {n} bytes from data_pipe (got {})",
                        out.len()
                    ),
                }
            }
            out
        };
        let hdr: [u8; WEBSOCKET_PIPE_HEADER_BYTES] = read_exact(pipe, WEBSOCKET_PIPE_HEADER_BYTES)
            .try_into()
            .unwrap();
        let (kind, fin, len) = decode_pipe_record_header(hdr).unwrap();
        let payload = if len == 0 {
            Vec::new()
        } else {
            read_exact(pipe, len)
        };
        (kind, fin, payload)
    }

    fn read_pipe_message(
        pipe: &mut Consumer,
        timeout: Duration,
    ) -> (WebSocketMessageKind, Vec<u8>) {
        let mut msg = Vec::new();
        let mut msg_kind = None;
        loop {
            let (kind, fin, chunk) = read_pipe_record(pipe, timeout);
            if let Some(prev) = msg_kind {
                assert_eq!(prev, kind);
            } else {
                msg_kind = Some(kind);
            }
            msg.extend_from_slice(&chunk);
            if fin {
                return (kind, msg);
            }
        }
    }

    #[test]
    fn outbound_flow_accounting_rejects_overflow() {
        let (tx, _rx) = mpsc::unbounded_channel();
        let (ending, _ending) = watch::channel(Ending::Open);
        let flow = Arc::new(SharedFlowState::default());
        let handle = WebSocketHandle::new(tx, ending, Arc::clone(&flow));
        let chunks = WEBSOCKET_FLOW_WINDOW_BYTES as usize / WEBSOCKET_CHUNK_BYTES;
        for i in 0..chunks {
            assert!(handle.try_send_chunk(
                WebSocketMessageKind::Binary,
                i == 0,
                false,
                Bytes::from(vec![0u8; WEBSOCKET_CHUNK_BYTES]),
            ));
        }
        assert!(!handle.try_send_chunk(
            WebSocketMessageKind::Binary,
            false,
            true,
            Bytes::from_static(b"x"),
        ));
    }

    #[test]
    fn ws_echo_headers_cookies_fragmented_utf8_and_clean_close() {
        struct CaptureCallback {
            seen_tx: std_mpsc::Sender<(String, String, String, String)>,
        }
        impl Callback for CaptureCallback {
            fn on_request(
                self,
                request: &ServerRequest,
                mut response: ServerResponse,
            ) -> Result<ServerResponse, ErrorResponse> {
                let get = |name: &str| {
                    request
                        .headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned()
                };
                let _ = self.seen_tx.send((
                    get("origin"),
                    get("user-agent"),
                    get("sec-websocket-protocol"),
                    get("cookie"),
                ));
                response
                    .headers_mut()
                    .insert("sec-websocket-protocol", "superchat".parse().unwrap());
                response
                    .headers_mut()
                    .insert("set-cookie", "ws_ok=1; Path=/".parse().unwrap());
                Ok(response)
            }
        }

        let network = NetworkContext::start(NetworkContextParams {
            user_agent: "machopo-ws-test".to_owned(),
            ..Default::default()
        })
        .unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (seen_tx, seen_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_hdr_async(tcp, CaptureCallback { seen_tx })
                .await
                .unwrap();
            while let Some(Ok(msg)) = ws.next().await {
                match msg {
                    Message::Text(text) => ws.send(Message::Text(text)).await.unwrap(),
                    Message::Close(_) => {
                        let _ = ws.flush().await;
                        break;
                    }
                    _ => {}
                }
            }
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let http_origin_url = Url::parse(&format!("http://{addr}/")).unwrap();
        let trusted = TrustedParams {
            site_for_cookies: Some(format!("http://{addr}")),
            top_frame_site: Some(format!("http://{addr}")),
            initiator: Some(format!("http://{addr}")),
            ..TrustedParams::default()
        };
        network.set_cookie_from_script(
            http_origin_url.clone(),
            trusted.clone(),
            "sid=abc; Path=/".to_owned(),
        );

        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 1,
                url: Url::parse(&format!("ws://{addr}/chat")).unwrap(),
                protocols: vec!["chat".to_owned(), "superchat".to_owned()],
                origin: http_origin_url.origin(),
                top_frame_origin: Some(http_origin_url.origin()),
                prohibits_mixed_security_contexts: false,
                trusted: trusted.clone(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            (
                format!("http://{addr}"),
                "machopo-ws-test".to_owned(),
                "chat, superchat".to_owned(),
                "sid=abc".to_owned(),
            )
        );
        let mut data_pipe = match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Opened {
                socket_id: 1,
                protocol,
                extensions,
                data_pipe,
            } => {
                assert_eq!(protocol.as_str(), "superchat");
                assert_eq!(extensions.as_str(), "");
                data_pipe
            }
            other => panic!("expected Opened, got {other:?}"),
        };
        let (cookie_tx, cookie_rx) = std_mpsc::channel();
        network.get_cookies_for_script(
            http_origin_url,
            trusted,
            Box::new(move |line| {
                let _ = cookie_tx.send(line);
            }),
        );
        let cookies_str = cookie_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(
            cookies_str.contains("ws_ok=1"),
            "got cookies: {cookies_str}"
        );

        // Send a multibyte UTF-8 text message split right across the 3-byte `世` sequence.
        let full = "héllo 世界".as_bytes();
        let split = 8;
        assert!(handle.try_send_chunk(
            WebSocketMessageKind::Text,
            true,
            false,
            Bytes::copy_from_slice(&full[..split]),
        ));
        assert!(handle.try_send_chunk(
            WebSocketMessageKind::Text,
            false,
            true,
            Bytes::copy_from_slice(&full[split..]),
        ));
        let mut acked = 0u32;
        while acked < full.len() as u32 {
            match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
                WebSocketClientEvent::SendAck { bytes, .. } => acked += bytes,
                other => panic!("unexpected event: {other:?}"),
            }
        }
        let (kind, echoed) = read_pipe_message(&mut data_pipe, Duration::from_secs(5));
        assert_eq!(kind, WebSocketMessageKind::Text);
        assert_eq!(echoed, full);

        handle.close(Some(1000), "bye".to_owned());
        match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Closed {
                failed: false,
                was_clean: true,
                code: 1000,
                reason,
                ..
            } => assert_eq!(reason.as_str(), "bye"),
            other => panic!("expected clean Closed(1000, bye), got {other:?}"),
        }
        assert_eq!(data_pipe.read(16), PipeRead::Done);
    }

    #[test]
    fn ws_stores_cookies_on_redirect_rejection_and_rejects_bad_ports_and_mixed_content() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = tcp.read(&mut buf).await;
            let reply = b"HTTP/1.1 302 Found\r\nLocation: ws://127.0.0.1/other\r\nSet-Cookie: from_302=yes; Path=/\r\nContent-Length: 0\r\n\r\n";
            let _ = tcp.write_all(reply).await;
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let http_url = Url::parse(&format!("http://{addr}/")).unwrap();
        let trusted = TrustedParams {
            site_for_cookies: Some(format!("http://{addr}")),
            top_frame_site: Some(format!("http://{addr}")),
            initiator: Some(format!("http://{addr}")),
            ..TrustedParams::default()
        };
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let _handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 2,
                url: Url::parse(&format!("ws://{addr}/redir")).unwrap(),
                protocols: Vec::new(),
                origin: http_url.origin(),
                top_frame_origin: Some(http_url.origin()),
                prohibits_mixed_security_contexts: false,
                trusted: trusted.clone(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Closed {
                failed: true,
                was_clean: false,
                code: 1006,
                ..
            } => {}
            other => panic!("expected failed Closed on 302, got {other:?}"),
        }
        let (cookie_tx, cookie_rx) = std_mpsc::channel();
        network.get_cookies_for_script(
            http_url,
            trusted,
            Box::new(move |line| {
                let _ = cookie_tx.send(line);
            }),
        );
        assert!(
            cookie_rx
                .recv_timeout(Duration::from_secs(5))
                .unwrap()
                .contains("from_302=yes")
        );

        // Blocked port and mixed content both fail asynchronously with code 1006.
        for (origin_str, target_str) in [
            ("http://127.0.0.1/", "ws://127.0.0.1:22/ssh"),
            ("https://example.test/", "ws://example.test:8888/insecure"),
        ] {
            let (tx, rx) = std_mpsc::channel();
            let origin = Url::parse(origin_str).unwrap().origin();
            let _h = network.connect_websocket(
                WebSocketOpenParams {
                    socket_id: 3,
                    url: Url::parse(target_str).unwrap(),
                    protocols: Vec::new(),
                    origin: origin.clone(),
                    top_frame_origin: Some(origin),
                    prohibits_mixed_security_contexts: false,
                    trusted: TrustedParams::default(),
                },
                Box::new(move |ev| {
                    let _ = tx.send(ev);
                }),
            );
            assert!(matches!(
                rx.recv_timeout(Duration::from_secs(5)).unwrap(),
                WebSocketClientEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            ));
        }
    }

    #[test]
    fn ws_inbound_data_pipe_backpressures_and_streams_multi_megabyte_payloads() {
        let payload: Vec<u8> = (0..(WEBSOCKET_DATA_PIPE_BYTES * 8 + 7_777))
            .map(|i| (i % 251) as u8)
            .collect();
        let server_payload = payload.clone();

        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (tcp, _) = listener.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            ws.send(Message::Binary(Bytes::from(server_payload)))
                .await
                .unwrap();
            ws.send(Message::Binary(Bytes::from_static(b"tail-msg")))
                .await
                .unwrap();
            let _ = ws.next().await;
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 4,
                url: Url::parse(&format!("ws://{addr}/big")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                prohibits_mixed_security_contexts: false,
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        let mut data_pipe = match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Opened { data_pipe, .. } => data_pipe,
            other => panic!("expected Opened, got {other:?}"),
        };
        assert_eq!(data_pipe.capacity(), WEBSOCKET_DATA_PIPE_BYTES);
        // Pause briefly before reading to exercise the `PipeState::Writing`
        // slow path when the 128 KiB ring fills up.
        std::thread::sleep(Duration::from_millis(40));

        let (kind, received) = read_pipe_message(&mut data_pipe, Duration::from_secs(5));
        assert_eq!(kind, WebSocketMessageKind::Binary);
        assert_eq!(received, payload);

        let (tail_kind, tail_msg) = read_pipe_message(&mut data_pipe, Duration::from_secs(5));
        assert_eq!(tail_kind, WebSocketMessageKind::Binary);
        assert_eq!(tail_msg, b"tail-msg");
        handle.abort();
    }

    async fn read_ws_key_and_reply_101(tcp: &mut TcpStream) -> String {
        let mut req = Vec::new();
        let mut tmp = [0_u8; 1024];
        while !req.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = tcp.read(&mut tmp).await.unwrap();
            assert!(n > 0);
            req.extend_from_slice(&tmp[..n]);
        }
        let text = String::from_utf8(req).unwrap();
        let key = text
            .lines()
            .find_map(|line| {
                let (k, v) = line.split_once(':')?;
                k.eq_ignore_ascii_case("sec-websocket-key")
                    .then(|| v.trim().to_owned())
            })
            .unwrap();
        let accept = derive_accept_key(key.as_bytes());
        let resp = format!(
            "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
        );
        tcp.write_all(resp.as_bytes()).await.unwrap();
        key
    }

    async fn read_masked_client_frame(tcp: &mut TcpStream) -> (u8, Vec<u8>) {
        let mut head = [0_u8; 2];
        tcp.read_exact(&mut head).await.unwrap();
        let opcode = head[0] & 0x0F;
        assert_ne!(head[1] & 0x80, 0, "client frame must be masked");
        let len = (head[1] & 0x7F) as usize;
        assert!(len < 126);
        let mut mask = [0_u8; 4];
        tcp.read_exact(&mut mask).await.unwrap();
        let mut payload = vec![0_u8; len];
        tcp.read_exact(&mut payload).await.unwrap();
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= mask[i & 3];
        }
        (opcode, payload)
    }

    #[test]
    fn ws_streams_large_single_frame_before_completion_without_buffering() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (hold_tx, hold_rx) = tokio::sync::oneshot::channel::<()>();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (mut tcp, _) = listener.accept().await.unwrap();
            let _ = read_ws_key_and_reply_101(&mut tcp).await;
            // Declare a single 10 MiB binary frame, send only 256 KiB, and stall.
            let declared_len: u64 = 10 * 1024 * 1024;
            let mut frame_head = [0_u8; 10];
            frame_head[0] = 0x82;
            frame_head[1] = 127;
            frame_head[2..10].copy_from_slice(&declared_len.to_be_bytes());
            tcp.write_all(&frame_head).await.unwrap();
            let first_part = vec![0x5A_u8; 256 * 1024];
            tcp.write_all(&first_part).await.unwrap();
            tcp.flush().await.unwrap();
            let _ = hold_rx.await;
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 21,
                url: Url::parse(&format!("ws://{addr}/stalled")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                prohibits_mixed_security_contexts: false,
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        let mut data_pipe = match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Opened { data_pipe, .. } => data_pipe,
            other => panic!("expected Opened, got {other:?}"),
        };
        let mut got: usize = 0;
        while got < 256 * 1024 {
            let (kind, fin, bytes) = read_pipe_record(&mut data_pipe, Duration::from_secs(5));
            assert_eq!(kind, WebSocketMessageKind::Binary);
            assert!(!fin, "incomplete 10 MiB frame must not set fin");
            assert!(bytes.iter().all(|&b| b == 0x5A));
            got += bytes.len();
        }
        assert_eq!(got, 256 * 1024);
        let _ = hold_tx.send(());
        handle.abort();
    }

    #[test]
    fn ws_replies_to_interleaved_ping_and_fails_fast_with_1007_on_bad_utf8() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (server_obs_tx, server_obs_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (mut tcp, _) = listener.accept().await.unwrap();
            let _ = read_ws_key_and_reply_101(&mut tcp).await;
            // Send first fragment of text message ("ok"), then interleaved Ping("hi").
            tcp.write_all(&[0x01, 0x02, b'o', b'k', 0x89, 0x02, b'h', b'i'])
                .await
                .unwrap();
            tcp.flush().await.unwrap();
            let pong = read_masked_client_frame(&mut tcp).await;
            // Now send an invalid UTF-8 byte in a non-final continuation frame;
            // client must fail fast with Close(1007) without waiting for fin.
            tcp.write_all(&[0x00, 0x01, 0xFF]).await.unwrap();
            tcp.flush().await.unwrap();
            let close = read_masked_client_frame(&mut tcp).await;
            let _ = server_obs_tx.send((pong, close));
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let _handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 22,
                url: Url::parse(&format!("ws://{addr}/utf8")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                prohibits_mixed_security_contexts: false,
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        let mut data_pipe = match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Opened { data_pipe, .. } => data_pipe,
            other => panic!("expected Opened, got {other:?}"),
        };
        let (kind, fin, first_chunk) = read_pipe_record(&mut data_pipe, Duration::from_secs(5));
        assert_eq!(kind, WebSocketMessageKind::Text);
        assert!(!fin);
        assert_eq!(first_chunk, b"ok");
        assert!(matches!(
            ev_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Closed {
                failed: true,
                was_clean: false,
                code: 1006,
                ..
            }
        ));
        let ((pong_op, pong_body), (close_op, close_body)) =
            server_obs_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(pong_op, 0xA);
        assert_eq!(pong_body, b"hi");
        assert_eq!(close_op, 0x8);
        assert_eq!(close_body, 1007_u16.to_be_bytes());
    }

    #[test]
    fn ws_shuts_down_tcp_immediately_when_opened_is_refused() {
        struct RefuseOpen(std_mpsc::Sender<()>);
        impl WebSocketEvents for RefuseOpen {
            fn event(&mut self, event: WebSocketClientEvent) -> bool {
                assert!(matches!(event, WebSocketClientEvent::Opened { .. }));
                let _ = self.0.send(());
                false
            }
        }

        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (eof_tx, eof_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            let (mut tcp, _) = listener.accept().await.unwrap();
            let _ = read_ws_key_and_reply_101(&mut tcp).await;
            let mut buf = [0_u8; 64];
            let n = tcp.read(&mut buf).await.unwrap();
            let _ = eof_tx.send(n);
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let (refused_tx, refused_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 23,
                url: Url::parse(&format!("ws://{addr}/refused")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                prohibits_mixed_security_contexts: false,
                trusted: TrustedParams::default(),
            },
            Box::new(RefuseOpen(refused_tx)),
        );
        refused_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(eof_rx.recv_timeout(Duration::from_secs(5)).unwrap(), 0);
        assert!(handle.is_terminated());
    }

    #[test]
    fn a_rules_port_is_for_urls_that_name_none() {
        let listener = || std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let (rules_own, urls_own) = (listener(), listener());
        let (rules_port, urls_port) = (
            rules_own.local_addr().unwrap().port(),
            urls_own.local_addr().unwrap().port(),
        );
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let connected = |rule: &str, names_port| {
            let rules = HostMappingRules::parse(rule).unwrap();
            let blocked = crate::blocked_loopback::BlockedLoopbackPorts::default();
            runtime
                .block_on(connect_tcp(
                    &rules, &blocked, "a.test", urls_port, names_port,
                ))
                .unwrap()
                .peer_addr()
                .unwrap()
                .port()
        };
        let with_port = format!("MAP *.test 127.0.0.1:{rules_port}");
        assert_eq!(connected(&with_port, false), rules_port);
        assert_eq!(connected(&with_port, true), urls_port);
        // A rule with none leaves the scheme's.
        assert_eq!(connected("MAP *.test 127.0.0.1", false), urls_port);
    }

    #[test]
    fn wss_handshake_uses_additional_trust_anchor_host_mapping_and_sec_fetch_headers() {
        struct SecFetchCallback {
            seen_tx: std_mpsc::Sender<(String, String, String)>,
        }
        impl Callback for SecFetchCallback {
            fn on_request(
                self,
                request: &ServerRequest,
                response: ServerResponse,
            ) -> Result<ServerResponse, ErrorResponse> {
                let get = |name: &str| {
                    request
                        .headers()
                        .get(name)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_owned()
                };
                let _ = self.seen_tx.send((
                    get("sec-fetch-dest"),
                    get("sec-fetch-mode"),
                    get("sec-fetch-site"),
                ));
                Ok(response)
            }
        }

        let certs_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../third_party/wpt/tools/certs");
        let ca = std::fs::read(certs_dir.join("cacert.pem")).unwrap();
        let leaf = std::fs::read(certs_dir.join("web-platform.test.pem")).unwrap();
        let key = std::fs::read(certs_dir.join("web-platform.test.key")).unwrap();
        let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&leaf)
            .map(|c| c.unwrap())
            .collect();
        let key = PrivateKeyDer::from_pem_slice(&key).unwrap();
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut server_cfg = rustls::ServerConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(chain, key)
            .unwrap();
        // One that would rather speak HTTP/2, which has no `Upgrade`.
        server_cfg.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

        let mut params = NetworkContextParams {
            host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
            ..Default::default()
        };
        params.add_trust_anchors_pem(&ca).unwrap();
        let network = NetworkContext::start(params).unwrap();

        let (port_tx, port_rx) = std_mpsc::channel();
        let (seen_tx, seen_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = port_tx.send(listener.local_addr().unwrap().port());
            let (tcp, _) = listener.accept().await.unwrap();
            let tls = acceptor.accept(tcp).await.unwrap();
            assert_eq!(tls.get_ref().1.alpn_protocol(), Some(&b"http/1.1"[..]));
            let mut ws = tokio_tungstenite::accept_hdr_async(tls, SecFetchCallback { seen_tx })
                .await
                .unwrap();
            if let Some(Ok(Message::Text(text))) = ws.next().await {
                let _ = ws.send(Message::Text(text)).await;
            }
        });
        let port = port_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse("https://web-platform.test:8443/")
            .unwrap()
            .origin();
        let (ev_tx, ev_rx) = std_mpsc::channel();
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id: 5,
                url: Url::parse(&format!("wss://web-platform.test:{port}/secure")).unwrap(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(origin),
                prohibits_mixed_security_contexts: false,
                trusted: TrustedParams::default(),
            },
            Box::new(move |ev| {
                let _ = ev_tx.send(ev);
            }),
        );
        assert_eq!(
            seen_rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            (
                "websocket".to_owned(),
                "websocket".to_owned(),
                "same-site".to_owned(),
            )
        );
        let mut data_pipe = match ev_rx.recv_timeout(Duration::from_secs(5)).unwrap() {
            WebSocketClientEvent::Opened { data_pipe, .. } => data_pipe,
            other => panic!("expected Opened, got {other:?}"),
        };
        assert!(handle.try_send_chunk(
            WebSocketMessageKind::Text,
            true,
            true,
            Bytes::from_static(b"tls-ok"),
        ));
        let (kind, payload) = read_pipe_message(&mut data_pipe, Duration::from_secs(5));
        assert_eq!(kind, WebSocketMessageKind::Text);
        assert_eq!(payload, b"tls-ok");
        handle.abort();
    }

    #[test]
    fn ws_serializes_concurrent_handshakes_per_host() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (first_accepted_tx, first_accepted_rx) = std_mpsc::channel();
        let (second_accepted_tx, second_accepted_rx) = std_mpsc::channel();
        let (release_first_tx, release_first_rx) = tokio::sync::oneshot::channel::<()>();

        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());

            let (tcp1, _) = listener.accept().await.unwrap();
            let _ = first_accepted_tx.send(());
            tokio::spawn(async move {
                let _ = release_first_rx.await;
                let mut ws1 = tokio_tungstenite::accept_async(tcp1).await.unwrap();
                let _ = ws1.next().await;
            });

            let (tcp2, _) = listener.accept().await.unwrap();
            let _ = second_accepted_tx.send(());
            let mut ws2 = tokio_tungstenite::accept_async(tcp2).await.unwrap();
            let _ = ws2.next().await;
        });

        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let open = |id: u64| {
            let (tx, rx) = std_mpsc::channel();
            let handle = network.connect_websocket(
                WebSocketOpenParams {
                    socket_id: id,
                    url: Url::parse(&format!("ws://{addr}/s{id}")).unwrap(),
                    protocols: Vec::new(),
                    origin: origin.clone(),
                    top_frame_origin: Some(origin.clone()),
                    prohibits_mixed_security_contexts: false,
                    trusted: TrustedParams::default(),
                },
                Box::new(move |ev| {
                    let _ = tx.send(ev);
                }),
            );
            (handle, rx)
        };

        let (h1, rx1) = open(11);
        first_accepted_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        let (h2, rx2) = open(12);
        let (h3, _rx3) = open(13);
        h3.abort();
        assert!(
            second_accepted_rx
                .recv_timeout(Duration::from_millis(80))
                .is_err(),
            "second handshake to the same host:port must wait for the first to finish"
        );
        let _ = release_first_tx.send(());
        assert!(matches!(
            rx1.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { socket_id: 11, .. }
        ));
        second_accepted_rx
            .recv_timeout(Duration::from_secs(5))
            .unwrap();
        assert!(matches!(
            rx2.recv_timeout(Duration::from_secs(5)).unwrap(),
            WebSocketClientEvent::Opened { socket_id: 12, .. }
        ));
        h1.abort();
        h2.abort();
    }

    /// What a sink is told: each event, and `None` for `aborted`.
    struct Recorder(std_mpsc::Sender<Option<WebSocketClientEvent>>);

    impl WebSocketEvents for Recorder {
        fn event(&mut self, event: WebSocketClientEvent) -> bool {
            let _ = self.0.send(Some(event));
            true
        }

        fn aborted(&mut self) {
            let _ = self.0.send(None);
        }
    }

    /// A write the other end holds up (it reads nothing) doesn't hold up
    /// the connection's owner: an abort lets the stream go at once, and
    /// `close()` gives the writes and the closing handshake
    /// `CLOSE_HANDSHAKE_TIMEOUT` from its call. The server reads nothing
    /// till the sink has been told; then it finds the connection over.
    #[test]
    fn ws_a_write_the_other_end_holds_up_is_given_up() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        let (read_tx, mut read_rx) = mpsc::unbounded_channel::<()>();
        let (over_tx, over_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let socket = tokio::net::TcpSocket::new_v4().unwrap();
            // It takes in little unread: the client's 2 MiB fill that and
            // its own send buffer, which grows only as what it sent is
            // taken, long before they are written.
            socket.set_recv_buffer_size(4096).unwrap();
            socket.bind("127.0.0.1:0".parse().unwrap()).unwrap();
            let listener = socket.listen(2).unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            for _ in 0..2 {
                let (mut tcp, _) = listener.accept().await.unwrap();
                let _ = read_ws_key_and_reply_101(&mut tcp).await;
                read_rx.recv().await;
                let mut buf = vec![0_u8; 64 * 1024];
                while tcp.read(&mut buf).await.is_ok_and(|read| read > 0) {}
                let _ = over_tx.send(());
            }
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let connect = |socket_id| {
            let (tx, rx) = std_mpsc::channel();
            let handle = network.connect_websocket(
                WebSocketOpenParams {
                    socket_id,
                    url: Url::parse(&format!("ws://{addr}/")).unwrap(),
                    protocols: Vec::new(),
                    origin: origin.clone(),
                    top_frame_origin: Some(origin.clone()),
                    prohibits_mixed_security_contexts: false,
                    trusted: TrustedParams::default(),
                },
                Box::new(Recorder(tx)),
            );
            let opened = rx.recv_timeout(Duration::from_secs(5));
            assert!(matches!(
                opened,
                Ok(Some(WebSocketClientEvent::Opened { .. }))
            ));
            let chunks = WEBSOCKET_FLOW_WINDOW_BYTES as usize / WEBSOCKET_CHUNK_BYTES;
            for i in 0..chunks {
                assert!(handle.try_send_chunk(
                    WebSocketMessageKind::Binary,
                    i == 0,
                    i + 1 == chunks,
                    Bytes::from(vec![0_u8; WEBSOCKET_CHUNK_BYTES]),
                ));
            }
            (handle, rx)
        };
        // What the sink is told after the chunks that were written.
        let after_acks = |rx: &std_mpsc::Receiver<Option<WebSocketClientEvent>>| loop {
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(Some(WebSocketClientEvent::SendAck { .. })) => {}
                told => return told,
            }
        };

        let (aborted, rx) = connect(1);
        aborted.abort();
        assert!(matches!(after_acks(&rx), Ok(None)));
        read_tx.send(()).unwrap();
        over_rx.recv_timeout(Duration::from_secs(10)).unwrap();

        let (closed, rx) = connect(2);
        let asked = std::time::Instant::now();
        closed.close(Some(1000), String::new());
        assert!(matches!(
            after_acks(&rx),
            Ok(Some(WebSocketClientEvent::Closed {
                socket_id: 2,
                failed: false,
                was_clean: false,
                code: 1006,
                ..
            }))
        ));
        assert!(asked.elapsed() >= CLOSE_HANDSHAKE_TIMEOUT);
        read_tx.send(()).unwrap();
        over_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    }

    /// A connection its owner aborts, or lets go of, once open ends
    /// without its `Closed`, and its sink is told so (no one waits for the
    /// rest); one aborted in its handshake ends with a failed `Closed`, and
    /// isn't told it was aborted. Then the sink goes: nothing follows.
    #[test]
    fn ws_aborted_after_open_tells_its_sink() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let (addr_tx, addr_rx) = std_mpsc::channel();
        network.runtime_handle().spawn(async move {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let _ = addr_tx.send(listener.local_addr().unwrap());
            for _ in 0..2 {
                let (tcp, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
                    while let Some(Ok(_)) = ws.next().await {}
                });
            }
            let (mut tcp, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            while tcp.read(&mut buf).await.is_ok_and(|read| read > 0) {}
        });
        let addr = addr_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let origin = Url::parse(&format!("http://{addr}/")).unwrap().origin();
        let connect = |socket_id| {
            let (tx, rx) = std_mpsc::channel();
            let handle = network.connect_websocket(
                WebSocketOpenParams {
                    socket_id,
                    url: Url::parse(&format!("ws://{addr}/")).unwrap(),
                    protocols: Vec::new(),
                    origin: origin.clone(),
                    top_frame_origin: Some(origin.clone()),
                    prohibits_mixed_security_contexts: false,
                    trusted: TrustedParams::default(),
                },
                Box::new(Recorder(tx)),
            );
            (handle, rx)
        };
        let next = |rx: &std_mpsc::Receiver<_>| rx.recv_timeout(Duration::from_secs(5));

        let (aborted, rx) = connect(1);
        assert!(matches!(
            next(&rx),
            Ok(Some(WebSocketClientEvent::Opened { .. }))
        ));
        aborted.abort();
        assert!(matches!(next(&rx), Ok(None)));
        assert!(matches!(
            next(&rx),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        ));

        let (dropped, rx) = connect(2);
        assert!(matches!(
            next(&rx),
            Ok(Some(WebSocketClientEvent::Opened { .. }))
        ));
        drop(dropped);
        assert!(matches!(next(&rx), Ok(None)));
        assert!(matches!(
            next(&rx),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        ));

        let (handshaking, rx) = connect(3);
        handshaking.abort();
        assert!(matches!(
            next(&rx),
            Ok(Some(WebSocketClientEvent::Closed {
                socket_id: 3,
                failed: true,
                was_clean: false,
                code: 1006,
                ..
            }))
        ));
        assert!(matches!(
            next(&rx),
            Err(std_mpsc::RecvTimeoutError::Disconnected)
        ));
    }
}
