//! Fetch Metadata headers (`Sec-Fetch-Site`, `Sec-Fetch-Mode`, `Sec-Fetch-Dest`,
//! `Sec-Fetch-User`) end-to-end through `NetworkService`: trustworthy vs.
//! non-trustworthy targets, redirect chains, CORS preflight `OPTIONS`, HTTP
//! cache `Vary`, and `Cors` rejection of `RequestMode::Navigate`.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Request, Route, TestServer};
use net::{HostMappingRules, NetworkContext, NetworkContextParams};
use protocol::network::{
    CredentialsMode, LoadResult, RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};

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
    let params = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse(
            "MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1",
        )
        .expect("valid host mapping rules"),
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

fn sec_headers(request: &Request) -> (Option<&str>, Option<&str>, Option<&str>, Option<&str>) {
    (
        request.header("sec-fetch-site"),
        request.header("sec-fetch-mode"),
        request.header("sec-fetch-dest"),
        request.header("sec-fetch-user"),
    )
}

fn last_request(server: &TestServer, method: &str, target: &str) -> Request {
    server
        .requests()
        .into_iter()
        .rfind(|r| r.method == method && r.target == target)
        .unwrap_or_else(|| panic!("no {method} {target} recorded"))
}

#[test]
fn trustworthy_gets_headers_and_untrustworthy_gets_none() {
    let server = server(&[(
        "/ok",
        Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let network = network();
    let origin = server.url("").trim_end_matches('/').to_owned();

    // Trustworthy `127.0.0.1`: same-origin CORS fetch.
    let mut same_origin =
        ResourceRequest::try_new(server.url("/ok"), RequestDestination::Empty).unwrap();
    same_origin.mode = RequestMode::Cors;
    same_origin.initiator = Some(origin.clone());
    same_origin.trusted = Some(TrustedParams {
        initiator: Some(origin),
        ..TrustedParams::default()
    });
    assert!(load(&network, same_origin).is_ok());
    assert_eq!(
        sec_headers(&last_request(&server, "GET", "/ok")),
        (Some("same-origin"), Some("cors"), Some("empty"), None)
    );

    // Non-trustworthy `http://a.test`: all four headers omitted.
    let mut untrustworthy = ResourceRequest::try_new(
        server.url_for_host("a.test", "/ok"),
        RequestDestination::Image,
    )
    .unwrap();
    untrustworthy.initiator = Some("http://a.test".to_owned());
    untrustworthy.trusted = Some(TrustedParams {
        initiator: Some("http://a.test".to_owned()),
        ..TrustedParams::default()
    });
    assert!(load(&network, untrustworthy).is_ok());
    assert_eq!(
        sec_headers(&last_request(&server, "GET", "/ok")),
        (None, None, None, None)
    );
}

#[test]
fn redirect_chains_downgrade_site_and_omit_on_untrustworthy_hops() {
    let origin_server = server(&[(
        "/final",
        Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let bounce_server = server(&[(
        "/hop",
        Route::redirect(302, &origin_server.url("/final"))
            .with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let start_server = server(&[
        (
            "/to-untrustworthy",
            Route::redirect(302, &bounce_server.url_for_host("a.test", "/hop"))
                .with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "/to-other-site",
            Route::redirect(302, &bounce_server.url_for_host("a.localhost", "/hop"))
                .with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let network = network();
    let origin = origin_server.url("").trim_end_matches('/').to_owned();

    // Page-initiated: 127.0.0.1 -> http://a.test (omitted) -> 127.0.0.1 (cross-site).
    let mut downgraded = ResourceRequest::try_new(
        start_server.url("/to-untrustworthy"),
        RequestDestination::Image,
    )
    .unwrap();
    downgraded.initiator = Some(origin.clone());
    downgraded.trusted = Some(TrustedParams {
        initiator: Some(origin.clone()),
        ..TrustedParams::default()
    });
    assert!(load(&network, downgraded).is_ok());
    assert_eq!(
        sec_headers(&last_request(&bounce_server, "GET", "/hop")),
        (None, None, None, None),
        "untrustworthy intermediate hop gets no Sec-Fetch-*"
    );
    assert_eq!(
        sec_headers(&last_request(&origin_server, "GET", "/final")),
        (Some("cross-site"), Some("no-cors"), Some("image"), None),
        "final trustworthy hop sees cross-site from the untrustworthy intermediate hop"
    );

    // Page-initiated: 127.0.0.1 -> a.localhost -> 127.0.0.1 -> cross-site.
    let mut cross_bounce = ResourceRequest::try_new(
        start_server.url("/to-other-site"),
        RequestDestination::Script,
    )
    .unwrap();
    cross_bounce.initiator = Some(origin.clone());
    cross_bounce.trusted = Some(TrustedParams {
        initiator: Some(origin),
        ..TrustedParams::default()
    });
    assert!(load(&network, cross_bounce).is_ok());
    assert_eq!(
        sec_headers(&last_request(&bounce_server, "GET", "/hop")),
        (Some("cross-site"), Some("no-cors"), Some("script"), None)
    );
    assert_eq!(
        sec_headers(&last_request(&origin_server, "GET", "/final")),
        (Some("cross-site"), Some("no-cors"), Some("script"), None)
    );

    // Browser-initiated navigation (`initiator: None`, `has_user_activation: true`):
    // 127.0.0.1 -> http://a.test (omitted) -> 127.0.0.1 (stays `none` + `?1`).
    let mut browser_nav = ResourceRequest::try_new(
        start_server.url("/to-untrustworthy"),
        RequestDestination::Document,
    )
    .unwrap();
    browser_nav.mode = RequestMode::Navigate;
    browser_nav.trusted = Some(TrustedParams {
        initiator: None,
        is_main_frame_navigation: true,
        has_user_activation: true,
        ..TrustedParams::default()
    });
    assert!(load(&network, browser_nav).is_ok());
    assert_eq!(
        sec_headers(&last_request(&bounce_server, "GET", "/hop")),
        (None, None, None, None)
    );
    assert_eq!(
        sec_headers(&last_request(&origin_server, "GET", "/final")),
        (Some("none"), Some("navigate"), Some("document"), Some("?1"))
    );
}

#[test]
fn cors_preflight_options_sends_fetch_metadata_on_trustworthy_targets() {
    let api = server(&[(
        "/api",
        Route::ok("text/plain", "ok")
            .with_header("Access-Control-Allow-Origin", "*")
            .with_header("Access-Control-Allow-Headers", "x-custom")
            .with_header("Access-Control-Allow-Methods", "GET, OPTIONS"),
    )]);
    let network = network();

    // Trustworthy cross-site preflight (127.0.0.1 -> a.localhost).
    let mut cross = ResourceRequest::try_new(
        api.url_for_host("a.localhost", "/api"),
        RequestDestination::Empty,
    )
    .unwrap();
    cross.mode = RequestMode::Cors;
    cross.credentials = CredentialsMode::SameOrigin;
    cross.headers.push(("x-custom".to_owned(), "1".to_owned()));
    cross.initiator = Some("http://127.0.0.1:9999".to_owned());
    cross.trusted = Some(TrustedParams {
        initiator: Some("http://127.0.0.1:9999".to_owned()),
        has_user_activation: true,
        ..TrustedParams::default()
    });
    assert!(load(&network, cross).is_ok());
    assert_eq!(
        sec_headers(&last_request(&api, "OPTIONS", "/api")),
        (Some("cross-site"), Some("cors"), Some("empty"), None)
    );
    assert_eq!(
        sec_headers(&last_request(&api, "GET", "/api")),
        (Some("cross-site"), Some("cors"), Some("empty"), None)
    );

    // Trustworthy same-site preflight (127.0.0.1:9999 -> 127.0.0.1:api_port).
    let mut same_site =
        ResourceRequest::try_new(api.url("/api"), RequestDestination::Empty).unwrap();
    same_site.mode = RequestMode::Cors;
    same_site.credentials = CredentialsMode::SameOrigin;
    same_site
        .headers
        .push(("x-custom".to_owned(), "1".to_owned()));
    same_site.initiator = Some("http://127.0.0.1:9999".to_owned());
    same_site.trusted = Some(TrustedParams {
        initiator: Some("http://127.0.0.1:9999".to_owned()),
        ..TrustedParams::default()
    });
    assert!(load(&network, same_site).is_ok());
    assert_eq!(
        sec_headers(&last_request(&api, "OPTIONS", "/api")),
        (Some("same-site"), Some("cors"), Some("empty"), None)
    );

    // Untrustworthy preflight (`http://a.test`) gets no Sec-Fetch-* on OPTIONS or GET.
    let mut insecure = ResourceRequest::try_new(
        api.url_for_host("a.test", "/api"),
        RequestDestination::Empty,
    )
    .unwrap();
    insecure.mode = RequestMode::Cors;
    insecure.credentials = CredentialsMode::SameOrigin;
    insecure
        .headers
        .push(("x-custom".to_owned(), "1".to_owned()));
    insecure.initiator = Some("http://127.0.0.1:9999".to_owned());
    insecure.trusted = Some(TrustedParams {
        initiator: Some("http://127.0.0.1:9999".to_owned()),
        ..TrustedParams::default()
    });
    assert!(load(&network, insecure).is_ok());
    assert_eq!(
        sec_headers(&last_request(&api, "OPTIONS", "/api")),
        (None, None, None, None)
    );

    // Cross-site redirect back to the initiator's origin: `url_chain` downgrades
    // both the follow-up preflight and GET to `cross-site`.
    let bounced_api = server(&[
        (
            "/bounced-cross",
            Route::ok("text/plain", "ok")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Headers", "x-custom")
                .with_header("Access-Control-Allow-Methods", "GET, OPTIONS"),
        ),
        (
            "/bounced-same-site",
            Route::ok("text/plain", "ok")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Headers", "x-custom")
                .with_header("Access-Control-Allow-Methods", "GET, OPTIONS"),
        ),
    ]);
    let hop = server(&[
        (
            "/go-cross",
            Route::ok("text/plain", "")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Headers", "x-custom")
                .with_header("Access-Control-Allow-Methods", "GET, OPTIONS")
                .then(
                    Route::redirect(302, &bounced_api.url("/bounced-cross"))
                        .with_header("Access-Control-Allow-Origin", "*"),
                ),
        ),
        (
            "/go-same-site",
            Route::ok("text/plain", "")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Headers", "x-custom")
                .with_header("Access-Control-Allow-Methods", "GET, OPTIONS")
                .then(
                    Route::redirect(302, &bounced_api.url("/bounced-same-site"))
                        .with_header("Access-Control-Allow-Origin", "*"),
                ),
        ),
    ]);
    let origin = bounced_api.url("").trim_end_matches('/').to_owned();
    let mut cross_bounce = ResourceRequest::try_new(
        hop.url_for_host("b.localhost", "/go-cross"),
        RequestDestination::Empty,
    )
    .unwrap();
    cross_bounce.mode = RequestMode::Cors;
    cross_bounce.credentials = CredentialsMode::SameOrigin;
    cross_bounce
        .headers
        .push(("x-custom".to_owned(), "1".to_owned()));
    cross_bounce.initiator = Some(origin.clone());
    cross_bounce.trusted = Some(TrustedParams {
        initiator: Some(origin.clone()),
        ..TrustedParams::default()
    });
    assert!(load(&network, cross_bounce).is_ok());
    assert_eq!(
        sec_headers(&last_request(&bounced_api, "OPTIONS", "/bounced-cross")),
        (Some("cross-site"), Some("cors"), Some("empty"), None)
    );
    assert_eq!(
        sec_headers(&last_request(&bounced_api, "GET", "/bounced-cross")),
        (Some("cross-site"), Some("cors"), Some("empty"), None)
    );

    // Same-site cross-origin redirect back to the initiator's origin taints
    // `Origin: null` for CORS, while `Sec-Fetch-Site` stays `same-site`.
    let mut same_site_bounce =
        ResourceRequest::try_new(hop.url("/go-same-site"), RequestDestination::Empty).unwrap();
    same_site_bounce.mode = RequestMode::Cors;
    same_site_bounce.credentials = CredentialsMode::SameOrigin;
    same_site_bounce
        .headers
        .push(("x-custom".to_owned(), "1".to_owned()));
    same_site_bounce.initiator = Some(origin.clone());
    same_site_bounce.trusted = Some(TrustedParams {
        initiator: Some(origin),
        ..TrustedParams::default()
    });
    assert!(load(&network, same_site_bounce).is_ok());
    let opt = last_request(&bounced_api, "OPTIONS", "/bounced-same-site");
    assert_eq!(opt.header("origin"), Some("null"));
    assert_eq!(
        sec_headers(&opt),
        (Some("same-site"), Some("cors"), Some("empty"), None)
    );
    let get = last_request(&bounced_api, "GET", "/bounced-same-site");
    assert_eq!(get.header("origin"), Some("null"));
    assert_eq!(
        sec_headers(&get),
        (Some("same-site"), Some("cors"), Some("empty"), None)
    );
}

#[test]
fn http_cache_varies_on_sec_fetch_site() {
    let server = server(&[(
        "/data",
        Route::ok("text/plain", "secret")
            .with_header("Cache-Control", "max-age=60")
            .with_header("Vary", "Sec-Fetch-Site")
            .with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let network = network();
    let origin = server.url("").trim_end_matches('/').to_owned();
    let top_site = "http://127.0.0.1".to_owned();

    // First request: same-origin.
    let mut first =
        ResourceRequest::try_new(server.url("/data"), RequestDestination::Image).unwrap();
    first.initiator = Some(origin.clone());
    first.trusted = Some(TrustedParams {
        top_frame_site: Some(top_site.clone()),
        frame_site: Some(top_site.clone()),
        initiator: Some(origin),
        ..TrustedParams::default()
    });
    assert!(load(&network, first.clone()).is_ok());
    // Same-origin again hits the cache.
    assert!(load(&network, first).is_ok());
    assert_eq!(server.requests().len(), 1);

    // Cross-site initiator under the same cache partition: `Vary: Sec-Fetch-Site`
    // misses the cache and hits the server again.
    let mut second =
        ResourceRequest::try_new(server.url("/data"), RequestDestination::Image).unwrap();
    second.initiator = Some("http://b.localhost".to_owned());
    second.trusted = Some(TrustedParams {
        top_frame_site: Some(top_site.clone()),
        frame_site: Some(top_site),
        initiator: Some("http://b.localhost".to_owned()),
        ..TrustedParams::default()
    });
    assert!(load(&network, second).is_ok());
    assert_eq!(server.requests().len(), 2);
}

#[test]
fn subresource_with_navigate_mode_is_refused_by_cors() {
    let server = server(&[("/x", Route::ok("text/plain", "no"))]);
    let network = network();
    let mut request =
        ResourceRequest::try_new(server.url("/x"), RequestDestination::Empty).unwrap();
    request.mode = RequestMode::Navigate;
    request.initiator = Some("http://a.localhost".to_owned());
    assert!(load(&network, request).is_err());
    assert!(server.requests().is_empty());
}
