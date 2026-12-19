//! Keepalive requests: how many go at once, in all and under a top-level
//! document (Chromium's `URLLoaderFactory` limits), and how long one goes
//! on once its client has gone (its `KeepAliveURLLoader`'s timer). The
//! limit in all is the unit tests' (`keepalive.rs`): it takes 2,048 loads.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, unbounded};
use net::test_server::{Gate, Route, TestServer};
use net::{
    LoadHandle, LoadOptions, MAX_KEEPALIVE_LOADS_PER_TOP_FRAME, NetworkContext,
    NetworkContextParams, TopFrameId,
};
use protocol::network::{LoadResult, NetErrorCode, RequestDestination, ResourceRequest};

/// Waits for `done`, which something else makes so, for long enough for
/// a busy machine.
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn held_server(gate: &Gate) -> TestServer {
    let routes = ["/held", "/detached"]
        .map(|path| (path.to_owned(), Route::ok("text/plain", "late").held(gate)));
    TestServer::start(HashMap::from(routes)).expect("test server starts")
}

/// Starts a load of `url`, a keepalive one or not, counted under `top`; its
/// result comes on the receiver.
fn start(
    network: &NetworkContext,
    url: &str,
    keepalive: bool,
    top: Option<TopFrameId>,
) -> (LoadHandle, Receiver<LoadResult>) {
    let (tx, rx) = unbounded();
    let mut request = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
    request.keepalive = keepalive;
    let options = LoadOptions {
        top_frame: top,
        ..LoadOptions::default()
    };
    let handle = crate::whole::fetch_with_options(network, request, options, move |result| {
        let _ = tx.send(result);
    });
    (handle, rx)
}

fn result(rx: &Receiver<LoadResult>) -> LoadResult {
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the load ends")
}

fn is_insufficient_resources(result: &LoadResult) -> bool {
    matches!(result, Err(err) if err.code == NetErrorCode::InsufficientResources)
}

/// 256 keepalive requests under a top-level document are as many as there
/// may be: the next under it fails at once, while one that isn't keepalive
/// and another document's go on. Each is let go of as it ends.
#[test]
fn a_keepalive_request_past_256_under_a_top_level_document_fails_at_once() {
    let gate = Gate::new();
    let server = held_server(&gate);
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = server.url("/held");
    let top = TopFrameId::unique();
    let held: Vec<_> = (0..MAX_KEEPALIVE_LOADS_PER_TOP_FRAME)
        .map(|_| start(&network, &url, true, Some(top)))
        .collect();

    let (_past, past) = start(&network, &url, true, Some(top));
    assert!(
        is_insufficient_resources(&result(&past)),
        "the 257th under one"
    );
    assert_eq!(
        network.keepalive_loads_for_test(),
        MAX_KEEPALIVE_LOADS_PER_TOP_FRAME
    );
    let (_plain, plain) = start(&network, &url, false, Some(top));
    let (_other, other) = start(&network, &url, true, Some(TopFrameId::unique()));
    // The service takes its loads in order: past this one, both are in.
    let (_probe, probe) = start(&network, &url, true, Some(top));
    assert!(is_insufficient_resources(&result(&probe)));
    assert_eq!(
        network.keepalive_loads_for_test(),
        MAX_KEEPALIVE_LOADS_PER_TOP_FRAME + 1,
        "another document's is counted, one not keepalive isn't"
    );

    gate.open();
    for (_, rx) in &held {
        assert!(result(rx).is_ok());
    }
    assert!(result(&plain).is_ok());
    assert!(result(&other).is_ok());
    wait_until("each let go of as it ends", || {
        network.keepalive_loads_for_test() == 0
    });
    let (_again, again) = start(&network, &url, true, Some(top));
    assert!(result(&again).is_ok(), "room under it again");
}

/// A keepalive load whose handle is detached (its client gone) goes on
/// for as long as it may, then stops: the server sees it given up, the
/// client hears nothing, and it is no longer counted; one cancelled is let
/// go of at once.
#[test]
fn a_detached_keepalive_load_stops_once_its_time_is_up() {
    let gate = Gate::new();
    let server = held_server(&gate);
    let network = NetworkContext::start(NetworkContextParams {
        detached_load_timeout: Duration::from_millis(200),
        ..NetworkContextParams::default()
    })
    .unwrap();
    let top = Some(TopFrameId::unique());

    let (cancelled, _) = start(&network, &server.url("/held"), true, top);
    wait_until("it is counted", || network.keepalive_loads_for_test() == 1);
    cancelled.cancel();
    wait_until("one cancelled is let go of", || {
        network.keepalive_loads_for_test() == 0
    });

    let (detached, told) = start(&network, &server.url("/detached"), true, top);
    wait_until("the server has it", || {
        server.requests().iter().any(|r| r.target == "/detached")
    });
    detached.detach(None);
    assert!(
        server.wait_for_abandoned("/detached", Duration::from_secs(30)),
        "the server sees it given up"
    );
    wait_until("it is let go of", || {
        network.keepalive_loads_for_test() == 0
    });
    assert!(told.try_recv().is_err(), "its client hears nothing");
    drop(gate);
}
