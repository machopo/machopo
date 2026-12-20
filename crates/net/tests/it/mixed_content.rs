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
fn url_loader_autoupgrades_nocors_image_redirects_and_respects_exclusions() {
    let https = https_server(&[
        ("/pic.png", Route::ok("image/png", "PNGDATA")),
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

    // 1. `no-cors` image redirecting to non-IP HTTP autoupgrades to HTTPS (preserving port).
    let mut img_nocors = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/img-redir"),
        RequestDestination::Image,
    )
    .unwrap();
    img_nocors.mode = RequestMode::NoCors;
    img_nocors.redirect = RedirectMode::Follow;
    let res = fetch_sync(
        &network,
        img_nocors,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            ..LoadOptions::default()
        },
    )
    .unwrap();
    assert_eq!(res.body.as_bytes().as_ref(), b"PNGDATA");
    assert!(res.head.url.starts_with("https://web-platform.test:"));

    // 2. `cors` image redirecting to HTTP is NOT autoupgraded and is blocked.
    let mut img_cors = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/img-redir"),
        RequestDestination::Image,
    )
    .unwrap();
    img_cors.mode = RequestMode::Cors;
    img_cors.credentials = protocol::network::CredentialsMode::SameOrigin;
    img_cors.initiator = Some("https://web-platform.test".to_owned());
    let err = fetch_sync(
        &network,
        img_cors,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            ..LoadOptions::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);

    // 3. `block-all-mixed-content` disables `no-cors` image redirect autoupgrade.
    let mut img_blocked = ResourceRequest::try_new(
        redirector.url_for_host("web-platform.test", "/img-redir"),
        RequestDestination::Image,
    )
    .unwrap();
    img_blocked.mode = RequestMode::NoCors;
    let err = fetch_sync(
        &network,
        img_blocked,
        LoadOptions {
            prohibits_mixed_security_contexts: true,
            insecure_requests_policy: InsecureRequestPolicy::BLOCK_ALL_MIXED_CONTENT,
            ..LoadOptions::default()
        },
    )
    .unwrap_err();
    assert_eq!(err.code, NetErrorCode::BlockedByMixedContent);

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

    // 5. Non-image (`Script`) redirect is NOT autoupgraded by Mixed Content and is blocked.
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

    // 6. Explicit `upgrade_if_insecure` upgrades non-image redirect targets before next hop.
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
            redirect_check: Some(Box::new(|next| {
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
