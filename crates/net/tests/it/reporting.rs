//! End-to-end tests for `net::reporting`: same-origin batching, per-source
//! isolation (never batching across sources), cross-origin CORS preflight &
//! credential omission, `410 Gone` endpoint removal, 5xx retry backoff,
//! immediate flush on source destruction, and `Clear-Site-Data` clearing.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use crossbeam_channel::unbounded;
use net::test_server::{Route, TestServer};
use net::{
    CspReportUriRequest, HostMappingRules, NetworkContext, NetworkContextParams, QueuedReport,
    ReportingSourceRegistration, encode_test_report_body,
};
use protocol::network::{
    CredentialsMode, LoadResult, ReferrerPolicy, RequestDestination, RequestMode, ResourceRequest,
    TrustedParams,
};
use site::StorageKey;
use site::reporting::ReportingEndpoint;
use url::Url;

fn network() -> NetworkContext {
    NetworkContext::start(NetworkContextParams {
        user_agent: "MachopoTest/1.0".to_owned(),
        host_resolver_rules: HostMappingRules::parse(
            "MAP *.localhost 127.0.0.1, MAP *.test 127.0.0.1",
        )
        .unwrap(),
        ..Default::default()
    })
    .unwrap()
}

fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| ((*path).to_owned(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .unwrap()
}

fn load_sync(network: &NetworkContext, request: ResourceRequest) -> LoadResult {
    let (tx, rx) = unbounded();
    let _handle = crate::whole::fetch(network, request, move |res| {
        let _ = tx.send(res);
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

fn wait_for_requests(server: &TestServer, expected: usize, timeout: Duration) {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if server.requests().len() >= expected {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!(
        "timed out waiting for {expected} requests, got {}",
        server.requests().len()
    );
}

fn first_party_trusted(origin: &str) -> TrustedParams {
    TrustedParams {
        site_for_cookies: Some(origin.to_owned()),
        top_frame_site: Some(origin.to_owned()),
        frame_site: Some(origin.to_owned()),
        initiator: Some(origin.to_owned()),
        is_main_frame_navigation: false,
        has_user_activation: false,
        has_storage_access: false,
        embedder_policy: Default::default(),
        referrer: None,
        referrer_policy: Default::default(),
    }
}

fn test_report(endpoint: &str, url: &str, message: &str) -> QueuedReport {
    QueuedReport {
        endpoint: endpoint.to_owned(),
        report_type: "test".to_owned(),
        url: url.to_owned(),
        body_json: encode_test_report_body(message),
    }
}

#[test]
fn same_origin_reports_batch_with_headers_and_cookies() {
    let srv = server(&[
        (
            "/set-cookie",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "sid=abc; Path=/"),
        ),
        ("/collect", Route::ok("text/plain", "recorded")),
    ]);
    let origin = srv.url_for_host("a.localhost", "");
    let page_url = Url::parse(&format!("{origin}/page.html")).unwrap();
    let endpoint_url = Url::parse(&format!("{origin}/collect")).unwrap();
    let net = network();

    // Seed a same-origin cookie first.
    let mut cookie_req =
        ResourceRequest::try_new(format!("{origin}/set-cookie"), RequestDestination::Empty)
            .unwrap();
    cookie_req.mode = RequestMode::Cors;
    cookie_req.credentials = CredentialsMode::SameOrigin;
    cookie_req.initiator = Some(origin.clone());
    cookie_req.trusted = Some(first_party_trusted(&origin));
    let _ = load_sync(&net, cookie_req).unwrap();

    let source_id = net.allocate_reporting_source();
    net.register_reporting_source(ReportingSourceRegistration {
        source_id,
        storage_key: StorageKey::first_party(&page_url.origin()),
        origin: page_url.origin(),
        url: page_url.clone(),
        trusted: first_party_trusted(&origin),
        endpoints: vec![ReportingEndpoint {
            name: "default".to_owned(),
            url: endpoint_url,
        }],
    });

    net.queue_report(source_id, test_report("default", page_url.as_str(), "one"));
    net.queue_report(source_id, test_report("default", page_url.as_str(), "two"));

    // Expect 1 set-cookie GET + 1 batched POST.
    wait_for_requests(&srv, 2, Duration::from_secs(3));
    let reqs = srv.requests();
    let post = reqs
        .iter()
        .find(|r| r.target == "/collect")
        .expect("POST /collect");
    assert_eq!(post.method, "POST");
    assert_eq!(
        post.header("content-type"),
        Some("application/reports+json")
    );
    assert_eq!(post.header("sec-fetch-dest"), Some("report"));
    assert_eq!(post.header("origin"), Some(origin.as_str()));
    assert_eq!(post.header("cookie"), Some("sid=abc"));

    let body = std::str::from_utf8(&post.body).unwrap();
    assert!(body.starts_with('['), "expected JSON array: {body}");
    assert!(body.contains(r#""message":"one""#), "{body}");
    assert!(body.contains(r#""message":"two""#), "{body}");
    assert!(body.contains(r#""user_agent":"MachopoTest/1.0""#), "{body}");
}

#[test]
fn different_sources_never_batch_into_same_upload() {
    let srv = server(&[("/collect", Route::ok("text/plain", "recorded"))]);
    let origin = srv.url_for_host("a.localhost", "");
    let page1 = Url::parse(&format!("{origin}/doc1.html")).unwrap();
    let page2 = Url::parse(&format!("{origin}/doc2.html")).unwrap();
    let endpoint_url = Url::parse(&format!("{origin}/collect")).unwrap();
    let net = network();

    let s1 = net.allocate_reporting_source();
    let s2 = net.allocate_reporting_source();
    for (source_id, page_url) in [(s1, &page1), (s2, &page2)] {
        net.register_reporting_source(ReportingSourceRegistration {
            source_id,
            storage_key: StorageKey::first_party(&page_url.origin()),
            origin: page_url.origin(),
            url: page_url.clone(),
            trusted: first_party_trusted(&origin),
            endpoints: vec![ReportingEndpoint {
                name: "default".to_owned(),
                url: endpoint_url.clone(),
            }],
        });
    }

    net.queue_report(s1, test_report("default", page1.as_str(), "from-1"));
    net.queue_report(s2, test_report("default", page2.as_str(), "from-2"));

    wait_for_requests(&srv, 2, Duration::from_secs(3));
    let posts: Vec<_> = srv
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.target == "/collect")
        .collect();
    assert_eq!(posts.len(), 2, "two sources must send two distinct POSTs");
    let b0 = std::str::from_utf8(&posts[0].body).unwrap();
    let b1 = std::str::from_utf8(&posts[1].body).unwrap();
    assert_ne!(b0.contains("from-1"), b1.contains("from-1"));
    assert_ne!(b0.contains("from-2"), b1.contains("from-2"));
}

#[test]
fn cross_origin_endpoint_uses_cors_preflight_and_omits_cookies() {
    let srv = server(&[
        (
            "/set-cookie",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "cross=secret; Path=/"),
        ),
        (
            "/collect",
            Route::ok("text/plain", "ok")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Methods", "POST")
                .with_header("Access-Control-Allow-Headers", "Content-Type"),
        ),
    ]);
    let page_origin = srv.url_for_host("a.localhost", "");
    let collector_origin = srv.url_for_host("b.localhost", "");
    let page_url = Url::parse(&format!("{page_origin}/page.html")).unwrap();
    let endpoint_url = Url::parse(&format!("{collector_origin}/collect")).unwrap();
    let net = network();

    // Seed cookie on collector origin (b.localhost).
    let mut cookie_req = ResourceRequest::try_new(
        format!("{collector_origin}/set-cookie"),
        RequestDestination::Empty,
    )
    .unwrap();
    cookie_req.mode = RequestMode::Cors;
    cookie_req.credentials = CredentialsMode::SameOrigin;
    cookie_req.initiator = Some(collector_origin.clone());
    cookie_req.trusted = Some(first_party_trusted(&collector_origin));
    let _ = load_sync(&net, cookie_req).unwrap();

    let source_id = net.allocate_reporting_source();
    net.register_reporting_source(ReportingSourceRegistration {
        source_id,
        storage_key: StorageKey::first_party(&page_url.origin()),
        origin: page_url.origin(),
        url: page_url.clone(),
        trusted: first_party_trusted(&page_origin),
        endpoints: vec![ReportingEndpoint {
            name: "default".to_owned(),
            url: endpoint_url,
        }],
    });
    net.queue_report(
        source_id,
        test_report("default", page_url.as_str(), "cross"),
    );

    // Expect: GET /set-cookie, OPTIONS /collect (preflight), POST /collect.
    wait_for_requests(&srv, 3, Duration::from_secs(3));
    let reqs = srv.requests();
    let preflight = reqs
        .iter()
        .find(|r| r.method == "OPTIONS" && r.target == "/collect")
        .expect("CORS OPTIONS preflight");
    assert_eq!(preflight.header("origin"), Some(page_origin.as_str()));
    assert_eq!(preflight.header("cookie"), None);

    let post = reqs
        .iter()
        .find(|r| r.method == "POST" && r.target == "/collect")
        .expect("POST /collect");
    assert_eq!(post.header("origin"), Some(page_origin.as_str()));
    assert_eq!(
        post.header("cookie"),
        None,
        "cross-origin report must omit cookies"
    );
}

#[test]
fn http_410_gone_removes_endpoint_from_source() {
    let srv = server(&[("/gone", Route::new(410, ""))]);
    let origin = srv.url_for_host("a.localhost", "");
    let page_url = Url::parse(&format!("{origin}/page.html")).unwrap();
    let endpoint_url = Url::parse(&format!("{origin}/gone")).unwrap();
    let net = network();

    let source_id = net.allocate_reporting_source();
    net.register_reporting_source(ReportingSourceRegistration {
        source_id,
        storage_key: StorageKey::first_party(&page_url.origin()),
        origin: page_url.origin(),
        url: page_url.clone(),
        trusted: first_party_trusted(&origin),
        endpoints: vec![ReportingEndpoint {
            name: "ep".to_owned(),
            url: endpoint_url,
        }],
    });

    net.queue_report(source_id, test_report("ep", page_url.as_str(), "first"));
    wait_for_requests(&srv, 1, Duration::from_secs(3));
    // Give the service loop a moment to process UploadOutcome::EndpointGone.
    std::thread::sleep(Duration::from_millis(80));

    net.queue_report(source_id, test_report("ep", page_url.as_str(), "second"));
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        srv.requests().len(),
        1,
        "second report must not be sent after 410 Gone"
    );
}

#[test]
fn http_503_retries_with_backoff_and_succeeds() {
    let srv = server(&[(
        "/flaky",
        Route::new(503, "").then(Route::ok("text/plain", "ok")),
    )]);
    let origin = srv.url_for_host("a.localhost", "");
    let page_url = Url::parse(&format!("{origin}/page.html")).unwrap();
    let endpoint_url = Url::parse(&format!("{origin}/flaky")).unwrap();
    let net = network();

    let source_id = net.allocate_reporting_source();
    net.register_reporting_source(ReportingSourceRegistration {
        source_id,
        storage_key: StorageKey::first_party(&page_url.origin()),
        origin: page_url.origin(),
        url: page_url.clone(),
        trusted: first_party_trusted(&origin),
        endpoints: vec![ReportingEndpoint {
            name: "ep".to_owned(),
            url: endpoint_url,
        }],
    });

    net.queue_report(source_id, test_report("ep", page_url.as_str(), "retry-me"));
    wait_for_requests(&srv, 2, Duration::from_secs(3));
    let reqs = srv.requests();
    assert_eq!(reqs.len(), 2);
    assert!(
        std::str::from_utf8(&reqs[1].body)
            .unwrap()
            .contains("retry-me")
    );
}

#[test]
fn destroy_source_flushes_immediately_and_rejects_further_reports() {
    let srv = server(&[
        (
            "/clear",
            Route::ok("text/plain", "cleared").with_header("Clear-Site-Data", r#""cookies""#),
        ),
        ("/collect", Route::ok("text/plain", "ok")),
    ]);
    let origin = srv.url_for_host("a.localhost", "");
    let page_url = Url::parse(&format!("{origin}/page.html")).unwrap();
    let endpoint_url = Url::parse(&format!("{origin}/collect")).unwrap();
    let net = network();

    let source_id = net.allocate_reporting_source();
    net.register_reporting_source(ReportingSourceRegistration {
        source_id,
        storage_key: StorageKey::first_party(&page_url.origin()),
        origin: page_url.origin(),
        url: page_url.clone(),
        trusted: first_party_trusted(&origin),
        endpoints: vec![ReportingEndpoint {
            name: "default".to_owned(),
            url: endpoint_url,
        }],
    });

    net.queue_report(
        source_id,
        test_report("default", page_url.as_str(), "final"),
    );
    net.destroy_reporting_source(source_id);
    net.queue_report(
        source_id,
        test_report("default", page_url.as_str(), "after"),
    );

    // Causally verify destroy_reporting_source drained and dispatched the
    // queued report immediately rather than leaving it on the 100ms batch
    // timer: a subsequent Clear-Site-Data job runs FIFO after destroy and
    // would wipe any report still sitting in source.queues.
    let mut clear_req =
        ResourceRequest::try_new(format!("{origin}/clear"), RequestDestination::Empty).unwrap();
    clear_req.mode = RequestMode::Cors;
    clear_req.credentials = CredentialsMode::SameOrigin;
    clear_req.initiator = Some(origin.clone());
    clear_req.trusted = Some(first_party_trusted(&origin));
    let _ = load_sync(&net, clear_req).unwrap();

    wait_for_requests(&srv, 2, Duration::from_secs(3));
    std::thread::sleep(Duration::from_millis(250));
    let posts: Vec<_> = srv
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.target == "/collect")
        .collect();
    assert_eq!(posts.len(), 1);
    let body = std::str::from_utf8(&posts[0].body).unwrap();
    assert!(body.contains("final"));
    assert!(!body.contains("after"));
}

#[test]
fn clear_site_data_cookies_drops_queued_reports_for_matching_storage_key() {
    let srv = server(&[
        (
            "/clear",
            Route::ok("text/plain", "cleared").with_header("Clear-Site-Data", r#""cookies""#),
        ),
        ("/collect", Route::ok("text/plain", "ok")),
    ]);
    let origin_a = srv.url_for_host("a.localhost", "");
    let origin_b = srv.url_for_host("b.localhost", "");
    let url_a = Url::parse(&format!("{origin_a}/page.html")).unwrap();
    let url_b = Url::parse(&format!("{origin_b}/page.html")).unwrap();
    let net = network();

    let s_a = net.allocate_reporting_source();
    let s_b = net.allocate_reporting_source();
    net.register_reporting_source(ReportingSourceRegistration {
        source_id: s_a,
        storage_key: StorageKey::first_party(&url_a.origin()),
        origin: url_a.origin(),
        url: url_a.clone(),
        trusted: first_party_trusted(&origin_a),
        endpoints: vec![ReportingEndpoint {
            name: "default".to_owned(),
            url: Url::parse(&format!("{origin_a}/collect")).unwrap(),
        }],
    });
    net.register_reporting_source(ReportingSourceRegistration {
        source_id: s_b,
        storage_key: StorageKey::first_party(&url_b.origin()),
        origin: url_b.origin(),
        url: url_b.clone(),
        trusted: first_party_trusted(&origin_b),
        endpoints: vec![ReportingEndpoint {
            name: "default".to_owned(),
            url: Url::parse(&format!("{origin_b}/collect")).unwrap(),
        }],
    });

    net.queue_report(s_a, test_report("default", url_a.as_str(), "cleared-a"));
    net.queue_report(s_b, test_report("default", url_b.as_str(), "survives-b"));

    // Trigger Clear-Site-Data: "cookies" on origin_a before the 100ms timer fires.
    let mut clear_req =
        ResourceRequest::try_new(format!("{origin_a}/clear"), RequestDestination::Empty).unwrap();
    clear_req.mode = RequestMode::Cors;
    clear_req.credentials = CredentialsMode::SameOrigin;
    clear_req.initiator = Some(origin_a.clone());
    clear_req.trusted = Some(first_party_trusted(&origin_a));
    let _ = load_sync(&net, clear_req).unwrap();

    // Queue a fresh report on origin_a after Clear-Site-Data so that when
    // origin_a flushes again, the cleared report cannot leak out.
    net.queue_report(s_a, test_report("default", url_a.as_str(), "after-clear-a"));

    wait_for_requests(&srv, 3, Duration::from_secs(3));
    std::thread::sleep(Duration::from_millis(250));
    let posts: Vec<_> = srv
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.target == "/collect")
        .collect();
    assert_eq!(
        posts.len(),
        2,
        "origin_b and post-clear origin_a should send"
    );
    let combined: String = posts
        .iter()
        .map(|r| std::str::from_utf8(&r.body).unwrap())
        .collect::<Vec<_>>()
        .join("\n");
    assert!(combined.contains("survives-b"), "{combined}");
    assert!(combined.contains("after-clear-a"), "{combined}");
    assert!(!combined.contains("cleared-a"), "{combined}");
}

#[test]
fn csp_report_uri_same_origin_cookies_cross_origin_no_cookies_no_preflight_and_no_redirect() {
    let srv = server(&[
        (
            "/set-cookie",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "sid=secret; Path=/"),
        ),
        ("/collect", Route::ok("text/plain", "recorded")),
        ("/redir", Route::redirect(302, "/after-redir")),
        ("/after-redir", Route::ok("text/plain", "must-not-hit")),
    ]);
    let origin_a = srv.url_for_host("a.localhost", "");
    let origin_b = srv.url_for_host("sub.a.localhost", "");
    let parsed_a = Url::parse(&format!("{origin_a}/page")).unwrap();
    let parsed_b = Url::parse(&format!("{origin_b}/page")).unwrap();
    let net = network();

    let site_a = site::Site::of(&parsed_a.origin()).serialize();
    // Seed cookies on both same-site cross-origin hosts (a.localhost and
    // sub.a.localhost) so a mutated CredentialsMode::Include would actually
    // leak sub.a.localhost's same-site cookie across origins.
    for origin in [&origin_a, &origin_b] {
        let mut req =
            ResourceRequest::try_new(format!("{origin}/set-cookie"), RequestDestination::Empty)
                .unwrap();
        req.mode = RequestMode::Cors;
        req.credentials = CredentialsMode::SameOrigin;
        req.initiator = Some(origin.clone());
        req.trusted = Some(first_party_trusted(&site_a));
        let _ = load_sync(&net, req).unwrap();
    }

    // 1) Same-origin report-uri: POST application/csp-report with cookies, no preflight.
    net.send_csp_report_uri(CspReportUriRequest {
        target_url: Url::parse(&format!("{origin_a}/collect?case=same")).unwrap(),
        origin: parsed_a.origin(),
        trusted: first_party_trusted(&site_a),
        referrer_policy: ReferrerPolicy::Default,
        prohibits_mixed_security_contexts: false,
        payload: r#"{"csp-report":{"effective-directive":"img-src"}}"#.to_owned(),
    });

    // 2) Cross-origin (same-site) report-uri: POST application/csp-report with NO cookies and NO preflight.
    net.send_csp_report_uri(CspReportUriRequest {
        target_url: Url::parse(&format!("{origin_b}/collect?case=cross")).unwrap(),
        origin: parsed_a.origin(),
        trusted: first_party_trusted(&site_a),
        referrer_policy: ReferrerPolicy::Default,
        prohibits_mixed_security_contexts: false,
        payload: r#"{"csp-report":{"effective-directive":"frame-ancestors"}}"#.to_owned(),
    });

    // 3) Redirecting report-uri: RedirectMode::Error must NOT follow 302.
    net.send_csp_report_uri(CspReportUriRequest {
        target_url: Url::parse(&format!("{origin_b}/redir")).unwrap(),
        origin: parsed_b.origin(),
        trusted: first_party_trusted(&site_a),
        referrer_policy: ReferrerPolicy::Default,
        prohibits_mixed_security_contexts: false,
        payload: r#"{"csp-report":{"effective-directive":"img-src"}}"#.to_owned(),
    });

    // Expect: 2 set-cookie GETs + 2 /collect POSTs + 1 /redir POST = 5 requests.
    wait_for_requests(&srv, 5, Duration::from_secs(3));
    std::thread::sleep(Duration::from_millis(200));

    let reqs = srv.requests();
    assert!(
        !reqs.iter().any(|r| r.method == "OPTIONS"),
        "legacy report-uri uses no-cors and must never send CORS preflight: {reqs:?}"
    );
    assert!(
        !reqs.iter().any(|r| r.target == "/after-redir"),
        "report-uri must not follow redirects: {reqs:?}"
    );

    let same = reqs
        .iter()
        .find(|r| r.target == "/collect?case=same")
        .expect("same-origin report");
    assert_eq!(same.method, "POST");
    assert_eq!(same.header("content-type"), Some("application/csp-report"));
    assert_eq!(same.header("sec-fetch-dest"), Some("report"));
    assert_eq!(same.header("cookie"), Some("sid=secret"));

    let cross = reqs
        .iter()
        .find(|r| r.target == "/collect?case=cross")
        .expect("cross-origin report");
    assert_eq!(cross.method, "POST");
    assert_eq!(cross.header("content-type"), Some("application/csp-report"));
    assert_eq!(cross.header("sec-fetch-dest"), Some("report"));
    assert_eq!(
        cross.header("cookie"),
        None,
        "cross-origin report-uri must omit cookies"
    );
}
