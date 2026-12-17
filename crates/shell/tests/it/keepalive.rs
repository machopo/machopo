//! Keepalive requests in a whole browser: 256 at once under a top-level
//! document, its frames' counted with it, and a new document's counted
//! anew (Chromium's `kMaxKeepaliveConnectionsPerTopLevelFrame`); one a
//! document left goes on for as long as it may, then is given up (its
//! `KeepAliveURLLoader`'s 30 seconds, shorter here). Those held wait on a
//! server of their own, whose group's turns they hold, so the page's go on.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use browser::NetworkContextParams;
use net::test_server::{Gate, Route, TestServer};
use shell::headless;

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

/// Script that sends `count` keepalive requests to `held`, each named by
/// `name` and its number, which it doesn't wait for.
fn send(held: &str, name: &str, count: usize) -> String {
    format!(
        "for (let i = 0; i < {count}; i++) {{
           fetch('{held}?{name}' + i, {{ keepalive: true, mode: 'no-cors' }}).catch(() => {{}});
         }}"
    )
}

/// Script that sends one more keepalive request, to a path that answers at
/// once, and logs how it went under `name`.
fn one_more(name: &str) -> String {
    format!(
        "try {{ await fetch('/fast', {{ keepalive: true }}); log.push('{name}: ok'); }}
         catch (e) {{ log.push('{name}: ' + e.name); }}"
    )
}

/// What the page at `url` reports, loaded with `network`.
fn report(url: &str, network: NetworkContextParams) -> String {
    headless::run_testharness(url, Duration::from_secs(30), network).expect("the page reports")
}

/// A same-origin frame's keepalive requests count with its top-level
/// document's: 56 of the frame's and 200 of the page's are as many as
/// there may be, and the next is a network error; and so is one of the
/// page's dedicated worker, whose are counted with its document's too. A
/// shared worker's are counted under its own.
#[test]
fn a_frames_and_a_workers_keepalive_requests_count_with_their_top_level_documents() {
    let gate = Gate::new();
    let silent = server(&[("/held", Route::ok("text/plain", "late").held(&gate))]);
    let held = silent.url("/held");
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(&format!(
                    "const worker = new Worker('/worker.js');
                     const frame = document.createElement('iframe');
                     frame.src = '/frame';
                     await new Promise(resolve => {{ frame.onload = resolve; document.documentElement.append(frame); }});
                     frame.contentWindow.send();
                     {}
                     {}
                     // Past the page's, all 256 are in: then the worker's.
                     log.push(await new Promise(resolve => {{
                       worker.onmessage = e => resolve(e.data);
                       worker.postMessage('send');
                     }}));
                     const shared = new SharedWorker('/shared.js');
                     log.push(await new Promise(resolve => {{
                       shared.port.onmessage = e => resolve(e.data);
                     }}));",
                    send(&held, "page", 200),
                    one_more("257th"),
                )),
            ),
        ),
        (
            "/frame",
            Route::ok(
                "text/html",
                format!(
                    "<!DOCTYPE html><script>window.send = () => {{ {} }};</script>",
                    send(&held, "frame", 56)
                ),
            ),
        ),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                "onmessage = async () => {
                   try { await fetch('/fast', { keepalive: true }); postMessage('worker: ok'); }
                   catch (e) { postMessage('worker: ' + e.name); }
                 };",
            ),
        ),
        (
            "/shared.js",
            Route::ok(
                "text/javascript",
                "onconnect = async e => {
                   try { await fetch('/fast', { keepalive: true }); e.ports[0].postMessage('shared: ok'); }
                   catch (error) { e.ports[0].postMessage('shared: ' + error.name); }
                 };",
            ),
        ),
        ("/fast", Route::ok("text/plain", "fast")),
    ]);
    assert_eq!(
        report(&server.url("/"), NetworkContextParams::default()),
        "257th: TypeError / worker: TypeError / shared: ok"
    );
    gate.open();
}

/// A document that leaves with 256 keepalive requests going doesn't take
/// the next document's: its own are counted anew.
#[test]
fn a_new_top_level_document_counts_its_keepalive_requests_anew() {
    let gate = Gate::new();
    let silent = server(&[("/held", Route::ok("text/plain", "late").held(&gate))]);
    let held = silent.url("/held");
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(&format!(
                    "{}
                     {}
                     location = '/next?' + encodeURIComponent(log.join(' / '));
                     await new Promise(() => {{}});",
                    send(&held, "left", 256),
                    one_more("257th"),
                )),
            ),
        ),
        (
            "/next",
            Route::ok(
                "text/html",
                page(&format!(
                    "log.push(decodeURIComponent(location.search.slice(1)));
                     {}",
                    one_more("next")
                )),
            ),
        ),
        ("/fast", Route::ok("text/plain", "fast")),
    ]);
    assert_eq!(
        report(&server.url("/"), NetworkContextParams::default()),
        "257th: TypeError / next: ok"
    );
    gate.open();
}

/// A keepalive request whose document has gone goes on, then is given up
/// once its time is up: the server sees it abandoned while the next page
/// is still there (which waits for that on a gate, not for a time).
#[test]
fn a_keepalive_request_a_document_left_is_given_up_once_its_time_is_up() {
    let (held, asked, given_up) = (Gate::new(), Gate::new(), Gate::new());
    let silent = server(&[("/left", Route::ok("text/plain", "late").held(&held))]);
    let left = silent.url("/left");
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(&format!(
                    "fetch('{left}', {{ keepalive: true, mode: 'no-cors' }}).catch(() => {{}});
                     await fetch('/asked');
                     location = '/next';
                     await new Promise(() => {{}});"
                )),
            ),
        ),
        ("/asked", Route::ok("text/plain", "ok").held(&asked)),
        (
            "/next",
            Route::ok(
                "text/html",
                page("await fetch('/given-up'); log.push('next');"),
            ),
        ),
        ("/given-up", Route::ok("text/plain", "ok").held(&given_up)),
    ]);
    let network = NetworkContextParams {
        detached_load_timeout: Duration::from_millis(300),
        ..NetworkContextParams::default()
    };
    let wait_for = |abandoned: bool| {
        let deadline = Instant::now() + Duration::from_secs(10);
        let seen = || {
            silent
                .requests()
                .iter()
                .any(|r| r.target == "/left" && (!abandoned || r.abandoned))
        };
        while !seen() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(20));
        }
        seen()
    };
    let (reported, (asked_seen, given_up_seen)) = std::thread::scope(|scope| {
        let seen = scope.spawn(|| {
            let asked_seen = wait_for(false);
            asked.open();
            let given_up_seen = wait_for(true);
            given_up.open();
            (asked_seen, given_up_seen)
        });
        let reported = report(&server.url("/"), network);
        (reported, seen.join().unwrap())
    });
    assert_eq!(reported, "next");
    assert!(asked_seen, "the server has it before its document leaves");
    assert!(given_up_seen, "given up while the next page is there");
    held.open();
}
