//! The HTTP cache, end to end through the `NetworkService` thread against a
//! local test server: which loads reach the server, what they send, and
//! what the page gets.

use std::collections::HashMap;
use std::io::Write as _;
use std::time::Duration;

use crossbeam_channel::unbounded;
use ipc::data_pipe;
use net::test_server::{Gate, Route, TestServer, Unanswered};
use net::{AtRedirects, LoadHandle, NetworkContext, NetworkContextParams, UrlLoaderClient};
use protocol::network::{
    CacheState, CompletionStatus, LoadFlags, LoadResult, NetErrorCode, RedirectInfo,
    RequestDestination, ResourceRequest, ResponseHead, TrustedParams,
};

mod parts;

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
    NetworkContext::start(NetworkContextParams::default()).expect("the network service starts")
}

/// A subresource's trusted params: in a frame of `frame` in a top-level
/// frame of `top`.
fn in_frame(top: &str, frame: &str) -> Option<TrustedParams> {
    Some(TrustedParams {
        top_frame_site: Some(top.to_owned()),
        frame_site: Some(frame.to_owned()),
        initiator: Some(frame.to_owned()),
        ..TrustedParams::default()
    })
}

/// An image request of `url` in a page of `http://a.test`.
fn image(url: &str) -> ResourceRequest {
    let mut request = ResourceRequest::try_new(url, RequestDestination::Image).unwrap();
    request.trusted = in_frame("http://a.test", "http://a.test");
    request
}

fn with_header(mut request: ResourceRequest, name: &str, value: &str) -> ResourceRequest {
    request.headers.push((name.to_owned(), value.to_owned()));
    request
}

fn load(network: &NetworkContext, request: ResourceRequest) -> LoadResult {
    let (tx, rx) = unbounded();
    crate::whole::fetch(network, request, move |result| {
        let _ = tx.send(result);
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the network service answers")
}

fn body(network: &NetworkContext, request: ResourceRequest) -> Vec<u8> {
    load(network, request).expect("it loads").body.to_vec()
}

/// How many requests of `target` the server got.
fn hits(server: &TestServer, target: &str) -> usize {
    server
        .requests()
        .iter()
        .filter(|request| request.target == target)
        .count()
}

/// The `name` header of the server's `n`th request of `target`.
fn sent(server: &TestServer, target: &str, n: usize, name: &str) -> Option<String> {
    server
        .requests()
        .iter()
        .filter(|request| request.target == target)
        .nth(n)
        .and_then(|request| request.header(name).map(str::to_owned))
}

#[test]
fn a_fresh_response_answers_without_the_network() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels").with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    assert_eq!(body(&network, image(&server.url("/i"))), b"pixels");
    let again = load(&network, image(&server.url("/i"))).expect("it loads");
    assert_eq!(again.body.to_vec(), b"pixels");
    assert_eq!(again.head.status, 200);
    // Nothing came over the network.
    assert_eq!(again.encoded_body_length, 0);
    assert_eq!(again.head.cache_state, CacheState::Local { body_length: 6 });
    assert_eq!(hits(&server, "/i"), 1);
}

/// A response says until when who has it may use it again: as long after it
/// was made, whether it comes from its server or the HTTP cache; no longer
/// once redirected, as that is up to the redirect too; never one that isn't
/// to be kept.
#[test]
fn a_response_tells_how_long_it_is_fresh() {
    // Made at a set time, so that how long the loads take says nothing.
    let made = 1_767_225_600_000_000;
    let until = Some(made + 1_000_000_000_000_000);
    let route = |body: &str, cache: &str| {
        Route::ok("image/png", body)
            .with_header("Date", "Thu, 01 Jan 2026 00:00:00 GMT")
            .with_header("Cache-Control", cache)
    };
    let long = "max-age=1000000000";
    let server = server(&[
        ("/i", route("a", long)),
        ("/moved", Route::redirect(302, "/i")),
        (
            "/validated",
            route("b", "max-age=0")
                .with_header("ETag", "\"v1\"")
                .revalidated()
                .with_304_header("Cache-Control", long),
        ),
        ("/never", route("c", "no-store")),
        // As old as it took to come.
        (
            "/slow",
            Route::ok("image/png", "d")
                .with_header("Cache-Control", "max-age=1")
                .with_delay(Duration::from_millis(1200)),
        ),
    ]);
    let network = network();
    let told = |path: &str| {
        let response = load(&network, image(&server.url(path))).expect("it loads");
        (
            response.head.cache_state.is_cached(),
            response.head.fresh_until,
        )
    };
    assert_eq!(told("/i"), (false, until));
    assert_eq!(told("/i"), (true, until));
    assert_eq!(told("/moved").1, Some(i64::MIN));
    assert_eq!(told("/validated"), (false, Some(i64::MIN)));
    assert_eq!(told("/validated"), (true, until), "as its 304 says");
    assert_eq!(told("/never"), (false, None));
    assert_eq!(told("/slow"), (false, Some(i64::MIN)));
}

#[test]
fn heuristic_freshness_from_last_modified() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Last-Modified", "Mon, 01 Jan 2024 00:00:00 GMT"),
    )]);
    let network = network();
    body(&network, image(&server.url("/i")));
    body(&network, image(&server.url("/i")));
    assert_eq!(hits(&server, "/i"), 1);
}

#[test]
fn no_store_and_nothing_to_go_by_go_to_the_network() {
    let server = server(&[
        (
            "/no-store",
            Route::ok("image/png", "a")
                .with_header("Cache-Control", "max-age=60, no-store")
                .with_header("ETag", "\"a\""),
        ),
        ("/plain", Route::ok("image/png", "b")),
    ]);
    let network = network();
    for _ in 0..2 {
        body(&network, image(&server.url("/no-store")));
        body(&network, image(&server.url("/plain")));
    }
    assert_eq!(hits(&server, "/no-store"), 2);
    assert_eq!(hits(&server, "/plain"), 2);
    // Not kept, so not validated either; without validators, the second
    // goes out whole.
    assert_eq!(sent(&server, "/no-store", 1, "if-none-match"), None);
    assert_eq!(sent(&server, "/plain", 1, "if-none-match"), None);
    assert_eq!(sent(&server, "/plain", 1, "if-modified-since"), None);
}

#[test]
fn a_stale_one_is_validated_and_a_304_answers_with_it() {
    let route = Route::ok("image/png", "pixels")
        .with_header("Cache-Control", "no-cache")
        .with_header("ETag", "\"v1\"")
        .with_header("Last-Modified", "Mon, 01 Jan 2024 00:00:00 GMT")
        .revalidated();
    let server = server(&[("/i", route.clone())]);
    let network = network();
    let first = load(&network, image(&server.url("/i"))).expect("it loads");
    assert_eq!(first.head.cache_state, CacheState::NotCached);
    let wait = Duration::from_millis(100);
    server.serve("/i", route.with_delay(wait));
    let again = load(&network, image(&server.url("/i"))).expect("it loads");
    assert_eq!(again.head.status, 200);
    assert_eq!(again.body.to_vec(), b"pixels");
    assert_eq!(hits(&server, "/i"), 2);
    // From the cache, but as long after its request as the server took.
    assert_eq!(
        again.head.cache_state,
        CacheState::Validated { body_length: 6 }
    );
    let timing = again.head.timing.unwrap();
    assert!(
        timing
            .receive_headers_end
            .saturating_since(timing.request_start)
            >= wait,
        "{timing:?}"
    );
    assert_eq!(
        sent(&server, "/i", 1, "if-none-match").as_deref(),
        Some("\"v1\"")
    );
    assert_eq!(
        sent(&server, "/i", 1, "if-modified-since").as_deref(),
        Some("Mon, 01 Jan 2024 00:00:00 GMT")
    );
}

#[test]
fn a_304s_headers_update_the_entry() {
    // Stale as it came; the 304 says it is fresh for a minute.
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "no-cache")
            .with_header("ETag", "\"v1\"")
            .with_304_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    for _ in 0..3 {
        assert_eq!(body(&network, image(&server.url("/i"))), b"pixels");
    }
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn a_304_that_says_no_store_drops_the_entry() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "no-cache")
            .with_header("ETag", "\"v1\"")
            .with_304_header("Cache-Control", "no-store"),
    )]);
    let network = network();
    for _ in 0..3 {
        assert_eq!(body(&network, image(&server.url("/i"))), b"pixels");
    }
    // The second was validated and answered; the third had nothing to
    // validate.
    assert_eq!(hits(&server, "/i"), 3);
    assert_eq!(
        sent(&server, "/i", 1, "if-none-match").as_deref(),
        Some("\"v1\"")
    );
    assert_eq!(sent(&server, "/i", 2, "if-none-match"), None);
}

#[test]
fn a_vary_that_differs_goes_to_the_network() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "max-age=60")
            .with_header("Vary", "X-Mode"),
    )]);
    let network = network();
    let mode = |value| with_header(image(&server.url("/i")), "x-mode", value);
    body(&network, mode("a"));
    body(&network, mode("a"));
    assert_eq!(hits(&server, "/i"), 1);
    body(&network, mode("b"));
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn vary_accept_goes_by_the_accept_the_transport_sends() {
    let server = server(&[(
        "/r",
        Route::ok("text/plain", "r")
            .with_header("Cache-Control", "max-age=60")
            .with_header("Vary", "Accept"),
    )]);
    let network = network();
    let as_fetch = || {
        let mut request = image(&server.url("/r"));
        request.destination = RequestDestination::Empty;
        request
    };
    body(&network, image(&server.url("/r")));
    // An image's `Accept` isn't `fetch()`'s.
    body(&network, as_fetch());
    assert_eq!(hits(&server, "/r"), 2);
    body(&network, as_fetch());
    assert_eq!(hits(&server, "/r"), 2);
}

/// A `fetch()`'s may come compressed, a sound's not.
#[test]
fn vary_accept_encoding_goes_by_the_codings_the_transport_asks_for() {
    for (vary, expected) in [("Accept-Encoding", 2), ("Accept-Language", 1)] {
        let server = server(&[(
            "/r",
            Route::ok("audio/mpeg", "la")
                .with_header("Cache-Control", "max-age=60")
                .with_header("Vary", vary),
        )]);
        let network = network();
        let request = |destination| {
            let mut request = image(&server.url("/r"));
            request.destination = destination;
            request
        };
        body(&network, request(RequestDestination::Empty));
        body(&network, request(RequestDestination::Audio));
        assert_eq!(hits(&server, "/r"), expected, "{vary}");
        body(&network, request(RequestDestination::Audio));
        assert_eq!(hits(&server, "/r"), expected, "{vary}");
    }
}

#[test]
fn entries_are_kept_by_top_level_and_frame_site() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels").with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let framed = |top: &str, frame: &str| {
        let mut request = image(&server.url("/i"));
        request.trusted = in_frame(top, frame);
        request
    };
    body(&network, framed("http://a.test", "http://a.test"));
    body(&network, framed("http://a.test", "http://a.test"));
    assert_eq!(hits(&server, "/i"), 1);
    body(&network, framed("http://b.test", "http://a.test"));
    assert_eq!(hits(&server, "/i"), 2);
    body(&network, framed("http://a.test", "http://x.test"));
    assert_eq!(hits(&server, "/i"), 3);
}

#[test]
fn no_site_no_cache() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels").with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let untrusted =
        || ResourceRequest::try_new(server.url("/i"), RequestDestination::Image).unwrap();
    body(&network, untrusted());
    body(&network, untrusted());
    let opaque = || {
        let mut request = image(&server.url("/i"));
        request.trusted.as_mut().expect("trusted").frame_site = None;
        request
    };
    body(&network, opaque());
    body(&network, opaque());
    assert_eq!(hits(&server, "/i"), 4);
}

#[test]
fn a_post_that_works_drops_the_entry() {
    let server = server(&[
        (
            "/r",
            Route::ok("text/plain", "resource").with_header("Cache-Control", "max-age=60"),
        ),
        ("POST /r", Route::ok("text/plain", "done")),
        (
            "/kept",
            Route::ok("text/plain", "resource").with_header("Cache-Control", "max-age=60"),
        ),
        ("POST /kept", Route::new(500, "failed")),
    ]);
    let network = network();
    let get = || image(&server.url("/r"));
    body(&network, get());
    body(&network, get());
    assert_eq!(hits(&server, "/r"), 1);
    let mut post = image(&server.url("/r"));
    post.method = "POST".to_owned();
    post.destination = RequestDestination::Empty;
    body(&network, post);
    body(&network, get());
    // The POST and the GET after it.
    assert_eq!(hits(&server, "/r"), 3);
    // One that fails changed nothing.
    body(&network, image(&server.url("/kept")));
    let mut post = image(&server.url("/kept"));
    post.method = "POST".to_owned();
    post.destination = RequestDestination::Empty;
    body(&network, post);
    body(&network, image(&server.url("/kept")));
    assert_eq!(hits(&server, "/kept"), 2);
}

#[test]
fn request_headers_say_how_the_cache_is_used() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "max-age=60")
            .with_header("ETag", "\"v1\"")
            .revalidated(),
    )]);
    let network = network();
    let url = server.url("/i");
    body(&network, image(&url));
    // `no-cache`: fetched again, whole, and kept.
    body(&network, with_header(image(&url), "pragma", "no-cache"));
    assert_eq!(hits(&server, "/i"), 2);
    assert_eq!(sent(&server, "/i", 1, "if-none-match"), None);
    body(&network, image(&url));
    assert_eq!(hits(&server, "/i"), 2);
    // `max-age=0`: validated.
    body(
        &network,
        with_header(image(&url), "cache-control", "max-age=0"),
    );
    assert_eq!(hits(&server, "/i"), 3);
    assert_eq!(
        sent(&server, "/i", 2, "if-none-match").as_deref(),
        Some("\"v1\"")
    );
    // `If-Match`: past the cache.
    body(&network, with_header(image(&url), "if-match", "\"v1\""));
    assert_eq!(hits(&server, "/i"), 4);
    // One that also has a `Range` too.
    let both = with_header(image(&url), "if-match", "\"v1\"");
    body(&network, with_header(both, "range", "bytes=0-1"));
    assert_eq!(hits(&server, "/i"), 5);
}

/// `url`, the part of it `range` says.
fn part(url: &str, range: &str) -> ResourceRequest {
    with_header(image(url), "range", range)
}

fn response_header<'a>(response: &'a LoadResult, name: &str) -> Option<&'a str> {
    let head = &response.as_ref().expect("it loads").head;
    let mut values = head.headers.iter().filter(|(header, _)| header == name);
    let value = values.next().map(|(_, value)| value.as_str());
    assert!(values.next().is_none(), "one {name} at most");
    value
}

/// The status, body and `Content-Range` of what `request` gets.
fn answered(network: &NetworkContext, request: ResourceRequest) -> (u16, Vec<u8>, Option<String>) {
    let response = load(network, request);
    let range = response_header(&response, "content-range").map(str::to_owned);
    let response = response.expect("it loads");
    (response.head.status, response.body.to_vec(), range)
}

#[test]
fn a_part_is_answered_from_a_whole_stored_response() {
    let route = Route::ok("image/png", "0123456789")
        .with_header("Cache-Control", "max-age=60")
        .with_header("ETag", "\"v1\"")
        .with_ranges();
    let server = server(&[("/i", route)]);
    let network = network();
    let url = server.url("/i");
    body(&network, image(&url));
    for (range, bytes, content_range) in [
        ("bytes=0-1", "01", "bytes 0-1/10"),
        ("bytes=7-", "789", "bytes 7-9/10"),
        ("bytes=-4", "6789", "bytes 6-9/10"),
        ("bytes=8-99", "89", "bytes 8-9/10"),
    ] {
        let response = load(&network, part(&url, range));
        assert_eq!(
            response_header(&response, "content-range"),
            Some(content_range)
        );
        assert_eq!(
            response_header(&response, "content-length"),
            Some(bytes.len().to_string().as_str())
        );
        assert_eq!(response_header(&response, "etag"), Some("\"v1\""));
        let response = response.expect("it loads");
        assert_eq!(
            (response.head.status, response.body.to_vec()),
            (206, bytes.into())
        );
        assert_eq!(response.head.status_text, "Partial Content");
        assert_eq!(response.encoded_body_length, 0);
    }
    // One it can't satisfy gets the whole.
    let whole = (200, b"0123456789".to_vec(), None);
    assert_eq!(answered(&network, part(&url, "bytes=10-")), whole);
    // From the cache or not at all, too.
    let mut only = part(&url, "bytes=0-1");
    only.load_flags.only_from_cache = true;
    assert_eq!(answered(&network, only).1, b"01");
    assert_eq!(hits(&server, "/i"), 1);
    // Past the cache: what isn't one valid range, a method that isn't
    // `GET`, and one with the caller's own validation.
    body(&network, part(&url, "bytes=0-1,3-4"));
    body(&network, part(&url, "bytes=2-1"));
    let mut head = part(&url, "bytes=0-1");
    head.method = "HEAD".to_owned();
    load(&network, head).expect("it loads");
    body(
        &network,
        with_header(part(&url, "bytes=0-1"), "if-none-match", "\"v1\""),
    );
    assert_eq!(hits(&server, "/i"), 5);
    assert_eq!(
        sent(&server, "/i", 1, "range").as_deref(),
        Some("bytes=0-1,3-4")
    );
    // None of which changed what is stored.
    assert_eq!(answered(&network, image(&url)), whole);
    assert_eq!(hits(&server, "/i"), 5);
}

#[test]
fn a_part_says_its_own_range_and_not_a_stored_one() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "0123456789")
            .with_header("Content-Range", "bytes 0-9/10")
            .with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let url = server.url("/i");
    body(&network, image(&url));
    let of_it = (206, b"23".to_vec(), Some("bytes 2-3/10".to_owned()));
    assert_eq!(answered(&network, part(&url, "bytes=2-3")), of_it);
    assert_eq!(hits(&server, "/i"), 1);
}

#[test]
fn a_part_of_a_stale_one_is_answered_once_validated() {
    let route = Route::ok("image/png", "0123456789")
        .with_header("Cache-Control", "no-cache")
        .with_header("ETag", "\"v1\"")
        .with_304_header("Cache-Control", "max-age=60")
        .with_ranges();
    let server = server(&[("/i", route)]);
    let network = network();
    let url = server.url("/i");
    body(&network, image(&url));
    let of_it = (206, b"23".to_vec(), Some("bytes 2-3/10".to_owned()));
    assert_eq!(answered(&network, part(&url, "bytes=2-3")), of_it);
    assert_eq!(hits(&server, "/i"), 2);
    assert_eq!(
        sent(&server, "/i", 1, "range").as_deref(),
        Some("bytes=2-3")
    );
    assert_eq!(
        sent(&server, "/i", 1, "if-none-match").as_deref(),
        Some("\"v1\"")
    );
    // The `304` freshened all of it.
    assert_eq!(answered(&network, part(&url, "bytes=2-3")), of_it);
    assert_eq!(body(&network, image(&url)), b"0123456789");
    assert_eq!(hits(&server, "/i"), 2);
}

/// What is left stored of `/i`, a stale `first` loaded whole, once a
/// request for bytes 2 and 3 of it got `then`: its body, if any.
fn left_after(first: Route, then: Route) -> Option<Vec<u8>> {
    let server = server(&[("/i", first.then(then))]);
    let network = network();
    let url = server.url("/i");
    body(&network, image(&url));
    body(&network, part(&url, "bytes=2-3"));
    assert_eq!(hits(&server, "/i"), 2);
    let stored = flagged(&url, |flags| {
        flags.only_from_cache = true;
        flags.skip_cache_validation = true;
    });
    match load(&network, stored) {
        Ok(response) => Some(response.body.to_vec()),
        Err(error) => {
            assert_eq!(error.code, NetErrorCode::CacheMiss);
            None
        }
    }
}

#[test]
fn a_part_of_another_version_drops_what_is_stored() {
    let version = |body: &str, validator: (&str, &str)| {
        Route::ok("image/png", body)
            .with_header("Cache-Control", "no-cache")
            .with_header(validator.0, validator.1)
            .with_ranges()
    };
    let (v1, v2) = (("ETag", "\"v1\""), ("ETag", "\"v2\""));
    let old = || version("0123456789", v1);
    let kept = Some(b"0123456789".to_vec());
    // The server answers with a part though nothing changed: it stays.
    assert_eq!(left_after(old(), old()), kept);
    // Another version, by its `ETag`, its length, or having none.
    assert_eq!(left_after(old(), version("abcdefghij", v2)), None);
    assert_eq!(left_after(old(), version("0123456789a", v1)), None);
    let dated = |date| version("0123456789", ("Last-Modified", date));
    let (monday, tuesday) = (
        "Mon, 01 Jan 2024 00:00:00 GMT",
        "Tue, 02 Jan 2024 00:00:00 GMT",
    );
    assert_eq!(left_after(old(), dated(monday)), None);
    // Without an `ETag`, by `Last-Modified`.
    assert_eq!(left_after(dated(monday), dated(monday)), kept);
    assert_eq!(left_after(dated(monday), dated(tuesday)), None);
    // The range isn't one of the resource any more.
    let gone = Route::new(416, "").with_header("Content-Range", "bytes */1");
    assert_eq!(left_after(old(), gone.clone()), None);
    // With nothing to validate it with, that says nothing of it.
    let bare = Route::ok("image/png", "0123456789");
    assert_eq!(left_after(bare, gone), kept);
    // A server without ranges sends all of the new one.
    let whole = Route::ok("image/png", "new").with_header("ETag", "\"v2\"");
    assert_eq!(left_after(old(), whole), Some(b"new".to_vec()));
}

#[test]
fn a_part_with_nothing_stored_isnt_kept_but_a_whole_answer_is() {
    let server = server(&[
        (
            "/parts",
            Route::ok("image/png", "0123456789")
                .with_header("Cache-Control", "max-age=60")
                .with_ranges(),
        ),
        (
            "/whole",
            Route::ok("image/png", "0123456789").with_header("Cache-Control", "max-age=60"),
        ),
    ]);
    let network = network();
    let (parts, whole) = (server.url("/parts"), server.url("/whole"));
    let of_it = (206, b"01".to_vec(), Some("bytes 0-1/10".to_owned()));
    for _ in 0..2 {
        assert_eq!(answered(&network, part(&parts, "bytes=0-1")), of_it);
    }
    assert_eq!(hits(&server, "/parts"), 2);
    // A server without ranges sent all there is.
    let all = (200, b"0123456789".to_vec(), None);
    assert_eq!(answered(&network, part(&whole, "bytes=0-1")), all);
    assert_eq!(answered(&network, part(&whole, "bytes=0-1")), of_it);
    assert_eq!(body(&network, image(&whole)), b"0123456789");
    assert_eq!(hits(&server, "/whole"), 1);
    // Fetched again though it is stored, a part leaves it.
    let mut again = part(&whole, "bytes=0-1");
    again.load_flags.bypass_cache = true;
    assert_eq!(answered(&network, again), all);
    assert_eq!(hits(&server, "/whole"), 2);
}

#[test]
fn a_part_fetched_again_leaves_the_same_version_stored() {
    let route = |tag: &str| {
        Route::ok("image/png", "0123456789")
            .with_header("Cache-Control", "max-age=60")
            .with_header("ETag", tag)
            .with_ranges()
    };
    let server = server(&[
        ("/same", route("\"v1\"")),
        ("/new", route("\"v1\"").then(route("\"v2\""))),
    ]);
    let network = network();
    for (path, hits_after) in [("/same", 2), ("/new", 3)] {
        let url = server.url(path);
        body(&network, image(&url));
        let mut again = part(&url, "bytes=0-1");
        again.load_flags.bypass_cache = true;
        assert_eq!(answered(&network, again).0, 206);
        assert_eq!(sent(&server, path, 1, "if-none-match"), None);
        body(&network, image(&url));
        assert_eq!(hits(&server, path), hits_after, "{path}");
    }
}

#[test]
fn a_part_of_one_in_a_coding_goes_to_the_network() {
    let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    encoder.write_all(b"0123456789").unwrap();
    let coded = Route::ok("image/png", encoder.finish().unwrap())
        .with_header("Content-Encoding", "gzip")
        .with_header("ETag", "\"gzip\"")
        .with_header("Cache-Control", "max-age=60");
    let plain = Route::ok("image/png", "0123456789")
        .with_header("ETag", "\"plain\"")
        .with_ranges();
    let server = server(&[("/i", coded.then(plain))]);
    let network = network();
    let url = server.url("/i");
    assert_eq!(body(&network, image(&url)), b"0123456789");
    let mut only = part(&url, "bytes=2-3");
    only.load_flags.only_from_cache = true;
    let error = load(&network, only).expect_err("a miss");
    assert_eq!(error.code, NetErrorCode::CacheMiss);
    assert_eq!(answered(&network, part(&url, "bytes=2-3")).1, b"23");
    assert_eq!(hits(&server, "/i"), 2);
    assert_eq!(sent(&server, "/i", 1, "if-none-match"), None);
    // The coded one stays, for who wants all of it.
    assert_eq!(body(&network, image(&url)), b"0123456789");
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn a_part_of_a_stored_error_or_redirect_is_all_of_it() {
    let server = server(&[(
        "/gone",
        Route::new(404, "not here")
            .with_header("Content-Type", "image/png")
            .with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let url = server.url("/gone");
    let all = (404, b"not here".to_vec(), None);
    assert_eq!(answered(&network, part(&url, "bytes=0-1")), all);
    assert_eq!(answered(&network, part(&url, "bytes=0-1")), all);
    assert_eq!(hits(&server, "/gone"), 1);
}

#[test]
fn a_part_of_what_was_an_error_drops_the_error() {
    // Nothing but its status tells it from the resource.
    let server = server(&[(
        "/back",
        Route::new(404, "0123456789")
            .with_header("Content-Type", "image/png")
            .with_header("Cache-Control", "max-age=60")
            .then(
                Route::ok("image/png", "0123456789")
                    .with_header("Cache-Control", "max-age=60")
                    .with_ranges(),
            ),
    )]);
    let network = network();
    let url = server.url("/back");
    assert_eq!(answered(&network, image(&url)).0, 404);
    let mut again = part(&url, "bytes=0-1");
    again.load_flags.bypass_cache = true;
    assert_eq!(answered(&network, again).0, 206);
    assert_eq!(answered(&network, image(&url)).0, 200);
    assert_eq!(hits(&server, "/back"), 3);
}

#[test]
fn a_small_answer_to_who_wants_a_part_keeps_no_other_load_waiting() {
    // More than its pipe takes, less than a large one.
    let file = bytes(MIB * 3 / 2);
    let route = Route::ok("audio/mpeg", file.clone()).with_header("Cache-Control", "max-age=60");
    for route in [route.clone(), route.close_delimited()] {
        let server = server(&[("/file", route)]);
        let network = network();
        let url = server.url("/file");
        let _reading = stalled(&network, part(&url, "bytes=1-"));
        // The second is kept: one that had waited in vain would have gone past
        // the cache.
        for _ in 0..2 {
            assert!(body(&network, image(&url)) == file);
            assert_eq!(hits(&server, "/file"), 2);
        }
    }
}

#[test]
fn a_part_of_the_resource_isnt_kept() {
    let server = server(&[(
        "/i",
        Route::new(206, "012")
            .with_header("Content-Type", "image/png")
            .with_header("Content-Range", "bytes 0-2/5")
            .with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let url = server.url("/i");
    assert_eq!(body(&network, image(&url)), b"012");
    assert_eq!(body(&network, image(&url)), b"012");
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn the_callers_own_validation_goes_out_and_updates_the_entry() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "no-cache")
            .with_header("ETag", "\"v1\"")
            .with_304_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let url = server.url("/i");
    body(&network, image(&url));
    // Its own validators: out as it is, and the caller gets the 304.
    let response = load(
        &network,
        with_header(image(&url), "if-none-match", "\"v1\""),
    )
    .expect("it loads");
    assert_eq!(response.head.status, 304);
    assert_eq!(hits(&server, "/i"), 2);
    // The 304 freshened the entry.
    body(&network, image(&url));
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn the_callers_own_validation_of_nothing_stored_isnt_kept() {
    // Fresh for a minute, but asked for with validators the cache has no
    // response of: past the cache, and not kept.
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels").with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let url = server.url("/i");
    let response = load(
        &network,
        with_header(image(&url), "if-none-match", "\"other\""),
    )
    .expect("it loads");
    assert_eq!(response.head.status, 200);
    body(&network, image(&url));
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn a_head_uses_a_gets_entry_and_makes_none() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels").with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let head = || {
        let mut request = image(&server.url("/i"));
        request.method = "HEAD".to_owned();
        request
    };
    // No entry: out, and none made.
    let response = load(&network, head()).expect("it loads");
    assert_eq!(response.head.status, 200);
    body(&network, image(&server.url("/i")));
    assert_eq!(hits(&server, "/i"), 2);
    // Now the GET's answers it, without its body.
    let response = load(&network, head()).expect("it loads");
    assert_eq!(response.head.status, 200);
    assert!(response.body.is_empty());
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn a_head_answered_whole_drops_the_entry() {
    // Never a 304: a validation gets the whole response.
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "no-cache")
            .with_header("ETag", "\"v1\""),
    )]);
    let network = network();
    body(&network, image(&server.url("/i")));
    let mut head = image(&server.url("/i"));
    head.method = "HEAD".to_owned();
    load(&network, head).expect("it loads");
    assert_eq!(
        sent(&server, "/i", 1, "if-none-match").as_deref(),
        Some("\"v1\"")
    );
    // Nothing left to validate.
    body(&network, image(&server.url("/i")));
    assert_eq!(sent(&server, "/i", 2, "if-none-match"), None);
}

#[test]
fn a_permanent_redirect_is_kept() {
    let server = server(&[
        ("/old", Route::redirect(301, "/new")),
        (
            "/new",
            Route::ok("image/png", "pixels").with_header("Cache-Control", "max-age=60"),
        ),
    ]);
    let network = network();
    assert_eq!(body(&network, image(&server.url("/old"))), b"pixels");
    assert_eq!(body(&network, image(&server.url("/old"))), b"pixels");
    assert_eq!(hits(&server, "/old"), 1);
    assert_eq!(hits(&server, "/new"), 1);
}

#[test]
fn a_body_in_its_coding_is_kept_so_and_undone_again() {
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gzip.write_all(b"pixels, compressed").expect("compresses");
    let server = server(&[(
        "/i",
        Route::new(200, gzip.finish().expect("compresses"))
            .with_header("Content-Type", "image/png")
            .with_header("Content-Encoding", "gzip")
            .with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    assert_eq!(
        body(&network, image(&server.url("/i"))),
        b"pixels, compressed"
    );
    assert_eq!(
        body(&network, image(&server.url("/i"))),
        b"pixels, compressed"
    );
    assert_eq!(hits(&server, "/i"), 1);
}

#[test]
fn one_bigger_than_an_eighth_isnt_kept() {
    // An eighth of 50 MiB, and a little more.
    let big = vec![b'x'; 50 * 1024 * 1024 / 8 + 1];
    let server = server(&[(
        "/big",
        Route::ok("image/png", big).with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    body(&network, image(&server.url("/big")));
    body(&network, image(&server.url("/big")));
    assert_eq!(hits(&server, "/big"), 2);
}

#[test]
fn loads_at_once_for_one_key_reach_the_server_once() {
    let server = server(&[(
        "/slow",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "max-age=60")
            .with_delay(Duration::from_millis(300)),
    )]);
    let network = network();
    let (tx, rx) = unbounded();
    for _ in 0..3 {
        let tx = tx.clone();
        crate::whole::fetch(&network, image(&server.url("/slow")), move |result| {
            let _ = tx.send(result);
        });
    }
    for _ in 0..3 {
        let result = rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the network service answers");
        assert_eq!(result.expect("it loads").body.to_vec(), b"pixels");
    }
    assert_eq!(hits(&server, "/slow"), 1);
}

/// A load whose response came and whose body nobody reads: a player with
/// enough of its file, say. The body stops once its pipe is full.
struct Stalled {
    _handle: LoadHandle,
    _body: data_pipe::Consumer,
}

fn stalled(network: &NetworkContext, request: ResourceRequest) -> Stalled {
    struct Client(crossbeam_channel::Sender<data_pipe::Consumer>);
    impl UrlLoaderClient for Client {
        fn on_receive_redirect(&mut self, _: RedirectInfo) {}
        fn on_receive_response(&mut self, _: ResponseHead, body: data_pipe::Consumer) {
            let _ = self.0.send(body);
        }
        fn on_complete(&mut self, _: CompletionStatus) {}
    }
    let (tx, rx) = unbounded();
    let handle = network.load(request, AtRedirects::Follow, Client(tx));
    Stalled {
        _handle: handle,
        _body: rx
            .recv_timeout(Duration::from_secs(30))
            .expect("the response comes"),
    }
}

const MIB: usize = 1024 * 1024;

/// A body of `length` bytes, no two pieces of it alike.
fn bytes(length: usize) -> Vec<u8> {
    (0..length).map(|n| (n % 251) as u8).collect()
}

#[test]
fn a_large_file_being_loaded_keeps_no_other_load_waiting() {
    let file = bytes(3 * MIB);
    let server = server(&[(
        "/file",
        Route::ok("audio/mpeg", file.clone()).with_header("Cache-Control", "max-age=60"),
    )]);
    let network = network();
    let url = server.url("/file");
    let playing = stalled(&network, image(&url));
    // While it plays, another gets all of it, and keeps it for the next.
    assert!(body(&network, image(&url)) == file);
    assert_eq!(hits(&server, "/file"), 2);
    assert!(body(&network, image(&url)) == file);
    assert_eq!(hits(&server, "/file"), 2);
    // The first one given up on, what was kept stays.
    drop(playing);
    assert!(body(&network, image(&url)) == file);
    assert_eq!(hits(&server, "/file"), 2);
}

/// A script asks for a file and never reads the answer, then for the same one
/// again: the second gets it from the first one's answer, at once.
#[test]
fn a_load_nobody_reads_keeps_the_next_waiting_no_longer_than_its_body_takes() {
    // More than the pipe takes, and short enough to be waited for.
    let file = bytes(7 * MIB / 4);
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::none());
    gzip.write_all(&file).expect("compresses");
    let gzip = gzip.finish().expect("compresses");
    let fresh = |body: Vec<u8>| {
        Route::ok("text/javascript", body).with_header("Cache-Control", "max-age=60")
    };
    let routes = [
        ("/plain", fresh(file.clone())),
        // Of a length nobody is told.
        ("/untold", fresh(file.clone()).close_delimited()),
        (
            "/coded",
            fresh(gzip).with_header("Content-Encoding", "gzip"),
        ),
    ];
    for network in [network(), on_disk(&scratch("nobody-reads"), 0)] {
        let server = server(&routes);
        for path in ["/plain", "/untold", "/coded"] {
            let url = server.url(path);
            let mut unread = parts::Reading::start(&network, image(&url));
            unread.read_to(10);
            for _ in 0..2 {
                assert!(body(&network, image(&url)) == file, "{path}");
            }
            // Past the cache it would have been asked for again.
            assert_eq!(hits(&server, path), 1, "{path}");
            // The first one still has all of it to give.
            let (status, body) = unread.finish();
            assert_eq!(status.error, None, "{path}");
            assert!(body == file, "{path}");
        }
    }
}

/// The body breaks off as it is read on for another: who reads it gets what
/// came and the error, and the other one asks for itself.
#[test]
fn a_body_that_fails_as_it_is_read_on_for_another_lets_it_go() {
    let file = bytes(7 * MIB / 4);
    let server = server(&[(
        "/file",
        Route::ok("text/javascript", file.clone())
            .with_header("Cache-Control", "max-age=60")
            // More than there is.
            .with_header("Content-Length", "2000000")
            .close_delimited()
            .then(
                Route::ok("text/javascript", file.clone())
                    .with_header("Cache-Control", "max-age=60"),
            ),
    )]);
    let network = network();
    let url = server.url("/file");
    let mut first = parts::Reading::start(&network, image(&url));
    first.read_to(10);
    // The other's is kept: past the cache, which is where one that waited
    // too long goes, it wouldn't be.
    for _ in 0..2 {
        assert!(body(&network, image(&url)) == file);
        assert_eq!(hits(&server, "/file"), 2);
    }
    let (status, came) = first.finish();
    assert!(status.error.is_some());
    assert!(file.starts_with(&came) && came.len() > MIB / 2);
}

#[test]
fn a_load_kept_waiting_too_long_goes_past_the_cache() {
    let gate = Gate::new();
    let server = server(&[(
        "/slow",
        Route::ok("image/png", "first")
            .with_header("Cache-Control", "max-age=60")
            .held(&gate)
            .then(Route::ok("image/png", "second").with_header("Cache-Control", "max-age=60")),
    )]);
    let network = NetworkContext::start(NetworkContextParams {
        http_cache_lock_timeout: Duration::from_millis(100),
        ..NetworkContextParams::default()
    })
    .expect("the network service starts");
    let url = server.url("/slow");
    let (tx, rx) = unbounded();
    crate::whole::fetch(&network, image(&url), move |result| {
        let _ = tx.send(result);
    });
    // The server has the first one's request, which it doesn't answer: the
    // cache is that load's.
    while hits(&server, "/slow") == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let error = load(
        &network,
        flagged(&url, |flags| flags.only_from_cache = true),
    )
    .expect_err("the cache is busy");
    assert_eq!(error.code, NetErrorCode::CacheMiss);
    assert_eq!(body(&network, image(&url)), b"second");
    gate.open();
    let first = rx
        .recv_timeout(Duration::from_secs(30))
        .expect("the network service answers")
        .expect("it loads");
    assert_eq!(first.body.to_vec(), b"first");
    // Only the one that had its turn is kept.
    assert_eq!(body(&network, image(&url)), b"first");
    assert_eq!(hits(&server, "/slow"), 2);
}

fn flagged(url: &str, set: impl FnOnce(&mut LoadFlags)) -> ResourceRequest {
    let mut request = image(url);
    set(&mut request.load_flags);
    request
}

/// A route fresh for a minute, with an `ETag` it validates.
fn fresh_route() -> Route {
    Route::ok("image/png", "pixels")
        .with_header("Cache-Control", "max-age=60")
        .with_header("ETag", "\"v1\"")
        .revalidated()
}

/// A route stale as it comes, with an `ETag` it validates.
fn stale_route() -> Route {
    Route::ok("image/png", "pixels")
        .with_header("Cache-Control", "no-cache")
        .with_header("ETag", "\"v1\"")
        .revalidated()
}

#[test]
fn validate_cache_validates_a_fresh_one_and_says_max_age_0() {
    let server = server(&[("/i", fresh_route())]);
    let network = network();
    body(&network, image(&server.url("/i")));
    let validate = flagged(&server.url("/i"), |f| f.validate_cache = true);
    assert_eq!(body(&network, validate), b"pixels");
    assert_eq!(hits(&server, "/i"), 2);
    assert_eq!(
        sent(&server, "/i", 1, "if-none-match").as_deref(),
        Some("\"v1\"")
    );
    assert_eq!(
        sent(&server, "/i", 1, "cache-control").as_deref(),
        Some("max-age=0")
    );
}

#[test]
fn bypass_cache_doesnt_read_but_keeps_and_says_no_cache() {
    let server = server(&[("/i", fresh_route())]);
    let network = network();
    body(&network, image(&server.url("/i")));
    body(
        &network,
        flagged(&server.url("/i"), |f| f.bypass_cache = true),
    );
    assert_eq!(hits(&server, "/i"), 2);
    assert_eq!(sent(&server, "/i", 1, "if-none-match"), None);
    assert_eq!(
        sent(&server, "/i", 1, "pragma").as_deref(),
        Some("no-cache")
    );
    assert_eq!(
        sent(&server, "/i", 1, "cache-control").as_deref(),
        Some("no-cache")
    );
    // What it got is kept.
    body(&network, image(&server.url("/i")));
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn a_headers_no_cache_sends_no_more_headers() {
    // Only the request's own flags add headers: one its headers give
    // doesn't (Chromium's network transaction sees the request's flags).
    let server = server(&[("/i", fresh_route())]);
    let network = network();
    body(
        &network,
        with_header(image(&server.url("/i")), "pragma", "no-cache"),
    );
    assert_eq!(
        sent(&server, "/i", 0, "pragma").as_deref(),
        Some("no-cache")
    );
    assert_eq!(sent(&server, "/i", 0, "cache-control"), None);
    // Nor one past the cache.
    let mut untrusted = with_header(image(&server.url("/i")), "pragma", "no-cache");
    untrusted.trusted = None;
    body(&network, untrusted);
    assert_eq!(sent(&server, "/i", 1, "cache-control"), None);
}

#[test]
fn the_requests_own_header_stays_in_place_of_the_flags() {
    let server = server(&[("/i", fresh_route())]);
    let network = network();
    // The request's values, each alone, and the one it didn't give added.
    let values = |n: usize, header: &str| -> Vec<String> {
        server
            .requests()
            .iter()
            .filter(|request| request.target == "/i")
            .nth(n)
            .unwrap()
            .headers
            .iter()
            .filter(|(name, _)| name == header)
            .map(|(_, value)| value.clone())
            .collect()
    };
    let bypass = flagged(&server.url("/i"), |f| f.bypass_cache = true);
    body(&network, with_header(bypass, "Cache-Control", "max-age=5"));
    assert_eq!(values(0, "cache-control"), ["max-age=5"]);
    assert_eq!(values(0, "pragma"), ["no-cache"]);
    let bypass = flagged(&server.url("/i"), |f| f.bypass_cache = true);
    body(&network, with_header(bypass, "Pragma", "x"));
    assert_eq!(values(1, "pragma"), ["x"]);
    assert_eq!(values(1, "cache-control"), ["no-cache"]);
    let validate = flagged(&server.url("/i"), |f| f.validate_cache = true);
    body(
        &network,
        with_header(validate, "Cache-Control", "max-age=5"),
    );
    assert_eq!(values(2, "cache-control"), ["max-age=5"]);
}

#[test]
fn an_empty_validator_goes_past_the_cache() {
    let server = server(&[("/i", fresh_route())]);
    let network = network();
    body(&network, image(&server.url("/i")));
    let response = load(
        &network,
        with_header(image(&server.url("/i")), "if-none-match", ""),
    )
    .expect("it loads");
    assert_eq!(response.head.status, 200);
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn skip_cache_validation_uses_a_stale_one_unless_vary_differs() {
    let server = server(&[
        ("/i", stale_route()),
        (
            "/v",
            Route::ok("image/png", "pixels")
                .with_header("Cache-Control", "no-cache")
                .with_header("Vary", "X-Mode"),
        ),
    ]);
    let network = network();
    let skip = |path: &str| flagged(&server.url(path), |f| f.skip_cache_validation = true);
    body(&network, image(&server.url("/i")));
    assert_eq!(body(&network, skip("/i")), b"pixels");
    assert_eq!(hits(&server, "/i"), 1);
    // Even asked to validate: skipping wins.
    let both = flagged(&server.url("/i"), |f| {
        f.skip_cache_validation = true;
        f.validate_cache = true;
    });
    body(&network, both);
    assert_eq!(hits(&server, "/i"), 1);
    body(
        &network,
        with_header(image(&server.url("/v")), "x-mode", "a"),
    );
    body(&network, with_header(skip("/v"), "x-mode", "b"));
    assert_eq!(hits(&server, "/v"), 2);
}

#[test]
fn only_from_cache_answers_from_it_or_misses() {
    let server = server(&[("/i", stale_route()), ("/none", fresh_route())]);
    let network = network();
    let only = |path: &str, set: fn(&mut LoadFlags)| {
        flagged(&server.url(path), |f| {
            f.only_from_cache = true;
            set(f);
        })
    };
    let miss = |request: ResourceRequest| {
        let error = load(&network, request).expect_err("a miss");
        assert_eq!(error.code, NetErrorCode::CacheMiss);
    };
    // Nothing stored.
    miss(only("/none", |_| {}));
    body(&network, image(&server.url("/i")));
    // Stored, but stale: it would have to be validated.
    miss(only("/i", |_| {}));
    // Stale is fine when validation is skipped (`only-if-cached`).
    assert_eq!(
        body(&network, only("/i", |f| f.skip_cache_validation = true)),
        b"pixels"
    );
    // Nonsense.
    miss(only("/i", |f| {
        f.skip_cache_validation = true;
        f.bypass_cache = true;
    }));
    // Past the cache, so nothing there.
    miss(only("/i", |f| f.disable_cache = true));
    let mut untrusted = only("/i", |f| f.skip_cache_validation = true);
    untrusted.trusted = None;
    miss(untrusted);
    let mut post = only("/i", |f| f.skip_cache_validation = true);
    post.method = "POST".to_owned();
    miss(post);
    miss(with_header(
        only("/i", |f| f.skip_cache_validation = true),
        "if-none-match",
        "\"v1\"",
    ));
    assert_eq!(hits(&server, "/i"), 1);
    assert_eq!(hits(&server, "/none"), 0);
}

#[test]
fn disable_cache_neither_reads_nor_keeps() {
    let server = server(&[("/i", fresh_route())]);
    let network = network();
    let disabled = || flagged(&server.url("/i"), |f| f.disable_cache = true);
    body(&network, disabled());
    body(&network, image(&server.url("/i")));
    body(&network, disabled());
    assert_eq!(hits(&server, "/i"), 3);
    // It doesn't say anything to the server.
    assert_eq!(sent(&server, "/i", 0, "cache-control"), None);
    assert_eq!(sent(&server, "/i", 2, "if-none-match"), None);
}

fn clear(network: &NetworkContext) {
    let (tx, rx) = unbounded();
    network.clear_http_cache(move || {
        let _ = tx.send(());
    });
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the network service clears it");
}

#[test]
fn clearing_drops_what_is_stored_and_what_is_being_stored() {
    let server = server(&[
        ("/i", fresh_route()),
        (
            "/slow",
            fresh_route().with_body_delay(Duration::from_millis(300)),
        ),
    ]);
    let network = network();
    body(&network, image(&server.url("/i")));
    clear(&network);
    body(&network, image(&server.url("/i")));
    assert_eq!(hits(&server, "/i"), 2);
    // Cleared while its body comes: not kept.
    let (tx, rx) = unbounded();
    crate::whole::fetch(&network, image(&server.url("/slow")), move |result| {
        let _ = tx.send(result);
    });
    std::thread::sleep(Duration::from_millis(100));
    clear(&network);
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the network service answers")
        .expect("it loads");
    body(&network, image(&server.url("/slow")));
    assert_eq!(hits(&server, "/slow"), 2);
}

/// A new, empty folder for one test's cache on disk.
fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::path::PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("net-http-cache")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

/// A network context whose cache is on disk, in `dir`, at most `max_size`
/// bytes (0: the default).
fn on_disk(dir: &std::path::Path, max_size: u64) -> NetworkContext {
    NetworkContext::start(NetworkContextParams {
        http_cache_directory: Some(dir.to_owned()),
        http_cache_max_size: max_size,
        ..NetworkContextParams::default()
    })
    .expect("the network service starts")
}

#[test]
fn a_cache_on_disk_answers_after_a_restart() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels").with_header("Cache-Control", "max-age=60"),
    )]);
    let dir = scratch("restart");
    let network = on_disk(&dir, 0);
    let first = load(&network, image(&server.url("/i"))).unwrap();
    assert!(!first.head.cache_state.is_cached());
    // The folder is made, with the database in it.
    assert!(dir.join("Cache").is_file());
    drop(network);
    let network = on_disk(&dir, 0);
    let again = load(&network, image(&server.url("/i"))).unwrap();
    assert!(again.head.cache_state.is_cached());
    assert_eq!(again.body.to_vec(), b"pixels");
    assert_eq!(hits(&server, "/i"), 1);
    // Another partition's isn't it.
    let mut other = image(&server.url("/i"));
    other.trusted = in_frame("http://b.test", "http://b.test");
    body(&network, other);
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn a_304_updates_the_entry_on_disk() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", "pixels")
            .with_header("Cache-Control", "no-cache")
            .with_header("ETag", "\"v1\"")
            .revalidated()
            .with_304_header("Cache-Control", "max-age=60"),
    )]);
    let dir = scratch("304");
    let network = on_disk(&dir, 0);
    body(&network, image(&server.url("/i")));
    // Validated: the 304 makes it fresh.
    assert_eq!(body(&network, image(&server.url("/i"))), b"pixels");
    assert_eq!(hits(&server, "/i"), 2);
    drop(network);
    // Fresh from the disk, its body as it was.
    let network = on_disk(&dir, 0);
    assert_eq!(body(&network, image(&server.url("/i"))), b"pixels");
    assert_eq!(hits(&server, "/i"), 2);
}

#[test]
fn clearing_a_cache_on_disk_clears_the_disk() {
    let server = server(&[
        ("/i", fresh_route()),
        (
            "/slow",
            fresh_route().with_body_delay(Duration::from_millis(300)),
        ),
    ]);
    let dir = scratch("clear");
    let network = on_disk(&dir, 0);
    body(&network, image(&server.url("/i")));
    clear(&network);
    drop(network);
    let network = on_disk(&dir, 0);
    body(&network, image(&server.url("/i")));
    assert_eq!(hits(&server, "/i"), 2);
    // Cleared while its body comes: not kept, now or after.
    let (tx, rx) = unbounded();
    crate::whole::fetch(&network, image(&server.url("/slow")), move |result| {
        let _ = tx.send(result);
    });
    std::thread::sleep(Duration::from_millis(100));
    clear(&network);
    rx.recv_timeout(Duration::from_secs(30))
        .expect("the network service answers")
        .expect("it loads");
    body(&network, image(&server.url("/slow")));
    assert_eq!(hits(&server, "/slow"), 2);
    drop(network);
    let network = on_disk(&dir, 0);
    body(&network, image(&server.url("/slow")));
    assert_eq!(hits(&server, "/slow"), 2);
}

#[test]
fn a_cache_on_disk_keeps_to_its_size() {
    let fresh = |body: &[u8]| {
        Route::ok("image/png", body.to_vec()).with_header("Cache-Control", "max-age=60")
    };
    let server = server(&[("/a", fresh(&[1; 600])), ("/b", fresh(&[2; 600]))]);
    let dir = scratch("size");
    // Room for one of them.
    let network = on_disk(&dir, 1000);
    body(&network, image(&server.url("/a")));
    body(&network, image(&server.url("/b")));
    // `/a`, older, went for `/b`.
    body(&network, image(&server.url("/b")));
    assert_eq!(hits(&server, "/b"), 1);
    body(&network, image(&server.url("/a")));
    assert_eq!(hits(&server, "/a"), 2);
    drop(network);
    // And from the disk too: `/a` is in again, `/b` gone for it.
    let network = on_disk(&dir, 1000);
    body(&network, image(&server.url("/a")));
    assert_eq!(hits(&server, "/a"), 2);
    body(&network, image(&server.url("/b")));
    assert_eq!(hits(&server, "/b"), 2);
}

#[test]
fn a_load_cut_short_leaves_nothing_on_disk() {
    let server = server(&[(
        "/i",
        Route::ok("image/png", vec![7; 2 * 1024 * 1024])
            .with_header("Cache-Control", "max-age=60")
            .with_pause_in_body(1024 * 1024, Duration::from_millis(500)),
    )]);
    let dir = scratch("cut-short");
    let network = on_disk(&dir, 0);
    // The browser goes while the body comes.
    crate::whole::fetch(&network, image(&server.url("/i")), |_| {});
    std::thread::sleep(Duration::from_millis(200));
    drop(network);
    let network = on_disk(&dir, 0);
    body(&network, image(&server.url("/i")));
    assert_eq!(hits(&server, "/i"), 2);
}
