//! End-to-end Storage Access Headers (`Sec-Fetch-Storage-Access`,
//! `Activate-Storage-Access: retry` / `load`), `SameSite=None` third-party
//! cookie unlocking, live grant revocation, HTTP cache `Vary`, cross-site
//! redirect downgrading, and WebSocket handshake headers through
//! `NetworkService`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Request, Route, TestServer};
use net::{
    HostMappingRules, NetworkContext, NetworkContextParams, StorageAccessPolicy,
    WebSocketOpenParams,
};
use protocol::network::{
    CredentialsMode, LoadResult, RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};
use protocol::websocket::WebSocketClientEvent;
use site::Site;
use url::Url;

#[derive(Default)]
struct MemoryPolicy {
    grants: RwLock<HashSet<(String, String)>>,
}

impl MemoryPolicy {
    fn allow(&self, embedded: &str, top: &str) {
        let e = Site::of_url(&Url::parse(embedded).unwrap()).serialize();
        let t = Site::of_url(&Url::parse(top).unwrap()).serialize();
        self.grants.write().unwrap().insert((e, t));
    }

    fn revoke(&self, embedded: &str, top: &str) {
        let e = Site::of_url(&Url::parse(embedded).unwrap()).serialize();
        let t = Site::of_url(&Url::parse(top).unwrap()).serialize();
        self.grants.write().unwrap().remove(&(e, t));
    }
}

impl StorageAccessPolicy for MemoryPolicy {
    fn is_storage_access_allowed(&self, embedded_site: &Site, top_frame_site: &Site) -> bool {
        self.grants
            .read()
            .unwrap()
            .contains(&(embedded_site.serialize(), top_frame_site.serialize()))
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

fn network(policy: Arc<MemoryPolicy>) -> NetworkContext {
    let params = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse(
            "MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1",
        )
        .expect("valid host mapping rules"),
        storage_access_policy: Some(policy),
        ..NetworkContextParams::default()
    };
    NetworkContext::start(params).expect("network service starts")
}

fn load(network: &NetworkContext, request: ResourceRequest) -> LoadResult {
    let (tx, rx) = unbounded();
    crate::whole::fetch(network, request, move |result| {
        let _ = tx.send(result);
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("network service answers")
}

fn requests_for(server: &TestServer, target: &str) -> Vec<Request> {
    server
        .requests()
        .into_iter()
        .filter(|r| r.target == target)
        .collect()
}

fn last_request(server: &TestServer, target: &str) -> Request {
    requests_for(server, target)
        .pop()
        .unwrap_or_else(|| panic!("no request recorded for {target}"))
}

fn first_party_params(origin: &str) -> TrustedParams {
    TrustedParams {
        site_for_cookies: Some(origin.to_owned()),
        top_frame_site: Some(origin.to_owned()),
        frame_site: Some(origin.to_owned()),
        initiator: Some(origin.to_owned()),
        ..TrustedParams::default()
    }
}

fn third_party_params(
    top: &str,
    frame: &str,
    initiator: &str,
    has_storage_access: bool,
) -> TrustedParams {
    TrustedParams {
        site_for_cookies: None,
        top_frame_site: Some(top.to_owned()),
        frame_site: Some(frame.to_owned()),
        initiator: Some(initiator.to_owned()),
        has_storage_access,
        ..TrustedParams::default()
    }
}

fn req(
    url: String,
    dest: RequestDestination,
    trusted: TrustedParams,
    credentials: CredentialsMode,
) -> ResourceRequest {
    let mut r = ResourceRequest::try_new(url, dest).unwrap();
    r.credentials = credentials;
    if matches!(
        dest,
        RequestDestination::Document | RequestDestination::Iframe
    ) {
        r.mode = RequestMode::Navigate;
    } else {
        r.mode = RequestMode::NoCors;
        r.initiator = trusted.initiator.clone();
    }
    r.trusted = Some(trusted);
    r
}

#[test]
fn sec_fetch_storage_access_values_samesite_none_cookies_and_live_revocation() {
    let server = server(&[
        (
            "/seed",
            Route::ok("text/plain", "seeded")
                .with_header("Set-Cookie", "none_c=1; Path=/; Secure; SameSite=None")
                .with_header("Set-Cookie", "lax_c=2; Path=/; Secure; SameSite=Lax")
                .with_header("Set-Cookie", "strict_c=3; Path=/; Secure; SameSite=Strict"),
        ),
        (
            "/echo",
            Route::ok("text/plain", "ok")
                .with_header("Set-Cookie", "resp_none=5; Path=/; Secure; SameSite=None")
                .with_header("Set-Cookie", "resp_lax=6; Path=/; Secure; SameSite=Lax"),
        ),
    ]);
    let policy = Arc::new(MemoryPolicy::default());
    let network = network(Arc::clone(&policy));

    let a_origin = server.url_for_host("a.localhost", "");
    let a_origin = a_origin.trim_end_matches('/');
    let b_origin = server.url_for_host("b.localhost", "");
    let b_origin = b_origin.trim_end_matches('/');

    // Seed cookies on a.localhost as first-party.
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/seed"),
                RequestDestination::Empty,
                first_party_params(a_origin),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let seed_req = last_request(&server, "/seed");
    assert_eq!(seed_req.header("sec-fetch-storage-access"), None);

    // Third-party without grant -> `none`, no cookies sent, unpartitioned Set-Cookie dropped.
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("none"));
    assert_eq!(r.header("cookie"), None);

    // Grant (a.localhost, b.localhost): inactive when has_storage_access == false.
    policy.allow(a_origin, b_origin);
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, false),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(r.header("cookie"), None);

    // Cross-site initiator stays `inactive` even if has_storage_access == true.
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, b_origin, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(r.header("cookie"), None);

    // Active with same-site initiator: sends `active` and ONLY SameSite=None cookie;
    // response's SameSite=None cookie is stored while SameSite=Lax is ignored.
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("active"));
    assert_eq!(r.header("cookie"), Some("none_c=1"));

    // Next active request sees both none_c=1 and resp_none=5 (never resp_lax=6).
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    let cookie = r.header("cookie").unwrap_or("");
    assert!(cookie.contains("none_c=1"), "{cookie}");
    assert!(cookie.contains("resp_none=5"), "{cookie}");
    assert!(!cookie.contains("lax_c"), "{cookie}");
    assert!(!cookie.contains("strict_c"), "{cookie}");
    assert!(!cookie.contains("resp_lax"), "{cookie}");

    // CredentialsMode::Omit sends no Sec-Fetch-Storage-Access header.
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, true),
                CredentialsMode::Omit,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    assert_eq!(r.header("sec-fetch-storage-access"), None);
    assert_eq!(r.header("cookie"), None);

    // Non-trustworthy target (`http://a.test`) never emits Sec-Fetch-Storage-Access.
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.test", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    assert_eq!(r.header("sec-fetch-storage-access"), None);

    // Revoking the grant takes effect immediately.
    policy.revoke(a_origin, b_origin);
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&server, "/echo");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("none"));
    assert_eq!(r.header("cookie"), None);
}

#[test]
fn activate_storage_access_retry_and_load_handshake() {
    let retry_loop = Route::ok("text/plain", "still-retrying")
        .with_header("Activate-Storage-Access", "retry; allowed-origin=*");
    let server = server(&[
        (
            "/seed",
            Route::ok("text/plain", "ok")
                .with_header("Set-Cookie", "sid=abc; Path=/; Secure; SameSite=None"),
        ),
        (
            "/iframe-retry-load",
            Route::ok("text/html", "first-inactive")
                .with_header("Cache-Control", "max-age=300")
                .with_header("Vary", "Sec-Fetch-Storage-Access")
                .with_header("Activate-Storage-Access", "retry; allowed-origin=*")
                .then(
                    Route::ok("text/html", "retried-active")
                        .with_header("Cache-Control", "max-age=300")
                        .with_header("Vary", "Sec-Fetch-Storage-Access")
                        .with_header("Activate-Storage-Access", "load")
                        .with_header("Set-Cookie", "from_retry=7; Path=/; Secure; SameSite=None"),
                ),
        ),
        ("/retry-loop", retry_loop),
        (
            "/retry-same-origin-cross",
            Route::ok("text/plain", "initial")
                .with_header("Activate-Storage-Access", "retry")
                .then(Route::ok("text/plain", "should-not-retry")),
        ),
        (
            "/retry-same-origin-match",
            Route::ok("text/plain", "initial")
                .with_header("Activate-Storage-Access", "retry")
                .then(Route::ok("text/plain", "retried")),
        ),
        (
            "/retry-exact-origin",
            Route::ok("text/plain", "initial-exact")
                .with_header(
                    "Activate-Storage-Access",
                    r#"retry; allowed-origin="https://exact-embedder.example""#,
                )
                .then(
                    Route::ok("text/plain", "retried-exact")
                        .with_header(
                            "Access-Control-Allow-Origin",
                            "https://exact-embedder.example",
                        )
                        .with_header("Access-Control-Allow-Credentials", "true"),
                ),
        ),
        (
            "/retry-wrong-origin",
            Route::ok("text/plain", "initial")
                .with_header(
                    "Activate-Storage-Access",
                    r#"retry; allowed-origin="https://someone-else.example""#,
                )
                .then(Route::ok("text/plain", "should-not-retry")),
        ),
        (
            "/load-only",
            Route::ok("text/html", "frame-body").with_header("Activate-Storage-Access", "load"),
        ),
        (
            "/load-204",
            Route::new(204, Vec::new()).with_header("Activate-Storage-Access", "load"),
        ),
        (
            "/cached-retry-no-vary",
            Route::ok("text/html", "stale-retry")
                .with_header("Cache-Control", "max-age=300")
                .with_header("Activate-Storage-Access", "retry; allowed-origin=*")
                .then(
                    Route::ok("text/html", "fresh-after-retry")
                        .with_header("Cache-Control", "max-age=300"),
                ),
        ),
    ]);
    let policy = Arc::new(MemoryPolicy::default());
    let network = network(Arc::clone(&policy));

    let a_origin = server.url_for_host("a.localhost", "");
    let a_origin = a_origin.trim_end_matches('/');
    let b_origin = server.url_for_host("b.localhost", "");
    let b_origin = b_origin.trim_end_matches('/');

    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/seed"),
                RequestDestination::Empty,
                first_party_params(a_origin),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );

    // Without grant: `load` and `retry` are ignored.
    let res = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/load-only"),
            RequestDestination::Iframe,
            third_party_params(b_origin, a_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert!(!res.head.activate_storage_access_load);

    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/retry-loop"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, b_origin, false),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    assert_eq!(requests_for(&server, "/retry-loop").len(), 1);

    // Enable grant.
    policy.allow(a_origin, b_origin);

    // Two-step iframe retry -> load handshake.
    let res = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/iframe-retry-load"),
            RequestDestination::Iframe,
            third_party_params(b_origin, a_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert_eq!(res.body.as_ref(), b"retried-active");
    assert!(res.head.activate_storage_access_load);
    let hits = requests_for(&server, "/iframe-retry-load");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(hits[0].header("cookie"), None);
    assert_eq!(hits[1].header("sec-fetch-storage-access"), Some("active"));
    assert_eq!(hits[1].header("cookie"), Some("sid=abc"));

    // Retry is capped at once per hop (never infinite loop).
    let before = requests_for(&server, "/retry-loop").len();
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/retry-loop"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, b_origin, false),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let hits = requests_for(&server, "/retry-loop");
    assert_eq!(hits.len() - before, 2);
    assert_eq!(
        hits[before].header("sec-fetch-storage-access"),
        Some("inactive")
    );
    assert_eq!(
        hits[before + 1].header("sec-fetch-storage-access"),
        Some("active")
    );

    // Omitted `allowed-origin`: rejected for cross-origin initiator (b.localhost),
    // accepted for same-origin initiator (a.localhost).
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/retry-same-origin-cross"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, b_origin, false),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    assert_eq!(requests_for(&server, "/retry-same-origin-cross").len(), 1);

    let res = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/retry-same-origin-match"),
            RequestDestination::Empty,
            third_party_params(b_origin, a_origin, a_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert_eq!(res.body.as_ref(), b"retried");
    let hits = requests_for(&server, "/retry-same-origin-match");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(hits[1].header("sec-fetch-storage-access"), Some("active"));

    // Exact `allowed-origin` matching a non-same-origin embedder retries once
    // (including CORS mode where the retried response carries ACAO/ACAC).
    policy.allow(a_origin, "https://exact-embedder.example");
    let mut exact_req = req(
        server.url_for_host("a.localhost", "/retry-exact-origin"),
        RequestDestination::Empty,
        third_party_params(
            "https://exact-embedder.example",
            a_origin,
            "https://exact-embedder.example",
            false,
        ),
        CredentialsMode::Include,
    );
    exact_req.mode = RequestMode::Cors;
    let res = load(&network, exact_req).unwrap();
    assert_eq!(res.body.as_ref(), b"retried-exact");
    let hits = requests_for(&server, "/retry-exact-origin");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(hits[1].header("sec-fetch-storage-access"), Some("active"));

    // Wrong `allowed-origin`: rejected (stays at 1 request).
    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/retry-wrong-origin"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, b_origin, false),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    assert_eq!(requests_for(&server, "/retry-wrong-origin").len(), 1);

    // `Activate-Storage-Access: load` on iframe with Inactive grant sets the flag;
    // on non-iframe subresource or 204 it does NOT.
    let res = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/load-only"),
            RequestDestination::Iframe,
            third_party_params(b_origin, a_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert!(res.head.activate_storage_access_load);

    let res = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/load-only"),
            RequestDestination::Empty,
            third_party_params(b_origin, a_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert!(!res.head.activate_storage_access_load);

    let res = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/load-204"),
            RequestDestination::Iframe,
            third_party_params(b_origin, a_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert!(!res.head.activate_storage_access_load);

    // Non-trustworthy `http://a.test` never honors `retry` or `load` even if
    // granted for `http://a.test`.
    let a_test_origin = server.url_for_host("a.test", "");
    let a_test_origin = a_test_origin.trim_end_matches('/');
    policy.allow(a_test_origin, b_origin);
    let res = load(
        &network,
        req(
            server.url_for_host("a.test", "/load-only"),
            RequestDestination::Iframe,
            third_party_params(b_origin, a_test_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert!(!res.head.activate_storage_access_load);

    // Retry must bypass the HTTP cache even when an earlier cached response
    // lacked `Vary: Sec-Fetch-Storage-Access`.
    policy.revoke(a_origin, b_origin);
    let cached_none = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/cached-retry-no-vary"),
            RequestDestination::Iframe,
            third_party_params(b_origin, a_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert_eq!(cached_none.body.as_ref(), b"stale-retry");
    assert_eq!(requests_for(&server, "/cached-retry-no-vary").len(), 1);

    policy.allow(a_origin, b_origin);
    let retried = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/cached-retry-no-vary"),
            RequestDestination::Iframe,
            third_party_params(b_origin, a_origin, b_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert_eq!(retried.body.as_ref(), b"fresh-after-retry");
    let hits = requests_for(&server, "/cached-retry-no-vary");
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[1].header("sec-fetch-storage-access"), Some("active"));
    let cookie = hits[1].header("cookie").unwrap_or("");
    assert!(cookie.contains("sid=abc"), "{cookie}");
    assert!(cookie.contains("from_retry=7"), "{cookie}");
}

#[test]
fn cross_site_redirect_downgrades_active_storage_access() {
    let bounce = server(&[("/final", Route::ok("text/plain", "done"))]);
    let bounce_c = server(&[(
        "/hop",
        Route::redirect(302, &bounce.url_for_host("a.localhost", "/final")),
    )]);
    let start = server(&[
        (
            "/seed",
            Route::ok("text/plain", "ok")
                .with_header("Set-Cookie", "sid=1; Path=/; Secure; SameSite=None"),
        ),
        (
            "/start",
            Route::redirect(302, &bounce_c.url_for_host("c.localhost", "/hop")),
        ),
    ]);

    let policy = Arc::new(MemoryPolicy::default());
    let network = network(Arc::clone(&policy));
    let a_origin = start.url_for_host("a.localhost", "");
    let a_origin = a_origin.trim_end_matches('/');
    let b_origin = start.url_for_host("b.localhost", "");
    let b_origin = b_origin.trim_end_matches('/');
    policy.allow(a_origin, b_origin);

    assert!(
        load(
            &network,
            req(
                start.url_for_host("a.localhost", "/seed"),
                RequestDestination::Empty,
                first_party_params(a_origin),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );

    // a.localhost (active) -> c.localhost (ungranted: none) -> a.localhost (downgraded: inactive).
    assert!(
        load(
            &network,
            req(
                start.url_for_host("a.localhost", "/start"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin, a_origin, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let h1 = last_request(&start, "/start");
    assert_eq!(h1.header("sec-fetch-storage-access"), Some("active"));
    assert_eq!(h1.header("cookie"), Some("sid=1"));

    let h2 = last_request(&bounce_c, "/hop");
    assert_eq!(h2.header("sec-fetch-storage-access"), Some("none"));
    assert_eq!(h2.header("cookie"), None);

    let h3 = last_request(&bounce, "/final");
    assert_eq!(h3.header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(h3.header("cookie"), None);
}

#[test]
fn http_cache_vary_sec_fetch_storage_access_separates_inactive_and_active() {
    let server = server(&[(
        "/cached",
        Route::ok("text/plain", "from-inactive")
            .with_header("Cache-Control", "max-age=300")
            .with_header("Vary", "Sec-Fetch-Storage-Access")
            .then(
                Route::ok("text/plain", "from-active")
                    .with_header("Cache-Control", "max-age=300")
                    .with_header("Vary", "Sec-Fetch-Storage-Access"),
            ),
    )]);
    let policy = Arc::new(MemoryPolicy::default());
    let network = network(Arc::clone(&policy));
    let a_origin = server.url_for_host("a.localhost", "");
    let a_origin = a_origin.trim_end_matches('/');
    let b_origin = server.url_for_host("b.localhost", "");
    let b_origin = b_origin.trim_end_matches('/');
    policy.allow(a_origin, b_origin);

    let r1 = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/cached"),
            RequestDestination::Empty,
            third_party_params(b_origin, a_origin, a_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert_eq!(r1.body.as_ref(), b"from-inactive");
    assert!(!r1.head.cache_state.is_cached());

    // Second Inactive request hits cache.
    let r2 = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/cached"),
            RequestDestination::Empty,
            third_party_params(b_origin, a_origin, a_origin, false),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert_eq!(r2.body.as_ref(), b"from-inactive");
    assert!(r2.head.cache_state.is_cached());

    // Active request mismatches `Vary: Sec-Fetch-Storage-Access` and hits network.
    let r3 = load(
        &network,
        req(
            server.url_for_host("a.localhost", "/cached"),
            RequestDestination::Empty,
            third_party_params(b_origin, a_origin, a_origin, true),
            CredentialsMode::Include,
        ),
    )
    .unwrap();
    assert_eq!(r3.body.as_ref(), b"from-active");
    assert!(!r3.head.cache_state.is_cached());
}

#[test]
fn websocket_handshake_sends_storage_access_header_and_samesite_none_cookie() {
    let server = server(&[
        (
            "/seed",
            Route::ok("text/plain", "ok")
                .with_header("Set-Cookie", "ws_none=1; Path=/; Secure; SameSite=None")
                .with_header("Set-Cookie", "ws_lax=2; Path=/; Secure; SameSite=Lax"),
        ),
        ("/ws", Route::new(400, "reject-handshake")),
    ]);
    let policy = Arc::new(MemoryPolicy::default());
    let network = network(Arc::clone(&policy));
    let a_origin = server.url_for_host("a.localhost", "");
    let a_origin = a_origin.trim_end_matches('/');
    let b_origin = server.url_for_host("b.localhost", "");
    let b_origin = b_origin.trim_end_matches('/');

    assert!(
        load(
            &network,
            req(
                server.url_for_host("a.localhost", "/seed"),
                RequestDestination::Empty,
                first_party_params(a_origin),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );

    let ws_url = Url::parse(
        &server
            .url_for_host("a.localhost", "/ws")
            .replacen("http://", "ws://", 1),
    )
    .unwrap();
    let origin = Url::parse(a_origin).unwrap().origin();
    let top_origin = Url::parse(b_origin).unwrap().origin();

    let open_once = |socket_id: u64, has_storage_access: bool| {
        let (tx, rx) = unbounded();
        let _handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id,
                url: ws_url.clone(),
                protocols: Vec::new(),
                origin: origin.clone(),
                top_frame_origin: Some(top_origin.clone()),
                prohibits_mixed_security_contexts: false,
                trusted: third_party_params(b_origin, a_origin, a_origin, has_storage_access),
            },
            Box::new(move |ev: WebSocketClientEvent| {
                if matches!(ev, WebSocketClientEvent::Closed { .. }) {
                    let _ = tx.send(());
                }
            }),
        );
        rx.recv_timeout(Duration::from_secs(10))
            .expect("websocket handshake finishes");
    };

    // Without grant: `Sec-Fetch-Storage-Access: none` and no Cookie.
    open_once(1, true);
    let r = last_request(&server, "/ws");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("none"));
    assert_eq!(r.header("cookie"), None);

    // With grant and active document: `Sec-Fetch-Storage-Access: active` and ONLY SameSite=None cookie.
    policy.allow(a_origin, b_origin);
    open_once(2, true);
    let r = last_request(&server, "/ws");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("active"));
    assert_eq!(r.header("cookie"), Some("ws_none=1"));
}

#[test]
fn origin_scoping_hop_kinds_and_header_origin_redirect_rules() {
    let other_port = server(&[
        ("/sub", Route::ok("text/plain", "sub")),
        ("/nav", Route::ok("text/html", "nav")),
        ("/ws-cross-port", Route::new(400, "reject-handshake")),
        ("/after-cross-redirect", Route::ok("text/plain", "done")),
    ]);
    let same_port = server(&[
        (
            "/seed",
            Route::ok("text/plain", "ok")
                .with_header("Set-Cookie", "sid=9; Path=/; Secure; SameSite=None"),
        ),
        ("/same-origin-dest", Route::ok("text/plain", "dest")),
        (
            "/retry-to-same-origin",
            Route::ok("text/plain", "retry-first")
                .with_header("Activate-Storage-Access", "retry; allowed-origin=*")
                .then(Route::redirect(302, "/same-origin-dest")),
        ),
        (
            "/retry-to-cross-origin",
            Route::ok("text/plain", "retry-first")
                .with_header("Activate-Storage-Access", "retry; allowed-origin=*")
                .then(Route::redirect(
                    302,
                    &other_port.url_for_host("a.localhost", "/after-cross-redirect"),
                )),
        ),
    ]);

    let policy = Arc::new(MemoryPolicy::default());
    let network = network(Arc::clone(&policy));

    let a_origin_1 = same_port.url_for_host("a.localhost", "");
    let a_origin_1 = a_origin_1.trim_end_matches('/');
    let a_origin_2 = other_port.url_for_host("a.localhost", "");
    let a_origin_2 = a_origin_2.trim_end_matches('/');
    let b_origin = same_port.url_for_host("b.localhost", "");
    let b_origin = b_origin.trim_end_matches('/');
    policy.allow(a_origin_1, b_origin);

    assert!(
        load(
            &network,
            req(
                same_port.url_for_host("a.localhost", "/seed"),
                RequestDestination::Empty,
                first_party_params(a_origin_1),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );

    // 1. Subresource hop is strictly origin-scoped: same-site cross-origin
    // (different port) stays `inactive`, sends no cookie, and attaches `Origin`.
    assert!(
        load(
            &network,
            req(
                other_port.url_for_host("a.localhost", "/sub"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin_1, a_origin_1, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&other_port, "/sub");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(r.header("origin"), Some(a_origin_1));
    assert_eq!(r.header("cookie"), None);

    // 2. Navigate hop trusts browser-verified `has_storage_access` even when
    // initiated by a same-site cross-origin parent (`a_origin_1` -> `a_origin_2`).
    assert!(
        load(
            &network,
            req(
                other_port.url_for_host("a.localhost", "/nav"),
                RequestDestination::Iframe,
                third_party_params(b_origin, a_origin_2, a_origin_1, true),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&other_port, "/nav");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("active"));
    assert_eq!(r.header("origin"), Some(a_origin_1));
    assert_eq!(r.header("cookie"), Some("sid=9"));

    // 3. WebSocket hop is port-agnostic on `(scheme, host)`: `ws://a.localhost:<p2>`
    // initiated from `http://a.localhost:<p1>` stays `active` and sends `SameSite=None`.
    let ws_url = Url::parse(
        &other_port
            .url_for_host("a.localhost", "/ws-cross-port")
            .replacen("http://", "ws://", 1),
    )
    .unwrap();
    let (tx, rx) = unbounded();
    let _handle = network.connect_websocket(
        WebSocketOpenParams {
            socket_id: 99,
            url: ws_url,
            protocols: Vec::new(),
            origin: Url::parse(a_origin_1).unwrap().origin(),
            top_frame_origin: Some(Url::parse(b_origin).unwrap().origin()),
            prohibits_mixed_security_contexts: false,
            trusted: third_party_params(b_origin, a_origin_1, a_origin_1, true),
        },
        Box::new(move |ev: WebSocketClientEvent| {
            if matches!(ev, WebSocketClientEvent::Closed { .. }) {
                let _ = tx.send(());
            }
        }),
    );
    rx.recv_timeout(Duration::from_secs(10))
        .expect("cross-port websocket handshake finishes");
    let r = last_request(&other_port, "/ws-cross-port");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("active"));
    assert_eq!(r.header("cookie"), Some("sid=9"));

    // 4. `Activate-Storage-Access: retry` -> same-origin redirect preserves
    // `active`, cookies, and initiator `Origin`.
    assert!(
        load(
            &network,
            req(
                same_port.url_for_host("a.localhost", "/retry-to-same-origin"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin_1, b_origin, false),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&same_port, "/same-origin-dest");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("active"));
    assert_eq!(r.header("origin"), Some(b_origin));
    assert_eq!(r.header("cookie"), Some("sid=9"));

    // 5. `Activate-Storage-Access: retry` -> cross-origin redirect clears
    // `sa_retry_active` (back to `inactive`, no cookie) and taints `Origin: null`.
    assert!(
        load(
            &network,
            req(
                same_port.url_for_host("a.localhost", "/retry-to-cross-origin"),
                RequestDestination::Empty,
                third_party_params(b_origin, a_origin_1, b_origin, false),
                CredentialsMode::Include,
            ),
        )
        .is_ok()
    );
    let r = last_request(&other_port, "/after-cross-redirect");
    assert_eq!(r.header("sec-fetch-storage-access"), Some("inactive"));
    assert_eq!(r.header("origin"), Some("null"));
    assert_eq!(r.header("cookie"), None);
}
