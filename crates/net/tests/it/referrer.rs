//! `Referer` header, `Referrer-Policy` redirect overrides, monotonic redirect
//! stripping, CORS preflight `Referer`, `Vary: Referer` cache keying, `Origin`
//! masking under restrictive referrer policies, and `effective_referrer`
//! end-to-end through `NetworkService`.

use std::collections::HashMap;
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Request, Route, TestServer};
use net::{HostMappingRules, NetworkContext, NetworkContextParams};
use protocol::network::{
    CredentialsMode, LoadResult, RedirectMode, ReferrerPolicy, RequestDestination, RequestMode,
    ResourceRequest, TrustedParams,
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
    network.fetch(request, move |result| {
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
    let mut fallback = ResourceRequest::new(
        server.url_for_host("a.test", "/ok"),
        RequestDestination::Empty,
    );
    fallback.initiator = Some(src_origin.clone());
    fallback.referrer = Some(src_url.clone());
    fallback.trusted = Some(TrustedParams {
        initiator: Some(src_origin.clone()),
        referrer_policy: ReferrerPolicy::Origin,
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
    let mut overridden = ResourceRequest::new(
        server.url_for_host("b.test", "/ok"),
        RequestDestination::Empty,
    );
    overridden.mode = RequestMode::Cors;
    overridden.credentials = CredentialsMode::SameOrigin;
    overridden.initiator = Some(src_origin.clone());
    overridden.referrer = Some(src_url);
    overridden.referrer_policy = ReferrerPolicy::UnsafeUrl;
    overridden.trusted = Some(TrustedParams {
        initiator: Some(src_origin),
        referrer_policy: ReferrerPolicy::NoReferrer,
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
    let mut r1 = ResourceRequest::new(
        redir_server.url_for_host("a.test", "/to-a-unsafe"),
        RequestDestination::Empty,
    );
    r1.mode = RequestMode::Cors;
    r1.credentials = CredentialsMode::SameOrigin;
    r1.initiator = Some(origin_a.clone());
    r1.referrer = Some(full_a.clone());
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
    let mut r2 = ResourceRequest::new(
        redir_server.url_for_host("a.test", "/to-b-unsafe"),
        RequestDestination::Empty,
    );
    r2.mode = RequestMode::Cors;
    r2.credentials = CredentialsMode::SameOrigin;
    r2.initiator = Some(origin_a.clone());
    r2.referrer = Some(full_a.clone());
    r2.referrer_policy = ReferrerPolicy::SameOrigin;
    let resp = load(&network, r2).expect("r2");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(full_a.as_str())
    );

    // 3. Hop 1 omits (`NoReferrer`); redirect's `unsafe-url` stays omitted.
    let mut r3 = ResourceRequest::new(
        redir_server.url_for_host("a.test", "/to-a-unsafe"),
        RequestDestination::Empty,
    );
    r3.mode = RequestMode::Cors;
    r3.credentials = CredentialsMode::SameOrigin;
    r3.initiator = Some(origin_a.clone());
    r3.referrer = Some(full_a.clone());
    r3.referrer_policy = ReferrerPolicy::NoReferrer;
    let resp = load(&network, r3).expect("r3");
    assert_eq!(resp.head.effective_referrer, None);
    assert_eq!(
        last_request(&target_server, "GET", "/final").header("referer"),
        None
    );

    // 4. Hop 1 keeps full (`UnsafeUrl`); redirect's `no-referrer` strips hop 2.
    let mut r4 = ResourceRequest::new(
        redir_server.url_for_host("a.test", "/to-a-none"),
        RequestDestination::Empty,
    );
    r4.mode = RequestMode::Cors;
    r4.credentials = CredentialsMode::SameOrigin;
    r4.initiator = Some(origin_a.clone());
    r4.referrer = Some(full_a.clone());
    r4.referrer_policy = ReferrerPolicy::UnsafeUrl;
    let resp = load(&network, r4).expect("r4");
    assert_eq!(resp.head.effective_referrer, None);

    // 5. Invalid redirect `Referrer-Policy` header preserves prior policy.
    let mut r5 = ResourceRequest::new(
        redir_server.url_for_host("a.test", "/to-a-invalid"),
        RequestDestination::Empty,
    );
    r5.mode = RequestMode::Cors;
    r5.credentials = CredentialsMode::SameOrigin;
    r5.initiator = Some(origin_a.clone());
    r5.referrer = Some(full_a.clone());
    r5.referrer_policy = ReferrerPolicy::UnsafeUrl;
    let resp = load(&network, r5).expect("r5");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some(full_a.as_str())
    );

    // 6. Manual redirect preserves `effective_referrer` from the first hop.
    let mut r6 = ResourceRequest::new(
        redir_server.url_for_host("a.test", "/to-a-plain"),
        RequestDestination::Empty,
    );
    r6.redirect = RedirectMode::Manual;
    r6.credentials = CredentialsMode::SameOrigin;
    r6.initiator = Some(origin_a);
    r6.referrer = Some(full_a.clone());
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

    let mut req = ResourceRequest::new(
        server.url_for_host("b.test", "/api"),
        RequestDestination::Empty,
    );
    req.mode = RequestMode::Cors;
    req.credentials = CredentialsMode::SameOrigin;
    req.headers = vec![("x-custom".to_owned(), "1".to_owned())];
    req.initiator = Some(origin_a.clone());
    req.referrer = Some(full_a.clone());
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

    let mut no_ref = ResourceRequest::new(
        server.url_for_host("b.test", "/api"),
        RequestDestination::Empty,
    );
    no_ref.mode = RequestMode::Cors;
    no_ref.credentials = CredentialsMode::SameOrigin;
    no_ref.headers = vec![("x-custom".to_owned(), "1".to_owned())];
    no_ref.initiator = Some(origin_a);
    no_ref.referrer = Some(full_a);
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
        let mut req = ResourceRequest::new(
            server.url_for_host("a.test", path),
            RequestDestination::Empty,
        );
        req.initiator = Some(origin.clone());
        req.referrer = Some(referer.to_owned());
        req.referrer_policy = ReferrerPolicy::UnsafeUrl;
        req.trusted = Some(TrustedParams {
            top_frame_site: Some("http://a.test".to_owned()),
            frame_site: Some("http://a.test".to_owned()),
            initiator: Some(origin.clone()),
            ..TrustedParams::default()
        });
        req
    };

    assert!(
        !load(&network, make("/vary", &ref_one))
            .unwrap()
            .head
            .was_fetched_via_cache
    );
    assert!(
        load(&network, make("/vary", &ref_one))
            .unwrap()
            .head
            .was_fetched_via_cache
    );
    assert!(
        !load(&network, make("/vary", &ref_two))
            .unwrap()
            .head
            .was_fetched_via_cache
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
    assert!(!first.head.was_fetched_via_cache);
    assert!(second.head.was_fetched_via_cache);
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
        let mut req = ResourceRequest::new(url, RequestDestination::Empty);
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
    let mut req = ResourceRequest::new("data:text/html,hi", RequestDestination::Document);
    req.mode = RequestMode::Navigate;
    req.referrer = Some("https://a.test/dir/page.html".to_owned());
    req.referrer_policy = ReferrerPolicy::Default;
    let resp = load(&network, req).expect("data url loads");
    assert_eq!(
        resp.head.effective_referrer.as_deref(),
        Some("https://a.test/")
    );
}
