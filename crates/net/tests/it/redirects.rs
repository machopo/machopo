//! A load that waits at each redirect (`AtRedirects::Wait`) until its
//! handle follows it, against a local test server.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use net::test_server::{Route, TestServer};
use net::{AtRedirects, LoadHandle, LoadOptions, NetworkContext, NetworkContextParams};
use protocol::BigBuffer;
use protocol::network::{
    LoadResult, NetError, NetErrorCode, RedirectInfo, RequestBody, RequestDestination,
    ResourceRequest, Upload,
};

/// How long to watch for something that mustn't happen.
const QUIET: Duration = Duration::from_millis(200);

fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

/// The paths the server has been asked for, in order.
fn paths(server: &TestServer) -> Vec<String> {
    server.requests().into_iter().map(|r| r.target).collect()
}

struct Load {
    handle: LoadHandle,
    redirects: Receiver<RedirectInfo>,
    done: Receiver<LoadResult>,
}

fn start(network: &NetworkContext, request: ResourceRequest) -> Load {
    let (redirect_tx, redirects) = unbounded();
    let (done_tx, done) = unbounded();
    let handle = crate::whole::fetch_with_redirects(
        network,
        request,
        move |redirect| {
            let _ = redirect_tx.send(redirect);
        },
        move |result| {
            let _ = done_tx.send(result);
        },
    );
    Load {
        handle,
        redirects,
        done,
    }
}

fn get(url: &str) -> ResourceRequest {
    ResourceRequest::try_new(url, RequestDestination::Document).unwrap()
}

fn network() -> NetworkContext {
    NetworkContext::start(NetworkContextParams::default()).unwrap()
}

impl Load {
    fn next_redirect(&self) -> RedirectInfo {
        self.redirects
            .recv_timeout(Duration::from_secs(30))
            .expect("the load reaches a redirect")
    }

    fn result(&self) -> LoadResult {
        self.done
            .recv_timeout(Duration::from_secs(30))
            .expect("the load ends")
    }
}

#[test]
fn a_load_waits_at_a_redirect_until_it_is_followed() {
    let server = server(&[
        (
            "/a",
            Route {
                body: b"moved".to_vec(),
                ..Route::redirect(302, "/b").with_header("X-Hop", "a")
            },
        ),
        ("/b", Route::ok("text/plain", "b")),
    ]);
    let network = network();
    let load = start(&network, get(&server.url("/a")));

    let redirect = load.next_redirect();
    assert_eq!(redirect.new_url, server.url("/b"));
    assert_eq!(redirect.new_method, "GET");
    let response = &redirect.response;
    assert_eq!(response.url, server.url("/a"));
    assert_eq!(response.status, 302);
    assert!(response.headers.contains(&("x-hop".into(), "a".into())));
    assert!(
        response.timing.unwrap().connect.is_some(),
        "{:?}",
        response.timing
    );
    assert_eq!(response.protocol, "http/1.1");

    std::thread::sleep(QUIET);
    assert_eq!(paths(&server), ["/a"], "not yet followed");
    assert!(load.done.try_recv().is_err());

    load.handle.follow_redirect();
    let response = load.result().unwrap();
    assert_eq!(&response.body[..], b"b");
    assert!(response.head.redirected);
    assert_eq!(paths(&server), ["/a", "/b"]);
}

#[test]
fn each_redirect_of_a_chain_waits_in_turn() {
    let server = server(&[
        ("/a", Route::redirect(301, "/b")),
        ("/b", Route::redirect(307, "/c")),
        ("/c", Route::ok("text/plain", "c")),
    ]);
    let network = network();
    let load = start(&network, get(&server.url("/a")));
    assert_eq!(load.next_redirect().response.status, 301);
    load.handle.follow_redirect();
    let second = load.next_redirect();
    assert_eq!(
        (second.response.url.as_str(), second.response.status),
        (server.url("/b").as_str(), 307)
    );
    assert_eq!(paths(&server), ["/a", "/b"]);
    load.handle.follow_redirect();
    assert_eq!(&load.result().unwrap().body[..], b"c");
    assert!(load.redirects.try_recv().is_err(), "two redirects only");
}

#[test]
fn a_redirect_says_what_the_next_request_is() {
    let server = server(&[
        ("/form", Route::redirect(303, "/done")),
        ("/done", Route::ok("text/plain", "done")),
    ]);
    let network = network();
    let mut request = get(&server.url("/form"));
    request.method = "POST".into();
    request.body = RequestBody::of([Upload::Data(BigBuffer::from_static(b"x=1"))]);
    let load = start(&network, request);
    let redirect = load.next_redirect();
    assert_eq!(redirect.new_method, "GET", "a 303 goes on as a GET");
    load.handle.follow_redirect();
    load.result().unwrap();
    let requests = server.requests();
    assert_eq!(requests[1].method, "GET");
}

#[test]
fn a_load_cancelled_at_a_redirect_ends_there() {
    let server = server(&[
        ("/a", Route::redirect(302, "/b")),
        ("/b", Route::ok("text/plain", "b")),
    ]);
    let network = network();
    let load = start(&network, get(&server.url("/a")));
    load.next_redirect();
    load.handle.cancel();
    std::thread::sleep(QUIET);
    assert_eq!(paths(&server), ["/a"]);
    assert!(
        load.done.try_recv().is_err(),
        "a cancelled load never answers"
    );
}

#[test]
fn following_before_a_redirect_lets_none_through() {
    let server = server(&[
        (
            "/a",
            Route::redirect(302, "/b").with_delay(Duration::from_millis(100)),
        ),
        ("/b", Route::ok("text/plain", "b")),
    ]);
    let network = network();
    let load = start(&network, get(&server.url("/a")));
    load.handle.follow_redirect();
    load.next_redirect();
    std::thread::sleep(QUIET);
    assert_eq!(paths(&server), ["/a"], "the early follow didn't count");
    load.handle.follow_redirect();
    assert_eq!(&load.result().unwrap().body[..], b"b");
}

#[test]
fn a_load_that_follows_by_itself_tells_of_no_redirect() {
    let server = server(&[
        ("/a", Route::redirect(302, "/b")),
        ("/b", Route::ok("text/plain", "b")),
    ]);
    let network = network();
    let (tx, rx) = unbounded();
    crate::whole::fetch(&network, get(&server.url("/a")), move |result| {
        let _ = tx.send(result);
    });
    let response = rx.recv_timeout(Duration::from_secs(30)).unwrap().unwrap();
    assert_eq!(&response.body[..], b"b");
    assert_eq!(paths(&server), ["/a", "/b"]);
}

/// A load detached goes on by itself: past the redirect it waits at and
/// those after, to its end, with no one following them.
#[test]
fn a_detached_load_follows_its_redirects_itself() {
    let server = server(&[
        ("/a", Route::redirect(302, "/b")),
        ("/b", Route::redirect(302, "/c")),
        ("/c", Route::ok("text/plain", "c")),
    ]);
    let network = network();
    let load = start(&network, get(&server.url("/a")));
    load.next_redirect();
    std::thread::sleep(QUIET);
    assert_eq!(paths(&server), ["/a"], "waiting at the first");
    let Load { handle, done, .. } = load;
    handle.detach(None);
    let result = done
        .recv_timeout(Duration::from_secs(30))
        .expect("the load ends");
    assert_eq!(paths(&server), ["/a", "/b", "/c"]);
    assert_eq!(result.unwrap().body.as_ref(), b"c");

    // Detached before it reaches any.
    let server = server_of_two();
    let Load { handle, done, .. } = start(&network, get(&server.url("/a")));
    handle.detach(None);
    done.recv_timeout(Duration::from_secs(30))
        .expect("the load ends")
        .unwrap();
    assert_eq!(paths(&server), ["/a", "/b"]);
}

/// What a check was asked of, in order, kept by the test.
type Asked = Arc<Mutex<Vec<String>>>;

/// A redirect check that keeps the path of each URL it is asked of, and
/// refuses one whose path is `refused`, as the browser's check refuses a
/// URL a policy doesn't allow.
fn refusing(refused: &'static str) -> (net::RedirectCheck, Asked) {
    let asked = Asked::default();
    let kept = asked.clone();
    let check: net::RedirectCheck = Box::new(move |next: &url::Url, _| {
        kept.lock().unwrap().push(next.path().to_owned());
        if next.path() == refused {
            return Err(NetError::new(NetErrorCode::BlockedByCsp, next.as_str()));
        }
        Ok(())
    });
    (check, asked)
}

fn with_check(check: net::RedirectCheck) -> LoadOptions {
    LoadOptions {
        redirect_check: Some(check),
        ..LoadOptions::default()
    }
}

fn blocked(result: LoadResult) -> bool {
    matches!(result, Err(error) if error.code == NetErrorCode::BlockedByCsp)
}

/// A load's check is asked of each redirect before it goes on: one that
/// follows them itself asks it of each it follows, and one that waits
/// before it tells of one; a refusal ends the load there, its target never
/// asked for and the redirect never told of.
#[test]
fn a_loads_check_is_asked_of_each_redirect_and_ends_it_at_one_it_refuses() {
    let network = network();
    let three = || {
        server(&[
            ("/a", Route::redirect(302, "/b")),
            ("/b", Route::redirect(302, "/c")),
            ("/c", Route::ok("text/plain", "c")),
        ])
    };
    for at in [AtRedirects::Follow, AtRedirects::Wait] {
        let server = three();
        let (check, asked) = refusing("/c");
        let (told_tx, told) = unbounded();
        let (done_tx, done) = unbounded();
        let handle = crate::whole::fetch_with_options_at(
            &network,
            get(&server.url("/a")),
            with_check(check),
            at,
            move |redirect: RedirectInfo| {
                let _ = told_tx.send(redirect.new_url);
            },
            move |result| {
                let _ = done_tx.send(result);
            },
        );
        if matches!(at, AtRedirects::Wait) {
            let first = told.recv_timeout(Duration::from_secs(30)).unwrap();
            assert!(first.ends_with("/b"), "{first}");
            assert_eq!(*asked.lock().unwrap(), ["/b"], "asked before it told");
            handle.follow_redirect();
        }
        let result = done.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(blocked(result), "{at:?}");
        assert_eq!(*asked.lock().unwrap(), ["/b", "/c"], "{at:?}");
        assert_eq!(paths(&server), ["/a", "/b"], "{at:?}: /c never asked for");
        assert!(
            told.recv_timeout(QUIET).is_err(),
            "{at:?}: the refused one isn't told of"
        );
    }

    // One it allows goes on as with none.
    let server = three();
    let (check, asked) = refusing("/elsewhere");
    let (done_tx, done) = unbounded();
    crate::whole::fetch_with_options_at(
        &network,
        get(&server.url("/a")),
        with_check(check),
        AtRedirects::Follow,
        |_| {},
        move |result| {
            let _ = done_tx.send(result);
        },
    );
    let result = done.recv_timeout(Duration::from_secs(30)).unwrap();
    assert_eq!(result.unwrap().body.as_ref(), b"c");
    assert_eq!(*asked.lock().unwrap(), ["/b", "/c"]);
}

/// A load detached with a check asks it of the redirects it then follows
/// itself: the one it waited at, and those after; one detached before
/// any, of each. A load that had none asks this one.
#[test]
fn a_detached_load_asks_its_detachs_check_of_the_redirects_it_follows() {
    let network = network();
    // Waiting at the first.
    let two = server_of_two();
    let load = start(&network, get(&two.url("/a")));
    load.next_redirect();
    let (check, asked) = refusing("/b");
    let Load { handle, done, .. } = load;
    handle.detach(Some(check));
    let result = done.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(blocked(result));
    assert_eq!(*asked.lock().unwrap(), ["/b"]);
    assert_eq!(paths(&two), ["/a"]);

    // Before any (or at the first, which it then asks of as it goes on).
    let three = server(&[
        ("/a", Route::redirect(302, "/b")),
        ("/b", Route::redirect(302, "/c")),
        ("/c", Route::ok("text/plain", "c")),
    ]);
    let Load { handle, done, .. } = start(&network, get(&three.url("/a")));
    let (check, asked) = refusing("/c");
    handle.detach(Some(check));
    let result = done.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(blocked(result));
    assert_eq!(*asked.lock().unwrap(), ["/b", "/c"]);
    assert_eq!(paths(&three), ["/a", "/b"]);
}

fn server_of_two() -> TestServer {
    server(&[
        ("/a", Route::redirect(302, "/b")),
        ("/b", Route::ok("text/plain", "b")),
    ])
}

/// A load that may leave for another program's URL is told of a redirect to
/// one as of any other, and never goes there: it waits for its client to end
/// it, and fails if it is let go on. What isn't such a URL is an error as
/// ever, and so is every one for a load that may not leave.
#[test]
fn a_redirect_to_a_url_nothing_here_loads_is_told_of_only_where_the_load_may_leave() {
    let network = network();
    let server = server(&[
        ("/a", Route::redirect(302, "/b")),
        (
            "/b",
            Route::redirect(302, "app:done?code=1").with_header("X-Hop", "b"),
        ),
        ("/file", Route::redirect(302, "file:///etc/passwd")),
    ]);
    let load = |path: &str, at, leaves: bool| {
        let (told_tx, told) = unbounded();
        let (done_tx, done) = unbounded();
        let options = LoadOptions {
            external_redirects: leaves.then_some(|url| url.scheme() == "app"),
            ..LoadOptions::default()
        };
        let handle = crate::whole::fetch_with_options_at(
            &network,
            get(&server.url(path)),
            options,
            at,
            move |redirect| {
                let _ = told_tx.send(redirect);
            },
            move |result| {
                let _ = done_tx.send(result);
            },
        );
        Load {
            handle,
            redirects: told,
            done,
        }
    };
    let is_unsafe = |load: &Load| {
        let error = load.result().unwrap_err();
        assert_eq!(error.code, NetErrorCode::UnsafeRedirect, "{error:?}");
        assert!(load.redirects.try_recv().is_err(), "not told of");
    };

    let leaving = load("/a#top", AtRedirects::Wait, true);
    assert_eq!(leaving.next_redirect().new_url, server.url("/b#top"));
    leaving.handle.follow_redirect();
    let out = leaving.next_redirect();
    // With the fragment, as any redirect without one (Fetch).
    assert_eq!(out.new_url, "app:done?code=1#top");
    assert_eq!(out.response.url, server.url("/b#top"));
    assert!(out.response.headers.contains(&("x-hop".into(), "b".into())));
    assert!(leaving.done.recv_timeout(QUIET).is_err(), "it waits");
    leaving.handle.follow_redirect();
    is_unsafe(&leaving);

    is_unsafe(&load("/file", AtRedirects::Wait, true));
    is_unsafe(&load("/b", AtRedirects::Wait, false));
    // One that tells of no redirect has no one to end it there.
    is_unsafe(&load("/b", AtRedirects::Follow, true));
    // Cancelled there, it is over, and says no more.
    let cancelled = load("/b", AtRedirects::Wait, true);
    cancelled.next_redirect();
    cancelled.handle.cancel();
    assert!(cancelled.done.recv_timeout(QUIET).is_err());
}
