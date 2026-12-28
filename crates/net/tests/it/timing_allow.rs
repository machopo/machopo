//! Whether a load's initiator may know what it took (Fetch's "TAO check",
//! `ResponseHead::timing_allow_passed`), by its responses' origins and their
//! `Timing-Allow-Origin`.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Route, TestServer};
use net::{HostMappingRules, NetworkContext, NetworkContextParams};
use protocol::network::{
    CredentialsMode, RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};

const TAO: &str = "Timing-Allow-Origin";

struct Servers {
    network: NetworkContext,
    server: TestServer,
}

impl Servers {
    /// One server for every host of `.test`, its `/plain` saying nothing.
    fn new(routes: impl IntoIterator<Item = (&'static str, Route)>) -> Self {
        let network = NetworkContext::start(NetworkContextParams {
            host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
            ..NetworkContextParams::default()
        })
        .unwrap();
        let server = TestServer::start(HashMap::new()).unwrap();
        for (path, route) in routes {
            server.serve(path, route);
        }
        server.serve("/plain", Route::ok("text/plain", "x"));
        Self { network, server }
    }

    fn origin(&self, host: &str) -> String {
        self.server.url_for_host(host, "")
    }

    /// Whether `a.test` may know of its load of `url` in `mode`.
    fn passes(&self, url: &str, mode: RequestMode) -> bool {
        let page = self.origin("a.test");
        let mut request = ResourceRequest::try_new(url, RequestDestination::Image).unwrap();
        request.mode = mode;
        // `*` allows no request with credentials.
        request.credentials = CredentialsMode::Omit;
        request.initiator = Some(page.clone());
        request.trusted = Some(TrustedParams {
            top_frame_site: Some(page.clone()),
            frame_site: Some(page.clone()),
            initiator: Some(page),
            ..TrustedParams::default()
        });
        self.load(request)
    }

    fn load(&self, request: ResourceRequest) -> bool {
        let (tx, rx) = unbounded();
        let url = request.url.clone();
        crate::whole::fetch(&self.network, request, move |result| {
            let _ = tx.send(result);
        });
        rx.recv_timeout(Duration::from_secs(30))
            .expect("the network service answers")
            .unwrap_or_else(|error| panic!("{url}: {error:?}"))
            .head
            .timing_allow_passed
    }
}

#[test]
fn a_response_of_another_origin_has_to_allow_it() {
    let servers = Servers::new([("/all", Route::ok("text/plain", "x").with_header(TAO, "*"))]);
    let named = |value: &str| Route::ok("text/plain", "x").with_header(TAO, value);
    servers
        .server
        .serve("/me", named(&servers.origin("a.test")));
    servers
        .server
        .serve("/not-me", named(&servers.origin("b.test")));
    let passes = |host: &str, path: &str| {
        servers.passes(
            &servers.server.url_for_host(host, path),
            RequestMode::NoCors,
        )
    };
    assert!(passes("a.test", "/plain"));
    assert!(passes("a.test", "/not-me"), "its own needs to say nothing");
    assert!(!passes("b.test", "/plain"));
    assert!(!passes("b.test", "/not-me"));
    assert!(passes("b.test", "/me"));
    assert!(passes("b.test", "/all"));
}

/// CORS lets the page read the response, but not know what it took.
#[test]
fn cors_doesnt_allow_it() {
    let cors = |route: Route| route.with_header("Access-Control-Allow-Origin", "*");
    let servers = Servers::new([
        ("/cors", cors(Route::ok("text/plain", "x"))),
        (
            "/both",
            cors(Route::ok("text/plain", "x").with_header(TAO, "*")),
        ),
    ]);
    let passes = |path: &str| {
        servers.passes(
            &servers.server.url_for_host("b.test", path),
            RequestMode::Cors,
        )
    };
    assert!(!passes("/cors"));
    assert!(passes("/both"));
}

#[test]
fn every_redirect_has_to_allow_it() {
    let servers = Servers::new([("/all", Route::ok("text/plain", "x").with_header(TAO, "*"))]);
    let url = |host: &str, path: &str| servers.server.url_for_host(host, path);
    let set = |path: &str, to: &str, tao: Option<&str>| {
        let mut route = Route::redirect(302, to);
        if let Some(tao) = tao {
            route = route.with_header(TAO, tao);
        }
        servers.server.serve(path, route);
    };
    let passes = |url: &str| servers.passes(url, RequestMode::NoCors);

    set("/own", &url("a.test", "/plain"), None);
    assert!(passes(&url("a.test", "/own")), "all of them the page's own");
    set("/own-to-b", &url("b.test", "/plain"), None);
    assert!(!passes(&url("a.test", "/own-to-b")));
    set("/own-to-all", &url("b.test", "/all"), None);
    assert!(passes(&url("a.test", "/own-to-all")));
    // The redirect says nothing, so what comes after it doesn't help.
    set("/silent", &url("b.test", "/all"), None);
    assert!(!passes(&url("b.test", "/silent")));
    set("/loud", &url("b.test", "/all"), Some("*"));
    assert!(passes(&url("b.test", "/loud")));
    // Back at the page's origin, but by way of another's: no longer its own
    // alone.
    set("/back", &url("a.test", "/plain"), Some("*"));
    assert!(!passes(&url("b.test", "/back")));
    set("/back-to-all", &url("a.test", "/all"), Some("*"));
    assert!(passes(&url("b.test", "/back-to-all")));
}

/// From another origin to a third, the request's origin is `null`: only that,
/// or `*`, names it.
#[test]
fn a_tainted_origin_is_null() {
    let servers = Servers::new([
        ("/all", Route::ok("text/plain", "x").with_header(TAO, "*")),
        (
            "/null",
            Route::ok("text/plain", "x").with_header(TAO, "null"),
        ),
    ]);
    let me = servers.origin("a.test");
    servers
        .server
        .serve("/me", Route::ok("text/plain", "x").with_header(TAO, &me));
    for (path, tainted, untainted) in [
        ("/all", true, true),
        ("/me", false, true),
        ("/null", true, false),
    ] {
        let to = servers.server.url_for_host("c.test", path);
        servers
            .server
            .serve("/on", Route::redirect(302, &to).with_header(TAO, "*"));
        let by_way_of_b = servers.server.url_for_host("b.test", "/on");
        assert_eq!(
            servers.passes(&by_way_of_b, RequestMode::NoCors),
            tainted,
            "{path}"
        );
        assert_eq!(
            servers.passes(&to, RequestMode::NoCors),
            untainted,
            "{path}"
        );
    }
}

/// The browser's own requests have no initiator to tell.
#[test]
fn a_request_with_no_initiator_tells_nobody() {
    let servers = Servers::new([("/all", Route::ok("text/plain", "x").with_header(TAO, "*"))]);
    let url = servers.server.url_for_host("a.test", "/all");
    let request = ResourceRequest::try_new(&url, RequestDestination::Document).unwrap();
    assert!(!servers.load(request));
}
