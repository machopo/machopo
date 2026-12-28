//! End-to-end HTTP Strict Transport Security (HSTS, RFC 6797) integration
//! tests through `NetworkService`:
//! - HTTPS `Strict-Transport-Security` storage, synthetic `307 Internal
//!   Redirect` (`Non-Authoritative-Reason: HSTS`, `Cross-Origin-Resource-Policy:
//!   cross-origin`), `POST` + `UploadBody` preservation, `Referer` preservation
//!   across `https:` -> `http:` -> HSTS `307` -> `https:`, COEP `require-corp`
//!   interoperability, CORS first-party cross-origin upgrade without tainting
//!   `Origin`, and `RedirectMode::{Manual, Error}` behavior;
//! - `includeSubDomains`, `max-age=0` removal, plaintext HTTP / cached
//!   (`from_cache`) responses ignored, 401 Basic retry STS honored, and
//!   `Clear-Site-Data` / `clear_http_cache` immunity;
//! - anti-supercookie policy blocking cross-site third-party writes/upgrades
//!   and `A -> B -> A` nested cross-site-ancestor frames while allowing
//!   top-level navigations and first-party same-site requests;
//! - SQLite `TransportSecurity` lazy creation (no file until first write),
//!   hashed-host privacy (no plaintext hostname bytes on disk), persistence
//!   across `NetworkContext` restart, and WebSocket `ws:` -> `wss:` upgrade
//!   (with cross-site `ws:` blocked).

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use bytes::Bytes;
use futures_util::{SinkExt as _, StreamExt as _};
use net::test_server::{Route, TestServer};
use net::{
    AtRedirects, HostMappingRules, LoadOptions, NetworkContext, NetworkContextParams, UploadBody,
    UploadBodyPart, WebSocketOpenParams,
};
use protocol::network::{
    CredentialsMode, CrossOriginEmbedderPolicy, LoadResult, NetErrorCode, RedirectMode,
    ReferrerPolicy, RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};
use protocol::websocket::{WebSocketClientEvent, WebSocketMessageKind};
use rustls::pki_types::pem::PemObject as _;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::Message as WsMessage;
use url::Url;

use crate::whole;

fn wpt_cert(name: &str) -> Vec<u8> {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../../third_party/wpt/tools/certs")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()))
}

fn network_params(data_directory: Option<PathBuf>) -> NetworkContextParams {
    let mut params = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1").unwrap(),
        data_directory,
        ..Default::default()
    };
    params
        .add_trust_anchors_pem(&wpt_cert("cacert.pem"))
        .unwrap();
    params
}

fn network_in_memory() -> NetworkContext {
    NetworkContext::start(network_params(None)).unwrap()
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

fn main_nav_trusted(referrer: Option<&str>) -> TrustedParams {
    TrustedParams {
        is_main_frame_navigation: true,
        referrer: referrer.and_then(protocol::network::sanitize_referrer_url),
        referrer_policy: ReferrerPolicy::StrictOriginWhenCrossOrigin,
        ..TrustedParams::default()
    }
}

fn first_party_trusted(site: &str, embedder: CrossOriginEmbedderPolicy) -> TrustedParams {
    TrustedParams {
        site_for_cookies: Some(site.to_owned()),
        top_frame_site: Some(site.to_owned()),
        frame_site: Some(site.to_owned()),
        initiator: Some(site.to_owned()),
        is_main_frame_navigation: false,
        embedder_policy: embedder,
        ..TrustedParams::default()
    }
}

fn fetch_sync(
    network: &NetworkContext,
    request: ResourceRequest,
    options: LoadOptions,
) -> LoadResult {
    let (tx, rx) = mpsc::channel();
    whole::fetch_with_options(network, request, options, move |res| {
        let _ = tx.send(res);
    });
    rx.recv_timeout(Duration::from_secs(10)).unwrap()
}

fn temp_profile_dir(label: &str) -> PathBuf {
    let unique = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "machopo-hsts-it-{label}-{}-{unique}",
        std::process::id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn hsts_upgrades_http_via_synthetic_307_preserves_post_body_referer_coep_and_cors() {
    let https = https_server(&[
        (
            "/enable",
            Route::ok("text/plain", "enabled")
                .with_header("Strict-Transport-Security", "max-age=3600"),
        ),
        ("POST /submit", Route::ok("text/plain", "submitted")),
        (
            "/coep-img",
            Route::ok("text/plain", "img-ok")
                .with_header("Cross-Origin-Resource-Policy", "cross-origin"),
        ),
        (
            "/cors-data",
            Route::ok("text/plain", "cors-ok").with_header(
                "Access-Control-Allow-Origin",
                "http://www1.web-platform.test",
            ),
        ),
    ]);
    let https_port = Url::parse(&https.url("/")).unwrap().port().unwrap();
    let network = network_in_memory();

    // Prime HSTS for `web-platform.test` via a top-level HTTPS navigation.
    let mut enable_req = ResourceRequest::try_new(
        https.url_for_host("web-platform.test", "/enable"),
        RequestDestination::Document,
    )
    .unwrap();
    enable_req.mode = RequestMode::Navigate;
    enable_req.trusted = Some(main_nav_trusted(None));
    assert_eq!(
        fetch_sync(&network, enable_req, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"enabled"
    );

    // 1. `POST` to `http://web-platform.test:{port}/submit` with an `https:`
    // referrer triggers a synthetic `307 Internal Redirect`, preserving the
    // `POST` method, body bytes, and `Referer` on the upgraded `https:` hop.
    let http_submit = format!("http://web-platform.test:{https_port}/submit");
    let expected_https_submit = format!("https://web-platform.test:{https_port}/submit");
    let referrer_url = format!("https://web-platform.test:{https_port}/from/page?q=1");
    let mut post_req =
        ResourceRequest::try_new(http_submit.clone(), RequestDestination::Document).unwrap();
    post_req.method = "POST".to_owned();
    post_req.mode = RequestMode::Navigate;
    post_req.headers = vec![("content-type".to_owned(), "text/plain".to_owned())];
    post_req.trusted = Some(main_nav_trusted(Some(&referrer_url)));

    let (redir_tx, redir_rx) = mpsc::channel();
    let (done_tx, done_rx) = mpsc::channel();
    let upload = UploadBody::from_parts(vec![UploadBodyPart::Bytes(Bytes::from_static(
        b"secret-payload",
    ))]);
    let handle = whole::fetch_with_options_at(
        &network,
        post_req,
        LoadOptions {
            upload_body: upload,
            ..LoadOptions::default()
        },
        AtRedirects::Wait,
        move |info| {
            let _ = redir_tx.send(info);
        },
        move |res| {
            let _ = done_tx.send(res);
        },
    );

    let redirect = redir_rx.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(redirect.response.status, 307);
    assert_eq!(redirect.response.status_text, "Internal Redirect");
    assert_eq!(redirect.new_url, expected_https_submit);
    assert_eq!(redirect.new_method, "POST");
    assert_eq!(
        redirect
            .response
            .headers
            .iter()
            .find(|(n, _)| n == "non-authoritative-reason")
            .map(|(_, v)| v.as_str()),
        Some("HSTS")
    );
    assert_eq!(
        redirect
            .response
            .headers
            .iter()
            .find(|(n, _)| n == "cross-origin-resource-policy")
            .map(|(_, v)| v.as_str()),
        Some("cross-origin")
    );
    handle.follow_redirect();

    let post_res = done_rx
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .unwrap();
    assert_eq!(post_res.head.url, expected_https_submit);
    assert!(post_res.head.redirected);
    assert_eq!(post_res.body.as_bytes().as_ref(), b"submitted");

    let recorded_post = https
        .requests()
        .into_iter()
        .find(|r| r.method == "POST" && r.target == "/submit")
        .expect("upgraded POST must reach HTTPS server");
    assert_eq!(recorded_post.body, b"secret-payload");
    assert_eq!(
        recorded_post.header("referer"),
        Some(referrer_url.as_str()),
        "HTTPS referrer must not be stripped by the synthetic http: hop"
    );

    // 2. First-party `no-cors` subresource under `COEP: require-corp` is not
    // blocked by the synthetic 307 hop.
    let mut coep_req = ResourceRequest::try_new(
        format!("http://web-platform.test:{https_port}/coep-img"),
        RequestDestination::Image,
    )
    .unwrap();
    coep_req.mode = RequestMode::NoCors;
    coep_req.initiator = Some("http://www1.web-platform.test".to_owned());
    coep_req.trusted = Some(first_party_trusted(
        "http://www1.web-platform.test",
        CrossOriginEmbedderPolicy::RequireCorp,
    ));
    let coep_res = fetch_sync(&network, coep_req, LoadOptions::default()).unwrap();
    assert_eq!(coep_res.head.status, 200);
    assert!(coep_res.head.url.starts_with("https://web-platform.test:"));

    // 3. First-party cross-origin CORS fetch (`http://www1.web-platform.test` ->
    // `http://web-platform.test`) upgrades without failing CORS on the synthetic
    // 307 and without tainting `Origin` to `"null"`.
    let mut cors_req = ResourceRequest::try_new(
        format!("http://web-platform.test:{https_port}/cors-data"),
        RequestDestination::Empty,
    )
    .unwrap();
    cors_req.mode = RequestMode::Cors;
    cors_req.credentials = CredentialsMode::SameOrigin;
    cors_req.initiator = Some("http://www1.web-platform.test".to_owned());
    cors_req.trusted = Some(first_party_trusted(
        "http://www1.web-platform.test",
        CrossOriginEmbedderPolicy::UnsafeNone,
    ));
    let cors_res = fetch_sync(&network, cors_req, LoadOptions::default()).unwrap();
    assert_eq!(cors_res.body.as_bytes().as_ref(), b"cors-ok");
    let recorded_cors = https
        .requests()
        .into_iter()
        .find(|r| r.target == "/cors-data")
        .expect("upgraded CORS fetch reaches HTTPS");
    assert_eq!(
        recorded_cors.header("origin"),
        Some("http://www1.web-platform.test")
    );

    // 4. `RedirectMode::Manual` returns the synthetic 307 response directly,
    // and `RedirectMode::Error` rejects it with `Failed`.
    let mut manual_req =
        ResourceRequest::try_new(http_submit.clone(), RequestDestination::Empty).unwrap();
    manual_req.redirect = RedirectMode::Manual;
    manual_req.trusted = Some(main_nav_trusted(None));
    let manual_res = fetch_sync(&network, manual_req, LoadOptions::default()).unwrap();
    assert_eq!(manual_res.head.status, 307);
    assert_eq!(manual_res.head.status_text, "Internal Redirect");

    let mut err_req = ResourceRequest::try_new(http_submit, RequestDestination::Empty).unwrap();
    err_req.redirect = RedirectMode::Error;
    err_req.trusted = Some(main_nav_trusted(None));
    let err = fetch_sync(&network, err_req, LoadOptions::default()).unwrap_err();
    assert_eq!(err.code, NetErrorCode::Failed);
}

#[test]
fn hsts_include_subdomains_max_age_zero_cache_plaintext_401_and_clear_site_data() {
    let https = https_server(&[
        (
            "/cached-sts",
            Route::ok("text/plain", "cached")
                .with_header("Cache-Control", "max-age=3600")
                .with_header(
                    "Strict-Transport-Security",
                    "max-age=3600; includeSubDomains",
                ),
        ),
        ("/sub", Route::ok("text/plain", "sub-tls")),
        (
            "/disable",
            Route::ok("text/plain", "disabled")
                .with_header("Strict-Transport-Security", "max-age=0"),
        ),
        (
            "/clear-site",
            Route::ok("text/plain", "cleared").with_header("Clear-Site-Data", "\"*\""),
        ),
        (
            "/auth",
            Route::new(401, "unauthorized")
                .with_header("WWW-Authenticate", "Basic realm=\"hsts\"")
                .then(
                    Route::ok("text/plain", "authed")
                        .with_header("Strict-Transport-Security", "max-age=3600"),
                ),
        ),
    ]);
    let https_port = Url::parse(&https.url("/")).unwrap().port().unwrap();
    let plain = http_server(&[
        (
            "/plain-sts",
            Route::ok("text/plain", "plain")
                .with_header("Strict-Transport-Security", "max-age=3600"),
        ),
        ("/sub", Route::ok("text/plain", "sub-plain")),
    ]);
    let plain_port = Url::parse(&plain.url("/")).unwrap().port().unwrap();
    let network = network_in_memory();

    // 1. Plaintext HTTP `Strict-Transport-Security` is ignored (RFC 6797 §8.1).
    let mut plain_req = ResourceRequest::try_new(
        plain.url_for_host("web-platform.test", "/plain-sts"),
        RequestDestination::Document,
    )
    .unwrap();
    plain_req.mode = RequestMode::Navigate;
    plain_req.trusted = Some(main_nav_trusted(None));
    assert_eq!(
        fetch_sync(&network, plain_req, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"plain"
    );
    let mut check_plain = ResourceRequest::try_new(
        format!("http://web-platform.test:{plain_port}/sub"),
        RequestDestination::Document,
    )
    .unwrap();
    check_plain.mode = RequestMode::Navigate;
    check_plain.trusted = Some(main_nav_trusted(None));
    assert_eq!(
        fetch_sync(&network, check_plain.clone(), LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"sub-plain"
    );

    // 2. HTTPS `/cached-sts` sets `includeSubDomains`: subdomain upgrades.
    let mut cached_req = ResourceRequest::try_new(
        https.url_for_host("web-platform.test", "/cached-sts"),
        RequestDestination::Document,
    )
    .unwrap();
    cached_req.mode = RequestMode::Navigate;
    cached_req.trusted = Some(main_nav_trusted(None));
    let first = fetch_sync(&network, cached_req.clone(), LoadOptions::default()).unwrap();
    assert!(!first.head.cache_state.is_cached());

    let mut sub_req = ResourceRequest::try_new(
        format!("http://www1.web-platform.test:{https_port}/sub"),
        RequestDestination::Document,
    )
    .unwrap();
    sub_req.mode = RequestMode::Navigate;
    sub_req.trusted = Some(main_nav_trusted(None));
    let sub_res = fetch_sync(&network, sub_req, LoadOptions::default()).unwrap();
    assert_eq!(sub_res.body.as_bytes().as_ref(), b"sub-tls");
    assert!(
        sub_res
            .head
            .url
            .starts_with("https://www1.web-platform.test:")
    );

    // 3. `Clear-Site-Data: "*"` and `clear_http_cache` must NOT clear HSTS.
    let mut csd_req = ResourceRequest::try_new(
        https.url_for_host("web-platform.test", "/clear-site"),
        RequestDestination::Document,
    )
    .unwrap();
    csd_req.mode = RequestMode::Navigate;
    csd_req.trusted = Some(main_nav_trusted(None));
    assert!(fetch_sync(&network, csd_req, LoadOptions::default()).is_ok());

    let (cleared_tx, cleared_rx) = mpsc::channel();
    network.clear_http_cache(move || {
        let _ = cleared_tx.send(());
    });
    cleared_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    // Still upgraded after `Clear-Site-Data` and `clear_http_cache`.
    let mut still_req = ResourceRequest::try_new(
        format!("http://web-platform.test:{https_port}/sub"),
        RequestDestination::Document,
    )
    .unwrap();
    still_req.mode = RequestMode::Navigate;
    still_req.trusted = Some(main_nav_trusted(None));
    assert_eq!(
        fetch_sync(&network, still_req, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"sub-tls"
    );

    // Re-populate HTTP cache with `/cached-sts`, then remove HSTS with
    // `max-age=0`, then re-fetch `/cached-sts` from HTTP cache: the cached
    // response (`from_cache == true`) must NOT resurrect HSTS!
    let fresh = fetch_sync(&network, cached_req.clone(), LoadOptions::default()).unwrap();
    assert!(!fresh.head.cache_state.is_cached());

    let mut disable_req = ResourceRequest::try_new(
        https.url_for_host("web-platform.test", "/disable"),
        RequestDestination::Document,
    )
    .unwrap();
    disable_req.mode = RequestMode::Navigate;
    disable_req.trusted = Some(main_nav_trusted(None));
    assert!(fetch_sync(&network, disable_req, LoadOptions::default()).is_ok());

    let from_cache = fetch_sync(&network, cached_req, LoadOptions::default()).unwrap();
    assert!(from_cache.head.cache_state.is_cached());

    // HSTS must remain disabled (request hits plain HTTP server cleanly).
    assert_eq!(
        fetch_sync(&network, check_plain, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"sub-plain"
    );

    // 4. `Strict-Transport-Security` returned on a 401 Basic auth retry
    // response is processed and activates HSTS.
    let mut auth_req = ResourceRequest::try_new(
        format!("https://user:pass@web-platform.test:{https_port}/auth"),
        RequestDestination::Document,
    )
    .unwrap();
    auth_req.mode = RequestMode::Navigate;
    auth_req.trusted = Some(main_nav_trusted(None));
    let auth_res = fetch_sync(&network, auth_req, LoadOptions::default()).unwrap();
    assert_eq!(auth_res.body.as_bytes().as_ref(), b"authed");

    let mut post_auth = ResourceRequest::try_new(
        format!("http://web-platform.test:{https_port}/sub"),
        RequestDestination::Document,
    )
    .unwrap();
    post_auth.mode = RequestMode::Navigate;
    post_auth.trusted = Some(main_nav_trusted(None));
    assert_eq!(
        fetch_sync(&network, post_auth, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"sub-tls"
    );
}

#[test]
fn hsts_anti_supercookie_blocks_third_party_writes_upgrades_and_aba_frames() {
    let https = https_server(&[
        (
            "/set",
            Route::ok("text/plain", "set-ok")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Strict-Transport-Security", "max-age=3600"),
        ),
        ("/check", Route::ok("text/plain", "tls-check")),
    ]);
    let https_port = Url::parse(&https.url("/")).unwrap().port().unwrap();
    let plain = http_server(&[("/check", Route::ok("text/plain", "plain-check"))]);
    let plain_port = Url::parse(&plain.url("/")).unwrap().port().unwrap();
    let network = network_in_memory();

    // 1. Third-party subresource on `web-platform.test` fetching
    // `https://not-web-platform.test/set` must NOT store HSTS.
    let mut third_party_write = ResourceRequest::try_new(
        https.url_for_host("not-web-platform.test", "/set"),
        RequestDestination::Empty,
    )
    .unwrap();
    third_party_write.mode = RequestMode::Cors;
    third_party_write.credentials = CredentialsMode::SameOrigin;
    third_party_write.initiator = Some("http://web-platform.test".to_owned());
    third_party_write.trusted = Some(first_party_trusted(
        "http://web-platform.test",
        CrossOriginEmbedderPolicy::UnsafeNone,
    ));
    assert_eq!(
        fetch_sync(&network, third_party_write, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"set-ok"
    );

    // Top-level navigation to `http://not-web-platform.test:{plain_port}/check`
    // stays HTTP because the third-party write was ignored.
    let mut top_plain = ResourceRequest::try_new(
        format!("http://not-web-platform.test:{plain_port}/check"),
        RequestDestination::Document,
    )
    .unwrap();
    top_plain.mode = RequestMode::Navigate;
    top_plain.trusted = Some(main_nav_trusted(None));
    assert_eq!(
        fetch_sync(&network, top_plain, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"plain-check"
    );

    // 2. Top-level main-frame navigation to `https://not-web-platform.test/set`
    // DOES store HSTS.
    let mut top_set = ResourceRequest::try_new(
        https.url_for_host("not-web-platform.test", "/set"),
        RequestDestination::Document,
    )
    .unwrap();
    top_set.mode = RequestMode::Navigate;
    top_set.trusted = Some(main_nav_trusted(None));
    assert!(fetch_sync(&network, top_set, LoadOptions::default()).is_ok());

    // 3. Cross-site third-party iframe on `web-platform.test` requesting
    // `http://not-web-platform.test:{plain_port}/check` must NOT be upgraded.
    let mut third_party_iframe = ResourceRequest::try_new(
        format!("http://not-web-platform.test:{plain_port}/check"),
        RequestDestination::Iframe,
    )
    .unwrap();
    third_party_iframe.mode = RequestMode::Navigate;
    third_party_iframe.trusted = Some(first_party_trusted(
        "http://web-platform.test",
        CrossOriginEmbedderPolicy::UnsafeNone,
    ));
    assert_eq!(
        fetch_sync(&network, third_party_iframe, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"plain-check"
    );

    // 4. `A -> B -> A` nested cross-site-ancestor frame (`site_for_cookies: None`)
    // requesting `http://not-web-platform.test:{plain_port}/check` must NOT upgrade.
    let mut aba_req = ResourceRequest::try_new(
        format!("http://not-web-platform.test:{plain_port}/check"),
        RequestDestination::Iframe,
    )
    .unwrap();
    aba_req.mode = RequestMode::Navigate;
    aba_req.trusted = Some(TrustedParams {
        site_for_cookies: None,
        top_frame_site: Some("http://not-web-platform.test".to_owned()),
        is_main_frame_navigation: false,
        ..TrustedParams::default()
    });
    assert_eq!(
        fetch_sync(&network, aba_req, LoadOptions::default())
            .unwrap()
            .body
            .as_bytes()
            .as_ref(),
        b"plain-check"
    );

    // 5. First-party same-site subresource on `not-web-platform.test` DOES upgrade.
    let mut first_party_sub = ResourceRequest::try_new(
        format!("http://not-web-platform.test:{https_port}/check"),
        RequestDestination::Script,
    )
    .unwrap();
    first_party_sub.mode = RequestMode::NoCors;
    first_party_sub.initiator = Some("http://www1.not-web-platform.test".to_owned());
    first_party_sub.trusted = Some(first_party_trusted(
        "http://www1.not-web-platform.test",
        CrossOriginEmbedderPolicy::UnsafeNone,
    ));
    let upgraded = fetch_sync(&network, first_party_sub, LoadOptions::default()).unwrap();
    assert_eq!(upgraded.body.as_bytes().as_ref(), b"tls-check");
    assert!(
        upgraded
            .head
            .url
            .starts_with("https://not-web-platform.test:")
    );
}

#[test]
fn hsts_persists_lazily_across_restart_and_upgrades_first_party_websockets() {
    let dir = temp_profile_dir("persist-ws");
    let db_path = dir.join("TransportSecurity");
    let https = https_server(&[
        (
            "/enable",
            Route::ok("text/plain", "ok").with_header("Strict-Transport-Security", "max-age=3600"),
        ),
        ("/after", Route::ok("text/plain", "persisted-tls")),
    ]);
    let https_port = Url::parse(&https.url("/")).unwrap().port().unwrap();

    // Session 0: fresh profile performing loads without HSTS headers must
    // never spawn SQLite or create `TransportSecurity` on disk even after
    // clean shutdown.
    {
        let network = NetworkContext::start(network_params(Some(dir.clone()))).unwrap();
        let mut req = ResourceRequest::try_new(
            https.url_for_host("web-platform.test", "/after"),
            RequestDestination::Document,
        )
        .unwrap();
        req.mode = RequestMode::Navigate;
        req.trusted = Some(main_nav_trusted(None));
        assert!(fetch_sync(&network, req, LoadOptions::default()).is_ok());
    }
    assert!(
        !db_path.exists(),
        "fresh profile must not create TransportSecurity DB without any HSTS write"
    );

    // Session 1: first positive HSTS write lazily creates and persists
    // `TransportSecurity` with hashed hosts on drop.
    {
        let network = NetworkContext::start(network_params(Some(dir.clone()))).unwrap();
        let mut req = ResourceRequest::try_new(
            https.url_for_host("web-platform.test", "/enable"),
            RequestDestination::Document,
        )
        .unwrap();
        req.mode = RequestMode::Navigate;
        req.trusted = Some(main_nav_trusted(None));
        assert!(fetch_sync(&network, req, LoadOptions::default()).is_ok());
    }
    assert!(
        db_path.exists(),
        "HSTS write must persist TransportSecurity DB"
    );
    let db_bytes = std::fs::read(&db_path).unwrap();
    assert!(
        !db_bytes
            .windows(b"web-platform.test".len())
            .any(|w| w == b"web-platform.test"),
        "TransportSecurity database must store hashed hosts, not plaintext hostnames"
    );

    // Session 2: reopen on the same `data_directory`. Plaintext `http:` and
    // first-party `ws:` immediately wait for the async startup load and upgrade.
    let network = NetworkContext::start(network_params(Some(dir.clone()))).unwrap();
    let mut after_req = ResourceRequest::try_new(
        format!("http://web-platform.test:{https_port}/after"),
        RequestDestination::Document,
    )
    .unwrap();
    after_req.mode = RequestMode::Navigate;
    after_req.trusted = Some(main_nav_trusted(None));
    let after_res = fetch_sync(&network, after_req, LoadOptions::default()).unwrap();
    assert_eq!(after_res.body.as_bytes().as_ref(), b"persisted-tls");
    assert!(after_res.head.url.starts_with("https://web-platform.test:"));

    // Start a TLS WebSocket echo server on `web-platform.test` and a plain
    // WebSocket echo server on another port.
    let leaf = wpt_cert("web-platform.test.pem");
    let key = wpt_cert("web-platform.test.key");
    let chain: Vec<CertificateDer<'static>> = CertificateDer::pem_slice_iter(&leaf)
        .map(|c| c.unwrap())
        .collect();
    let key = PrivateKeyDer::from_pem_slice(&key).unwrap();
    let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
    let server_cfg = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(server_cfg));

    let (wss_port_tx, wss_port_rx) = mpsc::channel();
    network.runtime_handle().spawn(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _ = wss_port_tx.send(listener.local_addr().unwrap().port());
        let (tcp, _) = listener.accept().await.unwrap();
        let tls = acceptor.accept(tcp).await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tls).await.unwrap();
        if let Some(Ok(WsMessage::Text(text))) = ws.next().await {
            let _ = ws.send(WsMessage::Text(text)).await;
        }
    });
    let wss_port = wss_port_rx.recv_timeout(Duration::from_secs(5)).unwrap();

    let (plain_ws_port_tx, plain_ws_port_rx) = mpsc::channel();
    network.runtime_handle().spawn(async move {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let _ = plain_ws_port_tx.send(listener.local_addr().unwrap().port());
        let (tcp, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
        if let Some(Ok(WsMessage::Text(text))) = ws.next().await {
            let _ = ws.send(WsMessage::Text(text)).await;
        }
    });
    let plain_ws_port = plain_ws_port_rx
        .recv_timeout(Duration::from_secs(5))
        .unwrap();

    // First-party `ws://web-platform.test:{wss_port}/ws` upgrades to `wss:`!
    let fp_origin = Url::parse("http://web-platform.test/").unwrap().origin();
    let (ev_tx, ev_rx) = mpsc::channel();
    let handle = network.connect_websocket(
        WebSocketOpenParams {
            socket_id: 1,
            url: Url::parse(&format!("ws://web-platform.test:{wss_port}/ws")).unwrap(),
            protocols: Vec::new(),
            origin: fp_origin.clone(),
            top_frame_origin: Some(fp_origin),
            prohibits_mixed_security_contexts: false,
            trusted: first_party_trusted(
                "http://web-platform.test",
                CrossOriginEmbedderPolicy::UnsafeNone,
            ),
        },
        Box::new(move |ev| {
            let _ = ev_tx.send(ev);
        }),
    );
    let mut pipe = match ev_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
        WebSocketClientEvent::Opened { data_pipe, .. } => data_pipe,
        other => panic!("expected HSTS-upgraded wss Opened, got {other:?}"),
    };
    assert!(handle.try_send_chunk(
        WebSocketMessageKind::Text,
        true,
        true,
        Bytes::from_static(b"hsts-ws-ok"),
    ));
    let mut raw = Vec::new();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while raw.len() < 4 + b"hsts-ws-ok".len() {
        assert!(
            std::time::Instant::now() < deadline,
            "timed out reading ws echo"
        );
        match pipe.read(64) {
            ipc::data_pipe::Read::Data(chunk) => raw.extend_from_slice(&chunk),
            ipc::data_pipe::Read::Empty => std::thread::sleep(Duration::from_millis(5)),
            ipc::data_pipe::Read::Done => break,
        }
    }
    assert_eq!(&raw[4..], b"hsts-ws-ok");
    handle.abort();

    // Cross-site third-party `ws://web-platform.test:{plain_ws_port}/ws` from
    // `http://not-web-platform.test` must NOT upgrade and succeeds over plain WS.
    let tp_origin = Url::parse("http://not-web-platform.test/")
        .unwrap()
        .origin();
    let (tp_tx, tp_rx) = mpsc::channel();
    let tp_handle = network.connect_websocket(
        WebSocketOpenParams {
            socket_id: 2,
            url: Url::parse(&format!("ws://web-platform.test:{plain_ws_port}/ws")).unwrap(),
            protocols: Vec::new(),
            origin: tp_origin.clone(),
            top_frame_origin: Some(tp_origin),
            prohibits_mixed_security_contexts: false,
            trusted: first_party_trusted(
                "http://not-web-platform.test",
                CrossOriginEmbedderPolicy::UnsafeNone,
            ),
        },
        Box::new(move |ev| {
            let _ = tp_tx.send(ev);
        }),
    );
    match tp_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
        WebSocketClientEvent::Opened { .. } => {}
        other => panic!("expected un-upgraded 3P plain ws Opened, got {other:?}"),
    }
    tp_handle.abort();

    drop(network);
    let _ = std::fs::remove_dir_all(&dir);
}
