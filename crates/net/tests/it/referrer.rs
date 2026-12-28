//! `Referer` header, `Referrer-Policy` redirect overrides, monotonic redirect
//! stripping, CORS preflight `Referer`, `Vary: Referer` cache keying, `Origin`
//! masking under restrictive referrer policies, and `effective_referrer`
//! end-to-end through `NetworkService`.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Request, Route, TestServer};
use net::{HostMappingRules, NetworkContext, NetworkContextParams};
use protocol::BigBuffer;
use protocol::network::{
    BoundedReferrerUrl, CredentialsMode, LoadResult, RedirectMode, ReferrerPolicy, RequestBody,
    RequestDestination, RequestMode, ResourceRequest, TrustedParams, Upload,
};

fn ref_url(raw: &str) -> BoundedReferrerUrl {
    BoundedReferrerUrl::try_new(raw.to_owned()).expect("test referrer fits 4096 bytes")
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

fn last_request(server: &TestServer, method: &str, target: &str) -> Request {
    server
        .requests()
        .into_iter()
        .rfind(|r| r.method == method && r.target == target)
        .unwrap_or_else(|| panic!("no {method} {target} recorded"))
}

#[test]
fn trusted_fallback_request_override_and_effective_referrer() {
    let server = server(&[(
        "/ok",
        Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let network = network();
    let src_origin = server
        .url_for_host("a.test", "")
        .trim_end_matches('/')
        .to_owned();
    let src_url = server.url_for_host("a.test", "/dir/page.html?q=1#frag");

    // Request policy `Default` falls back to `TrustedParams::referrer_policy`.
    let mut fallback = ResourceRequest::try_new(
        server.url_for_host("a.test", "/ok"),
        RequestDestination::Empty,
    )
    .unwrap();
    fallback.initiator = Some(src_origin.clone());
    fallback.trusted = Some(TrustedParams {
        initiator: Some(src_origin.clone()),
        referrer_policy: ReferrerPolicy::Origin,
        referrer: Some(ref_url(&src_url)),
        ..TrustedParams::default()
    });
    let resp = load(&network, fallback).expect("loads");
    let expected_origin = format!("{src_origin}/");
    assert_eq!(
        last_request(&server, "GET", "/ok").header("referer"),
        Some(expected_origin.as_str())
    );
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(expected_origin.as_str())
    );

    // Explicit request policy overrides `TrustedParams::referrer_policy`.
    let mut overridden = ResourceRequest::try_new(
        server.url_for_host("b.test", "/ok"),
        RequestDestination::Empty,
    )
    .unwrap();
    overridden.mode = RequestMode::Cors;
    overridden.credentials = CredentialsMode::SameOrigin;
    overridden.initiator = Some(src_origin.clone());
    overridden.referrer_policy = ReferrerPolicy::UnsafeUrl;
    overridden.trusted = Some(TrustedParams {
        initiator: Some(src_origin),
        referrer_policy: ReferrerPolicy::NoReferrer,
        referrer: Some(ref_url(&src_url)),
        ..TrustedParams::default()
    });
    let resp = load(&network, overridden).expect("loads");
    let expected_full = server.url_for_host("a.test", "/dir/page.html?q=1");
    assert_eq!(
        last_request(&server, "GET", "/ok").header("referer"),
        Some(expected_full.as_str())
    );
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(expected_full.as_str())
    );

    // Unverified `request.referrer` is ignored when `trusted.referrer` is `None`.
    let mut unverified_only = ResourceRequest::try_new(
        server.url_for_host("b.test", "/ok"),
        RequestDestination::Empty,
    )
    .unwrap();
    unverified_only.referrer = Some(protocol::Unverified::new(ref_url(&src_url)));
    unverified_only.referrer_policy = ReferrerPolicy::UnsafeUrl;
    unverified_only.trusted = Some(TrustedParams {
        referrer: None,
        referrer_policy: ReferrerPolicy::UnsafeUrl,
        ..TrustedParams::default()
    });
    let resp = load(&network, unverified_only).expect("loads");
    assert_eq!(last_request(&server, "GET", "/ok").header("referer"), None);
    assert_eq!(resp.head.effective_referrer, None);
}

#[test]
fn redirect_monotonic_stripping_and_header_override() {
    let target_server = server(&[(
        "/final",
        Route::ok("text/plain", "done").with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let final_a = target_server.url_for_host("a.test", "/final");
    let final_b = target_server.url_for_host("b.test", "/final");
    let redir_server = server(&[
        (
            "/to-a-unsafe",
            Route::redirect(302, &final_a)
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Referrer-Policy", "unsafe-url"),
        ),
        (
            "/to-b-unsafe",
            Route::redirect(302, &final_b)
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Referrer-Policy", "unsafe-url"),
        ),
        (
            "/to-a-none",
            Route::redirect(302, &final_a)
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Referrer-Policy", "no-referrer"),
        ),
        (
            "/to-a-invalid",
            Route::redirect(302, &final_a)
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Referrer-Policy", "not-a-policy"),
        ),
        (
            "/to-a-plain",
            Route::redirect(302, &final_a).with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let network = network();
    let origin_a = redir_server
        .url_for_host("a.test", "")
        .trim_end_matches('/')
        .to_owned();
    let full_a = redir_server.url_for_host("a.test", "/secret/path");
    let origin_a_slash = format!("{origin_a}/");

    // 1. Hop 1 strips to origin (`Origin`); redirect's `unsafe-url` cannot restore path.
    let mut r1 = ResourceRequest::try_new(
        redir_server.url_for_host("a.test", "/to-a-unsafe"),
        RequestDestination::Empty,
    )
    .unwrap();
    r1.mode = RequestMode::Cors;
    r1.credentials = CredentialsMode::SameOrigin;
    r1.initiator = Some(origin_a.clone());
    r1.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    r1.referrer_policy = ReferrerPolicy::Origin;
    let resp = load(&network, r1).expect("r1");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(origin_a_slash.as_str())
    );
    assert_eq!(
        last_request(&target_server, "GET", "/final").header("referer"),
        Some(origin_a_slash.as_str())
    );

    // 2. Hop 1 is same-origin under `SameOrigin` (full kept); redirect's
    //    `unsafe-url` lets hop 2 carry the full URL cross-origin.
    let mut r2 = ResourceRequest::try_new(
        redir_server.url_for_host("a.test", "/to-b-unsafe"),
        RequestDestination::Empty,
    )
    .unwrap();
    r2.mode = RequestMode::Cors;
    r2.credentials = CredentialsMode::SameOrigin;
    r2.initiator = Some(origin_a.clone());
    r2.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    r2.referrer_policy = ReferrerPolicy::SameOrigin;
    let resp = load(&network, r2).expect("r2");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(full_a.as_str())
    );

    // 3. Hop 1 omits (`NoReferrer`); redirect's `unsafe-url` stays omitted.
    let mut r3 = ResourceRequest::try_new(
        redir_server.url_for_host("a.test", "/to-a-unsafe"),
        RequestDestination::Empty,
    )
    .unwrap();
    r3.mode = RequestMode::Cors;
    r3.credentials = CredentialsMode::SameOrigin;
    r3.initiator = Some(origin_a.clone());
    r3.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    r3.referrer_policy = ReferrerPolicy::NoReferrer;
    let resp = load(&network, r3).expect("r3");
    assert_eq!(resp.head.effective_referrer, None);
    assert_eq!(
        last_request(&target_server, "GET", "/final").header("referer"),
        None
    );

    // 4. Hop 1 keeps full (`UnsafeUrl`); redirect's `no-referrer` strips hop 2.
    let mut r4 = ResourceRequest::try_new(
        redir_server.url_for_host("a.test", "/to-a-none"),
        RequestDestination::Empty,
    )
    .unwrap();
    r4.mode = RequestMode::Cors;
    r4.credentials = CredentialsMode::SameOrigin;
    r4.initiator = Some(origin_a.clone());
    r4.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    r4.referrer_policy = ReferrerPolicy::UnsafeUrl;
    let resp = load(&network, r4).expect("r4");
    assert_eq!(resp.head.effective_referrer, None);

    // 5. Invalid redirect `Referrer-Policy` header preserves prior policy.
    let mut r5 = ResourceRequest::try_new(
        redir_server.url_for_host("a.test", "/to-a-invalid"),
        RequestDestination::Empty,
    )
    .unwrap();
    r5.mode = RequestMode::Cors;
    r5.credentials = CredentialsMode::SameOrigin;
    r5.initiator = Some(origin_a.clone());
    r5.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    r5.referrer_policy = ReferrerPolicy::UnsafeUrl;
    let resp = load(&network, r5).expect("r5");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(full_a.as_str())
    );

    // 6. Manual redirect preserves `effective_referrer` from the first hop.
    let mut r6 = ResourceRequest::try_new(
        redir_server.url_for_host("a.test", "/to-a-plain"),
        RequestDestination::Empty,
    )
    .unwrap();
    r6.redirect = RedirectMode::Manual;
    r6.credentials = CredentialsMode::SameOrigin;
    r6.initiator = Some(origin_a);
    r6.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    r6.referrer_policy = ReferrerPolicy::OriginWhenCrossOrigin;
    let resp = load(&network, r6).expect("r6");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(full_a.as_str())
    );
}

#[test]
fn cors_preflight_receives_hop_referer() {
    let server = server(&[(
        "/api",
        Route::ok("text/plain", "ok")
            .with_header("Access-Control-Allow-Origin", "*")
            .with_header("Access-Control-Allow-Headers", "x-custom")
            .with_header("Access-Control-Allow-Methods", "GET"),
    )]);
    let network = network();
    let origin_a = server
        .url_for_host("a.test", "")
        .trim_end_matches('/')
        .to_owned();
    let full_a = server.url_for_host("a.test", "/app/view");

    let mut req = ResourceRequest::try_new(
        server.url_for_host("b.test", "/api"),
        RequestDestination::Empty,
    )
    .unwrap();
    req.mode = RequestMode::Cors;
    req.credentials = CredentialsMode::SameOrigin;
    req.headers = vec![("x-custom".to_owned(), "1".to_owned())];
    req.initiator = Some(origin_a.clone());
    req.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    req.referrer_policy = ReferrerPolicy::StrictOriginWhenCrossOrigin;
    assert!(load(&network, req).is_ok());

    let expected = format!("{origin_a}/");
    assert_eq!(
        last_request(&server, "OPTIONS", "/api").header("referer"),
        Some(expected.as_str())
    );
    assert_eq!(
        last_request(&server, "GET", "/api").header("referer"),
        Some(expected.as_str())
    );

    let mut no_ref = ResourceRequest::try_new(
        server.url_for_host("b.test", "/api"),
        RequestDestination::Empty,
    )
    .unwrap();
    no_ref.mode = RequestMode::Cors;
    no_ref.credentials = CredentialsMode::SameOrigin;
    no_ref.headers = vec![("x-custom".to_owned(), "1".to_owned())];
    no_ref.initiator = Some(origin_a);
    no_ref.trusted = Some(TrustedParams {
        referrer: Some(ref_url(&full_a)),
        ..TrustedParams::default()
    });
    no_ref.referrer_policy = ReferrerPolicy::NoReferrer;
    assert!(load(&network, no_ref).is_ok());
    assert_eq!(
        last_request(&server, "OPTIONS", "/api").header("referer"),
        None
    );
    assert_eq!(last_request(&server, "GET", "/api").header("referer"), None);
}

#[test]
fn http_cache_respects_vary_referer_and_reports_current_effective_referrer() {
    let server = server(&[
        (
            "/vary",
            Route::ok("text/plain", "v")
                .with_header("Cache-Control", "max-age=60")
                .with_header("Vary", "Referer"),
        ),
        (
            "/plain",
            Route::ok("text/plain", "p").with_header("Cache-Control", "max-age=60"),
        ),
    ]);
    let network = network();
    let origin = server
        .url_for_host("a.test", "")
        .trim_end_matches('/')
        .to_owned();
    let ref_one = server.url_for_host("a.test", "/one");
    let ref_two = server.url_for_host("a.test", "/two");

    let make = |path: &str, referer: &str| {
        let mut req = ResourceRequest::try_new(
            server.url_for_host("a.test", path),
            RequestDestination::Empty,
        )
        .unwrap();
        req.initiator = Some(origin.clone());
        req.referrer_policy = ReferrerPolicy::UnsafeUrl;
        req.trusted = Some(TrustedParams {
            top_frame_site: Some("http://a.test".to_owned()),
            frame_site: Some("http://a.test".to_owned()),
            initiator: Some(origin.clone()),
            referrer: Some(ref_url(referer)),
            ..TrustedParams::default()
        });
        req
    };

    assert!(
        !load(&network, make("/vary", &ref_one))
            .unwrap()
            .head
            .cache_state
            .is_cached()
    );
    assert!(
        load(&network, make("/vary", &ref_one))
            .unwrap()
            .head
            .cache_state
            .is_cached()
    );
    assert!(
        !load(&network, make("/vary", &ref_two))
            .unwrap()
            .head
            .cache_state
            .is_cached()
    );
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target == "/vary")
            .count(),
        2
    );

    // Without `Vary: Referer`, the second fetch hits cache yet reports `ref_two`.
    let first = load(&network, make("/plain", &ref_one)).unwrap();
    let second = load(&network, make("/plain", &ref_two)).unwrap();
    assert!(!first.head.cache_state.is_cached());
    assert!(second.head.cache_state.is_cached());
    assert_eq!(
        second.head.effective_referrer.as_deref(),
        Some(ref_two.as_str())
    );
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.target == "/plain")
            .count(),
        1
    );
}

#[test]
fn origin_header_respects_referrer_policy_for_non_cors_requests() {
    let server = server(&[(
        "/post",
        Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let network = network();
    let origin_a = server
        .url_for_host("a.test", "")
        .trim_end_matches('/')
        .to_owned();
    let url_a = server.url_for_host("a.test", "/post");
    let url_b = server.url_for_host("b.test", "/post");

    let send = |url: &str, mode: RequestMode, policy: ReferrerPolicy, initiator: &str| {
        let mut req = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
        req.method = "POST".to_owned();
        req.mode = mode;
        req.credentials = CredentialsMode::SameOrigin;
        req.initiator = Some(initiator.to_owned());
        req.referrer_policy = policy;
        load(&network, req).expect("post succeeds");
        last_request(&server, "POST", "/post")
            .header("origin")
            .map(str::to_owned)
    };

    // `no-cors` + `no-referrer` => `null` (same-origin and cross-origin).
    assert_eq!(
        send(
            &url_a,
            RequestMode::NoCors,
            ReferrerPolicy::NoReferrer,
            &origin_a
        )
        .as_deref(),
        Some("null")
    );
    assert_eq!(
        send(
            &url_b,
            RequestMode::NoCors,
            ReferrerPolicy::NoReferrer,
            &origin_a
        )
        .as_deref(),
        Some("null")
    );
    // `no-cors` + `same-origin` => actual origin for same-origin, `null` cross-origin.
    assert_eq!(
        send(
            &url_a,
            RequestMode::NoCors,
            ReferrerPolicy::SameOrigin,
            &origin_a
        )
        .as_deref(),
        Some(origin_a.as_str())
    );
    assert_eq!(
        send(
            &url_b,
            RequestMode::NoCors,
            ReferrerPolicy::SameOrigin,
            &origin_a
        )
        .as_deref(),
        Some("null")
    );
    // `cors` mode POST keeps actual origin even with `no-referrer` (same-origin & cross-origin).
    assert_eq!(
        send(
            &url_a,
            RequestMode::Cors,
            ReferrerPolicy::NoReferrer,
            &origin_a
        )
        .as_deref(),
        Some(origin_a.as_str())
    );
    assert_eq!(
        send(
            &url_b,
            RequestMode::Cors,
            ReferrerPolicy::NoReferrer,
            &origin_a
        )
        .as_deref(),
        Some(origin_a.as_str())
    );
    // `no-cors` downgrade (`https://` -> `http://`) under default policy => `null`.
    assert_eq!(
        send(
            &url_b,
            RequestMode::NoCors,
            ReferrerPolicy::StrictOriginWhenCrossOrigin,
            "https://a.test"
        )
        .as_deref(),
        Some("null")
    );
}

#[test]
fn data_url_computes_effective_referrer() {
    let network = network();
    let mut req =
        ResourceRequest::try_new("data:text/html,hi", RequestDestination::Document).unwrap();
    req.mode = RequestMode::Navigate;
    req.trusted = Some(TrustedParams {
        referrer: Some(ref_url("https://a.test/dir/page.html")),
        ..TrustedParams::default()
    });
    req.referrer_policy = ReferrerPolicy::Default;
    let resp = load(&network, req).expect("data url loads");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some("https://a.test/")
    );
}

#[test]
fn navigate_post_origin_header_and_redirects() {
    let srv = server(&[
        ("/ok", Route::ok("text/plain", "ok")),
        ("/r302", Route::redirect(302, "/ok")),
        ("/r303", Route::redirect(303, "/ok")),
    ]);
    let origin_a = srv
        .url_for_host("a.test", "")
        .trim_end_matches('/')
        .to_owned();
    let url_a = srv.url_for_host("a.test", "/ok");
    let url_b = srv.url_for_host("b.test", "/ok");
    let network = network();

    let send_nav = |method: &str,
                    url: &str,
                    initiator: Option<&str>,
                    policy: ReferrerPolicy|
     -> Option<String> {
        let mut req = ResourceRequest::try_new(url, RequestDestination::Document).unwrap();
        req.mode = RequestMode::Navigate;
        req.method = method.to_owned();
        req.referrer_policy = policy;
        if method == "POST" {
            req.headers.push((
                "content-type".to_owned(),
                "application/x-www-form-urlencoded".to_owned(),
            ));
            req.body = RequestBody::of([Upload::Data(BigBuffer::from_static(b"k=v"))]);
        }
        req.trusted = Some(TrustedParams {
            initiator: initiator.map(str::to_owned),
            ..TrustedParams::default()
        });
        load(&network, req).expect("nav request succeeds");
        let last = srv.requests().into_iter().last().expect("recorded");
        last.header("origin").map(str::to_owned)
    };

    // GET navigation omits `Origin`.
    assert_eq!(
        send_nav("GET", &url_a, Some(&origin_a), ReferrerPolicy::Default),
        None
    );
    // Same-origin and cross-origin POST carry initiator `Origin`.
    assert_eq!(
        send_nav("POST", &url_a, Some(&origin_a), ReferrerPolicy::Default).as_deref(),
        Some(origin_a.as_str())
    );
    assert_eq!(
        send_nav("POST", &url_b, Some(&origin_a), ReferrerPolicy::Default).as_deref(),
        Some(origin_a.as_str())
    );
    // Missing or opaque initiator sends `null`.
    assert_eq!(
        send_nav("POST", &url_b, None, ReferrerPolicy::Default).as_deref(),
        Some("null")
    );
    assert_eq!(
        send_nav("POST", &url_b, Some("null"), ReferrerPolicy::Default).as_deref(),
        Some("null")
    );
    // ReferrerPolicy masking: `no-referrer`, `same-origin`, and HTTPS -> HTTP downgrade.
    assert_eq!(
        send_nav("POST", &url_a, Some(&origin_a), ReferrerPolicy::NoReferrer).as_deref(),
        Some("null")
    );
    assert_eq!(
        send_nav("POST", &url_a, Some(&origin_a), ReferrerPolicy::SameOrigin).as_deref(),
        Some(origin_a.as_str())
    );
    assert_eq!(
        send_nav("POST", &url_b, Some(&origin_a), ReferrerPolicy::SameOrigin).as_deref(),
        Some("null")
    );
    assert_eq!(
        send_nav(
            "POST",
            &url_b,
            Some("https://a.test"),
            ReferrerPolicy::StrictOriginWhenCrossOrigin
        )
        .as_deref(),
        Some("null")
    );
    assert_eq!(
        send_nav(
            "POST",
            &url_b,
            Some("https://a.test"),
            ReferrerPolicy::UnsafeUrl
        )
        .as_deref(),
        Some("https://a.test")
    );

    // 302 and 303 convert POST -> GET and strip `Origin`, `content-type`, and body.
    for path in ["/r302", "/r303"] {
        let target = srv.url_for_host("a.test", path);
        assert_eq!(
            send_nav("POST", &target, Some(&origin_a), ReferrerPolicy::Default),
            None
        );
        let final_req = srv.requests().into_iter().last().expect("final hop");
        assert_eq!(final_req.method, "GET");
        assert_eq!(final_req.header("content-type"), None);
        assert!(final_req.body.is_empty());
    }

    // Separate server so 307 redirect targets match the exact bound port.
    let target_server = server(&[("/ok", Route::ok("text/plain", "ok"))]);
    let redir_c = target_server.url_for_host("c.test", "/ok");
    let redir_b = target_server.url_for_host("b.test", "/ok");
    let hop_server = server(&[
        ("/to-c", Route::redirect(307, &redir_c)),
        ("/to-b", Route::redirect(307, &redir_b)),
    ]);
    let hop_origin_a = hop_server
        .url_for_host("a.test", "")
        .trim_end_matches('/')
        .to_owned();

    // `a.test` -> `a.test/to-b` (307) -> `b.test/ok`: initiator == first hop, NOT tainted.
    let mut untainted = ResourceRequest::try_new(
        hop_server.url_for_host("a.test", "/to-b"),
        RequestDestination::Document,
    )
    .unwrap();
    untainted.mode = RequestMode::Navigate;
    untainted.method = "POST".to_owned();
    untainted.headers.push((
        "content-type".to_owned(),
        "application/x-www-form-urlencoded".to_owned(),
    ));
    untainted.body = RequestBody::of([Upload::Data(BigBuffer::from_static(b"k=1"))]);
    untainted.trusted = Some(TrustedParams {
        initiator: Some(hop_origin_a.clone()),
        ..TrustedParams::default()
    });
    load(&network, untainted).expect("untainted 307");
    let req1 = target_server.requests().into_iter().last().expect("req1");
    assert_eq!(req1.method, "POST");
    assert_eq!(req1.body, b"k=1");
    assert_eq!(req1.header("origin"), Some(hop_origin_a.as_str()));

    // `a.test` -> `b.test/to-c` (307) -> `c.test/ok`: cross-origin hop from non-initiator => TAINTED (`null`).
    let mut tainted = ResourceRequest::try_new(
        hop_server.url_for_host("b.test", "/to-c"),
        RequestDestination::Document,
    )
    .unwrap();
    tainted.mode = RequestMode::Navigate;
    tainted.method = "POST".to_owned();
    tainted.headers.push((
        "content-type".to_owned(),
        "application/x-www-form-urlencoded".to_owned(),
    ));
    tainted.body = RequestBody::of([Upload::Data(BigBuffer::from_static(b"k=2"))]);
    tainted.trusted = Some(TrustedParams {
        initiator: Some(hop_origin_a),
        ..TrustedParams::default()
    });
    load(&network, tainted).expect("tainted 307");
    let req2 = target_server.requests().into_iter().last().expect("req2");
    assert_eq!(req2.method, "POST");
    assert_eq!(req2.body, b"k=2");
    assert_eq!(req2.header("origin"), Some("null"));
}
