//! End-to-end User-Agent Client Hints (`Sec-CH-UA*`), `Accept-CH` memory
//! persistence, Permissions Policy delegation, `Accept-Language`, CORS
//! preflight isolation, and HTTP Cache `Vary` tests through `NetworkService`.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Request, Route, TestServer};
use net::{
    ClientHintContext, ClientHintPolicy, HostMappingRules, LoadOptions, NetworkContext,
    NetworkContextParams,
};
use protocol::network::{
    CredentialsMode, LoadResult, RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};
use site::permissions_policy::{PermissionsPolicy, parse_allow_attribute, parse_header_value};
use site::user_agent::{ClientHint, UserAgentMetadata, default_accept_language};
use url::Url;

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

fn fetch_with(
    network: &NetworkContext,
    request: ResourceRequest,
    client_hints: ClientHintContext,
) -> LoadResult {
    let (tx, rx) = unbounded();
    crate::whole::fetch_with_options(
        network,
        request,
        LoadOptions {
            upload_body: None,
            client_hints,
            top_frame: None,
            redirect_check: None,
            coep_reporting: None,
        },
        move |result| {
            let _ = tx.send(result);
        },
    );
    rx.recv_timeout(Duration::from_secs(30))
        .expect("network service answers")
}

fn nav_request(url: String) -> ResourceRequest {
    let mut req = ResourceRequest::try_new(url, RequestDestination::Document).unwrap();
    req.mode = RequestMode::Navigate;
    req.trusted = Some(TrustedParams {
        is_main_frame_navigation: true,
        ..TrustedParams::default()
    });
    req
}

fn last_request(server: &TestServer, method: &str, target: &str) -> Request {
    server
        .requests()
        .into_iter()
        .rfind(|r| r.method == method && r.target == target)
        .unwrap_or_else(|| panic!("no {method} {target} recorded"))
}

#[test]
fn trustworthy_gets_low_entropy_hints_and_accept_language_on_both() {
    let server = server(&[("/ok", Route::ok("text/plain", "ok"))]);
    let network = network();
    let meta = UserAgentMetadata::default_for_platform();
    let default_lang = default_accept_language();

    // Trustworthy `http://a.localhost`: low-entropy Sec-CH-UA* + default Accept-Language.
    let res = fetch_with(
        &network,
        nav_request(server.url_for_host("a.localhost", "/ok")),
        ClientHintContext::top_level(),
    );
    assert!(res.is_ok());
    let req = last_request(&server, "GET", "/ok");
    assert_eq!(
        req.header("sec-ch-ua"),
        Some(meta.format_header(ClientHint::Ua).as_str())
    );
    assert_eq!(
        req.header("sec-ch-ua-mobile"),
        Some(meta.format_header(ClientHint::UaMobile).as_str())
    );
    assert_eq!(
        req.header("sec-ch-ua-platform"),
        Some(meta.format_header(ClientHint::UaPlatform).as_str())
    );
    assert_eq!(req.header("sec-ch-ua-arch"), None);
    assert_eq!(req.header("accept-language"), Some(default_lang.as_str()));

    // Untrustworthy `http://a.test`: no Sec-CH-UA*, but still sends Accept-Language.
    let res = fetch_with(
        &network,
        nav_request(server.url_for_host("a.test", "/ok")),
        ClientHintContext::top_level(),
    );
    assert!(res.is_ok());
    let req = last_request(&server, "GET", "/ok");
    assert_eq!(req.header("sec-ch-ua"), None);
    assert_eq!(req.header("sec-ch-ua-mobile"), None);
    assert_eq!(req.header("sec-ch-ua-platform"), None);
    assert_eq!(req.header("accept-language"), Some(default_lang.as_str()));
}

#[test]
fn author_accept_language_preserved_and_cors_preflight_excludes_hints_and_language() {
    let server = server(&[(
        "/api",
        Route::ok("text/plain", "ok")
            .with_header("Access-Control-Allow-Origin", "*")
            .with_header("Access-Control-Allow-Methods", "PUT, GET")
            .with_header("Access-Control-Allow-Headers", "X-Custom, Accept-Language"),
    )]);
    let network = network();
    let origin = Url::parse(&server.url_for_host("a.localhost", "/"))
        .unwrap()
        .origin();
    let policy = Arc::new(PermissionsPolicy::create_from_parent(
        None,
        &[],
        Vec::new(),
        origin.clone(),
    ));

    // Simple cross-origin CORS GET with no custom headers must NOT trigger a preflight.
    let mut simple = ResourceRequest::try_new(
        server.url_for_host("b.localhost", "/api"),
        RequestDestination::Empty,
    )
    .unwrap();
    simple.mode = RequestMode::Cors;
    simple.credentials = CredentialsMode::Omit;
    simple.initiator = Some(origin.ascii_serialization());
    let res = fetch_with(
        &network,
        simple,
        ClientHintContext {
            top_level_origin: Some(origin.clone()),
            policy: ClientHintPolicy::Document(policy.clone()),
        },
    );
    assert!(res.is_ok());
    assert!(
        !server.requests().iter().any(|r| r.method == "OPTIONS"),
        "low-entropy Client Hints and default Accept-Language must not trigger CORS preflight"
    );

    // Preflighted CORS PUT with explicit author `Accept-Language: fr-FR`.
    let mut custom = ResourceRequest::try_new(
        server.url_for_host("b.localhost", "/api"),
        RequestDestination::Empty,
    )
    .unwrap();
    custom.method = "PUT".to_owned();
    custom.mode = RequestMode::Cors;
    custom.credentials = CredentialsMode::Omit;
    custom.initiator = Some(origin.ascii_serialization());
    custom
        .headers
        .push(("Accept-Language".to_owned(), "fr-FR".to_owned()));
    custom.headers.push(("X-Custom".to_owned(), "1".to_owned()));
    let res = fetch_with(
        &network,
        custom,
        ClientHintContext {
            top_level_origin: Some(origin.clone()),
            policy: ClientHintPolicy::Document(policy),
        },
    );
    assert!(res.is_ok());

    let preflight = last_request(&server, "OPTIONS", "/api");
    assert_eq!(preflight.header("accept-language"), None);
    assert_eq!(preflight.header("sec-ch-ua"), None);
    assert_eq!(preflight.header("sec-ch-ua-mobile"), None);
    assert_eq!(preflight.header("sec-ch-ua-platform"), None);

    let actual = last_request(&server, "PUT", "/api");
    let accept_langs: Vec<&str> = actual
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("accept-language"))
        .map(|(_, value)| value.as_str())
        .collect();
    assert_eq!(accept_langs, vec!["fr-FR"]);
    assert!(actual.header("sec-ch-ua").is_some());
}

#[test]
fn accept_ch_persists_only_from_main_frame_non_204_and_clears_on_empty() {
    let server = server(&[
        (
            "/optin",
            Route::ok("text/html", "hi")
                .with_header("Accept-CH", "Sec-CH-UA-Arch, Sec-CH-UA-Platform-Version"),
        ),
        (
            "/subresource-optin",
            Route::ok("text/plain", "sub").with_header("Accept-CH", "Sec-CH-UA-Bitness"),
        ),
        (
            "/nav-204",
            Route::new(204, "").with_header("Accept-CH", "Sec-CH-UA-Model"),
        ),
        ("/check", Route::ok("text/html", "check")),
        (
            "/clear",
            Route::ok("text/html", "clear").with_header("Accept-CH", ""),
        ),
        (
            "/redir-optin",
            Route::redirect(302, "/check").with_header("Accept-CH", "Sec-CH-UA-Full-Version"),
        ),
    ]);
    let network = network();
    let meta = UserAgentMetadata::default_for_platform();
    let a_origin = Url::parse(&server.url_for_host("a.localhost", "/"))
        .unwrap()
        .origin();

    // Subresource Accept-CH is ignored.
    let mut sub = ResourceRequest::try_new(
        server.url_for_host("a.localhost", "/subresource-optin"),
        RequestDestination::Empty,
    )
    .unwrap();
    sub.initiator = Some(a_origin.ascii_serialization());
    assert!(fetch_with(&network, sub, ClientHintContext::default()).is_ok());

    // Main-frame 204 Accept-CH is ignored.
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/nav-204")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );

    // Check: neither bitness nor model was persisted.
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/check")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );
    let check1 = last_request(&server, "GET", "/check");
    assert_eq!(check1.header("sec-ch-ua-bitness"), None);
    assert_eq!(check1.header("sec-ch-ua-model"), None);
    assert_eq!(check1.header("sec-ch-ua-arch"), None);

    // Main-frame 200 Accept-CH persists arch + platform-version.
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/optin")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/check")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );
    let check2 = last_request(&server, "GET", "/check");
    assert_eq!(
        check2.header("sec-ch-ua-arch"),
        Some(meta.format_header(ClientHint::UaArch).as_str())
    );
    assert_eq!(
        check2.header("sec-ch-ua-platform-version"),
        Some(meta.format_header(ClientHint::UaPlatformVersion).as_str())
    );

    // Response without Accept-CH keeps existing opt-in; empty Accept-CH clears it.
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/clear")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/check")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );
    let check3 = last_request(&server, "GET", "/check");
    assert_eq!(check3.header("sec-ch-ua-arch"), None);
    assert_eq!(check3.header("sec-ch-ua-platform-version"), None);

    // Main-frame redirect carrying Accept-CH updates immediately before the next hop.
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/redir-optin")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );
    let check4 = last_request(&server, "GET", "/check");
    assert_eq!(
        check4.header("sec-ch-ua-full-version"),
        Some(meta.format_header(ClientHint::UaFullVersion).as_str())
    );
}

#[test]
fn cross_origin_delegation_and_redirect_recomputation() {
    let target_server = server(&[
        ("/sub", Route::ok("text/plain", "sub")),
        ("/frame-final", Route::ok("text/html", "final")),
    ]);
    let bounce_url = target_server.url_for_host("c.localhost", "/frame-final");
    let server = server(&[
        (
            "/top",
            Route::ok("text/html", "top")
                .with_header("Accept-CH", "Sec-CH-UA-Arch, Sec-CH-UA-Platform-Version"),
        ),
        ("/sub", Route::ok("text/plain", "sub")),
        ("/bounce", Route::redirect(302, &bounce_url)),
    ]);
    let network = network();
    let a = Url::parse(&server.url_for_host("a.localhost", "/"))
        .unwrap()
        .origin();
    let b = Url::parse(&server.url_for_host("b.localhost", "/"))
        .unwrap()
        .origin();

    // Top-level `a.localhost` opts in to arch and platform-version.
    assert!(
        fetch_with(
            &network,
            nav_request(server.url_for_host("a.localhost", "/top")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );

    // Document `a.localhost` with `Permissions-Policy: ch-ua-platform-version=*, ch-ua=()`
    // fetches cross-origin `b.localhost`: gets platform-version & mobile/platform,
    // omits `sec-ch-ua` (denied by header) and `sec-ch-ua-arch` (default self).
    let doc_policy = Arc::new(PermissionsPolicy::create_from_parent(
        None,
        &[],
        parse_header_value("ch-ua-platform-version=*, ch-ua=()", &a),
        a.clone(),
    ));
    let mut sub = ResourceRequest::try_new(
        server.url_for_host("b.localhost", "/sub"),
        RequestDestination::Empty,
    )
    .unwrap();
    sub.initiator = Some(a.ascii_serialization());
    assert!(
        fetch_with(
            &network,
            sub,
            ClientHintContext {
                top_level_origin: Some(a.clone()),
                policy: ClientHintPolicy::Document(doc_policy),
            },
        )
        .is_ok()
    );
    let req = last_request(&server, "GET", "/sub");
    assert_eq!(req.header("sec-ch-ua"), None);
    assert!(req.header("sec-ch-ua-mobile").is_some());
    assert!(req.header("sec-ch-ua-platform").is_some());
    assert!(req.header("sec-ch-ua-platform-version").is_some());
    assert_eq!(req.header("sec-ch-ua-arch"), None);

    // Child navigation with `<iframe allow="ch-ua-arch">` targeting `b.localhost`
    // then redirecting to `c.localhost`: `b.localhost` hop receives `sec-ch-ua-arch`,
    // `c.localhost` hop does NOT.
    let parent_default = Arc::new(PermissionsPolicy::create_from_parent(
        None,
        &[],
        Vec::new(),
        a.clone(),
    ));
    let container = parse_allow_attribute("ch-ua-arch", &a, Some(&b));
    let mut child_nav = ResourceRequest::try_new(
        server.url_for_host("b.localhost", "/bounce"),
        RequestDestination::Iframe,
    )
    .unwrap();
    child_nav.mode = RequestMode::Navigate;
    child_nav.trusted = Some(TrustedParams {
        is_main_frame_navigation: false,
        ..TrustedParams::default()
    });
    assert!(
        fetch_with(
            &network,
            child_nav,
            ClientHintContext {
                top_level_origin: Some(a),
                policy: ClientHintPolicy::ChildNavigation {
                    parent: parent_default,
                    container: container.into(),
                    opaque_origin: false,
                },
            },
        )
        .is_ok()
    );
    let hop1 = last_request(&server, "GET", "/bounce");
    assert!(hop1.header("sec-ch-ua-arch").is_some());
    let hop2 = last_request(&target_server, "GET", "/frame-final");
    assert_eq!(hop2.header("sec-ch-ua-arch"), None);
    assert!(hop2.header("sec-ch-ua").is_some());
}

#[test]
fn http_cache_vary_respects_accept_language_and_client_hints() {
    let server = server(&[
        (
            "/lang",
            Route::ok("text/plain", "lang-body")
                .with_header("Cache-Control", "max-age=60")
                .with_header("Vary", "Accept-Language"),
        ),
        (
            "/hinted",
            Route::ok("text/plain", "hint-body")
                .with_header("Cache-Control", "max-age=60")
                .with_header("Vary", "Sec-CH-UA-Arch"),
        ),
        (
            "/optin",
            Route::ok("text/html", "optin").with_header("Accept-CH", "Sec-CH-UA-Arch"),
        ),
    ]);
    let network = network();

    let hits = |target: &str| {
        server
            .requests()
            .iter()
            .filter(|request| request.target == target)
            .count()
    };

    let lang_req = || {
        let mut req =
            ResourceRequest::try_new(server.url("/lang"), RequestDestination::Empty).unwrap();
        req.trusted = Some(TrustedParams {
            top_frame_site: Some("http://127.0.0.1".to_owned()),
            frame_site: Some("http://127.0.0.1".to_owned()),
            ..TrustedParams::default()
        });
        req
    };

    // 1. `Vary: Accept-Language`: default request cached, custom `fr` misses cache.
    let r1 = fetch_with(&network, lang_req(), ClientHintContext::default()).unwrap();
    assert_eq!(r1.head.status, 200);
    assert_eq!(hits("/lang"), 1);
    let r2 = fetch_with(&network, lang_req(), ClientHintContext::default()).unwrap();
    assert_eq!(r2.head.status, 200);
    assert_eq!(hits("/lang"), 1);

    let mut fr = lang_req();
    fr.headers
        .push(("Accept-Language".to_owned(), "fr".to_owned()));
    let r3 = fetch_with(&network, fr, ClientHintContext::default()).unwrap();
    assert_eq!(r3.head.status, 200);
    assert_eq!(hits("/lang"), 2);

    // 2. `Vary: Sec-CH-UA-Arch`: cached before opt-in, misses after opt-in changes header.
    let h1 = fetch_with(
        &network,
        nav_request(server.url("/hinted")),
        ClientHintContext::top_level(),
    )
    .unwrap();
    assert_eq!(h1.head.status, 200);
    assert_eq!(hits("/hinted"), 1);
    let h2 = fetch_with(
        &network,
        nav_request(server.url("/hinted")),
        ClientHintContext::top_level(),
    )
    .unwrap();
    assert_eq!(h2.head.status, 200);
    assert_eq!(hits("/hinted"), 1);

    assert!(
        fetch_with(
            &network,
            nav_request(server.url("/optin")),
            ClientHintContext::top_level(),
        )
        .is_ok()
    );
    let h3 = fetch_with(
        &network,
        nav_request(server.url("/hinted")),
        ClientHintContext::top_level(),
    )
    .unwrap();
    assert_eq!(h3.head.status, 200);
    assert_eq!(hits("/hinted"), 2);
}
