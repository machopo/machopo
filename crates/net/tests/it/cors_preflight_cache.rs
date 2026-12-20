//! End-to-end CORS Preflight Cache integration tests through `NetworkService`
//! against local `TestServer` instances: `Access-Control-Max-Age` parsing
//! (default, blank, zero, negative, invalid, expiry), wildcard vs
//! `Authorization`, credentials isolation, three-key `CachePartition`
//! isolation, cross-origin redirect tainted origin isolation, `LoadFlags`
//! bypass/no-store, `Clear-Site-Data: "cache"`, `clear_http_cache`, and
//! `use_cors_preflight`.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Route, TestServer};
use net::{HostMappingRules, NetworkContext, NetworkContextParams};
use protocol::network::{
    CredentialsMode, LoadResult, RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};

fn network() -> NetworkContext {
    NetworkContext::start(NetworkContextParams {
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

fn load(network: &NetworkContext, request: ResourceRequest) -> LoadResult {
    let (tx, rx) = unbounded();
    let _handle = crate::whole::fetch(network, request, move |result| {
        let _ = tx.send(result);
    });
    rx.recv().unwrap()
}

fn first_party(site: &str) -> TrustedParams {
    TrustedParams {
        site_for_cookies: Some(format!("http://{site}")),
        top_frame_site: Some(format!("http://{site}")),
        frame_site: Some(format!("http://{site}")),
        initiator: Some(format!("http://{site}")),
        is_main_frame_navigation: false,
        has_user_activation: false,
        has_storage_access: false,
        embedder_policy: Default::default(),
        referrer: None,
        referrer_policy: Default::default(),
    }
}

fn third_party(top: &str, frame: &str) -> TrustedParams {
    TrustedParams {
        site_for_cookies: None,
        top_frame_site: Some(format!("http://{top}")),
        frame_site: Some(format!("http://{frame}")),
        initiator: Some(format!("http://{frame}")),
        is_main_frame_navigation: false,
        has_user_activation: false,
        has_storage_access: false,
        embedder_policy: Default::default(),
        referrer: None,
        referrer_policy: Default::default(),
    }
}

fn aba_partition(site: &str) -> TrustedParams {
    TrustedParams {
        site_for_cookies: None,
        top_frame_site: Some(format!("http://{site}")),
        frame_site: Some(format!("http://{site}")),
        initiator: Some(format!("http://{site}")),
        is_main_frame_navigation: false,
        has_user_activation: false,
        has_storage_access: false,
        embedder_policy: Default::default(),
        referrer: None,
        referrer_policy: Default::default(),
    }
}

fn cors_request(
    url: &str,
    origin: &str,
    trusted: TrustedParams,
    method: &str,
    headers: &[(&str, &str)],
) -> ResourceRequest {
    let mut req = ResourceRequest::try_new(url, RequestDestination::Empty).unwrap();
    req.mode = RequestMode::Cors;
    req.credentials = CredentialsMode::SameOrigin;
    req.initiator = Some(origin.to_owned());
    req.trusted = Some(trusted);
    req.method = method.to_owned();
    req.headers = headers
        .iter()
        .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
        .collect();
    req
}

fn options_count(srv: &TestServer, path: &str) -> usize {
    srv.requests()
        .iter()
        .filter(|req| req.method == "OPTIONS" && req.target == path)
        .count()
}

fn allow_route(methods: &str, headers: &str, max_age: Option<&str>) -> Route {
    let mut route = Route::ok("text/plain", "")
        .with_header("Access-Control-Allow-Origin", "*")
        .with_header("Access-Control-Allow-Methods", methods)
        .with_header("Access-Control-Allow-Headers", headers);
    if let Some(age) = max_age {
        route = route.with_header("Access-Control-Max-Age", age);
    }
    route
}

#[test]
fn caches_default_blank_and_explicit_max_age_and_rejects_zero_and_negative() {
    let api = server(&[
        ("OPTIONS /default", allow_route("PUT", "x-a", None)),
        (
            "PUT /default",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        ("OPTIONS /blank", allow_route("PUT", "x-a", Some(""))),
        (
            "PUT /blank",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        ("OPTIONS /zero", allow_route("PUT", "x-a", Some("0"))),
        (
            "PUT /zero",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        ("OPTIONS /neg", allow_route("PUT", "x-a", Some("-1"))),
        (
            "PUT /neg",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        ("OPTIONS /bad", allow_route("PUT", "x-a", Some("10, 20"))),
        (
            "PUT /bad",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let net = network();
    let origin = "http://app.test";
    let url = |path: &str| api.url_for_host("api.test", path);

    // Omitted `Access-Control-Max-Age` uses default 5 s cache.
    load(
        &net,
        cors_request(
            &url("/default"),
            origin,
            first_party("app.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    load(
        &net,
        cors_request(
            &url("/default"),
            origin,
            first_party("app.test"),
            "PUT",
            &[("x-a", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/default"), 1);

    // Blank `Access-Control-Max-Age` also falls back to default 5 s cache.
    load(
        &net,
        cors_request(
            &url("/blank"),
            origin,
            first_party("app.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    load(
        &net,
        cors_request(
            &url("/blank"),
            origin,
            first_party("app.test"),
            "PUT",
            &[("x-a", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/blank"), 1);

    // `0`, `-1`, and invalid values do not cache: every request sends `OPTIONS`.
    for path in ["/zero", "/neg", "/bad"] {
        load(
            &net,
            cors_request(
                &url(path),
                origin,
                first_party("app.test"),
                "PUT",
                &[("x-a", "1")],
            ),
        )
        .unwrap();
        load(
            &net,
            cors_request(
                &url(path),
                origin,
                first_party("app.test"),
                "PUT",
                &[("x-a", "2")],
            ),
        )
        .unwrap();
        assert_eq!(options_count(&api, path), 2, "{path} must not be cached");
    }
}

#[test]
fn expires_after_max_age_and_resends_on_method_header_or_authorization_mismatch() {
    let api = server(&[
        ("OPTIONS /short", allow_route("PUT", "x-a", Some("1"))),
        (
            "PUT /short",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        ("OPTIONS /star", allow_route("POST, PUT", "*", Some("600"))),
        (
            "POST /star",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "DELETE /star",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let net = network();
    let origin = "http://app.test";
    let url = |path: &str| api.url_for_host("api.test", path);

    // 1 s lifetime hits before expiry and misses after 1.1 s.
    load(
        &net,
        cors_request(
            &url("/short"),
            origin,
            first_party("app.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    load(
        &net,
        cors_request(
            &url("/short"),
            origin,
            first_party("app.test"),
            "PUT",
            &[("x-a", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/short"), 1);

    std::thread::sleep(Duration::from_millis(1150));
    load(
        &net,
        cors_request(
            &url("/short"),
            origin,
            first_party("app.test"),
            "PUT",
            &[("x-a", "3")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/short"), 2);

    // Wildcard header caches custom headers, never authorizes `Authorization`,
    // and an unallowed method triggers a fresh preflight that fails and evicts
    // the cached entry.
    load(
        &net,
        cors_request(
            &url("/star"),
            origin,
            first_party("app.test"),
            "POST",
            &[("x-custom", "1")],
        ),
    )
    .unwrap();
    load(
        &net,
        cors_request(
            &url("/star"),
            origin,
            first_party("app.test"),
            "POST",
            &[("x-other", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/star"), 1);

    // `Authorization` must NOT reuse the wildcard entry and fails preflight.
    assert!(
        load(
            &net,
            cors_request(
                &url("/star"),
                origin,
                first_party("app.test"),
                "POST",
                &[("Authorization", "Bearer secret")],
            ),
        )
        .is_err()
    );
    assert_eq!(options_count(&api, "/star"), 2);

    // Because the failed preflight evicted the entry, the next `POST` must
    // send a fresh `OPTIONS`.
    load(
        &net,
        cors_request(
            &url("/star"),
            origin,
            first_party("app.test"),
            "POST",
            &[("x-custom", "3")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/star"), 3);

    // Unallowed method `DELETE` triggers a new preflight (and fails).
    assert!(
        load(
            &net,
            cors_request(
                &url("/star"),
                origin,
                first_party("app.test"),
                "DELETE",
                &[],
            ),
        )
        .is_err()
    );
    assert_eq!(options_count(&api, "/star"), 4);
}

#[test]
fn isolates_partitions_credentials_and_tainted_redirect_origins() {
    let api = server(&[
        (
            "OPTIONS /data",
            Route::ok("text/plain", "")
                .with_header("Access-Control-Allow-Origin", "http://frame.test")
                .with_header("Access-Control-Allow-Credentials", "true")
                .with_header("Access-Control-Allow-Methods", "PUT")
                .with_header("Access-Control-Allow-Headers", "x-a")
                .with_header("Access-Control-Max-Age", "600"),
        ),
        (
            "PUT /data",
            Route::ok("text/plain", "ok")
                .with_header("Access-Control-Allow-Origin", "http://frame.test")
                .with_header("Access-Control-Allow-Credentials", "true"),
        ),
        (
            "OPTIONS /tainted",
            Route::ok("text/plain", "")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Methods", "PUT")
                .with_header("Access-Control-Allow-Headers", "x-a")
                .with_header("Access-Control-Max-Age", "600"),
        ),
        (
            "PUT /tainted",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let target_tainted = api.url_for_host("api.test", "/tainted");
    let bounce = server(&[
        ("OPTIONS /bounce", allow_route("PUT", "x-a", Some("600"))),
        (
            "PUT /bounce",
            Route::redirect(307, &target_tainted).with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let net = network();
    let data_url = api.url_for_host("api.test", "/data");

    // Partition A (`top-a.test` -> `frame.test`) caches.
    load(
        &net,
        cors_request(
            &data_url,
            "http://frame.test",
            third_party("top-a.test", "frame.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    load(
        &net,
        cors_request(
            &data_url,
            "http://frame.test",
            third_party("top-a.test", "frame.test"),
            "PUT",
            &[("x-a", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/data"), 1);

    // Partition B (`top-b.test` -> `frame.test`) must NOT reuse partition A.
    load(
        &net,
        cors_request(
            &data_url,
            "http://frame.test",
            third_party("top-b.test", "frame.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/data"), 2);

    // `A -> B -> A` (`cross_site_ancestor: true`) must NOT reuse top-level `A`.
    load(
        &net,
        cors_request(
            &data_url,
            "http://frame.test",
            first_party("frame.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/data"), 3);
    load(
        &net,
        cors_request(
            &data_url,
            "http://frame.test",
            aba_partition("frame.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/data"), 4);

    // `CredentialsMode::Include` must NOT share cache with `SameOrigin`.
    let mut with_creds = cors_request(
        &data_url,
        "http://frame.test",
        first_party("frame.test"),
        "PUT",
        &[("x-a", "1")],
    );
    with_creds.credentials = CredentialsMode::Include;
    load(&net, with_creds.clone()).unwrap();
    assert_eq!(options_count(&api, "/data"), 5);
    load(&net, with_creds).unwrap();
    assert_eq!(options_count(&api, "/data"), 5);

    // Tainted origin (cross-origin redirect `app.test` -> `bounce.test` -> `api.test`)
    // must neither populate nor reuse untainted preflight cache entries.
    let bounce_url = bounce.url_for_host("bounce.test", "/bounce");
    load(
        &net,
        cors_request(
            &bounce_url,
            "http://app.test",
            first_party("app.test"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/tainted"), 1);

    // Direct untainted request to `/tainted` must send its own preflight.
    load(
        &net,
        cors_request(
            &target_tainted,
            "http://app.test",
            first_party("app.test"),
            "PUT",
            &[("x-a", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/tainted"), 2);

    // Subsequent tainted redirect must NOT reuse the untainted cache entry.
    load(
        &net,
        cors_request(
            &bounce_url,
            "http://app.test",
            first_party("app.test"),
            "PUT",
            &[("x-a", "3")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/tainted"), 3);
}

#[test]
fn respects_load_flags_clear_site_data_clear_http_cache_and_force_preflight() {
    let api = server(&[
        ("OPTIONS /res", allow_route("POST, PUT", "x-a", Some("600"))),
        (
            "PUT /res",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "POST /res",
            Route::ok("text/plain", "ok").with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "GET /clear",
            Route::ok("text/plain", "cleared")
                .with_header("Access-Control-Allow-Origin", "http://app.localhost")
                .with_header("Access-Control-Allow-Credentials", "true")
                .with_header("Clear-Site-Data", "\"cache\""),
        ),
    ]);
    let net = network();
    let res_url = api.url_for_host("api.localhost", "/res");
    let clear_url = api.url_for_host("api.localhost", "/clear");

    // 1) `disable_cache` (`cache: "no-store"`) bypasses lookup and does NOT store.
    let mut no_store = cors_request(
        &res_url,
        "http://app.localhost",
        first_party("app.localhost"),
        "PUT",
        &[("x-a", "1")],
    );
    no_store.load_flags.disable_cache = true;
    load(&net, no_store).unwrap();
    assert_eq!(options_count(&api, "/res"), 1);

    // Because `no-store` did not store, normal request sends `OPTIONS` and caches.
    load(
        &net,
        cors_request(
            &res_url,
            "http://app.localhost",
            first_party("app.localhost"),
            "PUT",
            &[("x-a", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/res"), 2);

    // 2) `use_cors_preflight` (`xhr.upload`) also reuses the cached entry.
    let mut forced = cors_request(
        &res_url,
        "http://app.localhost",
        first_party("app.localhost"),
        "POST",
        &[],
    );
    forced.use_cors_preflight = true;
    load(&net, forced).unwrap();
    assert_eq!(options_count(&api, "/res"), 2);

    // 3) `bypass_cache` (`reload` / DevTools disable cache) and `validate_cache`
    // (`no-cache`) skip cache lookup and resend `OPTIONS`.
    let mut reload = cors_request(
        &res_url,
        "http://app.localhost",
        first_party("app.localhost"),
        "PUT",
        &[("x-a", "3")],
    );
    reload.load_flags.bypass_cache = true;
    load(&net, reload).unwrap();
    assert_eq!(options_count(&api, "/res"), 3);

    let mut validate = cors_request(
        &res_url,
        "http://app.localhost",
        first_party("app.localhost"),
        "PUT",
        &[("x-a", "4")],
    );
    validate.load_flags.validate_cache = true;
    load(&net, validate).unwrap();
    assert_eq!(options_count(&api, "/res"), 4);

    // 4) Seed a second partition (`other.localhost`), then send
    // `Clear-Site-Data: "cache"` in `app.localhost`'s partition: only
    // `app.localhost`'s partition is evicted.
    load(
        &net,
        cors_request(
            &res_url,
            "http://other.localhost",
            first_party("other.localhost"),
            "PUT",
            &[("x-a", "1")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/res"), 5);

    let mut clear_req = cors_request(
        &clear_url,
        "http://app.localhost",
        first_party("app.localhost"),
        "GET",
        &[],
    );
    clear_req.credentials = CredentialsMode::Include;
    load(&net, clear_req).unwrap();

    // `other.localhost` still hits cache; `app.localhost` must re-preflight.
    load(
        &net,
        cors_request(
            &res_url,
            "http://other.localhost",
            first_party("other.localhost"),
            "PUT",
            &[("x-a", "2")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/res"), 5);
    load(
        &net,
        cors_request(
            &res_url,
            "http://app.localhost",
            first_party("app.localhost"),
            "PUT",
            &[("x-a", "5")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/res"), 6);

    // 5) `NetworkContext::clear_http_cache` clears all partitions.
    let (done_tx, done_rx) = mpsc::channel();
    net.clear_http_cache(Box::new(move || {
        let _ = done_tx.send(());
    }));
    done_rx.recv().unwrap();

    load(
        &net,
        cors_request(
            &res_url,
            "http://other.localhost",
            first_party("other.localhost"),
            "PUT",
            &[("x-a", "3")],
        ),
    )
    .unwrap();
    assert_eq!(options_count(&api, "/res"), 7);
}
