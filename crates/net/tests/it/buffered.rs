//! A load started with `NetworkContext::load_buffered`: a body that ends
//! within a pipe's capacity comes whole and nothing more is told; a longer
//! one comes as its head, its first part and a pipe for the rest, then the
//! end. What the network service holds of the body before telling is
//! charged to the renderer's budget until it is told. Against a local test
//! server.

use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base::budget::Budget;
use bytes::Bytes;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use ipc::data_pipe::{Consumer, Read};
use net::test_server::{Route, TestServer, refused_port};
use net::{
    AtRedirects, BODY_PIPE_CAPACITY, BufferedLoaderClient, LoadHandle, LoadOptions, NetworkContext,
    NetworkContextParams,
};
use protocol::network::{
    CompletionStatus, LoadResult, NetErrorCode, RedirectInfo, RequestDestination, ResourceRequest,
    ResponseHead,
};

/// How long to watch for something that mustn't happen.
const QUIET: Duration = Duration::from_millis(200);
/// How long something that should happen may take.
const SOON: Duration = Duration::from_secs(30);

enum Event {
    Redirect(RedirectInfo),
    /// What came, and what the budget had while it was told.
    Whole(LoadResult, u64),
    /// The head, the first part and the pipe, and what the budget had while
    /// they were told.
    Response(ResponseHead, Bytes, Consumer, u64),
    Complete(CompletionStatus),
}

/// Tells the test of each call, from the `NetworkService` thread.
struct Client {
    events: Sender<Event>,
    budget: Option<Arc<Budget>>,
    /// Lets the rest of the body go as soon as it comes.
    drop_rest: bool,
}

impl Client {
    fn used(&self) -> u64 {
        self.budget.as_ref().map_or(0, |budget| budget.used())
    }
}

impl BufferedLoaderClient for Client {
    fn on_receive_redirect(&mut self, redirect: RedirectInfo) {
        let _ = self.events.send(Event::Redirect(redirect));
    }

    fn on_whole(&mut self, result: LoadResult) {
        let _ = self.events.send(Event::Whole(result, self.used()));
    }

    fn on_receive_response(&mut self, head: ResponseHead, first: Bytes, rest: Consumer) {
        let used = self.used();
        let rest = if self.drop_rest {
            drop(rest);
            // A pipe of its own in its place, already over.
            ipc::data_pipe::create(1).1
        } else {
            rest
        };
        let _ = self.events.send(Event::Response(head, first, rest, used));
    }

    fn on_complete(&mut self, status: CompletionStatus) {
        let _ = self.events.send(Event::Complete(status));
    }
}

fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

fn network() -> NetworkContext {
    NetworkContext::start(NetworkContextParams::default()).unwrap()
}

fn start(
    network: &NetworkContext,
    url: &str,
    budget: Option<Arc<Budget>>,
    at_redirects: AtRedirects,
    drop_rest: bool,
) -> (LoadHandle, Receiver<Event>) {
    let (events, received) = unbounded();
    let handle = network.load_buffered(
        ResourceRequest::new(url, RequestDestination::Script),
        LoadOptions::default(),
        budget.clone(),
        at_redirects,
        Client {
            events,
            budget,
            drop_rest,
        },
    );
    (handle, received)
}

fn next(events: &Receiver<Event>) -> Event {
    events.recv_timeout(SOON).expect("the load goes on")
}

fn describe(event: &Event) -> String {
    match event {
        Event::Redirect(redirect) => format!("a redirect to {}", redirect.new_url),
        Event::Whole(result, _) => format!("the whole response: {:?}", result.as_ref().err()),
        Event::Response(head, ..) => format!("a response from {}", head.url),
        Event::Complete(status) => format!("the end: {status:?}"),
    }
}

/// The whole response, and what the budget had while it was told.
fn whole(events: &Receiver<Event>) -> (LoadResult, u64) {
    match next(events) {
        Event::Whole(result, used) => (result, used),
        other => panic!("{}, not the whole response", describe(&other)),
    }
}

fn response(events: &Receiver<Event>) -> (ResponseHead, Bytes, Consumer, u64) {
    match next(events) {
        Event::Response(head, first, rest, used) => (head, first, rest, used),
        other => panic!("{}, not the response's head", describe(&other)),
    }
}

fn complete(events: &Receiver<Event>) -> CompletionStatus {
    match next(events) {
        Event::Complete(status) => status,
        other => panic!("{}, not the end", describe(&other)),
    }
}

/// Nothing more is told: the client goes with the load, so its channel
/// ends with nothing more in it.
fn told_nothing_more(events: &Receiver<Event>) {
    match events.recv_timeout(SOON) {
        Err(RecvTimeoutError::Disconnected) => {}
        Err(RecvTimeoutError::Timeout) => panic!("the client was kept"),
        Ok(event) => panic!("{} after it was over", describe(&event)),
    }
}

/// All of a body's pipe, read as the watcher says there is more.
fn read_all(body: &mut Consumer) -> Vec<u8> {
    let (readable, wait) = unbounded();
    body.watch(move || {
        let _ = readable.send(());
    });
    let mut all = Vec::new();
    loop {
        match body.read(64 * 1024) {
            Read::Data(bytes) => all.extend_from_slice(&bytes),
            Read::Empty => wait.recv_timeout(SOON).expect("told of more"),
            Read::Done => return all,
        }
    }
}

/// Bytes that don't compress much and differ along their length, so a
/// part out of place shows.
fn varied(length: usize) -> Vec<u8> {
    let mut state = 1u32;
    (0..length)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12345);
            b'a' + (state >> 16) as u8 % 26
        })
        .collect()
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(data).unwrap();
    encoder.finish().unwrap()
}

/// Waits for `budget` to have nothing charged: given back just after the
/// client is told, on the network service's thread.
fn given_back(budget: &Budget) -> bool {
    let deadline = Instant::now() + SOON;
    while budget.used() != 0 {
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    true
}

#[test]
fn a_body_within_a_pipe_comes_whole_and_nothing_more() {
    let server = server(&[("/script", Route::ok("text/javascript", "ran = 1;"))]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        false,
    );
    let (result, _) = whole(&events);
    let response = result.unwrap();
    assert_eq!(response.head.status, 200);
    assert_eq!(response.head.mime_type, "text/javascript");
    assert_eq!(response.body.as_ref(), b"ran = 1;");
    assert_eq!(response.encoded_body_length, 8);
    let timing = response.head.timing.expect("timed");
    assert!(timing.response_end >= timing.receive_headers_end);
    told_nothing_more(&events);
}

/// A whole response is timed to its body's end: after the head, by as
/// long as the body came after it.
#[test]
fn a_whole_body_is_timed_to_its_end() {
    let wait = Duration::from_millis(150);
    let server = server(&[(
        "/slow-body",
        Route::ok("text/javascript", "ran = 1;").with_body_delay(wait),
    )]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/slow-body"),
        None,
        AtRedirects::Follow,
        false,
    );
    let timing = whole(&events).0.unwrap().head.timing.expect("timed");
    assert!(
        timing
            .response_end
            .saturating_since(timing.receive_headers_end)
            >= wait,
        "{timing:?}"
    );
}

/// A local scheme's head and body come together: timed as one.
#[test]
fn a_local_scheme_is_timed_whole() {
    let network = network();
    let (_handle, events) = start(
        &network,
        "data:text/javascript,ran%20%3D%201%3B",
        None,
        AtRedirects::Follow,
        false,
    );
    let response = whole(&events).0.unwrap();
    assert_eq!(response.body.as_ref(), b"ran = 1;");
    let timing = response.head.timing.expect("timed");
    assert_eq!(timing.receive_headers_end, timing.response_end);
}

#[test]
fn a_body_of_a_whole_pipe_comes_whole() {
    let body = varied(BODY_PIPE_CAPACITY);
    let server = server(&[("/script", Route::ok("text/javascript", body.clone()))]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        false,
    );
    let (result, _) = whole(&events);
    assert_eq!(result.unwrap().body.as_ref(), body.as_slice());
    told_nothing_more(&events);
}

/// One byte past the pipe's capacity: the first part is exactly the
/// capacity, and the byte comes through the pipe.
#[test]
fn a_body_past_a_pipe_comes_as_its_first_part_and_a_pipe() {
    let body = varied(BODY_PIPE_CAPACITY + 1);
    let server = server(&[("/script", Route::ok("text/javascript", body.clone()))]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        false,
    );
    let (head, first, mut rest, _) = response(&events);
    assert_eq!(head.status, 200);
    assert_eq!(head.mime_type, "text/javascript");
    assert_eq!(first.len(), BODY_PIPE_CAPACITY);
    assert_eq!(first.as_ref(), &body[..BODY_PIPE_CAPACITY]);
    assert_eq!(read_all(&mut rest), &body[BODY_PIPE_CAPACITY..]);
    let status = complete(&events);
    assert_eq!(status.error, None);
    assert_eq!(status.encoded_body_length, body.len() as u64);
    told_nothing_more(&events);
}

/// The rest waits in the network service while no one reads it, as a
/// streaming load's body does: the end comes only once it was all read.
#[test]
fn the_rest_of_a_long_body_waits_to_be_read() {
    let body = varied(4 * BODY_PIPE_CAPACITY);
    let server = server(&[("/script", Route::ok("text/javascript", body.clone()))]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        false,
    );
    let (_head, first, mut rest, _) = response(&events);
    assert!(
        events.recv_timeout(QUIET).is_err(),
        "the end came with the rest unread"
    );
    let mut all = first.to_vec();
    all.extend(read_all(&mut rest));
    assert_eq!(all, body);
    assert_eq!(complete(&events).error, None);
}

#[test]
fn a_body_within_a_pipe_is_charged_until_it_is_told() {
    let server = server(&[("/script", Route::ok("text/javascript", vec![b'x'; 100]))]);
    let network = network();
    let budget = Arc::new(Budget::new(1000));
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        Some(budget.clone()),
        AtRedirects::Follow,
        false,
    );
    let (result, used) = whole(&events);
    assert_eq!(result.unwrap().body.len(), 100);
    assert_eq!(used, 100, "charged while it is told");
    assert!(given_back(&budget));
}

/// Only the first part is charged, and only until it is told: what the
/// pipe holds is the pipe's, as a streaming load's body is.
#[test]
fn a_long_body_is_charged_its_first_part_until_it_is_told() {
    let body = varied(3 * BODY_PIPE_CAPACITY);
    let server = server(&[("/script", Route::ok("text/javascript", body.clone()))]);
    let network = network();
    let budget = Arc::new(Budget::new(u64::MAX));
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        Some(budget.clone()),
        AtRedirects::Follow,
        false,
    );
    let (_head, _first, mut rest, used) = response(&events);
    assert_eq!(used, BODY_PIPE_CAPACITY as u64, "charged while it is told");
    // Given back with the rest unread.
    assert!(given_back(&budget));
    assert_eq!(budget.peak(), BODY_PIPE_CAPACITY as u64);
    assert_eq!(read_all(&mut rest).len(), body.len() - BODY_PIPE_CAPACITY);
    assert_eq!(complete(&events).error, None);
    assert_eq!(budget.peak(), BODY_PIPE_CAPACITY as u64);
}

#[test]
fn a_body_past_its_budget_fails_whole() {
    let server = server(&[("/script", Route::ok("text/javascript", vec![b'x'; 100]))]);
    let network = network();
    let budget = Arc::new(Budget::new(10));
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        Some(budget.clone()),
        AtRedirects::Follow,
        false,
    );
    let (result, _) = whole(&events);
    assert_eq!(
        result.unwrap_err().code,
        NetErrorCode::InsufficientResources
    );
    told_nothing_more(&events);
    assert!(given_back(&budget));
}

#[test]
fn a_load_without_a_response_fails_whole() {
    let network = network();
    let refused = refused_port();
    let url = format!("http://127.0.0.1:{}/", refused.port());
    let (_handle, events) = start(&network, &url, None, AtRedirects::Follow, false);
    let (result, _) = whole(&events);
    assert_eq!(result.unwrap_err().code, NetErrorCode::ConnectionRefused);
    told_nothing_more(&events);
}

#[test]
fn a_short_body_that_fails_fails_whole() {
    let compressed = gzip(b"ran = 1;");
    let server = server(&[(
        "/script",
        Route::ok("text/javascript", &compressed[..compressed.len() - 4])
            .with_header("Content-Encoding", "gzip"),
    )]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        false,
    );
    let (result, _) = whole(&events);
    assert_eq!(
        result.unwrap_err().code,
        NetErrorCode::ContentDecodingFailed
    );
    told_nothing_more(&events);
}

/// A long body that fails after its first part: the part and the pipe
/// were told, so the failure comes as the end.
#[test]
fn a_long_body_that_fails_ends_in_an_error() {
    let body = varied(2 * BODY_PIPE_CAPACITY);
    let compressed = gzip(&body);
    let server = server(&[(
        "/script",
        Route::ok("text/javascript", &compressed[..compressed.len() - 4])
            .with_header("Content-Encoding", "gzip"),
    )]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        false,
    );
    let (_head, first, mut rest, _) = response(&events);
    assert_eq!(first.len(), BODY_PIPE_CAPACITY);
    read_all(&mut rest);
    assert_eq!(
        complete(&events).error.map(|error| error.code),
        Some(NetErrorCode::ContentDecodingFailed)
    );
    told_nothing_more(&events);
}

#[test]
fn a_pipe_no_one_reads_ends_the_load() {
    let body = varied(3 * BODY_PIPE_CAPACITY);
    let server = server(&[("/script", Route::ok("text/javascript", body))]);
    let network = network();
    let (_handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        true,
    );
    let _ = response(&events);
    assert_eq!(
        complete(&events).error.map(|error| error.code),
        Some(NetErrorCode::Failed)
    );
    told_nothing_more(&events);
}

#[test]
fn a_load_that_waits_at_a_redirect_goes_on_when_told() {
    let server = server(&[
        ("/a", Route::redirect(302, "/b")),
        ("/b", Route::ok("text/javascript", "here")),
    ]);
    let network = network();
    let (handle, events) = start(&network, &server.url("/a"), None, AtRedirects::Wait, false);
    let Event::Redirect(redirect) = next(&events) else {
        panic!("expected the redirect first");
    };
    assert_eq!(redirect.new_url, server.url("/b"));
    assert!(events.recv_timeout(QUIET).is_err(), "it went on by itself");
    handle.follow_redirect();
    let (result, _) = whole(&events);
    let response = result.unwrap();
    assert_eq!(response.head.url, server.url("/b"));
    assert!(response.head.redirected);
    assert_eq!(response.body.as_ref(), b"here");
    told_nothing_more(&events);
}

#[test]
fn a_cancelled_load_tells_nothing_more() {
    let body = varied(3 * BODY_PIPE_CAPACITY);
    let server = server(&[("/script", Route::ok("text/javascript", body))]);
    let network = network();
    let (handle, events) = start(
        &network,
        &server.url("/script"),
        None,
        AtRedirects::Follow,
        false,
    );
    let (_head, _first, _rest, _) = response(&events);
    handle.cancel();
    told_nothing_more(&events);
}
