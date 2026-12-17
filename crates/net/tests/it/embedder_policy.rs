//! A client's `Cross-Origin-Embedder-Policy` on its `no-cors` loads (as
//! the browser gives it in the trusted params): `require-corp` blocks a
//! response of another origin without a `Cross-Origin-Resource-Policy`
//! that allows it; `credentialless` sends and keeps no cookies for a
//! request to another origin (or after a redirect through one), and then
//! needs no such header. `a.localhost` and `sub.a.localhost` are two
//! origins of one site, whose `SameSite` cookies go between them;
//! `b.localhost` is another site.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Route, TestServer};
use net::{HostMappingRules, NetworkContext, NetworkContextParams};
use protocol::network::{
    BlockedByResponseReason, CrossOriginEmbedderPolicy, NetErrorCode, RequestDestination,
    RequestMode, ResourceRequest, TrustedParams,
};

fn network() -> NetworkContext {
    NetworkContext::start(NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse("MAP *.localhost 127.0.0.1").unwrap(),
        ..Default::default()
    })
    .unwrap()
}

fn routes(extra: Vec<(&str, Route)>) -> HashMap<String, Route> {
    [
        (
            "/set",
            Route::ok("text/plain", "set")
                .with_header("Set-Cookie", "lax=1; SameSite=Lax")
                .with_header("Set-Cookie", "none=1; SameSite=None; Secure"),
        ),
        ("/echo", Route::ok("text/plain", "echo")),
        (
            "/sets-more",
            Route::ok("text/plain", "more").with_header("Set-Cookie", "more=1; SameSite=Lax"),
        ),
        (
            "/cross-origin",
            Route::ok("text/plain", "for anyone")
                .with_header("Cross-Origin-Resource-Policy", "cross-origin"),
        ),
    ]
    .into_iter()
    .chain(extra)
    .map(|(path, route)| (path.to_owned(), route))
    .collect()
}

/// The trusted params of a subresource request of a document of `origin`
/// (of the site `site`) with the embedder policy `embedder`.
fn document(origin: &str, site: &str, embedder: CrossOriginEmbedderPolicy) -> TrustedParams {
    TrustedParams {
        site_for_cookies: Some(site.to_owned()),
        top_frame_site: Some(site.to_owned()),
        frame_site: Some(site.to_owned()),
        initiator: Some(origin.to_owned()),
        is_main_frame_navigation: false,
        has_user_activation: false,
        has_storage_access: false,
        embedder_policy: embedder,
        referrer: None,
        referrer_policy: Default::default(),
    }
}

/// A `no-cors` request of `url` by the document `trusted` is of.
fn no_cors(url: String, trusted: TrustedParams) -> ResourceRequest {
    let mut request = ResourceRequest::try_new(url, RequestDestination::Image).unwrap();
    request.mode = RequestMode::NoCors;
    request.initiator = trusted.initiator.clone();
    request.trusted = Some(trusted);
    request
}

/// Loads `request`: why it was blocked, if it was; it loads otherwise.
fn load(network: &NetworkContext, request: ResourceRequest) -> Option<BlockedByResponseReason> {
    let (done, answered) = unbounded();
    crate::whole::fetch(network, request, move |result| {
        let _ = done.send(result.map(|_| ()));
    });
    match answered
        .recv_timeout(Duration::from_secs(30))
        .expect("the network service answers")
    {
        Ok(()) => None,
        Err(error) => {
            assert_eq!(error.code, NetErrorCode::BlockedByResponse, "{error:?}");
            Some(error.blocked_by_response.expect("a reason"))
        }
    }
}

/// The names of the cookies the last request `server` had for `target`
/// sent, sorted ("" for none).
fn sent(server: &TestServer, target: &str) -> String {
    let cookie = server
        .requests()
        .into_iter()
        .rfind(|request| request.target == target)
        .expect("requested")
        .header("cookie")
        .map(str::to_owned)
        .unwrap_or_default();
    let mut names: Vec<&str> = cookie
        .split("; ")
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split('=').next().unwrap_or_default())
        .collect();
    names.sort_unstable();
    names.join(" ")
}

/// A `credentialless` document's `no-cors` request to another origin of
/// its site sends none of the cookies it would otherwise, and keeps none
/// its response sets; to its own origin, it sends them. `unsafe-none`'s
/// and `require-corp`'s send them.
#[test]
fn credentialless_leaves_cookies_off_to_another_origin() {
    let network = network();
    let server = TestServer::start(routes(Vec::new())).unwrap();
    let a = |path: &str| server.url_for_host("a.localhost", path);
    let origin_a = a("/").trim_end_matches('/').to_owned();
    let origin_sub = server
        .url_for_host("sub.a.localhost", "/")
        .trim_end_matches('/')
        .to_owned();
    let site = "http://a.localhost";
    let set = no_cors(
        a("/set"),
        document(&origin_a, site, CrossOriginEmbedderPolicy::UnsafeNone),
    );
    assert_eq!(load(&network, set), None);

    for (embedder, expected) in [
        (CrossOriginEmbedderPolicy::UnsafeNone, "lax none"),
        (CrossOriginEmbedderPolicy::RequireCorp, "lax none"),
        (CrossOriginEmbedderPolicy::Credentialless, ""),
    ] {
        // `/echo` has no CORP: `require-corp` blocks it, after it is sent.
        let _ = load(
            &network,
            no_cors(a("/echo"), document(&origin_sub, site, embedder)),
        );
        assert_eq!(sent(&server, "/echo"), expected, "{embedder:?}");
    }
    let own = no_cors(
        a("/echo"),
        document(&origin_a, site, CrossOriginEmbedderPolicy::Credentialless),
    );
    assert_eq!(load(&network, own), None);
    assert_eq!(sent(&server, "/echo"), "lax none", "its own origin's");

    // What the response sets isn't kept either.
    let more = no_cors(
        a("/sets-more"),
        document(&origin_sub, site, CrossOriginEmbedderPolicy::Credentialless),
    );
    assert_eq!(load(&network, more), None);
    let check = no_cors(
        a("/echo"),
        document(&origin_a, site, CrossOriginEmbedderPolicy::UnsafeNone),
    );
    assert_eq!(load(&network, check), None);
    assert_eq!(sent(&server, "/echo"), "lax none", "no `more`");
}

/// The origin of a document whose CORS requests `/cors-echo` allows with
/// credentials: not one the server serves (its port is no one's), just
/// the requests' origin.
const CORS_ORIGIN: &str = "http://sub.a.localhost:1";

/// Only `no-cors` requests go without credentials: a `credentialless`
/// document's CORS request with credentials sends its cookies, as any
/// other's (CORS has the other origin's say already).
#[test]
fn credentialless_leaves_cors_requests_be() {
    let network = network();
    let server = TestServer::start(routes(vec![(
        "/cors-echo",
        Route::ok("text/plain", "cors")
            .with_header("Access-Control-Allow-Origin", CORS_ORIGIN)
            .with_header("Access-Control-Allow-Credentials", "true"),
    )]))
    .unwrap();
    let a = |path: &str| server.url_for_host("a.localhost", path);
    let origin_a = a("/").trim_end_matches('/').to_owned();
    let site = "http://a.localhost";
    let set = no_cors(
        a("/set"),
        document(&origin_a, site, CrossOriginEmbedderPolicy::UnsafeNone),
    );
    assert_eq!(load(&network, set), None);
    let mut cors = no_cors(
        a("/cors-echo"),
        document(CORS_ORIGIN, site, CrossOriginEmbedderPolicy::Credentialless),
    );
    cors.mode = RequestMode::Cors;
    cors.credentials = protocol::network::CredentialsMode::Include;
    assert_eq!(load(&network, cors), None);
    assert_eq!(sent(&server, "/cors-echo"), "lax none");
}

/// A redirect from another origin back to the document's leaves the
/// cookies off at that last hop too (Fetch's "redirect-tainted origin").
#[test]
fn credentialless_leaves_cookies_off_after_another_origin() {
    let network = network();
    let home = TestServer::start(routes(Vec::new())).unwrap();
    let back = home.url_for_host("a.localhost", "/echo");
    let away = TestServer::start(routes(vec![("/bounce", Route::redirect(302, &back))])).unwrap();
    let origin_a = home
        .url_for_host("a.localhost", "/")
        .trim_end_matches('/')
        .to_owned();
    let site = "http://a.localhost";
    let set = no_cors(
        home.url_for_host("a.localhost", "/set"),
        document(&origin_a, site, CrossOriginEmbedderPolicy::UnsafeNone),
    );
    assert_eq!(load(&network, set), None);

    let bounce = |embedder| {
        no_cors(
            away.url_for_host("sub.a.localhost", "/bounce"),
            document(&origin_a, site, embedder),
        )
    };
    assert_eq!(
        load(&network, bounce(CrossOriginEmbedderPolicy::UnsafeNone)),
        None
    );
    assert_eq!(sent(&home, "/echo"), "lax none");
    assert_eq!(
        load(&network, bounce(CrossOriginEmbedderPolicy::Credentialless)),
        None
    );
    assert_eq!(sent(&home, "/echo"), "", "tainted by the hop through `sub`");
}

/// `require-corp` blocks a response of another origin with no
/// `Cross-Origin-Resource-Policy` (its own reason), not one that says
/// `cross-origin`, nor one of its own origin; `credentialless` blocks none
/// of them (its request had no credentials); `unsafe-none` none either.
#[test]
fn require_corp_blocks_another_origins_response_without_the_header() {
    let network = network();
    let server = TestServer::start(routes(Vec::new())).unwrap();
    let origin_a = server
        .url_for_host("a.localhost", "/")
        .trim_end_matches('/')
        .to_owned();
    let site = "http://a.localhost";
    let from_a =
        |url: String, embedder| load(&network, no_cors(url, document(&origin_a, site, embedder)));
    let b = |path: &str| server.url_for_host("b.localhost", path);
    assert_eq!(
        from_a(b("/echo"), CrossOriginEmbedderPolicy::RequireCorp),
        Some(BlockedByResponseReason::CorpNotSameOriginAfterDefaultedToSameOriginByCoep)
    );
    assert_eq!(
        from_a(b("/cross-origin"), CrossOriginEmbedderPolicy::RequireCorp),
        None
    );
    assert_eq!(
        from_a(
            server.url_for_host("a.localhost", "/echo"),
            CrossOriginEmbedderPolicy::RequireCorp
        ),
        None
    );
    assert_eq!(
        from_a(b("/echo"), CrossOriginEmbedderPolicy::Credentialless),
        None
    );
    assert_eq!(
        from_a(b("/echo"), CrossOriginEmbedderPolicy::UnsafeNone),
        None
    );
}

/// A response a request with credentials stored in the HTTP cache isn't
/// what a `credentialless` document's request without them gets (the
/// cache split by whether a request sends credentials, as Chromium's
/// `SplitCacheByIncludeCredentials`): it goes to the server, and what it
/// stores is what the next one without them gets.
#[test]
fn credentialless_gets_nothing_a_credentialed_request_cached() {
    let network = network();
    let server = TestServer::start(routes(vec![(
        "/cacheable",
        Route::ok("text/plain", "for whom it may concern")
            .with_header("Cache-Control", "max-age=3600")
            .with_header("Cross-Origin-Resource-Policy", "cross-origin"),
    )]))
    .unwrap();
    let a = |path: &str| server.url_for_host("a.localhost", path);
    let origin_a = a("/").trim_end_matches('/').to_owned();
    let origin_sub = server
        .url_for_host("sub.a.localhost", "/")
        .trim_end_matches('/')
        .to_owned();
    let site = "http://a.localhost";
    let set = no_cors(
        a("/set"),
        document(&origin_a, site, CrossOriginEmbedderPolicy::UnsafeNone),
    );
    assert_eq!(load(&network, set), None);
    let asked = || {
        server
            .requests()
            .iter()
            .filter(|request| request.target == "/cacheable")
            .count()
    };
    for (embedder, expected, sent_cookies) in [
        (CrossOriginEmbedderPolicy::UnsafeNone, 1, "lax none"),
        (CrossOriginEmbedderPolicy::UnsafeNone, 1, "lax none"),
        (CrossOriginEmbedderPolicy::Credentialless, 2, ""),
        (CrossOriginEmbedderPolicy::Credentialless, 2, ""),
    ] {
        let request = no_cors(a("/cacheable"), document(&origin_sub, site, embedder));
        assert_eq!(load(&network, request), None);
        assert_eq!(asked(), expected, "{embedder:?}");
        assert_eq!(sent(&server, "/cacheable"), sent_cookies, "{embedder:?}");
    }
}
