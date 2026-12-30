//! The loads no one waits for any more, cancelled after the task, in a
//! whole browser: the server sees each given up while it holds it (the
//! browser closes its connection; `Request::abandoned`), before the page
//! ends (which closes every connection it has). A document left
//! takes its images, scripts and sheets with it; an `<img>` that asks for
//! another image, a `<link>` taken out, and a `<style>` whose `@import`s go,
//! take theirs. An `<img>` taken
//! out loads on and fires `load`, and an image another document waits for
//! loads on.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use browser::{HostMappingRules, NetworkContextParams};
use net::test_server::{Gate, Route, TestServer};
use shell::headless;

static PNG: &[u8] = include_bytes!("../../../../tests/reftests/images/resources/green-40x30.png");

fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

/// A page whose script runs `body` (an async function's), reporting what
/// it pushes onto `log`, or the error it threw.
fn page(body: &str) -> String {
    format!(
        r#"<!DOCTYPE html><script>
const log = [];
(async () => {{ {body} }})().then(
  () => testRunner.reportHarnessResults(log.join(' / ')),
  e => testRunner.reportHarnessResults('threw ' + e));
</script>"#
    )
}

/// What a step of the page waits for the server to see.
enum Seen<'a> {
    /// A request of each of these.
    Asked(&'a [&'a str]),
    /// A request of each of these given up.
    GivenUp(&'a [&'a str]),
}

/// What the page at `path` reports, while `steps` open each gate once the
/// server saw what it waits for (or 10 s passed): the page waits on a
/// gate for its loads to reach the server, or to be given up, not for a
/// time. And whether the server saw all they wait for.
fn report(server: &TestServer, path: &str, steps: &[(&Gate, Seen<'_>)]) -> (String, bool) {
    report_at(
        server,
        &server.url(path),
        NetworkContextParams::default(),
        steps,
    )
}

/// [`report`] of the page at `url`, loaded with `network`.
fn report_at(
    server: &TestServer,
    url: &str,
    network: NetworkContextParams,
    steps: &[(&Gate, Seen<'_>)],
) -> (String, bool) {
    std::thread::scope(|scope| {
        let seen = scope.spawn(|| {
            let mut all = true;
            for (gate, waits_for) in steps {
                let (targets, given_up) = match waits_for {
                    Seen::Asked(targets) => (targets, false),
                    Seen::GivenUp(targets) => (targets, true),
                };
                let deadline = Instant::now() + Duration::from_secs(10);
                let seen = || {
                    targets.iter().all(|target| {
                        server.requests().iter().any(|request| {
                            request.target == *target && (!given_up || request.abandoned)
                        })
                    })
                };
                while !seen() && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(20));
                }
                all &= seen();
                gate.open();
            }
            all
        });
        let reported = headless::run_testharness(url, Duration::from_secs(30), network)
            .expect("the page reports");
        (reported, seen.join().unwrap())
    })
}

/// A frame navigated to another document cancels the image, the script and
/// the sheet the one it leaves was loading (Blink's `ResourceFetcher::
/// StopFetching`, Firefox's load group, WebKit's `stopLoadingSubresources`).
#[test]
fn a_document_left_takes_its_loads_with_it() {
    let (held, asked, gone) = (Gate::new(), Gate::new(), Gate::new());
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const frame = document.createElement('iframe');
                     frame.srcdoc = `<link rel=stylesheet href=/sheet>
                       <script async src=/script><\\/script><img src=/image>`;
                     document.documentElement.append(frame);
                     await fetch('/asked');
                     await new Promise(resolve => { frame.onload = resolve; frame.srcdoc = '<p>next</p>'; });
                     await fetch('/given-up');
                     log.push('navigated');",
                ),
            ),
        ),
        ("/sheet", Route::ok("text/css", "p {}").held(&held)),
        ("/script", Route::ok("text/javascript", "").held(&held)),
        ("/image", Route::ok("image/png", PNG).held(&held)),
        ("/asked", Route::ok("text/plain", "").held(&asked)),
        ("/given-up", Route::ok("text/plain", "").held(&gone)),
    ]);
    let loads = ["/sheet", "/script", "/image"];
    let steps = [
        (&asked, Seen::Asked(&loads)),
        (&gone, Seen::GivenUp(&loads)),
    ];
    assert_eq!(report(&server, "/", &steps), ("navigated".to_owned(), true));
    held.open();
}

/// An `<img>` whose `src` changes cancels the image it asked for before,
/// and a `<link>` taken out its sheet (Blink's `ImageLoader` and
/// `LinkStyle` letting go of their resources, whose loaders cancel with no
/// client left). An `<img>` taken out loads on and fires `load`, in
/// Chromium, Firefox and WebKit alike.
#[test]
fn an_img_given_another_src_and_a_link_taken_out_cancel_theirs() {
    let (held, asked, later, gone) = (Gate::new(), Gate::new(), Gate::new(), Gate::new());
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const a = new Image(); a.src = '/a';
                     const b = new Image(); b.src = '/b';
                     const link = document.createElement('link');
                     link.rel = 'stylesheet'; link.href = '/sheet';
                     document.documentElement.append(a, b, link);
                     await fetch('/asked');
                     a.src = '/c';
                     b.remove();
                     link.remove();
                     await new Promise(resolve => { a.onload = resolve; });
                     const event = await new Promise(resolve => { b.onload = () => resolve('b: load'); b.onerror = () => resolve('b: error'); });
                     await fetch('/given-up');
                     log.push(event);",
                ),
            ),
        ),
        ("/a", Route::ok("image/png", PNG).held(&held)),
        ("/sheet", Route::ok("text/css", "p {}").held(&held)),
        ("/b", Route::ok("image/png", PNG).held(&later)),
        ("/c", Route::ok("image/png", PNG)),
        ("/asked", Route::ok("text/plain", "").held(&asked)),
        ("/given-up", Route::ok("text/plain", "").held(&gone)),
    ]);
    let steps = [
        (&asked, Seen::Asked(&["/a", "/b", "/sheet"])),
        (&later, Seen::Asked(&["/c"])),
        (&gone, Seen::GivenUp(&["/a", "/sheet"])),
    ];
    assert_eq!(report(&server, "/", &steps), ("b: load".to_owned(), true));
    assert!(
        server
            .requests()
            .iter()
            .any(|request| request.target == "/b" && !request.abandoned)
    );
    held.open();
}

/// What a sheet imports is cancelled once its `<style>` has another text,
/// its `@import` is deleted, or its `<link>` or `<style>` is taken out; the
/// rest of that sheet loads on (Blink's `StyleRuleImport` letting go of its
/// resource as it goes).
#[test]
fn imports_that_go_cancel_their_sheets() {
    let (held, asked, later, gone) = (Gate::new(), Gate::new(), Gate::new(), Gate::new());
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const [text, rule, out] = [['/a'], ['/b', '/c'], ['/d']].map(urls => {
                       const style = document.createElement('style');
                       style.append(urls.map(url => `@import '${url}';`).join(''));
                       document.documentElement.append(style);
                       return style;
                     });
                     const link = document.createElement('link');
                     link.rel = 'stylesheet'; link.href = '/link';
                     document.documentElement.append(link);
                     await fetch('/asked');
                     const events = [];
                     for (const at of [out, link])
                       at.onload = at.onerror = event => events.push(event.type);
                     text.firstChild.data = 'p {}';
                     rule.sheet.deleteRule(0);
                     out.remove();
                     link.remove();
                     const event = await new Promise(resolve => { rule.onload = rule.onerror = resolve; });
                     await fetch('/given-up');
                     log.push(event.type, ...events);",
                ),
            ),
        ),
        ("/a", Route::ok("text/css", "").held(&held)),
        ("/b", Route::ok("text/css", "").held(&held)),
        ("/c", Route::ok("text/css", "").held(&later)),
        ("/d", Route::ok("text/css", "").held(&held)),
        ("/link", Route::ok("text/css", "@import '/e';")),
        ("/e", Route::ok("text/css", "").held(&held)),
        ("/asked", Route::ok("text/plain", "").held(&asked)),
        ("/given-up", Route::ok("text/plain", "").held(&gone)),
    ]);
    let cancelled = ["/a", "/b", "/d", "/e"];
    let steps = [
        (&asked, Seen::Asked(&["/a", "/b", "/c", "/d", "/e"])),
        (&later, Seen::GivenUp(&cancelled)),
        (&gone, Seen::GivenUp(&cancelled)),
    ];
    assert_eq!(report(&server, "/", &steps), ("load".to_owned(), true));
    assert!(
        server
            .requests()
            .iter()
            .any(|request| request.target == "/c" && !request.abandoned)
    );
    held.open();
}

/// A `<link>` taken out delays its document's `load` no more: its sheet,
/// which never comes, is cancelled, and the load event fires then.
#[test]
fn a_link_taken_out_delays_load_no_more() {
    let held = Gate::new();
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<script>setTimeout(() => document.getElementById('l').remove());\
                 onload = () => testRunner.reportHarnessResults('load');</script>\
                 <link id=l rel=stylesheet href=/sheet>",
            ),
        ),
        ("/sheet", Route::ok("text/css", "p {}").held(&held)),
    ]);
    assert_eq!(report(&server, "/", &[]), ("load".to_owned(), true));
    held.open();
}

/// An image two documents wait for (one entry of the renderer's list of
/// available images) loads on when one of them is left.
#[test]
fn an_image_another_document_waits_for_loads_on() {
    let (held, asked) = (Gate::new(), Gate::new());
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const image = new Image(); image.src = '/shared';
                     document.documentElement.append(image);
                     const frame = document.createElement('iframe');
                     // Its `<img>` waits for the image loading already.
                     frame.srcdoc = '<img src=/shared><script>parent.ready()<\\/script>';
                     await new Promise(resolve => { window.ready = resolve; document.documentElement.append(frame); });
                     await fetch('/asked');
                     await new Promise(resolve => { frame.onload = resolve; frame.srcdoc = '<p>next</p>'; });
                     await fetch('/navigated');
                     await new Promise(resolve => { image.onload = resolve; });
                     log.push('loaded');",
                ),
            ),
        ),
        ("/shared", Route::ok("image/png", PNG).held(&held)),
        ("/asked", Route::ok("text/plain", "").held(&asked)),
        ("/navigated", Route::ok("text/plain", "")),
    ]);
    let steps = [
        (&asked, Seen::Asked(&["/shared"])),
        (&held, Seen::Asked(&["/navigated"])),
    ];
    assert_eq!(report(&server, "/", &steps), ("loaded".to_owned(), true));
    assert!(!server.requests().iter().any(|request| request.abandoned));
}

/// A frame of the top's site inside another site's is another local root
/// of the top's renderer, which shares the DOM: its `<img>`'s image,
/// given another `src`, is cancelled by the frame's root, which sent it,
/// though the top's looks first.
#[test]
fn a_load_is_cancelled_by_the_local_root_that_sent_it() {
    let (held, asked, gone) = (Gate::new(), Gate::new(), Gate::new());
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const frame = document.createElement('iframe');
                     frame.src = `http://b.test:${location.port}/b`;
                     const message = () => new Promise(resolve => { onmessage = e => resolve(e.data); });
                     const ready = message();
                     document.documentElement.append(frame);
                     await ready;
                     await fetch('/asked');
                     const loaded = message();
                     frames[0].frames[0].postMessage('swap', '*');
                     log.push(await loaded);
                     await fetch('/given-up');",
                ),
            ),
        ),
        (
            "/b",
            Route::ok(
                "text/html",
                "<iframe></iframe><script>document.querySelector('iframe').src = \
                 `http://a.test:${location.port}/inner`;</script>",
            ),
        ),
        (
            "/inner",
            Route::ok(
                "text/html",
                "<img id=a src=/a><script>onmessage = () => { a.onload = () => top.postMessage('loaded', '*'); \
                 a.src = '/c'; }; top.postMessage('ready', '*');</script>",
            ),
        ),
        ("/a", Route::ok("image/png", PNG).held(&held)),
        ("/c", Route::ok("image/png", PNG)),
        ("/asked", Route::ok("text/plain", "").held(&asked)),
        ("/given-up", Route::ok("text/plain", "").held(&gone)),
    ]);
    let steps = [
        (&asked, Seen::Asked(&["/a"])),
        (&gone, Seen::GivenUp(&["/a"])),
    ];
    let network = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
            .expect("host mapping parses"),
        ..Default::default()
    };
    let url = server.url_for_host("a.test", "/");
    assert_eq!(
        report_at(&server, &url, network, &steps),
        ("loaded".to_owned(), true)
    );
    held.open();
}
