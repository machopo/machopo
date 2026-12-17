//! `Clear-Site-Data` end-to-end inside `net` against a local test server:
//! security/credential gating, `Set-Cookie` ordering, redirects, 401 Basic
//! retry, cookie partition isolation (memory + SQLite), HTTP cache selective
//! clearing (memory + disk + `A -> B -> A` double partitioning + in-flight
//! `Recorder` dooming), `Accept-CH` clearing, and `ClearSiteDataDelegate`.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::unbounded;
use net::test_server::{Route, TestServer};
use net::{
    ClearSiteDataDelegate, ClientHintContext, HostMappingRules, LoadOptions, NetworkContext,
    NetworkContextParams,
};
use protocol::network::{
    CredentialsMode, LoadResult, RequestDestination, RequestMode, ResourceRequest, TrustedParams,
};
use site::StorageKey;
use url::Origin;

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("net-clear-site-data")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn network_with(data_dir: Option<PathBuf>, cache_dir: Option<PathBuf>) -> NetworkContext {
    let cookie_crypto = data_dir.as_ref().map(|_| crate::mock_cookie_crypto());
    NetworkContext::start(NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse(
            "MAP *.localhost 127.0.0.1, MAP *.test 127.0.0.1",
        )
        .unwrap(),
        data_directory: data_dir,
        cookie_crypto,
        http_cache_directory: cache_dir,
        ..Default::default()
    })
    .unwrap()
}

fn network() -> NetworkContext {
    network_with(None, None)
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

fn main_nav(site: &str) -> TrustedParams {
    TrustedParams {
        site_for_cookies: Some(format!("http://{site}")),
        top_frame_site: Some(format!("http://{site}")),
        frame_site: None,
        initiator: Some(format!("http://{site}")),
        is_main_frame_navigation: true,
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

fn request(
    url: String,
    dest: RequestDestination,
    trusted: Option<TrustedParams>,
) -> ResourceRequest {
    let mut req = ResourceRequest::try_new(url, dest).unwrap();
    if dest == RequestDestination::Document {
        req.mode = RequestMode::Navigate;
    }
    req.trusted = trusted;
    req
}

fn load_with_options(
    network: &NetworkContext,
    request: ResourceRequest,
    options: LoadOptions,
) -> LoadResult {
    let (tx, rx) = unbounded();
    crate::whole::fetch_with_options(network, request, options, move |result| {
        let _ = tx.send(result);
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("network service answers")
}

fn load(network: &NetworkContext, request: ResourceRequest) -> LoadResult {
    load_with_options(network, request, LoadOptions::default())
}

fn sent_cookies(server: &TestServer, target: &str) -> String {
    let cookie = server
        .requests()
        .into_iter()
        .rfind(|req| req.target == target)
        .and_then(|req| req.header("cookie").map(str::to_owned))
        .unwrap_or_default();
    let mut parts: Vec<&str> = cookie.split("; ").filter(|part| !part.is_empty()).collect();
    parts.sort_unstable();
    parts.join("; ")
}

fn hits(server: &TestServer, target: &str) -> usize {
    server
        .requests()
        .iter()
        .filter(|req| req.target == target)
        .count()
}

#[derive(Default)]
struct RecordingDelegate {
    storage_keys: Mutex<Vec<StorageKey>>,
    memory_origins: Mutex<Vec<Origin>>,
    delay_storage: Option<Duration>,
    storage_completed: AtomicBool,
}

impl ClearSiteDataDelegate for RecordingDelegate {
    fn clear_storage(&self, storage_key: StorageKey, done: Box<dyn FnOnce() + Send>) {
        self.storage_keys.lock().unwrap().push(storage_key);
        if let Some(delay) = self.delay_storage {
            std::thread::sleep(delay);
        }
        self.storage_completed.store(true, Ordering::SeqCst);
        done();
    }

    fn clear_memory_cache(&self, origin: Origin) {
        self.memory_origins.lock().unwrap().push(origin);
    }
}

/// Non-trustworthy origins (`http://a.test`), requests with
/// `credentials: 'omit'`, and browser-internal requests without `TrustedParams`
/// must ignore `Clear-Site-Data` completely.
#[test]
fn eligibility_requires_trustworthy_origin_credentials_and_trusted_params() {
    let server = server(&[
        (
            "/set",
            Route::ok("text/plain", "set")
                .with_header("Set-Cookie", "sid=1")
                .with_header("Cache-Control", "max-age=60"),
        ),
        (
            "/clear",
            Route::ok("text/plain", "clear").with_header("Clear-Site-Data", "\"*\""),
        ),
        ("/echo", Route::ok("text/plain", "echo")),
    ]);
    let network = network();
    let delegate = Arc::new(RecordingDelegate::default());
    network.set_clear_site_data_delegate(delegate.clone());

    // 1. Untrustworthy http://a.test: Clear-Site-Data ignored.
    let set_test = request(
        server.url_for_host("a.test", "/set"),
        RequestDestination::Image,
        Some(first_party("a.test")),
    );
    load(&network, set_test.clone()).unwrap();
    load(
        &network,
        request(
            server.url_for_host("a.test", "/clear"),
            RequestDestination::Empty,
            Some(first_party("a.test")),
        ),
    )
    .unwrap();
    load(
        &network,
        request(
            server.url_for_host("a.test", "/echo"),
            RequestDestination::Empty,
            Some(first_party("a.test")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "sid=1");
    // Cache entry on a.test is still hit (only 1 hit to /set so far).
    load(&network, set_test).unwrap();
    assert_eq!(hits(&server, "/set"), 1);
    assert!(delegate.storage_keys.lock().unwrap().is_empty());
    assert!(delegate.memory_origins.lock().unwrap().is_empty());

    // 2. Trustworthy a.localhost with credentials=Omit: ignored.
    let set_local = request(
        server.url_for_host("a.localhost", "/set"),
        RequestDestination::Image,
        Some(first_party("a.localhost")),
    );
    load(&network, set_local.clone()).unwrap();
    let mut omit = request(
        server.url_for_host("a.localhost", "/clear"),
        RequestDestination::Empty,
        Some(first_party("a.localhost")),
    );
    omit.credentials = CredentialsMode::Omit;
    load(&network, omit).unwrap();
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/echo"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "sid=1");
    load(&network, set_local.clone()).unwrap();
    assert_eq!(hits(&server, "/set"), 2);
    assert!(delegate.storage_keys.lock().unwrap().is_empty());
    assert!(delegate.memory_origins.lock().unwrap().is_empty());

    // 3. Trustworthy a.localhost without TrustedParams: ignored.
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/clear"),
            RequestDestination::Empty,
            None,
        ),
    )
    .unwrap();
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/echo"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "sid=1");
    load(&network, set_local).unwrap();
    assert_eq!(hits(&server, "/set"), 2);
    assert!(delegate.storage_keys.lock().unwrap().is_empty());
    assert!(delegate.memory_origins.lock().unwrap().is_empty());
}

/// Same-response `Set-Cookie` is cleared regardless of header order (before or
/// after `Clear-Site-Data`), and redirect hops / 401 Basic challenge retries
/// each run `Clear-Site-Data` before the next request goes out.
#[test]
fn set_cookie_ordering_redirects_and_401_retry() {
    let server = server(&[
        (
            "/before-cookies",
            Route::ok("text/plain", "ok")
                .with_header("Set-Cookie", "a=1")
                .with_header("Clear-Site-Data", "\"cookies\""),
        ),
        (
            "/after-cookies",
            Route::ok("text/plain", "ok")
                .with_header("Clear-Site-Data", "\"cookies\"")
                .with_header("Set-Cookie", "b=2"),
        ),
        (
            "/after-all",
            Route::ok("text/plain", "ok")
                .with_header("Clear-Site-Data", "\"*\"")
                .with_header("Set-Cookie", "c=3"),
        ),
        (
            "/set",
            Route::ok("text/plain", "set").with_header("Set-Cookie", "sess=alive"),
        ),
        (
            "/redirect-clear",
            Route::redirect(302, "/echo").with_header("Clear-Site-Data", "\"cookies\""),
        ),
        (
            "/auth",
            Route::new(401, "auth")
                .with_header("Content-Type", "text/plain")
                .with_header("WWW-Authenticate", "Basic realm=\"t\"")
                .with_header("Clear-Site-Data", "\"cookies\"")
                .then(
                    Route::ok("text/plain", "authed")
                        .with_header("Set-Cookie", "post=1")
                        .with_header("Clear-Site-Data", "\"cookies\""),
                ),
        ),
        ("/echo", Route::ok("text/plain", "echo")),
    ]);
    let network = network();
    let a = |path: &str| server.url_for_host("a.localhost", path);

    for path in ["/before-cookies", "/after-cookies", "/after-all"] {
        load(
            &network,
            request(
                a(path),
                RequestDestination::Empty,
                Some(first_party("a.localhost")),
            ),
        )
        .unwrap();
        load(
            &network,
            request(
                a("/echo"),
                RequestDestination::Empty,
                Some(first_party("a.localhost")),
            ),
        )
        .unwrap();
        assert_eq!(sent_cookies(&server, "/echo"), "", "after {path}");
    }

    // Redirect hop clears before following to /echo.
    load(
        &network,
        request(
            a("/set"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    load(
        &network,
        request(
            a("/redirect-clear"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "");

    // 401 Basic challenge clears before retry, and retry response clears too.
    load(
        &network,
        request(
            a("/set"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    let mut auth_url = url::Url::parse(&a("/auth")).unwrap();
    auth_url.set_username("alice").unwrap();
    auth_url.set_password(Some("secret")).unwrap();
    let res = load(
        &network,
        request(
            auth_url.to_string(),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(res.head.status, 200);
    let auth_reqs: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|r| r.target == "/auth")
        .collect();
    assert_eq!(auth_reqs.len(), 2);
    assert_eq!(auth_reqs[0].header("cookie"), Some("sess=alive"));
    // Retry request saw cookies already cleared by the 401 response.
    assert_eq!(auth_reqs[1].header("cookie"), None);
    // And the retry response's own `Set-Cookie: post=1` + `Clear-Site-Data` left no cookie.
    load(
        &network,
        request(
            a("/echo"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "");
}

/// Cookie clearing respects CHIPS partition boundaries and persists deletions
/// to SQLite:
/// - Third-party clear deletes only that partition's `Partitioned` cookies,
///   preserving first-party unpartitioned cookies and other partitions.
/// - First-party clear (from a subdomain too) deletes all unpartitioned
///   cookies under the registrable domain plus its own first-party partition,
///   preserving other top-level sites' partitions and other domains.
#[test]
fn cookies_clear_respects_partitions_and_persists_to_sqlite() {
    let dir = scratch("cookie-partitions");
    let server = server(&[
        (
            "/set-fp",
            Route::ok("text/plain", "ok")
                .with_header("Set-Cookie", "host=1; Max-Age=3600")
                .with_header("Set-Cookie", "dom=1; Domain=a.localhost; Max-Age=3600")
                .with_header("Set-Cookie", "sec=1; Secure; HttpOnly; Max-Age=3600")
                .with_header("Set-Cookie", "fp_chip=1; Secure; Partitioned; Max-Age=3600"),
        ),
        (
            "/set-chip",
            Route::ok("text/plain", "ok").with_header(
                "Set-Cookie",
                "tp_chip=1; SameSite=None; Secure; Partitioned; Max-Age=3600",
            ),
        ),
        (
            "/clear",
            Route::ok("text/plain", "ok").with_header("Clear-Site-Data", "\"cookies\""),
        ),
        ("/echo", Route::ok("text/plain", "echo")),
    ]);

    {
        let network = network_with(Some(dir.clone()), None);
        // Populate first-party cookies on a.localhost, other domain b.localhost,
        // and partitioned cookies of a.localhost under top b.localhost and c.localhost.
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/set-fp"),
                RequestDestination::Empty,
                Some(first_party("a.localhost")),
            ),
        )
        .unwrap();
        load(
            &network,
            request(
                server.url_for_host("b.localhost", "/set-fp"),
                RequestDestination::Empty,
                Some(first_party("b.localhost")),
            ),
        )
        .unwrap();
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/set-chip"),
                RequestDestination::Empty,
                Some(third_party("b.localhost", "a.localhost")),
            ),
        )
        .unwrap();
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/set-chip"),
                RequestDestination::Empty,
                Some(third_party("c.localhost", "a.localhost")),
            ),
        )
        .unwrap();

        // Third-party clear in top=b.localhost deletes ONLY a.localhost's
        // partition under b.localhost; first-party a.localhost and top=c.localhost
        // stay intact.
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/clear"),
                RequestDestination::Empty,
                Some(third_party("b.localhost", "a.localhost")),
            ),
        )
        .unwrap();
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                Some(third_party("b.localhost", "a.localhost")),
            ),
        )
        .unwrap();
        assert_eq!(sent_cookies(&server, "/echo"), "");

        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                Some(third_party("c.localhost", "a.localhost")),
            ),
        )
        .unwrap();
        assert_eq!(sent_cookies(&server, "/echo"), "tp_chip=1");

        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                Some(first_party("a.localhost")),
            ),
        )
        .unwrap();
        assert_eq!(
            sent_cookies(&server, "/echo"),
            "dom=1; fp_chip=1; host=1; sec=1"
        );

        // First-party clear from subdomain `sub.a.localhost` clears all
        // unpartitioned cookies under `a.localhost` (registrable domain) +
        // first-party partition, while preserving top=c.localhost partition
        // and b.localhost's cookies.
        load(
            &network,
            request(
                server.url_for_host("sub.a.localhost", "/clear"),
                RequestDestination::Empty,
                Some(first_party("a.localhost")),
            ),
        )
        .unwrap();
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                Some(first_party("a.localhost")),
            ),
        )
        .unwrap();
        assert_eq!(sent_cookies(&server, "/echo"), "");
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/echo"),
                RequestDestination::Empty,
                Some(third_party("c.localhost", "a.localhost")),
            ),
        )
        .unwrap();
        assert_eq!(sent_cookies(&server, "/echo"), "tp_chip=1");
        load(
            &network,
            request(
                server.url_for_host("b.localhost", "/echo"),
                RequestDestination::Empty,
                Some(first_party("b.localhost")),
            ),
        )
        .unwrap();
        assert_eq!(sent_cookies(&server, "/echo"), "fp_chip=1; host=1; sec=1");
    }

    // Reopen SQLite store: cleared cookies stay gone; surviving ones remain.
    let reopened = network_with(Some(dir), None);
    load(
        &reopened,
        request(
            server.url_for_host("a.localhost", "/echo"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "");
    load(
        &reopened,
        request(
            server.url_for_host("a.localhost", "/echo"),
            RequestDestination::Empty,
            Some(third_party("c.localhost", "a.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "tp_chip=1");
    load(
        &reopened,
        request(
            server.url_for_host("b.localhost", "/echo"),
            RequestDestination::Empty,
            Some(first_party("b.localhost")),
        ),
    )
    .unwrap();
    assert_eq!(sent_cookies(&server, "/echo"), "fp_chip=1; host=1; sec=1");
}

fn run_http_cache_clear_suite(cache_dir: Option<PathBuf>) {
    let server = server(&[
        (
            "/res",
            Route::ok("text/plain", "cached-body").with_header("Cache-Control", "max-age=60"),
        ),
        (
            "/self-clear",
            Route::ok("text/plain", "never-cached")
                .with_header("Cache-Control", "max-age=60")
                .with_header("Clear-Site-Data", "\"cache\""),
        ),
        (
            "/clear-cache",
            Route::ok("text/plain", "cleared").with_header("Clear-Site-Data", "\"cache\""),
        ),
    ]);

    let aba_trusted = TrustedParams {
        site_for_cookies: None,
        top_frame_site: Some("http://a.localhost".to_owned()),
        frame_site: Some("http://a.localhost".to_owned()),
        initiator: Some("http://a.localhost".to_owned()),
        is_main_frame_navigation: false,
        has_user_activation: false,
        has_storage_access: false,
        embedder_policy: Default::default(),
        referrer: None,
        referrer_policy: Default::default(),
    };

    {
        let network = network_with(None, cache_dir.clone());
        let fp_a = request(
            server.url_for_host("a.localhost", "/res"),
            RequestDestination::Image,
            Some(first_party("a.localhost")),
        );
        let sub_a = request(
            server.url_for_host("sub.a.localhost", "/res"),
            RequestDestination::Image,
            Some(first_party("a.localhost")),
        );
        let tp_a_in_b = request(
            server.url_for_host("a.localhost", "/res"),
            RequestDestination::Image,
            Some(third_party("b.localhost", "a.localhost")),
        );
        let aba_a = request(
            server.url_for_host("a.localhost", "/res"),
            RequestDestination::Image,
            Some(aba_trusted.clone()),
        );

        // Warm all 4 distinct entries (4 server hits).
        for req in [&fp_a, &sub_a, &tp_a_in_b, &aba_a] {
            load(&network, req.clone()).unwrap();
        }
        assert_eq!(hits(&server, "/res"), 4);

        // Verify all 4 are cache hits (still 4 server hits).
        for req in [&fp_a, &sub_a, &tp_a_in_b, &aba_a] {
            let res = load(&network, req.clone()).unwrap();
            assert_eq!(res.encoded_body_length, 0);
        }
        assert_eq!(hits(&server, "/res"), 4);

        // Clear first-party a.localhost cache: evicts ONLY fp_a.
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/clear-cache"),
                RequestDestination::Document,
                Some(main_nav("a.localhost")),
            ),
        )
        .unwrap();
        // sub_a, tp_a_in_b, and aba_a remain cache hits!
        for req in [&sub_a, &tp_a_in_b, &aba_a] {
            let res = load(&network, req.clone()).unwrap();
            assert_eq!(res.encoded_body_length, 0);
        }
        assert_eq!(hits(&server, "/res"), 4);
        // fp_a misses and hits the server again (5th hit) and re-caches.
        load(&network, fp_a.clone()).unwrap();
        assert_eq!(hits(&server, "/res"), 5);

        // Clear ABA partition of a.localhost: evicts ONLY aba_a, preserving fp_a.
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/clear-cache"),
                RequestDestination::Empty,
                Some(aba_trusted.clone()),
            ),
        )
        .unwrap();
        assert_eq!(load(&network, fp_a.clone()).unwrap().encoded_body_length, 0);
        assert_eq!(hits(&server, "/res"), 5);
        load(&network, aba_a.clone()).unwrap();
        assert_eq!(hits(&server, "/res"), 6);

        // A response with both `Cache-Control: max-age=60` and
        // `Clear-Site-Data: "cache"` dooms its own in-flight Recorder and is
        // never stored in the cache.
        let self_clear = request(
            server.url_for_host("a.localhost", "/self-clear"),
            RequestDestination::Document,
            Some(main_nav("a.localhost")),
        );
        load(&network, self_clear.clone()).unwrap();
        load(&network, self_clear).unwrap();
        assert_eq!(hits(&server, "/self-clear"), 2);

        // Clear fp_a one final time before reopening disk cache.
        load(
            &network,
            request(
                server.url_for_host("a.localhost", "/clear-cache"),
                RequestDestination::Document,
                Some(main_nav("a.localhost")),
            ),
        )
        .unwrap();
    }

    if let Some(dir) = cache_dir {
        let reopened = network_with(None, Some(dir));
        let sub_a = request(
            server.url_for_host("sub.a.localhost", "/res"),
            RequestDestination::Image,
            Some(first_party("a.localhost")),
        );
        let fp_a = request(
            server.url_for_host("a.localhost", "/res"),
            RequestDestination::Image,
            Some(first_party("a.localhost")),
        );
        // sub_a survived on disk; fp_a was deleted from SQLite.
        assert_eq!(load(&reopened, sub_a).unwrap().encoded_body_length, 0);
        assert_eq!(hits(&server, "/res"), 6);
        load(&reopened, fp_a).unwrap();
        assert_eq!(hits(&server, "/res"), 7);
    }
}

#[test]
fn http_cache_selective_clear_memory_and_disk() {
    run_http_cache_clear_suite(None);
    run_http_cache_clear_suite(Some(scratch("http-cache-disk")));
}

/// `Clear-Site-Data: "clientHints"`, `"cookies"`, `"cache"`, and `"*"` clear
/// persisted `Accept-CH` opt-ins for the response origin; `"storage"` and
/// other origins leave `Accept-CH` intact.
#[test]
fn accept_ch_is_cleared_by_client_hints_cookies_cache_and_wildcard() {
    let server = server(&[
        (
            "/opt-in",
            Route::ok("text/html", "ok").with_header("Accept-CH", "Sec-CH-UA-Model"),
        ),
        (
            "/clear-hints",
            Route::ok("text/html", "ok").with_header("Clear-Site-Data", "\"clientHints\""),
        ),
        (
            "/clear-cookies",
            Route::ok("text/html", "ok").with_header("Clear-Site-Data", "\"cookies\""),
        ),
        (
            "/clear-cache",
            Route::ok("text/html", "ok").with_header("Clear-Site-Data", "\"cache\""),
        ),
        (
            "/clear-all",
            Route::ok("text/html", "ok").with_header("Clear-Site-Data", "\"*\""),
        ),
        (
            "/clear-storage",
            Route::ok("text/html", "ok").with_header("Clear-Site-Data", "\"storage\""),
        ),
        ("/check", Route::ok("text/html", "check")),
    ]);
    let network = network();
    let check_hint = |host: &str| {
        let req = request(
            server.url_for_host(host, "/check"),
            RequestDestination::Document,
            Some(main_nav(host)),
        );
        load_with_options(
            &network,
            req,
            LoadOptions {
                client_hints: ClientHintContext::top_level(),
                ..Default::default()
            },
        )
        .unwrap();
        server
            .requests()
            .into_iter()
            .rfind(|r| r.target == "/check")
            .and_then(|r| r.header("sec-ch-ua-model").map(str::to_owned))
            .is_some()
    };

    // Opt in b.localhost once so we verify a.localhost clears never touch it.
    load_with_options(
        &network,
        request(
            server.url_for_host("b.localhost", "/opt-in"),
            RequestDestination::Document,
            Some(main_nav("b.localhost")),
        ),
        LoadOptions {
            client_hints: ClientHintContext::top_level(),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(check_hint("b.localhost"));

    for clear_path in [
        "/clear-hints",
        "/clear-cookies",
        "/clear-cache",
        "/clear-all",
    ] {
        load_with_options(
            &network,
            request(
                server.url_for_host("a.localhost", "/opt-in"),
                RequestDestination::Document,
                Some(main_nav("a.localhost")),
            ),
            LoadOptions {
                client_hints: ClientHintContext::top_level(),
                ..Default::default()
            },
        )
        .unwrap();
        assert!(check_hint("a.localhost"), "baseline before {clear_path}");

        load_with_options(
            &network,
            request(
                server.url_for_host("a.localhost", clear_path),
                RequestDestination::Empty,
                Some(first_party("a.localhost")),
            ),
            LoadOptions::default(),
        )
        .unwrap();
        assert!(!check_hint("a.localhost"), "cleared after {clear_path}");
    }

    // `"storage"` does NOT clear Accept-CH, and b.localhost stayed opted in.
    load_with_options(
        &network,
        request(
            server.url_for_host("a.localhost", "/opt-in"),
            RequestDestination::Document,
            Some(main_nav("a.localhost")),
        ),
        LoadOptions {
            client_hints: ClientHintContext::top_level(),
            ..Default::default()
        },
    )
    .unwrap();
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/clear-storage"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert!(check_hint("a.localhost"));
    assert!(check_hint("b.localhost"));

    // Third-party `"clientHints"` does NOT clear first-party Accept-CH.
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/clear-hints"),
            RequestDestination::Empty,
            Some(third_party("b.localhost", "a.localhost")),
        ),
    )
    .unwrap();
    assert!(check_hint("a.localhost"));
    assert!(check_hint("b.localhost"));
}

/// `ClearSiteDataDelegate` receives exact partitioned `StorageKey`s and
/// `Origin`s, and `url_loader` awaits `clear_storage`'s `done` callback before
/// delivering the response.
#[test]
fn delegate_receives_partitioned_keys_and_blocks_response_until_done() {
    let server = server(&[
        (
            "/storage",
            Route::ok("text/plain", "ok").with_header("Clear-Site-Data", "\"storage\""),
        ),
        (
            "/cache",
            Route::ok("text/plain", "ok").with_header("Clear-Site-Data", "\"cache\""),
        ),
        (
            "/all",
            Route::ok("text/plain", "ok").with_header("Clear-Site-Data", "\"*\""),
        ),
    ]);
    let network = network();
    let delegate = Arc::new(RecordingDelegate {
        delay_storage: Some(Duration::from_millis(30)),
        ..Default::default()
    });
    network.set_clear_site_data_delegate(delegate.clone());

    let port = url::Url::parse(&server.url("/")).unwrap().port().unwrap();

    // First-party storage clear awaits `done` before returning.
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/storage"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();
    assert!(delegate.storage_completed.load(Ordering::SeqCst));
    assert!(delegate.memory_origins.lock().unwrap().is_empty());

    // Third-party storage clear (b.localhost inside a.localhost).
    load(
        &network,
        request(
            server.url_for_host("b.localhost", "/storage"),
            RequestDestination::Empty,
            Some(third_party("a.localhost", "b.localhost")),
        ),
    )
    .unwrap();

    // Double-partitioned ABA storage clear (a.localhost inside b inside a.localhost).
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/storage"),
            RequestDestination::Empty,
            Some(third_party("a.localhost", "a.localhost")),
        ),
    )
    .unwrap();

    // Cache-only clear invokes clear_memory_cache alone.
    load(
        &network,
        request(
            server.url_for_host("a.localhost", "/cache"),
            RequestDestination::Empty,
            Some(first_party("a.localhost")),
        ),
    )
    .unwrap();

    // Wildcard invokes both.
    load(
        &network,
        request(
            server.url_for_host("b.localhost", "/all"),
            RequestDestination::Document,
            Some(main_nav("b.localhost")),
        ),
    )
    .unwrap();

    let storage_keys: Vec<Option<String>> = delegate
        .storage_keys
        .lock()
        .unwrap()
        .iter()
        .map(StorageKey::serialize)
        .collect();
    assert_eq!(
        storage_keys,
        vec![
            Some(format!("http://a.localhost:{port}/")),
            Some(format!("http://b.localhost:{port}/^0http://a.localhost")),
            Some(format!("http://a.localhost:{port}/^31")),
            Some(format!("http://b.localhost:{port}/")),
        ]
    );
    let origins: Vec<String> = delegate
        .memory_origins
        .lock()
        .unwrap()
        .iter()
        .map(Origin::ascii_serialization)
        .collect();
    assert_eq!(
        origins,
        vec![
            format!("http://a.localhost:{port}"),
            format!("http://b.localhost:{port}"),
        ]
    );
}
