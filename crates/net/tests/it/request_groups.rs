//! At most six HTTP/1 requests at a time to a scheme, host and port, each
//! holding its turn till its response's body is over (Chromium's
//! `ClientSocketPool` groups, six sockets each); a server speaking HTTP/2
//! takes them all at once, on one connection.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, Sender, unbounded};
use ipc::data_pipe::Consumer;
use net::test_server::{Gate, Route, TestServer, Unanswered};
use net::{
    AtRedirects, GroupState, HostMappingRules, LoadHandle, NetworkContext, NetworkContextParams,
    UrlLoaderClient,
};
use protocol::network::{
    CompletionStatus, LoadResult, NetError, RedirectInfo, RequestDestination, ResourceRequest,
    ResponseHead,
};
use url::Url;

/// Waits for `done`, which something else makes so, for long enough for
/// a busy machine.
fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn server(routes: &[(&str, Route)], keep_alive: bool) -> TestServer {
    let routes = routes
        .iter()
        .map(|(path, route)| (path.to_string(), route.clone()))
        .collect::<HashMap<_, _>>();
    if keep_alive {
        TestServer::start_keep_alive(routes)
    } else {
        TestServer::start(routes)
    }
    .expect("test server starts")
}

/// `*.test` here, as WPT's are.
fn test_hosts() -> NetworkContextParams {
    NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
        ..Default::default()
    }
}

/// Starts loading `url`; its result comes on the receiver.
fn start(network: &NetworkContext, url: &str) -> (LoadHandle, Receiver<LoadResult>) {
    let (tx, rx) = unbounded();
    let request = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
    let handle = crate::whole::fetch(network, request, move |result| {
        let _ = tx.send(result);
    });
    (handle, rx)
}

fn result(rx: &Receiver<LoadResult>) -> LoadResult {
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the load ends")
}

fn group(network: &NetworkContext, url: &str) -> GroupState {
    network.http_group_for_test(&Url::parse(url).unwrap())
}

fn connections(server: &TestServer) -> HashSet<u64> {
    server.requests().iter().map(|r| r.connection).collect()
}

#[test]
fn six_requests_at_a_time_go_to_an_http1_server() {
    let gate = Gate::new();
    let server = server(
        &[("/held", Route::ok("text/plain", "late").held(&gate))],
        true,
    );
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = server.url("/held");
    let loads: Vec<_> = (0..10).map(|_| start(&network, &url)).collect();

    wait_until("ten requests, six holding a turn", || {
        group(&network, &url)
            == GroupState {
                requests: 10,
                holding: 6,
                http2: false,
            }
    });
    wait_until("the six reach the server", || server.requests().len() == 6);
    // The other four haven't a turn, so they haven't gone out.
    assert_eq!(server.requests().len(), 6);
    assert_eq!(connections(&server).len(), 6, "one connection each");

    gate.open();
    for (_, rx) in &loads {
        let response = result(rx).expect("each is answered");
        assert_eq!(response.body, "late");
    }
    wait_until("each gave its turn back", || {
        group(&network, &url) == GroupState::default()
    });
    assert_eq!(server.requests().len(), 10);
}

#[test]
fn another_server_has_turns_of_its_own() {
    let gate = Gate::new();
    let server = server(
        &[
            ("/held", Route::ok("text/plain", "late").held(&gate)),
            ("/free", Route::ok("text/plain", "free")),
        ],
        true,
    );
    let network = NetworkContext::start(test_hosts()).unwrap();
    let held = server.url_for_host("a.test", "/held");
    let held_loads: Vec<_> = (0..6).map(|_| start(&network, &held)).collect();
    wait_until("the six hold their turns", || {
        group(&network, &held).holding == 6
    });

    let (_other, rx) = start(&network, &server.url_for_host("b.test", "/free"));
    assert_eq!(result(&rx).expect("another host's").body, "free");

    let (_seventh, seventh) = start(&network, &server.url_for_host("a.test", "/free"));
    wait_until("the seventh of a.test waits", || {
        group(&network, &held).requests == 7
    });
    assert_eq!(group(&network, &held).holding, 6);
    gate.open();
    assert_eq!(result(&seventh).expect("its turn comes").body, "free");
    for (_, rx) in &held_loads {
        result(rx).expect("each is answered");
    }
}

/// The group's requests, once `load` ends: none.
fn gives_its_turn_back(network: &NetworkContext, url: &str, load: impl FnOnce()) {
    load();
    wait_until("its turn is given back", || {
        group(network, url) == GroupState::default()
    });
}

#[test]
fn a_turn_is_given_back_as_the_body_ends() {
    let server = server(&[("/page", Route::ok("text/plain", "page"))], true);
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = server.url("/page");
    gives_its_turn_back(&network, &url, || {
        let (_load, rx) = start(&network, &url);
        assert_eq!(result(&rx).unwrap().body, "page");
    });
}

#[test]
fn a_turn_is_given_back_as_the_server_ends_the_body_early() {
    let server = server(
        &[(
            "/cut-short",
            Route::ok("text/plain", "cut")
                .with_header("Content-Length", "100")
                .close_delimited(),
        )],
        false,
    );
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = server.url("/cut-short");
    gives_its_turn_back(&network, &url, || {
        let (_load, rx) = start(&network, &url);
        let _: NetError = result(&rx).expect_err("the body isn't all there");
    });
}

/// Hands the body's pipe over as the head comes, unread.
struct Head(Sender<Consumer>);

impl UrlLoaderClient for Head {
    fn on_receive_redirect(&mut self, _: RedirectInfo) {}
    fn on_receive_response(&mut self, _: ResponseHead, body: Consumer) {
        let _ = self.0.send(body);
    }
    fn on_complete(&mut self, _: CompletionStatus) {}
}

#[test]
fn a_turn_is_given_back_as_the_load_is_cancelled_in_its_body() {
    let server = server(
        &[(
            "/slow",
            Route::ok("text/plain", "a slow body").with_pause_in_body(2, Duration::from_secs(10)),
        )],
        false,
    );
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = server.url("/slow");
    gives_its_turn_back(&network, &url, || {
        let (tx, head) = unbounded();
        let request = ResourceRequest::try_new(&url, RequestDestination::Empty).unwrap();
        let load = network.load(request, AtRedirects::Follow, Head(tx));
        let _body = head
            .recv_timeout(Duration::from_secs(30))
            .expect("the head comes");
        assert_eq!(group(&network, &url).holding, 1, "the body holds it");
        load.cancel();
    });
}

#[test]
fn a_turn_is_given_back_as_the_load_is_cancelled_before_its_head() {
    let gate = Gate::new();
    let server = server(
        &[("/held", Route::ok("text/plain", "late").held(&gate))],
        false,
    );
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = server.url("/held");
    gives_its_turn_back(&network, &url, || {
        let (load, _rx) = start(&network, &url);
        wait_until("it reached the server", || server.requests().len() == 1);
        load.cancel();
    });
    gate.open();
}

#[test]
fn a_turn_is_given_back_as_the_connection_fails() {
    let refused = net::test_server::refused_port();
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = format!("http://127.0.0.1:{}/page", refused.port());
    gives_its_turn_back(&network, &url, || {
        let (_load, rx) = start(&network, &url);
        let _: NetError = result(&rx).expect_err("refused");
    });
}

#[test]
fn a_redirect_waited_at_holds_no_turn() {
    let server = server(
        &[
            ("/moved", Route::redirect(302, "/page")),
            ("/page", Route::ok("text/plain", "page")),
        ],
        true,
    );
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let url = server.url("/moved");
    let (redirected_tx, redirected) = unbounded();
    let (done_tx, done) = unbounded();
    let request = ResourceRequest::try_new(&url, RequestDestination::Empty).unwrap();
    let load = crate::whole::fetch_with_redirects(
        &network,
        request,
        move |_| {
            let _ = redirected_tx.send(());
        },
        move |result| {
            let _ = done_tx.send(result);
        },
    );
    redirected
        .recv_timeout(Duration::from_secs(30))
        .expect("it waits at the redirect");
    // The redirect's body was dropped before the load stopped to wait.
    assert_eq!(group(&network, &url), GroupState::default());
    load.follow_redirect();
    assert_eq!(result(&done).unwrap().body, "page");
}

#[test]
fn a_request_sent_again_gives_its_one_turn_back() {
    let server = server(
        &[
            ("/a", Route::ok("text/plain", "a")),
            (
                "/b",
                Route::ok("text/plain", "b").unanswered(Unanswered::OnReusedConnection),
            ),
        ],
        true,
    );
    let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
    let (_a, rx) = start(&network, &server.url("/a"));
    result(&rx).unwrap();
    let url = server.url("/b");
    gives_its_turn_back(&network, &url, || {
        let (_b, rx) = start(&network, &url);
        assert_eq!(result(&rx).unwrap().body, "b");
    });
    assert_eq!(server.requests().len(), 3, "/b went out twice");
}

fn h2_server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start_h2(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect(),
        &crate::load::wpt_cert("web-platform.test.pem"),
        &crate::load::wpt_cert("web-platform.test.key"),
    )
    .expect("test server starts")
}

#[test]
fn requests_to_a_server_speaking_http2_go_out_at_once() {
    let gate = Gate::new();
    let server = h2_server(&[("/held", Route::ok("text/plain", "late").held(&gate))]);
    let network = NetworkContext::start(crate::load::web_test_params()).unwrap();
    let url = server.url_for_host("web-platform.test", "/held");
    let loads: Vec<_> = (0..20).map(|_| start(&network, &url)).collect();

    // Held till all have come: six at a time would never get there.
    wait_until("the twenty reach the server at once", || {
        server.requests().len() == 20
    });
    assert!(group(&network, &url).http2);
    assert!(
        connections(&server).len() <= 6,
        "no more connections than turns: {:?}",
        connections(&server)
    );
    gate.open();
    for (_, rx) in &loads {
        assert_eq!(result(rx).expect("each is answered").body, "late");
    }
}

#[test]
fn a_response_says_its_server_speaks_http2_when_no_handshake_did() {
    let server = h2_server(&[("/page", Route::ok("text/plain", "page"))]);
    let network = NetworkContext::start(crate::load::web_test_params()).unwrap();
    let url = server.url_for_host("web-platform.test", "/page");
    let (_first, rx) = start(&network, &url);
    result(&rx).unwrap();
    assert!(group(&network, &url).http2, "the handshake said");

    network.forget_http2_for_test();
    assert!(!group(&network, &url).http2);
    let (_second, rx) = start(&network, &url);
    result(&rx).unwrap();
    assert_eq!(
        connections(&server).len(),
        1,
        "the second went out on the first's connection, with no handshake"
    );
    assert!(group(&network, &url).http2, "its response said");
}

#[test]
fn a_server_no_longer_speaking_http2_is_limited_again() {
    let gate = Gate::new();
    let server = h2_server(&[
        ("/page", Route::ok("text/plain", "page")),
        ("/held", Route::ok("text/plain", "late").held(&gate)),
    ]);
    let network = NetworkContext::start(crate::load::web_test_params()).unwrap();
    let page = server.url_for_host("web-platform.test", "/page");
    let (_first, rx) = start(&network, &page);
    result(&rx).unwrap();
    assert!(group(&network, &page).http2);

    server.speak_http1();
    // Its connection over HTTP/2 closes as the client hears; till then a
    // request may still go out on it, or be refused.
    wait_until("a response comes over HTTP/1.1", || {
        let (_load, rx) = start(&network, &page);
        let _ = result(&rx);
        !group(&network, &page).http2
    });

    let held = server.url_for_host("web-platform.test", "/held");
    let reaching = || {
        server
            .requests()
            .iter()
            .filter(|request| request.target == "/held")
            .count()
    };
    let loads: Vec<_> = (0..10).map(|_| start(&network, &held)).collect();
    wait_until("ten requests, six holding a turn", || {
        group(&network, &held)
            == GroupState {
                requests: 10,
                holding: 6,
                http2: false,
            }
    });
    wait_until("the six reach the server", || reaching() == 6);
    assert_eq!(reaching(), 6);
    gate.open();
    for (_, rx) in &loads {
        assert_eq!(result(rx).expect("each is answered").body, "late");
    }
}
