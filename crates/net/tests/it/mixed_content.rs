use std::sync::mpsc;
use std::time::Duration;

use net::test_server::{Route, TestServer};
use net::{
    CspReportUriRequest, HostMappingRules, LoadOptions, NetworkContext, NetworkContextParams,
    WebSocketOpenParams,
};
use protocol::network::{
    NetError, NetErrorCode, RedirectMode, ReferrerPolicy, RequestDestination, RequestMode,
    ResourceRequest, TrustedParams,
};
use protocol::websocket::WebSocketClientEvent;
use site::mixed_content::InsecureRequestPolicy;
use url::Url;

use crate::whole;

fn wpt_cert(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

fn network_with_mapping() -> NetworkContext {
    let mut params = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse(
            "MAP *.test 127.0.0.1, MAP *.localhost 127.0.0.1",
        )
        .unwrap(),
        ..Default::default()
    };
    params
        .add_trust_anchors_pem(&wpt_cert("cacert.pem"))
        .unwrap();
    NetworkContext::start(params).unwrap()
}

fn https_server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start_https(
        routes
            .iter()
            .map(|(path, route)| ((*path).to_owned(), route.clone()))
            .collect(),
        &wpt_cert("web-platform.test.pem"),
        &wpt_cert("web-platform.test.key"),
    )
    .expect("https test server starts")
}

fn http_server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| ((*path).to_owned(), route.clone()))
            .collect(),
    )
    .expect("http test server starts")
}

fn fetch_sync(
    network: &NetworkContext,
    request: ResourceRequest,
    options: LoadOptions,
) -> protocol::network::LoadResult {
    let (tx, rx) = mpsc::channel();
    whole::fetch_with_options(network, request, options, move |res| {
        let _ = tx.send(res);
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

#[test]
fn url_loader_blocks_mixed_content_when_context_prohibits_it() {
    let http = http_server(&[("/data", Route::ok("text/plain", "plain"))]);
    let https = https_server(&[("/data", Route::ok("text/plain", "tls"))]);
    let network = network_with_mapping();

    let insecure_url = http.url_for_host("remote.test", "/data");
    let localhost_url = http.url_for_host("sub.localhost", "/data");
    let loopback_url = http.url("/data");
    let https_url = https.url_for_host("web-platform.test", "/data");

    let blocked_req =
        ResourceRequest::try_new(insecure_url.clone(), RequestDestination::Empty).unwrap();
    let err = fetch_sync(
        &network,
        blocked_req,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            ..LoadOptions::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);
    assert!(
        http.requests().is_empty(),
        "blocked mixed content must not touch the network"
    );

    // Same URL succeeds when the requesting context does not prohibit mixed content.
    let allowed_req = ResourceRequest::try_new(insecure_url, RequestDestination::Empty).unwrap();
    let ok = fetch_sync(
        &network,
        allowed_req,
        LoadOptions {
            prohibits_mixed_security_contexts: false,
            ..LoadOptions::default()
        },
    )
    .unwrap();
    assert_eq!(ok.body.as_bytes().as_ref(), b"plain");

    // Trustworthy targets (localhost, loopback IP, HTTPS) are never blocked.
    for (url, expected) in [
        (localhost_url, b"plain".as_slice()),
        (loopback_url, b"plain".as_slice()),
        (https_url, b"tls".as_slice()),
    ] {
        let req = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
        let ok = fetch_sync(
            &network,
            req,
            LoadOptions {
                prohibits_mixed_security_contexts: true,
                ..LoadOptions::default()
            },
        )
        .unwrap();
        assert_eq!(ok.body.as_bytes().as_ref(), expected);
    }
}

#[test]
fn url_loader_autoupgrades_media_redirects_and_respects_exclusions() {
    let https = https_server(&[
        (
            "/pic.png",
            Route::ok("image/png", "PNGDATA").with_header("Access-Control-Allow-Origin", "*"),
        ),
        ("/script.js", Route::ok("text/javascript", "ok()")),
    ]);
    let https_port = Url::parse(&https.url("/")).unwrap().port().unwrap();
    let insecure_to_https_port = format!("http://web-platform.test:{https_port}/pic.png");
    let insecure_script_to_https_port = format!("http://web-platform.test:{https_port}/script.js");

    let redirector = https_server(&[
        (
            "/img-redir",
            Route::redirect(302, &insecure_to_https_port)
                .with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "/img-ip-redir",
            Route::redirect(302, "http://192.0.2.1/pic.png"),
        ),
        (
            "/script-redir",
            Route::redirect(302, &insecure_script_to_https_port),
        ),
    ]);
    let network = network_with_mapping();

    // 1. `no-cors` image, sound or video redirecting to non-IP HTTP autoupgrades to
    // HTTPS (preserving port).
    for destination in [
        RequestDestination::Image,
        RequestDestination::Audio,
        RequestDestination::Video,
    ] {
        let mut nocors = ResourceRequest::try_new(
            redirector.url_for_host("web-platform.test", "/img-redir"),
            destination,
        )
        .unwrap();
        nocors.mode = RequestMode::NoCors;
        nocors.redirect = RedirectMode::Follow;
        let res = fetch_sync(
            &network,
            nocors,
            LoadOptions {
                prohibits_mixed_security_contexts: true,
                ..LoadOptions::default()
            },
        )
        .unwrap();
        assert_eq!(res.body.as_bytes().as_ref(), b"PNGDATA");
        assert!(res.head.url.starts_with("https://web-platform.test:"));
    }

    // 2. `cors` image redirecting to HTTP ALSO autoupgrades per Mixed Content Level 2 §4.1.
    let mut img_cors = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/img-redir"),
        RequestDestination::Image,
    )
    .unwrap();
    img_cors.mode = RequestMode::Cors;
    img_cors.credentials = protocol::network::CredentialsMode::SameOrigin;
    img_cors.initiator = Some("https://web-platform.test".to_owned());
    let res = fetch_sync(
        &network,
        img_cors,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            ..LoadOptions::default()
        },
    )
    .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"PNGDATA");
    assert!(res.head.url.starts_with("https://web-platform.test:"));

    // 3. `block-all-mixed-content` does not disable Mixed Content Level 2 §4.1
    // image redirect autoupgrade (Level 2 §5).
    let mut img_bamc = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/img-redir"),
        RequestDestination::Image,
    )
    .unwrap();
    img_bamc.mode = RequestMode::NoCors;
    let res = fetch_sync(
        &network,
        img_bamc,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy: InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT,
            ..LoadOptions::default()
        },
    )
    .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"PNGDATA");
    assert!(res.head.url.starts_with("https://web-platform.test:"));

    // 4. Raw non-loopback IP redirect for `no-cors` image is NOT autoupgraded and is blocked.
    let mut img_ip = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/img-ip-redir"),
        RequestDestination::Image,
    )
    .unwrap();
    img_ip.mode = RequestMode::NoCors;
    let err = fetch_sync(
        &network,
        img_ip,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            ..LoadOptions::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);

    // 5. A redirect of what is no media (`Script`) is NOT autoupgraded by Mixed Content and is blocked.
    let script_req = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/script-redir"),
        RequestDestination::Script,
    )
    .unwrap();
    let err = fetch_sync(
        &network,
        script_req,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            ..LoadOptions::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);

    // 6. Explicit `upgrade_if_insecure` upgrades its redirect targets before next hop.
    let mut upgraded_script = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/script-redir"),
        RequestDestination::Script,
    )
    .unwrap();
    upgraded_script.upgrade_if_insecure = true;
    let res = fetch_sync(
        &network,
        upgraded_script,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            ..LoadOptions::default()
        },
    )
    .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"ok()");
    assert!(res.head.url.starts_with("https://web-platform.test:"));
}

#[test]
fn url_loader_runs_csp_redirect_check_before_mixed_content_blocking() {
    let redirector = https_server(&[(
        "/to-http",
        Route::redirect(302, "http://remote.test:8080/data"),
    )]);
    let network = network_with_mapping();

    let req = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/to-http"),
        RequestDestination::Empty,
    )
    .unwrap();
    let err = fetch_sync(
        &network,
        req,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            redirect_check: Some(Box::new(|next, _| {
                Err(NetError::new(NetErrorCode::BlockedByCsp, next.as_str()))
            })),
            ..LoadOptions::default()
        },
    )
    .unwrap_err();
    assert_eq!(
        err.code,
        NetErrorCode::BlockedByCsp,
        "CSP redirect check must precede Mixed Content blocking"
    );
}

#[test]
fn websocket_blocks_mixed_content_via_prohibits_flag_with_http_origin() {
    let network = network_with_mapping();
    let (tx, rx) = mpsc::channel();
    let _handle = network.connect_websocket(
        WebSocketOpenParams {
            socket_id: 1,
            url: Url::parse("ws://remote.test:8080/ws").unwrap(),
            protocols: Vec::new(),
            origin: Url::parse("http://insecure.test/").unwrap().origin(),
            top_frame_origin: None,
            prohibits_mixed_security_contexts: true,
            trusted: TrustedParams::default(),
        },
        Box::new(move |ev| {
            let _ = tx.send(ev);
        }),
    );
    let ev = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(
        matches!(
            ev,
            WebSocketClientEvent::Closed {
                failed: true,
                was_clean: false,
                code: 1006,
                ..
            }
        ),
        "expected mixed-content abnormal close, got {ev:?}"
    );
}

#[test]
fn csp_report_uri_respects_prohibits_mixed_security_contexts() {
    let http = http_server(&[("/collect", Route::ok("text/plain", "ok"))]);
    let network = network_with_mapping();
    let target = Url::parse(&http.url_for_host("remote.test", "/collect")).unwrap();
    let origin = Url::parse("https://web-platform.test/").unwrap().origin();

    // Blocked when context prohibits mixed security contexts.
    network.send_csp_report_uri(CspReportUriRequest {
        target_url: target.clone(),
        origin: origin.clone(),
        trusted: TrustedParams::default(),
        referrer_policy: ReferrerPolicy::Default,
        prohibits_mixed_security_contexts: true,
        payload: r#"{"csp-report":{"effective-directive":"frame-ancestors"}}"#.to_owned(),
    });
    std::thread::sleep(Duration::from_millis(200));
    assert!(
        http.requests().is_empty(),
        "insecure report-uri from mixed-prohibiting context must be blocked"
    );

    // Allowed when context does not prohibit mixed security contexts.
    network.send_csp_report_uri(CspReportUriRequest {
        target_url: target,
        origin,
        trusted: TrustedParams::default(),
        referrer_policy: ReferrerPolicy::Default,
        prohibits_mixed_security_contexts: false,
        payload: r#"{"csp-report":{"effective-directive":"frame-ancestors"}}"#.to_owned(),
    });
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while http.requests().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(http.requests().len(), 1);
    assert_eq!(http.requests()[0].method, "POST");
    assert_eq!(http.requests()[0].target, "/collect");
}

#[test]
fn upgrade_insecure_requests_navigation_header_and_vary_cache() {
    let http = http_server(&[
        ("/nav", Route::ok("text/html", "nav")),
        ("/redir", Route::redirect(302, "/nav")),
        (
            "/cors",
            Route::ok("text/plain", "cors")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Methods", "GET")
                .with_header("Access-Control-Allow-Headers", "X-Custom"),
        ),
        (
            "/vary",
            Route::ok("text/plain", "hit=1")
                .with_header("Cache-Control", "max-age=60")
                .with_header("Vary", "Upgrade-Insecure-Requests")
                .with_header("Access-Control-Allow-Origin", "*")
                .then(
                    Route::ok("text/plain", "hit=2")
                        .with_header("Cache-Control", "max-age=60")
                        .with_header("Vary", "Upgrade-Insecure-Requests")
                        .with_header("Access-Control-Allow-Origin", "*"),
                ),
        ),
    ]);
    let network = network_with_mapping();

    // 1. `RequestMode::Navigate` sends `Upgrade-Insecure-Requests: 1` on initial and redirect hops.
    let mut nav = ResourceRequest::try_new(
        http.url_for_host("remote.test", "/redir"),
        RequestDestination::Document,
    )
    .unwrap();
    nav.mode = RequestMode::Navigate;
    let res = fetch_sync(&network, nav, LoadOptions::default()).unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"nav");
    let nav_reqs = http.requests();
    assert_eq!(nav_reqs.len(), 2);
    for req in &nav_reqs {
        assert_eq!(
            req.header("upgrade-insecure-requests"),
            Some("1"),
            "Navigate hop {} must carry Upgrade-Insecure-Requests: 1",
            req.target
        );
    }

    // 2. Non-navigation `Cors` (including preflight `OPTIONS`) and `NoCors` requests
    // MUST NOT send `Upgrade-Insecure-Requests`.
    let mut cors_req = ResourceRequest::try_new(
        http.url_for_host("remote.test", "/cors"),
        RequestDestination::Empty,
    )
    .unwrap();
    cors_req.mode = RequestMode::Cors;
    cors_req.credentials = protocol::network::CredentialsMode::Omit;
    cors_req.initiator = Some("https://other.test".to_owned());
    cors_req.headers = vec![("X-Custom".to_owned(), "1".to_owned())];
    let ok = fetch_sync(&network, cors_req, LoadOptions::default()).unwrap();
    assert_eq!(ok.body.as_bytes().as_ref(), b"cors");

    let mut nocors_req = ResourceRequest::try_new(
        http.url_for_host("remote.test", "/nav"),
        RequestDestination::Image,
    )
    .unwrap();
    nocors_req.mode = RequestMode::NoCors;
    let _ = fetch_sync(&network, nocors_req, LoadOptions::default()).unwrap();

    for req in http.requests().iter().skip(2) {
        assert_eq!(
            req.header("upgrade-insecure-requests"),
            None,
            "non-Navigate {} {} must not carry Upgrade-Insecure-Requests",
            req.method,
            req.target
        );
    }

    // 3. HTTP cache honors `Vary: Upgrade-Insecure-Requests`: Navigate and Cors
    // get separate cache entries, while a second Navigate hits cache.
    let cache_trusted = Some(TrustedParams {
        top_frame_site: Some("http://remote.test".to_owned()),
        frame_site: Some("http://remote.test".to_owned()),
        ..TrustedParams::default()
    });
    let mut vary_nav = ResourceRequest::try_new(
        http.url_for_host("remote.test", "/vary"),
        RequestDestination::Document,
    )
    .unwrap();
    vary_nav.mode = RequestMode::Navigate;
    vary_nav.trusted = cache_trusted.clone();
    let r1 = fetch_sync(&network, vary_nav.clone(), LoadOptions::default()).unwrap();
    assert_eq!(r1.body.as_bytes().as_ref(), b"hit=1");

    let r2 = fetch_sync(&network, vary_nav, LoadOptions::default()).unwrap();
    assert_eq!(
        r2.body.as_bytes().as_ref(),
        b"hit=1",
        "second Navigate must hit the cached Vary entry"
    );

    let mut vary_cors = ResourceRequest::try_new(
        http.url_for_host("remote.test", "/vary"),
        RequestDestination::Empty,
    )
    .unwrap();
    vary_cors.mode = RequestMode::Cors;
    vary_cors.credentials = protocol::network::CredentialsMode::Omit;
    vary_cors.initiator = Some("https://other.test".to_owned());
    vary_cors.trusted = cache_trusted;
    let r3 = fetch_sync(&network, vary_cors, LoadOptions::default()).unwrap();
    assert_eq!(
        r3.body.as_bytes().as_ref(),
        b"hit=2",
        "Cors request without UIR header must not reuse Vary: Upgrade-Insecure-Requests cache entry"
    );
}

#[test]
fn upgrade_insecure_requests_redirect_navigations_set_and_trustworthy_skip() {
    use std::sync::{Arc, Mutex};

    use site::mixed_content::UpgradeInsecureNavigationHost;

    let http = http_server(&[
        ("/local", Route::ok("text/plain", "local-plain")),
        ("/other", Route::ok("text/plain", "other-plain")),
    ]);
    let https = https_server(&[
        ("/in-set", Route::ok("text/html", "upgraded-nav")),
        ("/sub-ok", Route::ok("text/plain", "upgraded-sub")),
    ]);
    let https_port = Url::parse(&https.url("/")).unwrap().port().unwrap();
    let redirector = https_server(&[
        (
            "/to-local",
            Route::redirect(302, &http.url_for_host("localhost", "/local")),
        ),
        (
            "/to-in-set",
            Route::redirect(
                302,
                &format!("http://web-platform.test:{https_port}/in-set"),
            ),
        ),
        (
            "/to-other",
            Route::redirect(302, &http.url_for_host("other.test", "/other")),
        ),
        (
            "/to-sub",
            Route::redirect(
                302,
                &format!("http://web-platform.test:{https_port}/sub-ok"),
            ),
        ),
    ]);
    let network = network_with_mapping();

    // 1. `upgrade_if_insecure: true` skips potentially trustworthy `http://localhost`
    // redirects and reports `pre_upgrade = None` to `RedirectCheck`.
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let seen_local = seen.clone();
    let mut local_req = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/to-local"),
        RequestDestination::Empty,
    )
    .unwrap();
    local_req.upgrade_if_insecure = true;
    let res = fetch_sync(
        &network,
        local_req,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy: InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
            redirect_check: Some(Box::new(move |next, pre| {
                seen_local
                    .lock()
                    .unwrap()
                    .push((next.to_string(), pre.map(ToString::to_string)));
                Ok(())
            })),
            ..LoadOptions::default()
        },
    )
    .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"local-plain");
    assert!(res.head.url.starts_with("http://localhost:"));
    assert_eq!(seen.lock().unwrap()[0].1, None);

    // 2. `upgrade_if_insecure: true` upgrades non-trustworthy subresource redirect
    // and passes `pre_upgrade = Some("http://...")` to `RedirectCheck`.
    let seen_sub = Arc::new(Mutex::new(Vec::<(String, Option<String>)>::new()));
    let seen_sub_cb = seen_sub.clone();
    let mut sub_req = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/to-sub"),
        RequestDestination::Empty,
    )
    .unwrap();
    sub_req.upgrade_if_insecure = true;
    let res = fetch_sync(
        &network,
        sub_req,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy: InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
            redirect_check: Some(Box::new(move |next, pre| {
                seen_sub_cb
                    .lock()
                    .unwrap()
                    .push((next.to_string(), pre.map(ToString::to_string)));
                Ok(())
            })),
            ..LoadOptions::default()
        },
    )
    .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"upgraded-sub");
    assert_eq!(
        seen_sub.lock().unwrap().as_slice(),
        [(
            format!("https://web-platform.test:{https_port}/sub-ok"),
            Some(format!("http://web-platform.test:{https_port}/sub-ok")),
        )]
    );

    // 3. `Navigate` redirect upgrades target matching `upgrade_insecure_navigations`
    // and sets `RedirectInfo::insecure_scheme_was_upgraded = true`.
    let nav_set: Arc<[UpgradeInsecureNavigationHost]> = vec![
        UpgradeInsecureNavigationHost::try_new("web-platform.test".to_owned(), Some(https_port))
            .unwrap(),
    ]
    .into();
    let mut nav_in = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/to-in-set"),
        RequestDestination::Document,
    )
    .unwrap();
    nav_in.mode = RequestMode::Navigate;
    let (done_tx, done_rx) = mpsc::channel();
    let (redir_tx, redir_rx) = mpsc::channel();
    let load = whole::fetch_with_options_at(
        &network,
        nav_in,
        LoadOptions {
            upgrade_insecure_navigations: Arc::clone(&nav_set),
            ..LoadOptions::default()
        },
        net::AtRedirects::Wait,
        move |info| {
            let _ = redir_tx.send(info);
        },
        move |res| {
            let _ = done_tx.send(res);
        },
    );
    let info = redir_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        info.new_url,
        format!("https://web-platform.test:{https_port}/in-set")
    );
    assert!(info.insecure_scheme_was_upgraded);
    load.follow_redirect();
    let res = done_rx
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"upgraded-nav");

    // 4. `Navigate` redirect to host NOT in `upgrade_insecure_navigations` stays HTTP
    // and sets `RedirectInfo::insecure_scheme_was_upgraded = false`.
    let mut nav_out = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/to-other"),
        RequestDestination::Document,
    )
    .unwrap();
    nav_out.mode = RequestMode::Navigate;
    let (done_tx, done_rx) = mpsc::channel();
    let (redir_tx, redir_rx) = mpsc::channel();
    let load = whole::fetch_with_options_at(
        &network,
        nav_out,
        LoadOptions {
            upgrade_insecure_navigations: nav_set,
            ..LoadOptions::default()
        },
        net::AtRedirects::Wait,
        move |info| {
            let _ = redir_tx.send(info);
        },
        move |res| {
            let _ = done_tx.send(res);
        },
    );
    let info = redir_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(info.new_url.starts_with("http://other.test:"));
    assert!(!info.insecure_scheme_was_upgraded);
    load.follow_redirect();
    let res = done_rx
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"other-plain");
}
