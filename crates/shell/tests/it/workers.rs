//! Dedicated workers in a whole browser: each on a thread of its own, its
//! messages and errors coming back as tasks of the page's; `terminate()`
//! stops one busy forever, and nothing of it comes after; `close()` ends
//! one after its task; a script that can't be had is an `error` at its
//! `Worker`; the renderer ends with a worker still busy. Their scripts the
//! browser loads, `importScripts()`'s too: same-origin, redirects followed,
//! lax of MIME types as Chrome is. Message ports go to and from workers,
//! the two of a channel then on two threads. A worker makes workers of its
//! own, which talk to it while the page is busy, and end with it. A
//! module worker's graph its thread fetches, run once it is all there; a
//! worker's `import()` too.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use crate::site_per_process::{begin_frames_to, viz_tells_the_browser};
use net::test_server::{Route, TestServer};
use protocol::viz::VizHostMsg;
use shell::headless;

/// What the page `body` (a script, with `worker(source, options)` making a
/// worker of a `data:` URL of `source`) reports.
fn report(body: &str) -> String {
    let page = format!(
        "<!DOCTYPE html><script>\n\
         const worker = (source, options) => \
           new Worker('data:text/javascript,' + encodeURIComponent(source), options);\n\
         const report = text => testRunner.reportHarnessResults(String(text));\n\
         {body}\n</script>"
    );
    let server = TestServer::start(HashMap::from([(
        "/".to_string(),
        Route::ok("text/html", page),
    )]))
    .expect("test server starts");
    headless::run_testharness(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports")
}

/// What the page `body` at `/` reports, the server having the routes
/// `routes` gives too; another origin's server, of `other_routes`, the
/// page knows as `OTHER`, as `routes` is given it (its URL, no `/` at its
/// end).
fn report_served(
    body: &str,
    routes: impl FnOnce(&str) -> Vec<(&'static str, Route)>,
    other_routes: &[(&str, Route)],
) -> String {
    run_served(body, routes, other_routes).0
}

/// `report_served`, and the page's server, to ask what it was asked.
fn run_served(
    body: &str,
    routes: impl FnOnce(&str) -> Vec<(&'static str, Route)>,
    other_routes: &[(&str, Route)],
) -> (String, TestServer) {
    let other = serve(other_routes);
    let other = other.url("");
    let other = other.trim_end_matches('/');
    let page = format!(
        "<!DOCTYPE html><script>\n\
         const OTHER = '{other}';\n\
         const report = text => testRunner.reportHarnessResults(String(text));\n\
         {body}\n</script>",
    );
    let mut routes = routes(other);
    routes.push(("/", Route::ok("text/html", page)));
    let server = serve(&routes);
    let report = headless::run_testharness(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports");
    (report, server)
}

fn serve(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| ((*path).to_owned(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

fn js(source: &str) -> Route {
    Route::ok("text/javascript", source)
}

/// A message each way, cloned; the worker has its name, and none of a
/// window's (`document`, `window`).
#[test]
fn a_page_and_its_worker_talk() {
    assert_eq!(
        report(
            "const w = worker(`onmessage = e => postMessage({ \
               n: e.data.n * 2, name, window: typeof window, document: typeof document });`, \
               { name: 'fib' }); \
             const sent = { n: 21 }; \
             w.onmessage = e => report([e.data.n, e.data.name, e.data.window, e.data.document, \
               e.data === sent].join(' ')); \
             w.postMessage(sent); sent.n = 0;"
        ),
        "42 fib undefined undefined false"
    );
}

/// A worker's time origin is when its page made it, not when its script
/// came (300 ms later); its `navigator` says the page's user agent; its
/// `location` is its script's URL.
#[test]
fn a_worker_s_time_origin_agent_and_location() {
    assert_eq!(
        report_served(
            "const made = performance.timeOrigin + performance.now(); \
             const w = new Worker('/slow.js'); \
             w.onmessage = e => report([Math.abs(e.data[0] - made) < 150, \
               e.data[1] === navigator.userAgent, e.data[2] === location.origin + '/slow.js'].join());",
            |_| {
                vec![(
                    "/slow.js",
                    js("postMessage([performance.timeOrigin, navigator.userAgent, location.href]);")
                        .with_delay(Duration::from_millis(300)),
                )]
            },
            &[],
        ),
        "true,true,true"
    );
}

/// What the worker throws is an `error` at its `Worker`, its message and
/// line; at the window too unless the `Worker`'s listener cancels it, its
/// value null there (it comes without it).
#[test]
fn a_worker_s_error_reaches_its_worker_and_the_window() {
    assert_eq!(
        report(
            "const got = []; \
             onerror = (message, file, line, column, error) => { \
               got.push('window ' + message + ' ' + error); }; \
             const w = worker(`setTimeout(() => { throw new Error('later'); }, 0); \
               throw new Error('first');`); \
             w.onerror = e => { got.push('worker ' + e.message + ' ' + e.lineno + ' ' + e.error); \
               if (e.message.includes('first')) e.preventDefault(); }; \
             setTimeout(() => report(got.join(' | ')), 300);"
        ),
        "worker Uncaught Error: first 1 null | worker Uncaught Error: later 1 null | \
         window Uncaught Error: later null"
    );
}

/// What the worker posted before it threw comes before its error (each a
/// task of the page's, in order).
#[test]
fn a_worker_s_message_comes_before_its_error() {
    assert_eq!(
        report(
            "const got = []; const w = worker(`postMessage('posted'); throw new Error('thrown');`); \
             w.onmessage = e => got.push(e.data); \
             w.onerror = e => { e.preventDefault(); got.push('error'); report(got.join()); };"
        ),
        "posted,error"
    );
}

/// A worker busy forever is stopped by `terminate()`: nothing it posted
/// comes after, and the page goes on.
#[test]
fn a_busy_worker_is_terminated() {
    assert_eq!(
        report(
            "let got = 0; \
             const w = worker(`postMessage('started'); for (;;) postMessage('busy');`); \
             w.onmessage = e => { \
               if (e.data !== 'started') { got++; return; } \
               w.terminate(); const at = got; \
               setTimeout(() => report(got === at ? 'stopped' : 'went on: ' + (got - at)), 300); };"
        ),
        "stopped"
    );
}

/// `close()` in a task: the tasks already queued and due don't run either
/// (HTML's "close a worker" discards them), though they were due before
/// the task that closed it ran.
#[test]
fn a_worker_closed_in_a_task_runs_none_queued() {
    assert_eq!(
        report(
            "const got = []; \
             const w = worker(`setTimeout(() => { postMessage('a'); close(); }, 0); \
               setTimeout(() => postMessage('b'), 0);`); \
             w.onmessage = e => got.push(e.data); \
             setTimeout(() => report(got.join()), 300);"
        ),
        "a"
    );
}

/// `close()`: what it posted in that task comes, nothing after (its timer
/// doesn't run).
#[test]
fn a_worker_closes_itself() {
    assert_eq!(
        report(
            "const got = []; \
             const w = worker(`postMessage('a'); close(); postMessage('b'); \
               setTimeout(() => postMessage('c'), 0);`); \
             w.onmessage = e => got.push(e.data); \
             setTimeout(() => report(got.join()), 300);"
        ),
        "a,b"
    );
}

/// A script that can't be had (none at its URL): an `error` event (an
/// `Event`, not an `ErrorEvent`) at its `Worker`, and no more. Made after
/// `load`: no task of the page's comes after it to send what it reported
/// but the worker's.
#[test]
fn a_worker_whose_script_can_t_be_had_errs() {
    assert_eq!(
        report(
            "onload = () => { const w = new Worker('/worker.js'); \
               w.onerror = e => report(e.constructor.name + ' ' + e.type + ' ' + e.bubbles); };"
        ),
        "Event error false"
    );
}

/// A script that doesn't parse: a plain `error` at its `Worker` (not an
/// `ErrorEvent`), none at the window, and nothing of it runs.
#[test]
fn a_worker_whose_script_doesn_t_parse_errs() {
    assert_eq!(
        report(
            "const got = []; onerror = () => got.push('window'); \
             const w = worker('postMessage(1); ('); w.onmessage = () => got.push('ran'); \
             w.onerror = e => { got.push(e.constructor.name); \
               setTimeout(() => report(got.join()), 300); };"
        ),
        "Event"
    );
}

/// Its script loaded, a redirect followed: its URL after it is the base
/// of its imports (`moved.js` beside it, which an import follows to
/// `lib.js`); another origin's import runs too (`no-cors`); what the page
/// posted before it ran comes after.
#[test]
fn a_worker_s_script_and_its_imports_are_loaded() {
    assert_eq!(
        report_served(
            "const w = new Worker('/start.js'); \
             w.onmessage = e => report(e.data); w.postMessage('early');",
            |other| {
                vec![
                    ("/start.js", Route::redirect(302, "/w/worker.js")),
                    (
                        "/w/worker.js",
                        js(&format!(
                            "importScripts('moved.js', '{other}/other.js'); \
                             onmessage = e => postMessage([lib, other, e.data].join(' '));"
                        )),
                    ),
                    ("/w/moved.js", Route::redirect(302, "/w/lib.js")),
                    ("/w/lib.js", js("var lib = 'lib';")),
                ]
            },
            &[("/other.js", js("var other = 'other';"))],
        ),
        "lib other early"
    );
}

/// Its script isn't had from another origin (asked for, or redirected
/// to), with a status that isn't ok, or of a non-JavaScript MIME type for
/// HTTP(S) (HTML's "fetch a classic worker script"): an `error` at its
/// `Worker`. A `data:` URL's script runs regardless of MIME type.
#[test]
fn a_worker_s_script_is_had_as_chrome_has_it() {
    let ran = "postMessage('ran');";
    assert_eq!(
        report_served(
            "const got = []; \
             const tried = (name, url) => { const w = new Worker(url); \
               w.onmessage = e => done(name + ' ' + e.data); w.onerror = () => done(name + ' error'); }; \
             const done = what => { got.push(what); if (got.length === 9) report(got.sort().join(', ')); }; \
             tried('other', OTHER + '/w.js'); tried('redirected', '/to-other.js'); \
             tried('missing', '/missing.js'); tried('image', '/image.js'); tried('csv', '/csv.js'); \
             tried('plain', '/plain.js'); tried('data', 'data:image/png,postMessage(\"ran\")'); \
             tried('nosniff', '/nosniff.js'); tried('nosniff-js', '/nosniff-js.js');",
            |other| {
                vec![
                    (
                        "/to-other.js",
                        Route::redirect(302, &format!("{other}/w.js")),
                    ),
                    ("/missing.js", Route::new(404, ran)),
                    ("/image.js", Route::ok("image/png", ran)),
                    ("/csv.js", Route::ok("text/csv", ran)),
                    ("/plain.js", Route::ok("text/plain", ran)),
                    (
                        "/nosniff.js",
                        Route::ok("text/plain", ran)
                            .with_header("X-Content-Type-Options", "NoSniff"),
                    ),
                    (
                        "/nosniff-js.js",
                        js(ran).with_header("X-Content-Type-Options", "nosniff"),
                    ),
                ]
            },
            &[("/w.js", js(ran))],
        ),
        "csv error, data ran, image error, missing error, nosniff error, nosniff-js ran, other error, \
         plain error, redirected error"
    );
}

/// `importScripts()` of a script that can't be had (a status that isn't
/// ok, or a non-JavaScript MIME type on HTTP(S) or local schemes) throws a
/// `NetworkError`, as one of another origin's that throws does (its errors
/// muted); what one of its own throws, it throws.
#[test]
fn import_scripts_throws_as_html_says() {
    assert_eq!(
        report_served(
            "const w = new Worker('/worker.js'); w.onmessage = e => report(e.data);",
            |other| {
                vec![
                    (
                        "/worker.js",
                        js(&format!(
                            "const tried = url => {{ try {{ importScripts(url); return 'ran'; }} \
                               catch (e) {{ return e === self ? 'self' : e.name; }} }}; \
                             postMessage(['/missing.js', '/image.js', '/throws.js', \
                               '{other}/throws.js', '/plain.js', '/nosniff.js', \
                               'data:text/plain,', 'data:text/javascript,'].map(tried).join());"
                        )),
                    ),
                    ("/missing.js", Route::new(404, "")),
                    ("/image.js", Route::ok("image/png", "")),
                    ("/throws.js", js("throw self;")),
                    ("/plain.js", Route::ok("text/plain", "")),
                    (
                        "/nosniff.js",
                        Route::ok("text/plain", "")
                            .with_header("X-Content-Type-Options", "nosniff"),
                    ),
                ]
            },
            &[("/throws.js", js("throw self;"))],
        ),
        "NetworkError,NetworkError,self,NetworkError,NetworkError,NetworkError,NetworkError,ran"
    );
}

/// While `importScripts()` waits for its script, what the page posts waits
/// for the worker's task to end.
#[test]
fn a_worker_s_messages_wait_for_its_import() {
    assert_eq!(
        report_served(
            "const got = []; const w = new Worker('/worker.js'); \
             w.onmessage = e => { got.push(e.data); \
               if (e.data === 'importing') w.postMessage('meanwhile'); \
               if (got.length === 3) report(got.join()); };",
            |_| {
                vec![
                    (
                        "/worker.js",
                        js("onmessage = e => postMessage('got ' + e.data); \
                            postMessage('importing'); importScripts('/slow.js'); \
                            postMessage('imported');"),
                    ),
                    ("/slow.js", js("").with_delay(Duration::from_millis(300))),
                ]
            },
            &[],
        ),
        "importing,imported,got meanwhile"
    );
}

/// A worker terminated while `importScripts()` waits: nothing more of it,
/// and its load is closed (the server, answering after the worker went
/// but before the page is done, finds it gone). Terminated a while after
/// it said it imports: its request has gone to the browser by then (one
/// after it went the browser refuses).
#[test]
fn a_worker_waiting_for_its_import_is_terminated() {
    let (report, server) = run_served(
        "const got = []; const w = new Worker('/worker.js'); \
         w.onmessage = e => { got.push(e.data); setTimeout(() => w.terminate(), 200); \
           setTimeout(() => report(got.join()), 2000); };",
        |_| {
            vec![
                (
                    "/worker.js",
                    js("postMessage('importing'); \
                        try { importScripts('/slow.js'); } catch (e) { postMessage(e.name); } \
                        postMessage('imported');"),
                ),
                ("/slow.js", js("").with_delay(Duration::from_secs(1))),
            ]
        },
        &[],
    );
    assert_eq!(report, "importing");
    assert!(server.wait_for_abandoned("/slow.js", Duration::from_secs(2)));
}
/// A worker terminated before its script came: its load is closed (the
/// worker isn't there to close it: the browser does, told it went). A
/// while after it was made, for its request to have reached the server.
#[test]
fn a_worker_terminated_before_its_script_came_has_its_load_closed() {
    let (report, server) = run_served(
        "const w = new Worker('/slow.js'); w.onmessage = () => report('ran'); \
         setTimeout(() => w.terminate(), 200); setTimeout(() => report('done'), 2000);",
        |_| {
            vec![(
                "/slow.js",
                js("postMessage(1);").with_delay(Duration::from_secs(1)),
            )]
        },
        &[],
    );
    assert_eq!(report, "done");
    assert!(server.wait_for_abandoned("/slow.js", Duration::from_secs(2)));
}

/// The page done while its worker is busy forever: the renderer stops it
/// and ends (the test would time out otherwise).
#[test]
fn a_busy_worker_ends_with_the_renderer() {
    assert_eq!(
        report(
            "const w = worker(`postMessage('started'); for (;;);`); \
             w.onmessage = () => report('started');"
        ),
        "started"
    );
}

/// A worker's `fetch()`: its own origin's, another's by CORS (as its
/// origin) and `no-cors` (opaque); a blob URL it makes is had by its
/// `fetch()`, its `importScripts()` and its page's `fetch()`, until the
/// worker goes (the browser lets go of its URLs then).
#[test]
fn a_worker_s_fetch_and_blob_urls() {
    assert_eq!(
        report_served(
            "const w = new Worker('/w.js'); \
             w.onmessage = async e => { \
               const [got, url] = e.data; \
               const page = await (await fetch(url)).text(); \
               w.terminate(); \
               const after = await fetch(url).then(() => 'had', e => e.name); \
               report([...got, page, after].join(' | ')); };",
            |other| {
                let worker = format!(
                    "(async () => {{ \
                       const own = await (await fetch('/data.txt')).text(); \
                       const cors = await (await fetch('{other}/cors.txt')).text(); \
                       const opaque = (await fetch('{other}/opaque.txt', {{ mode: 'no-cors' }})).type; \
                       const url = URL.createObjectURL(new Blob(['from the worker'])); \
                       const blob = await (await fetch(url)).text(); \
                       importScripts(URL.createObjectURL( \
                         new Blob(['self.imported = 1;'], {{ type: 'text/javascript' }}))); \
                       postMessage([[own, cors, opaque, blob, self.imported], url]); \
                     }})();"
                );
                vec![
                    ("/w.js", js(&worker)),
                    ("/data.txt", Route::ok("text/plain", "own")),
                ]
            },
            &[
                (
                    "/cors.txt",
                    Route::ok("text/plain", "cors").with_header("Access-Control-Allow-Origin", "*"),
                ),
                ("/opaque.txt", Route::ok("text/plain", "opaque")),
            ],
        ),
        "own | cors | opaque | from the worker | 1 | from the worker | TypeError"
    );
}

/// An aborted `fetch()` of a worker's has its load closed, and rejects.
/// The page stays past when the server would have answered (the renderer
/// ending would close the load too).
#[test]
fn a_worker_s_aborted_fetch_has_its_load_closed() {
    let (report, server) = run_served(
        "const w = new Worker('/w.js');          w.onmessage = e => setTimeout(() => report(e.data), 2500);",
        |_| {
            vec![
                (
                    "/w.js",
                    js("const c = new AbortController(); \
                        fetch('/slow.txt', { signal: c.signal }).then( \
                          () => postMessage('had'), e => postMessage(e.name)); \
                        setTimeout(() => c.abort(), 200);"),
                ),
                (
                    "/slow.txt",
                    Route::ok("text/plain", "late").with_delay(Duration::from_secs(2)),
                ),
            ]
        },
        &[],
    );
    assert_eq!(report, "AbortError");
    assert!(server.wait_for_abandoned("/slow.txt", Duration::from_secs(2)));
}

/// A worker's `fetch()` follows a redirect; one answered while the worker
/// waits for an import is had after it.
#[test]
fn a_worker_s_fetch_is_redirected_and_answered_while_it_imports() {
    assert_eq!(
        report_served(
            "const w = new Worker('/w.js'); w.onmessage = e => report(e.data);",
            |_| {
                vec![
                    (
                        "/w.js",
                        js("fetch('/moved').then(r => r.text().then(t => \
                              postMessage([r.redirected, r.url.endsWith('/data.txt'), t, \
                                self.imported].join()))); \
                            importScripts('/slow.js');"),
                    ),
                    (
                        "/moved",
                        Route::new(302, "").with_header("Location", "/data.txt"),
                    ),
                    ("/data.txt", Route::ok("text/plain", "here")),
                    (
                        "/slow.js",
                        js("self.imported = 1;").with_delay(Duration::from_millis(500)),
                    ),
                ]
            },
            &[],
        ),
        "true,true,here,1"
    );
}

/// A port goes to a worker with what was posted to it before (in order),
/// answers there; one the worker makes comes back to the page and talks
/// from the worker's thread. (Two ports' messages come in no order.)
#[test]
fn ports_go_to_and_from_a_worker() {
    assert_eq!(
        report(
            "const got = []; let back; \
             const done = () => got.length === 3 && back && report(got.join() + ' ' + back); \
             const w = worker(`onmessage = e => { \
               const port = e.ports[0]; \
               port.onmessage = m => port.postMessage(m.data * 2); \
               const back = new MessageChannel(); \
               postMessage('back', [back.port1]); \
               back.port2.postMessage('from the worker'); };`); \
             const c = new MessageChannel(); \
             c.port1.postMessage(1); c.port1.postMessage(2); \
             w.postMessage('port', [c.port2]); \
             c.port1.onmessage = e => { got.push(e.data); \
               if (got.length === 2) c.port1.postMessage(3); done(); }; \
             w.onmessage = e => e.ports[0].onmessage = m => { back = m.data; done(); };"
        ),
        "2,4,6 from the worker"
    );
}

/// Two workers given the two ports of a channel talk through it while the
/// page is busy: nothing goes through the main thread.
#[test]
fn two_workers_talk_through_a_port_while_the_page_is_busy() {
    assert_eq!(
        report(
            "const a = worker(`onmessage = e => { const port = e.ports[0]; \
               port.onmessage = m => postMessage([m.data, performance.timeOrigin + performance.now()]); \
               port.postMessage('ping'); };`); \
             const b = worker(`onmessage = e => { const port = e.ports[0]; \
               port.onmessage = m => port.postMessage(m.data === 'ping' ? 'pong' : 'what'); };`); \
             const c = new MessageChannel(); \
             a.postMessage('', [c.port1]); b.postMessage('', [c.port2]); \
             const until = performance.now() + 1500; \
             while (performance.now() < until) {} \
             const busy = performance.timeOrigin + until; \
             a.onmessage = e => report([e.data[0], e.data[1] < busy].join());"
        ),
        "pong,true"
    );
}

/// A worker's message through a port wakes the page at once, nothing else
/// of the page's to run meanwhile: it comes well before the page would
/// have looked again.
#[test]
fn a_port_s_message_from_a_worker_wakes_the_page() {
    assert_eq!(
        report(
            "const w = worker(`onmessage = e => setTimeout(() => \
               e.ports[0].postMessage(performance.timeOrigin + performance.now()), 300);`); \
             const c = new MessageChannel(); \
             w.postMessage('', [c.port2]); \
             c.port1.onmessage = e => \
               report(performance.timeOrigin + performance.now() - e.data < 100 ? 'woken' : 'late');"
        ),
        "woken"
    );
}

/// The source of a worker that makes a worker of `source` (a `data:` URL)
/// as it starts, as `inner`, then runs `then`.
fn nested(source: &str, then: &str) -> String {
    format!(
        "const inner = new Worker('data:text/javascript,' + encodeURIComponent({source:?})); {then}"
    )
}

/// A worker's worker talks to it while the page is busy: its thread hears
/// from it, not the main thread. Its location is its own, its name the one
/// its worker gave it.
#[test]
fn a_worker_s_worker_talks_to_it_while_the_page_is_busy() {
    let source = nested(
        "onmessage = e => postMessage([e.data + ' back', name, location.protocol]);",
        "inner.onmessage = e => postMessage([...e.data, performance.timeOrigin + performance.now()]); \
         onmessage = () => inner.postMessage('there');",
    );
    assert_eq!(
        report(&format!(
            "const w = worker({source:?}); \
             w.onmessage = e => report([e.data[0], e.data[1], e.data[2], e.data[3] < busy].join()); \
             w.postMessage(''); \
             const until = performance.now() + 1500; \
             while (performance.now() < until) {{}} \
             const busy = performance.timeOrigin + until;"
        )),
        "there back,,data:,true"
    );
}

/// What a worker's worker throws is an `error` at its `Worker` in the
/// worker; not canceled there, the worker's global reports it, and, not
/// canceled there either, so does the page's `Worker`. One whose script
/// doesn't parse is a plain `error` there.
#[test]
fn a_worker_s_worker_s_error_goes_up() {
    let source = nested(
        "throw new Error('deep');",
        "let seen = ''; inner.onerror = e => { seen = e.message; }; \
         onerror = message => { postMessage('global ' + message + ' after ' + seen); return true; };",
    );
    assert_eq!(
        report(&format!(
            "const w = worker({source:?}); w.onmessage = e => report(e.data);"
        )),
        "global Uncaught Error: deep after Uncaught Error: deep"
    );
    // Canceled nowhere: at the page's `Worker` too.
    let source = nested("throw new Error('deep');", "");
    assert_eq!(
        report(&format!(
            "const w = worker({source:?}); w.onerror = e => {{ report(e.message); return false; }};"
        )),
        "Uncaught Error: deep"
    );
    // A script that doesn't parse: a plain `error` at its `Worker`.
    let source = nested("(", "inner.onerror = e => postMessage(e.constructor.name);");
    assert_eq!(
        report(&format!(
            "const w = worker({source:?}); w.onmessage = e => report(e.data);"
        )),
        "Event"
    );
}

/// A worker terminated, or closing itself, ends the workers it made: the
/// one ticking through a port of the page's stops.
#[test]
fn a_worker_s_workers_end_with_it() {
    for end in ["w.terminate()", "w.postMessage('close')"] {
        let source = nested(
            "onmessage = e => { const port = e.ports[0]; \
               setInterval(() => port.postMessage('tick'), 5); };",
            "onmessage = e => { if (e.data === 'close') close(); \
               else inner.postMessage('', [e.ports[0]]); };",
        );
        assert_eq!(
            report(&format!(
                "const w = worker({source:?}); const c = new MessageChannel(); \
                 w.postMessage('', [c.port2]); let ticks = 0; \
                 c.port1.onmessage = () => {{ if (++ticks !== 3) return; \
                   {end}; setTimeout(() => {{ const at = ticks; \
                     setTimeout(() => report(ticks - at < 2 ? 'stopped' : 'went on'), 300); }}, 100); }};"
            )),
            "stopped",
            "{end}"
        );
    }
}

/// The renderer ends with a worker's worker busy forever: each thread waits
/// for those it made, which stop at once.
#[test]
fn a_busy_worker_s_worker_ends_with_the_renderer() {
    let source = nested(
        "postMessage('started'); for (;;);",
        "inner.onmessage = e => postMessage(e.data);",
    );
    assert_eq!(
        report(&format!(
            "const w = worker({source:?}); w.onmessage = e => report(e.data);"
        )),
        "started"
    );
}

/// A port between a worker and its worker: a message through it wakes the
/// worker's thread.
#[test]
fn a_worker_and_its_worker_talk_through_a_port() {
    let source = nested(
        "onmessage = e => setTimeout(() => e.ports[0].postMessage('through'), 100);",
        "const c = new MessageChannel(); inner.postMessage('', [c.port2]); \
         c.port1.onmessage = e => postMessage(e.data);",
    );
    assert_eq!(
        report(&format!(
            "const w = worker({source:?}); w.onmessage = e => report(e.data);"
        )),
        "through"
    );
}

/// A module worker: its root the browser loads, its imports its thread
/// does (relative to the root); what its `Worker` posted before the graph
/// ran comes after; top-level `await`.
#[test]
fn a_module_worker_s_graph_is_fetched_and_run() {
    assert_eq!(
        report_served(
            "const w = new Worker('/m/w.mjs', { type: 'module' }); \
             w.onmessage = e => report(e.data); w.postMessage('early');",
            |_| {
                vec![
                    (
                        "/m/w.mjs",
                        js("import { x } from './a.mjs'; await 0; \
                            onmessage = e => postMessage(x + ' ' + e.data + ' ' + import.meta.url);"),
                    ),
                    (
                        "/m/a.mjs",
                        js("export const x = 'a';").with_delay(Duration::from_millis(200)),
                    ),
                ]
            },
            &[],
        )
        .replace(|c: char| c.is_ascii_digit(), ""),
        "a early http://...:/m/w.mjs"
    );
}

/// A module worker whose graph can't run is a plain `error` at its
/// `Worker`: an import not there, a root that isn't JavaScript, a root of
/// another origin (same-origin, as a classic worker's, its CORS header
/// notwithstanding).
#[test]
fn a_module_worker_whose_graph_fails_errs() {
    assert_eq!(
        report_served(
            "const w = new Worker(OTHER + '/w.mjs', { type: 'module' }); \
             w.onerror = e => report(e.constructor.name); \
             w.onmessage = () => report('ran');",
            |_| Vec::new(),
            &[(
                "/w.mjs",
                js("postMessage(1);").with_header("Access-Control-Allow-Origin", "*"),
            )],
        ),
        "Event"
    );
    for (root, body) in [
        ("/w.mjs", js("import './gone.mjs';")),
        ("/w.mjs", Route::ok("text/plain", "postMessage(1);")),
    ] {
        assert_eq!(
            report_served(
                "const w = new Worker('/w.mjs', { type: 'module' }); \
                 w.onerror = e => report(e.constructor.name); \
                 w.onmessage = () => report('ran');",
                move |_| vec![(root, body)],
                &[],
            ),
            "Event"
        );
    }
}

/// `import()` in a classic worker, through its thread's loads.
#[test]
fn a_worker_imports_a_module() {
    assert_eq!(
        report_served(
            "const w = new Worker('/w.js'); w.onmessage = e => report(e.data);",
            |_| {
                vec![
                    (
                        "/w.js",
                        js(
                            "import('./m.mjs').then(m => postMessage(m.y), e => postMessage(String(e)));",
                        ),
                    ),
                    ("/m.mjs", js("export const y = 'imported';")),
                ]
            },
            &[],
        ),
        "imported"
    );
}

/// A module worker of a `data:` URL (an opaque origin) imports for its
/// page's origin (HTML's outside settings): a module of the page's origin
/// without CORS headers is had; its `import()` is its own (CORS fails).
#[test]
fn a_data_module_worker_imports_for_its_page() {
    assert_eq!(
        report_served(
            "const source = `import { x } from '${location.origin}/a.mjs'; \
               import('${location.origin}/a.mjs?again').then(() => postMessage(x + ' imported'), \
                 () => postMessage(x + ' refused'));`; \
             const w = new Worker('data:text/javascript,' + encodeURIComponent(source), \
               { type: 'module' }); \
             w.onmessage = e => report(e.data); w.onerror = () => report('error');",
            |_| vec![("/a.mjs", js("export const x = 'a';"))],
            &[],
        ),
        "a refused"
    );
}

/// A worker's worker that closes itself: what it posted, before its
/// `close()` or after in the same task, comes to the worker that made it
/// all the same, as to a page (HTML: closing discards its own tasks, not
/// its `Worker`'s).
#[test]
fn a_worker_s_closed_worker_s_messages_come() {
    for inner in ["close(); postMessage(true);", "postMessage(true); close();"] {
        let outer = format!(
            "const w = new Worker('data:text/javascript,' + encodeURIComponent({inner:?})); \
             w.onmessage = e => postMessage('inner said ' + e.data);"
        );
        assert_eq!(
            report(&format!(
                "const w = worker({outer:?}); w.onmessage = e => report(e.data);"
            )),
            "inner said true",
            "{inner}"
        );
    }
}

/// A page and its same-origin dedicated worker share a partitioned blob URL
/// store: each can revoke the other's exact blob URL, while a `#fragment` does
/// not revoke the base URL (W3C File API exact match).
#[test]
fn page_and_worker_can_revoke_each_others_blob_urls() {
    assert_eq!(
        report_served(
            "const pageUrl = URL.createObjectURL(new Blob(['from-page'])); \
             const w = new Worker('/w.js'); \
             w.onmessage = async e => { \
               const { step, workerUrl, pageFragOk, workerFragOk, ok } = e.data; \
               if (step === 'page-frag') { \
                 const fragOk = await fetch(pageUrl).then(() => true, () => false); \
                 w.postMessage({ step: 'revoke-page', pageUrl, pageFragOk: fragOk }); \
               } else if (step === 'page-revoked') { \
                 const pageOk = await fetch(pageUrl).then(() => true, () => false); \
                 URL.revokeObjectURL(workerUrl + '#hash'); \
                 setTimeout(() => w.postMessage({ step: 'check-worker-frag', workerUrl, pageFragOk, pageOk }), 0); \
               } else if (step === 'revoke-worker-exact') { \
                 URL.revokeObjectURL(workerUrl); \
                 setTimeout(() => w.postMessage({ step: 'check-worker', workerUrl, pageFragOk, pageOk: e.data.pageOk, workerFragOk }), 0); \
               } else if (step === 'done') { \
                 report([pageFragOk, e.data.pageOk, workerFragOk, ok].join(',')); \
               } \
             }; \
             w.postMessage({ step: 'revoke-page-frag', pageUrl });",
            |_| {
                vec![(
                    "/w.js",
                    js("onmessage = async e => { \
                           if (e.data.step === 'revoke-page-frag') { \
                             URL.revokeObjectURL(e.data.pageUrl + '#frag'); \
                             postMessage({ step: 'page-frag' }); \
                           } else if (e.data.step === 'revoke-page') { \
                             URL.revokeObjectURL(e.data.pageUrl); \
                             const workerUrl = URL.createObjectURL(new Blob(['from-worker'])); \
                             postMessage({ step: 'page-revoked', workerUrl, pageFragOk: e.data.pageFragOk }); \
                           } else if (e.data.step === 'check-worker-frag') { \
                             const workerFragOk = await fetch(e.data.workerUrl).then(() => true, () => false); \
                             postMessage({ step: 'revoke-worker-exact', workerUrl: e.data.workerUrl, pageFragOk: e.data.pageFragOk, pageOk: e.data.pageOk, workerFragOk }); \
                           } else if (e.data.step === 'check-worker') { \
                             const ok = await fetch(e.data.workerUrl).then(() => true, () => false); \
                             postMessage({ step: 'done', pageFragOk: e.data.pageFragOk, pageOk: e.data.pageOk, workerFragOk: e.data.workerFragOk, ok }); \
                           } \
                         };"),
                )]
            },
            &[],
        ),
        "true,false,true,false"
    );
}

/// A nested dedicated worker is checked against its parent worker's COEP
/// rather than the outermost document's: when a `unsafe-none` page spawns a
/// `require-corp` worker, a nested worker without COEP is blocked while one
/// carrying `require-corp` runs.
#[test]
fn nested_worker_inherits_parent_worker_coep() {
    assert_eq!(
        report_served(
            "const w = new Worker('/outer.js'); w.onmessage = e => report(e.data);",
            |_| {
                vec![
                    (
                        "/outer.js",
                        js("const bad = new Worker('/inner-no-coep.js'); \
                             bad.onerror = () => { \
                               const good = new Worker('/inner-coep.js'); \
                               good.onmessage = e => postMessage('blocked,' + e.data); \
                               good.onerror = () => postMessage('blocked,good-failed'); \
                             }; \
                             bad.onmessage = () => postMessage('allowed');")
                        .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
                    ),
                    ("/inner-no-coep.js", js("postMessage('ran');")),
                    (
                        "/inner-coep.js",
                        js("postMessage('ok');")
                            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
                    ),
                ]
            },
            &[],
        ),
        "blocked,ok"
    );
}

#[test]
fn shared_worker_connect_options_data_blob_and_errors() {
    assert_eq!(
        report_served(
            "(async () => { \
               let winErrors = 0; \
               window.onerror = () => { winErrors++; }; \
               const ask = (port, msg) => new Promise(resolve => { \
                 port.onmessage = e => resolve(e.data); \
                 port.postMessage(msg); \
               }); \
               const waitErr = w => new Promise(resolve => { \
                 w.onerror = e => resolve([e.type, e.isTrusted, e instanceof Event, e instanceof ErrorEvent].join(':')); \
               }); \
               const w1 = new SharedWorker('/counter.js', 'cnt'); \
               const w2 = new SharedWorker('/counter.js', { name: 'cnt', type: 'classic', credentials: 'same-origin' }); \
               const r1 = await ask(w1.port, 'inc'); \
               const r2 = await ask(w2.port, 'inc'); \
               const mismatchCreds = await waitErr(new SharedWorker('/counter.js', { name: 'cnt', credentials: 'omit' })); \
               const mismatchType = await waitErr(new SharedWorker('/counter.js', { name: 'cnt', type: 'module' })); \
               const crossOrigin = await waitErr(new SharedWorker(OTHER + '/counter.js')); \
               const badAbout = await waitErr(new SharedWorker('about:blank')); \
               const badJs = await waitErr(new SharedWorker('javascript:1')); \
               const missing = await waitErr(new SharedWorker('/missing.js')); \
               const wrongMime = await waitErr(new SharedWorker('/plain.txt')); \
               const syntaxErr = await waitErr(new SharedWorker('/syntax.js')); \
               const staticImport = await waitErr(new SharedWorker('/import.js')); \
               const rt = new SharedWorker('/runtime.js'); \
               let rtErrFired = false; \
               rt.onerror = () => { rtErrFired = true; }; \
               const rtReply = await ask(rt.port, 'check'); \
               const dSrc = 'data:,let n=0;onconnect=e=>{n++;e.ports[0].postMessage(n+\":\"+self.location.origin);};'; \
               const d1 = new SharedWorker(dSrc); \
               const d2 = new SharedWorker(dSrc); \
               const dr1 = await new Promise(r => d1.port.onmessage = e => r(e.data)); \
               const dr2 = await new Promise(r => d2.port.onmessage = e => r(e.data)); \
               const blobUrl = URL.createObjectURL(new Blob(['onconnect=e=>e.ports[0].postMessage(\"blob-ok\");'])); \
               const bw = new SharedWorker(blobUrl); \
               URL.revokeObjectURL(blobUrl); \
               const br = await new Promise(r => bw.port.onmessage = e => r(e.data)); \
               const revokedUrl = URL.createObjectURL(new Blob(['onconnect=e=>e.ports[0].postMessage(\"bad\");'])); \
               URL.revokeObjectURL(revokedUrl); \
               const revokedErr = await waitErr(new SharedWorker(revokedUrl)); \
               const redir = new SharedWorker('/redir.js'); \
               const redirReply = await new Promise(r => redir.port.onmessage = e => r(e.data)); \
               const r3 = await ask(w1.port, 'close'); \
               await new Promise(r => setTimeout(r, 80)); \
               const w3 = new SharedWorker('/counter.js', 'cnt'); \
               const r4 = await ask(w3.port, 'inc'); \
               report([ \
                 r1, r2, r3, r4, \
                 mismatchCreds, mismatchType, crossOrigin, badAbout, badJs, missing, wrongMime, syntaxErr, staticImport, \
                 rtReply + ':' + rtErrFired, \
                 dr1, dr2, br, revokedErr, redirReply, \
                 'win=' + winErrors \
               ].join('|')); \
             })();",
            |_| {
                vec![
                    (
                        "/counter.js",
                        js("let count = 0; \
                            onconnect = e => { \
                              const meta = [e.isTrusted, e.data === '', e.source === e.ports[0], self.name].join(','); \
                              const p = e.ports[0]; \
                              p.onmessage = m => { \
                                if (m.data === 'close') { p.postMessage('closing'); close(); return; } \
                                count++; \
                                p.postMessage(count + ':' + meta); \
                              }; \
                            };"),
                    ),
                    (
                        "/plain.txt",
                        Route::ok("text/plain", "onconnect = () => {};"),
                    ),
                    ("/syntax.js", js("onconnect = () => {}; (((")),
                    ("/import.js", js("import './counter.js';")),
                    (
                        "/runtime.js",
                        js("let errs = 0; \
                            let pending = null; \
                            const maybeReply = () => { if (pending && errs === 3) { pending.postMessage('rt=' + errs); pending = null; } }; \
                            self.addEventListener('error', () => { errs++; maybeReply(); }); \
                            onconnect = e => { \
                              e.ports[0].onmessage = () => { pending = e.ports[0]; maybeReply(); }; \
                            }; \
                            setTimeout(() => { eval('('); }, 0); \
                            setTimeout(() => { JSON.parse('{'); }, 0); \
                            throw new Error('top-level-boom');"),
                    ),
                    ("/redir.js", Route::redirect(302, "/sub/final.js")),
                    (
                        "/sub/final.js",
                        js("importScripts('dep.js'); \
                            onconnect = e => e.ports[0].postMessage(location.pathname + ':' + globalThis.DEP);"),
                    ),
                    ("/sub/dep.js", js("globalThis.DEP = 'loaded';")),
                ]
            },
            &[("/counter.js", js("onconnect = () => {};"))],
        ),
        "1:true,true,true,cnt|2:true,true,true,cnt|closing|1:true,true,true,cnt|\
         error:true:true:false|error:true:true:false|error:true:true:false|\
         error:true:true:false|error:true:true:false|error:true:true:false|\
         error:true:true:false|error:true:true:false|error:true:true:false|\
         rt=3:false|1:null|2:null|blob-ok|error:true:true:false|/sub/final.js:loaded|win=0"
    );
}

#[test]
fn shared_worker_nested_dedicated_worker_and_blob_revoke() {
    assert_eq!(
        report_served(
            "(async () => { \
               let clientErr = 0; \
               const w = new SharedWorker('/sw.js'); \
               w.onerror = () => { clientErr++; }; \
               const res = await new Promise(r => w.port.onmessage = e => r(e.data)); \
               report(res + ':clientErr=' + clientErr); \
             })();",
            |_| {
                vec![
                    (
                        "/sw.js",
                        js("let swErr = 0; \
                            self.addEventListener('error', () => { swErr++; }); \
                            onconnect = async e => { \
                              const port = e.ports[0]; \
                              const u1 = URL.createObjectURL(new Blob(['sw-blob'])); \
                              const ok1 = await fetch(u1).then(r => r.text()); \
                              URL.revokeObjectURL(u1); \
                              const gone1 = await fetch(u1).then(() => false, () => true); \
                              const child = new Worker('/child.js'); \
                              const childRes = await new Promise(r => child.onmessage = m => r(m.data)); \
                              setTimeout(() => port.postMessage([ok1, gone1, childRes, 'swErr=' + swErr].join(',')), 50); \
                            };"),
                    ),
                    (
                        "/child.js",
                        js("(async () => { \
                              const u2 = URL.createObjectURL(new Blob(['child-blob'])); \
                              const ok2 = await fetch(u2).then(r => r.text()); \
                              URL.revokeObjectURL(u2); \
                              const gone2 = await fetch(u2).then(() => false, () => true); \
                              postMessage(ok2 + ':' + gone2); \
                              setTimeout(() => { throw new Error('nested-boom'); }, 0); \
                            })();"),
                    ),
                ]
            },
            &[],
        ),
        "sw-blob,true,child-blob:true,swErr=1:clientErr=0"
    );
}

fn run_shared_worker_multi_tab_scenario(launcher: browser::RendererLauncher) {
    use std::time::Instant;

    use browser::{
        ContentsEvent, NetworkContextParams, NewWindowParams, Profile, RenderProcessHosts,
        RendererFlags, StoragePartition, WebContents,
    };
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use gfx::Size;
    use protocol::TabId;
    use protocol::viz::VizMsg;
    use shell::browser_view::{BrowserView, TabFactory};
    use shell::omnibox::Clipboard;
    use viz::BeginFrameSource;

    struct NoClip;
    impl Clipboard for NoClip {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) {}
    }

    struct Tabs {
        launcher: browser::RendererLauncher,
        flags: RendererFlags,
        viz: Sender<VizMsg>,
        host: Sender<(Option<TabId>, ContentsEvent)>,
        partition: StoragePartition,
    }

    impl TabFactory for Tabs {
        fn create(
            &mut self,
            hosts: &mut RenderProcessHosts,
            tab: TabId,
        ) -> Result<WebContents, String> {
            let host = self.host.clone();
            let contents = WebContents::new(
                tab,
                hosts,
                self.flags.clone(),
                self.launcher.clone(),
                self.viz.clone(),
                self.partition.clone(),
                Box::new(move |t, ev| {
                    let _ = host.send((t, ev));
                }),
            )
            .map_err(|e| format!("failed to start renderer: {e}"))?;
            let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
                contents.frame_sink_id(),
                contents.frame_sink_process(),
                contents.frame_sink_client(),
            ));
            Ok(contents)
        }

        fn create_window(
            &mut self,
            hosts: &mut RenderProcessHosts,
            tab: TabId,
            opener: &WebContents,
            params: &NewWindowParams,
        ) -> Result<(WebContents, u64), String> {
            let host = self.host.clone();
            let (contents, initial_loader) = WebContents::new_window_in(
                hosts,
                tab,
                opener,
                params,
                self.flags.clone(),
                self.launcher.clone(),
                self.viz.clone(),
                Box::new(move |t, ev| {
                    let _ = host.send((t, ev));
                }),
            )
            .ok_or_else(|| "opener gone".to_owned())?;
            let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
                contents.frame_sink_id(),
                contents.frame_sink_process(),
                contents.frame_sink_client(),
            ));
            Ok((contents, initial_loader))
        }

        fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
            let sink = contents.frame_sink_id();
            contents.shutdown(hosts);
            let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
        }
    }

    let sw_code = "let count = 0; \
        let waiters = []; \
        let relayed = []; \
        onconnect = e => { \
          const p = e.ports[0]; \
          p.onmessage = m => { \
            if (m.data === 'inc') { count++; p.postMessage('c=' + count); } \
            else if (m.data === 'relay') { \
              const x = m.ports[0]; \
              if (waiters.length > 0) waiters.shift().postMessage('got-port', [x]); \
              else relayed.push(x); \
              p.postMessage('relayed'); \
            } else if (m.data === 'wait-port') { \
              if (relayed.length > 0) p.postMessage('got-port', [relayed.shift()]); \
              else waiters.push(p); \
            } \
          }; \
        };";

    let server_a = serve(&[
        ("/sw.js", js(sw_code)),
        (
            "/sw2.js",
            js("onconnect = e => e.ports[0].postMessage('sw2-ok');"),
        ),
        (
            "/sw-coi-1.js",
            js("onconnect = e => e.ports[0].postMessage('coi1:' + self.crossOriginIsolated);")
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/sw-coi-2.js",
            js("onconnect = e => e.ports[0].postMessage('coi2:' + self.crossOriginIsolated);")
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/tab-coi",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>
                   (async () => {
                     const ask = url => new Promise(r => {
                       const w = new SharedWorker(url);
                       w.port.onmessage = e => r(e.data);
                     });
                     const a = await ask('/sw-coi-1.js');
                     const b = await ask('/sw-coi-2.js');
                     document.title = a + ',' + b;
                   })();
                 </script>",
            ),
        ),
        (
            "/tab1",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>\
                 const w = new SharedWorker('/sw.js', 'shared'); \
                 const w2 = new SharedWorker('/sw2.js', 'second'); \
                 let step = 0; \
                 const ch = new MessageChannel(); \
                 ch.port1.postMessage('p1'); \
                 ch.port1.postMessage('p2'); \
                 ch.port1.postMessage('p3'); \
                 w.port.onmessage = e => { \
                   if (step === 0) { \
                     step = 1; \
                     w.port.postMessage('relay', [ch.port2]); \
                   } else if (step === 1) { \
                     w2.port.onmessage = e2 => { \
                       w.port.close(); \
                       document.title = 't1:' + e.data + ':' + e2.data; \
                     }; \
                   } \
                 }; \
                 w.port.postMessage('inc'); \
                 </script>",
            ),
        ),
        (
            "/tab2",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>\
                 const w = new SharedWorker('/sw.js', 'shared'); \
                 const got = []; \
                 let cnt = ''; \
                 w.port.onmessage = e => { \
                   if (typeof e.data === 'string' && e.data.startsWith('c=')) { \
                     cnt = e.data; \
                     w.port.postMessage('wait-port'); \
                   } else if (e.data === 'got-port') { \
                     const rp = e.ports[0]; \
                     rp.onmessage = m => { \
                       got.push(m.data); \
                       if (got.length === 3) document.title = 't2:' + cnt + ':' + got.join(','); \
                     }; \
                   } \
                 }; \
                 w.port.postMessage('inc'); \
                 </script>",
            ),
        ),
        (
            "/tab2-check",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>\
                 const w = new SharedWorker('/sw.js', 'shared'); \
                 w.port.onmessage = e => { document.title = 't2b:' + e.data; }; \
                 w.port.postMessage('inc'); \
                 </script>",
            ),
        ),
        (
            "/blank",
            Route::ok("text/html", "<!DOCTYPE html><title>blank</title>"),
        ),
    ]);
    let server_b = serve(&[
        (
            "/sw.js",
            js("onconnect = e => e.ports[0].postMessage('b-ok');"),
        ),
        (
            "/page",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>\
                 const w = new SharedWorker('/sw.js', 'shared'); \
                 w.port.onmessage = e => { document.title = 'tb:' + e.data; }; \
                 </script>",
            ),
        ),
    ]);

    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx): (_, Receiver<(Option<TabId>, ContentsEvent)>) = unbounded();
    let viz_host = host_tx.clone();
    let viz_rx = crate::site_per_process::CheckedByViz::new(viz_rx, viz_host.clone());
    let partition = StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            ..Default::default()
        },
    )
    .expect("partition starts");
    let flags = RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        wait_for_all_pipeline_stages_before_draw: true,
        automation: false,
        user_agent: browser::user_agent(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: Duration::ZERO,
    };
    let mut hosts = RenderProcessHosts::new();
    let mut factory = Tabs {
        launcher,
        flags,
        viz: viz_tx.clone(),
        host: host_tx,
        partition: partition.clone(),
    };
    let first = factory.create(&mut hosts, TabId(0)).expect("tab 0");
    let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClip));
    view.set_tab_factory(Box::new(factory));
    view.resize(Size::new(640, 480), 1.0);
    /// Viz, faked: `BeginFrame`s to each registered sink, and each frame's
    /// token told to the browser.
    struct FakeViz {
        rx: crate::site_per_process::CheckedByViz,
        host: Sender<(Option<TabId>, ContentsEvent)>,
        begin_frames: BeginFrameSource,
        sinks: HashSet<protocol::viz::FrameSinkId>,
        frame_time: f64,
    }
    let mut viz = FakeViz {
        rx: viz_rx,
        host: viz_host,
        begin_frames: BeginFrameSource::new(),
        sinks: HashSet::new(),
        frame_time: 0.0,
    };

    fn pump_until(
        view: &mut BrowserView,
        viz: &mut FakeViz,
        host_rx: &Receiver<(Option<TabId>, ContentsEvent)>,
        mut cond: impl FnMut(&BrowserView) -> bool,
    ) {
        let deadline = Instant::now() + Duration::from_secs(30);
        while !cond(view) {
            while let Ok(msg) = viz.rx.try_recv() {
                match msg {
                    VizMsg::RegisterFrameSinkId(sink, _, client) => {
                        viz.begin_frames.add_client(sink, begin_frames_to(client));
                        viz.sinks.insert(sink);
                    }
                    VizMsg::InvalidateFrameSinkId(sink) => {
                        viz.begin_frames.remove_client(sink);
                        viz.sinks.remove(&sink);
                    }
                    VizMsg::FrameSink(sink, msg) => {
                        if let protocol::viz::CompositorFrameSinkMsg::SubmitCompositorFrame {
                            local_surface_id,
                            frame,
                        } = &msg
                            && viz.sinks.contains(&sink)
                        {
                            viz_tells_the_browser(
                                &viz.host,
                                [VizHostMsg::FrameTokenChanged(
                                    sink,
                                    frame.metadata.frame_token,
                                    *local_surface_id,
                                )],
                            );
                        }
                        viz.begin_frames.did_receive(sink, &msg);
                    }
                    _ => {}
                }
            }
            if viz.begin_frames.wants_begin_frame() {
                viz.begin_frames.issue(viz.frame_time);
                viz.frame_time += 1000.0 / 60.0;
            }
            let rem = deadline.saturating_duration_since(Instant::now());
            assert!(
                !rem.is_zero(),
                "timed out (hosts={}, tabs={})",
                view.hosts().host_count(),
                view.tab_count()
            );
            if let Ok((tab, ev)) = host_rx.recv_timeout(rem.min(Duration::from_millis(20))) {
                let _ = view.on_contents_event(tab, ev);
            }
        }
    }

    // Tab 1 launches TWO differently named SharedWorkers on origin A -> shares ONE worker-only host (1 tab + 1 worker = 2 hosts).
    view.navigate(&server_a.url("/tab1"));
    pump_until(&mut view, &mut viz, &host_rx, |v| {
        v.contents(TabId(0)).map(WebContents::title) == Some("t1:relayed:sw2-ok")
    });
    // Closing `w.port` in Tab 1 must NOT terminate the SharedWorker!
    assert_eq!(
        view.hosts().host_count(),
        2,
        "two SharedWorkers on same origin share 1 worker-only host and survive port.close()"
    );

    // Tab 2 on origin A connects to the same SharedWorker, increments count to 2, and receives relayed port messages in order.
    let tab2 = view.open_tab(&server_a.url("/tab2"), false).expect("tab 2");
    pump_until(&mut view, &mut viz, &host_rx, |v| {
        v.contents(tab2).map(WebContents::title) == Some("t2:c=2:p1,p2,p3")
    });
    assert_eq!(
        view.hosts().host_count(),
        3,
        "2 tab hosts + 1 shared worker-only host"
    );

    // Close creator Tab 1: SharedWorker stays alive because Tab 2 still owns it!
    assert!(view.close(TabId(0)));
    assert_eq!(
        view.hosts().host_count(),
        2,
        "Tab 2 + surviving SharedWorker host"
    );

    // Open Tab 3 on origin A to confirm counter stayed at 2 -> increments to 3.
    let tab3 = view
        .open_tab(&server_a.url("/tab2-check"), false)
        .expect("tab 3");
    pump_until(&mut view, &mut viz, &host_rx, |v| {
        v.contents(tab3).map(WebContents::title) == Some("t2b:c=3")
    });

    // Different origin B gets its own worker-only host.
    let tab_b = view.open_tab(&server_b.url("/page"), false).expect("tab b");
    pump_until(&mut view, &mut viz, &host_rx, |v| {
        v.contents(tab_b).map(WebContents::title) == Some("tb:b-ok")
    });
    assert_eq!(
        view.hosts().host_count(),
        5,
        "Tab2 + Tab3 + WorkerA + TabB + WorkerB"
    );

    // Closing Tab 3 and navigating Tab 2 away drops all owners of origin A's SharedWorker -> immediate host release.
    assert!(view.close(tab3));
    assert!(view.activate(tab2));
    view.navigate(&server_a.url("/blank"));
    pump_until(&mut view, &mut viz, &host_rx, |v| {
        v.contents(tab2).map(WebContents::title) == Some("blank")
    });
    assert_eq!(
        view.hosts().host_count(),
        3,
        "WorkerA terminated immediately when last origin-A owner document navigated away"
    );

    // Two `COEP: require-corp` SharedWorkers on origin A opened from a non-COOP
    // tab report `crossOriginIsolated === true` and share ONE isolated
    // worker-only host, separate from an `unsafe-none` SharedWorker.
    view.navigate(&server_a.url("/tab-coi"));
    pump_until(&mut view, &mut viz, &host_rx, |v| {
        v.contents(tab2).map(WebContents::title) == Some("coi1:true,coi2:true")
    });
    assert_eq!(
        view.hosts().host_count(),
        4,
        "Tab2 + TabB + WorkerB + 1 shared isolated WorkerA host for both COEP workers"
    );

    view.shutdown();
    partition.close();
}

#[test]
fn shared_worker_module_graph_destinations_credentials_data_and_errors() {
    let page = "<!DOCTYPE html><script>
      const report = text => testRunner.reportHarnessResults(String(text));
      (async () => {
        let winErrors = 0;
        window.onerror = () => { winErrors++; };
        const waitErr = (url, opts) => new Promise(resolve => {
          const w = new SharedWorker(url, opts);
          w.onerror = e => resolve((e instanceof Event) && !(e instanceof ErrorEvent) && e.isTrusted ? 'err' : 'bad-err');
          w.port.onmessage = () => resolve('unexpected-msg');
        });
        const ask = (url, opts) => new Promise((resolve, reject) => {
          const w = new SharedWorker(url, opts);
          w.onerror = () => reject(new Error('unexpected error for ' + url));
          w.port.onmessage = e => resolve(e.data);
          w.port.postMessage('go');
        });

        // Launch async-import-then-close worker first so later same-host worker
        // round-trips flush before checking that it closed cleanly without error.
        let closeSawErr = false;
        const closeWorker = new SharedWorker('/close-after-import.mjs', { type: 'module' });
        closeWorker.onerror = () => { closeSawErr = true; };

        const ok = await ask('/mod.mjs', { type: 'module' });
        const omit = await ask('/mod-omit.mjs', { type: 'module', credentials: 'omit' });
        const badRoot = await waitErr('/bad-root.mjs', { type: 'module' });
        const badDep = await waitErr('/bad-dep-entry.mjs', { type: 'module' });
        const missDep = await waitErr('/missing-dep-entry.mjs', { type: 'module' });
        const runtime = await ask('/runtime-err.mjs', { type: 'module' });

        // `data:` module SharedWorker uses creator origin for static import (succeeds without ACAO)
        // and opaque origin for dynamic import (rejected without ACAO).
        const dataSrc = `
          import { v } from '${location.origin}/dep.mjs';
          self.onconnect = async e => {
            const dyn = await import('${location.origin}/dep.mjs?dyn').then(() => 'ok', () => 'refused');
            e.ports[0].postMessage(v + ':' + dyn);
          };
        `;
        const dataRes = await ask('data:text/javascript,' + encodeURIComponent(dataSrc), { type: 'module' });

        // Non-JS MIME type on blob: module SharedWorker is rejected strictly
        // (as a classic one's would run: a script either may be).
        const badBlob = URL.createObjectURL(new Blob(
          [`self.onconnect = e => e.ports[0].postMessage('ran');`], { type: 'text/plain' }));
        const badBlobRes = await waitErr(badBlob, { type: 'module' });
        URL.revokeObjectURL(badBlob);

        const closeErr = closeSawErr ? 'saw-err' : 'clean';
        report([ok, omit, badRoot, badDep, missDep, runtime, closeErr, dataRes, badBlobRes, 'w=' + winErrors].join('|'));
      })();
    </script>";

    let server = serve(&[
        (
            "/",
            Route::ok("text/html", page).with_header("Set-Cookie", "sid=1; Path=/"),
        ),
        (
            "/mod.mjs",
            js("import { v } from '/dep.mjs';
                let impErr = 'none';
                try { importScripts('/dep.mjs'); } catch (e) { impErr = e.name; }
                self.onconnect = async e => {
                  const d = await import('/dyn.mjs');
                  e.ports[0].postMessage(v + '+' + d.w + ':' + impErr);
                };"),
        ),
        ("/dep.mjs", js("export const v = 'static';")),
        ("/dyn.mjs", js("export const w = 'dyn';")),
        (
            "/mod-omit.mjs",
            js("import { o } from '/dep-omit.mjs';
                self.onconnect = e => e.ports[0].postMessage(o);"),
        ),
        ("/dep-omit.mjs", js("export const o = 'omit-ok';")),
        ("/bad-root.mjs", js("export const = ;")),
        (
            "/bad-dep-entry.mjs",
            js("import '/bad-dep.mjs'; self.onconnect = e => e.ports[0].postMessage('nope');"),
        ),
        ("/bad-dep.mjs", js("function ( {}")),
        (
            "/missing-dep-entry.mjs",
            js(
                "import '/does-not-exist.mjs'; self.onconnect = e => e.ports[0].postMessage('nope');",
            ),
        ),
        (
            "/runtime-err.mjs",
            js("self.onconnect = e => e.ports[0].postMessage('alive');
                throw new Error('runtime boom');"),
        ),
        (
            "/close-after-import.mjs",
            js("import '/dep.mjs';
                self.close();"),
        ),
    ]);
    let report = headless::run_testharness(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("module shared worker report");
    assert_eq!(
        report,
        "static+dyn:TypeError|omit-ok|err|err|err|alive|clean|static:refused|err|w=0"
    );

    let reqs = server.requests();
    let header_of = |target: &str, name: &str| -> Option<String> {
        reqs.iter()
            .find(|r| r.target == target)
            .and_then(|r| r.header(name))
            .map(str::to_owned)
    };
    assert_eq!(
        header_of("/mod.mjs", "sec-fetch-dest").as_deref(),
        Some("sharedworker")
    );
    assert_eq!(
        header_of("/dep.mjs", "sec-fetch-dest").as_deref(),
        Some("sharedworker")
    );
    assert_eq!(
        header_of("/dyn.mjs", "sec-fetch-dest").as_deref(),
        Some("script")
    );
    assert_eq!(header_of("/mod.mjs", "cookie").as_deref(), Some("sid=1"));
    assert_eq!(header_of("/dep.mjs", "cookie").as_deref(), Some("sid=1"));
    assert_eq!(header_of("/mod-omit.mjs", "cookie"), None);
    assert_eq!(header_of("/dep-omit.mjs", "cookie"), None);
    assert!(reqs.iter().any(|r| r.target == "/close-after-import.mjs"));
}

#[test]
fn shared_worker_coep_cross_origin_isolated_and_sab() {
    let other = serve(&[("/cross.txt", Route::ok("text/plain", "ok"))]);
    let other_url = other.url("/cross.txt");

    // 1. Plain non-COOP/non-COEP secure page spawns a `COEP: require-corp` SharedWorker:
    //    worker itself is `crossOriginIsolated === true`, shares SharedArrayBuffer with
    //    its nested dedicated worker, and blocks cross-origin no-cors fetch without CORP.
    let plain_page = format!(
        "<!DOCTYPE html><script>
          const report = text => testRunner.reportHarnessResults(String(text));
          const w = new SharedWorker('/coi-sw.js');
          w.onerror = () => report('unexpected-error');
          w.port.onmessage = e => report(e.data);
          w.port.postMessage('{other_url}');
        </script>"
    );
    let coi_sw = "self.onconnect = async e => {
      const port = e.ports[0];
      port.onmessage = async msg => {
        const crossBlocked = await fetch(msg.data, { mode: 'no-cors' }).then(() => 'allowed', () => 'blocked');
        const sab = new SharedArrayBuffer(4);
        const view = new Uint8Array(sab);
        view[0] = 41;
        const child = new Worker('/nested-sab.js');
        const bumped = await new Promise(r => {
          child.onmessage = () => r(view[0]);
          child.onerror = () => r('child-err');
          child.postMessage(sab);
        });
        port.postMessage([self.crossOriginIsolated, crossBlocked, bumped].join(','));
      };
    };";
    let nested_sab = "self.onmessage = e => {
      const v = new Uint8Array(e.data);
      v[0] += 1;
      self.postMessage('done');
    };";

    // 2. COOP+COEP isolated page connects to:
    //    - an `unsafe-none` SharedWorker (MUST succeed per HTML spec, cross-origin fetch allowed)
    //    - a `require-corp` SharedWorker (exchanging SharedArrayBuffer fails with `messageerror` both ways).
    let isolated_page = format!(
        "<!DOCTYPE html><script>
          const report = text => testRunner.reportHarnessResults(String(text));
          (async () => {{
            const lax = new SharedWorker('/lax-sw.js');
            const laxRes = await new Promise(r => {{
              lax.onerror = () => r('lax-blocked');
              lax.port.onmessage = e => r(e.data);
              lax.port.postMessage('{other_url}');
            }});

            const coi = new SharedWorker('/sab-fail-sw.js');
            const sabRes = await new Promise(r => {{
              let gotWinErr = false;
              let gotSwErr = false;
              coi.onerror = () => r('coi-err');
              coi.port.onmessage = e => {{
                if (e.data === 'sw-got-messageerror') {{
                  gotSwErr = true;
                  coi.port.postMessage('send-back');
                }}
              }};
              coi.port.onmessageerror = () => {{
                gotWinErr = true;
                r(gotSwErr && gotWinErr ? 'both-messageerror' : 'partial');
              }};
              coi.port.postMessage(new SharedArrayBuffer(4));
            }});
            report([self.crossOriginIsolated, laxRes, sabRes].join('|'));
          }})();
        </script>"
    );
    let server = serve(&[
        ("/plain", Route::ok("text/html", plain_page)),
        (
            "/isolated",
            Route::ok("text/html", isolated_page)
                .with_header("Cross-Origin-Opener-Policy", "same-origin")
                .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/coi-sw.js",
            js(coi_sw).with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/nested-sab.js",
            js(nested_sab).with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
        (
            "/lax-sw.js",
            js("self.onconnect = e => {
                  const p = e.ports[0];
                  p.onmessage = async msg => {
                    const res = await fetch(msg.data, { mode: 'no-cors' }).then(() => 'allowed', () => 'blocked');
                    p.postMessage(self.crossOriginIsolated + ',' + res);
                  };
                };"),
        ),
        (
            "/sab-fail-sw.js",
            js("self.onconnect = e => {
                  const p = e.ports[0];
                  p.onmessageerror = () => p.postMessage('sw-got-messageerror');
                  p.onmessage = msg => {
                    if (msg.data === 'send-back') p.postMessage(new SharedArrayBuffer(4));
                  };
                };")
            .with_header("Cross-Origin-Embedder-Policy", "require-corp"),
        ),
    ]);

    let r1 = headless::run_testharness(
        &server.url("/plain"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("plain page report");
    assert_eq!(r1, "true,blocked,42");

    let r2 = headless::run_testharness(
        &server.url("/isolated"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("isolated page report");
    assert_eq!(r2, "true|false,allowed|both-messageerror");
}

#[test]
fn shared_worker_multi_tab_and_process_reuse_in_process() {
    run_shared_worker_multi_tab_scenario(browser::RendererLauncher::InProcess(
        shell::SCRIPT_ENGINES,
    ));
}

#[test]
fn shared_worker_multi_tab_and_process_reuse_multi_process() {
    use std::process::{Command, Stdio};
    use std::sync::Arc;
    run_shared_worker_multi_tab_scenario(browser::RendererLauncher::Process {
        start: Arc::new(|| {
            let mut command = Command::new(crate::renderer_process::MACHOPO);
            command
                .arg(shell::RENDERER_PROCESS_SWITCH)
                .stdin(Stdio::null());
            browser::ChildProcess::new(command)
        }),
        wasm_engine: false,
    });
}

#[test]
fn dedicated_worker_and_nested_worker_request_animation_frame_end_to_end() {
    let report = report_served(
        "(async () => { \
           const askWorker = (url, opts) => new Promise((resolve, reject) => { \
             const w = new Worker(url, opts); \
             w.onerror = e => reject(new Error(e.message || 'worker error')); \
             w.onmessage = e => resolve(e.data); \
           }); \
           const classic = await askWorker('/classic.js'); \
           const pageNow = performance.now(); \
           const mod = await askWorker('/mod.mjs', { type: 'module' }); \
           const nested = await askWorker('/outer.js'); \
           const sw = new SharedWorker('/sw.js'); \
           const swRes = await new Promise((resolve, reject) => { \
             sw.onerror = () => reject(new Error('sw error')); \
             sw.port.onmessage = e => resolve(e.data); \
           }); \
           report([ \
             classic.count, classic.nonNeg, classic.mono, classic.cancelled, \
             classic.last <= pageNow, mod, nested, swRes \
           ].join('|')); \
         })();",
        |_| {
            vec![
                (
                    "/classic.js",
                    js("const ts = []; \
                        let cancelledRan = false; \
                        const dropId = requestAnimationFrame(() => { cancelledRan = true; }); \
                        cancelAnimationFrame(dropId); \
                        function step(t) { \
                          ts.push(t); \
                          if (ts.length < 3) { \
                            requestAnimationFrame(step); \
                          } else { \
                            postMessage({ \
                              count: ts.length, \
                              nonNeg: ts[0] >= 0, \
                              mono: ts[0] <= ts[1] && ts[1] <= ts[2], \
                              cancelled: !cancelledRan, \
                              last: ts[2], \
                            }); \
                            self.close(); \
                          } \
                        } \
                        requestAnimationFrame(step);"),
                ),
                (
                    "/mod.mjs",
                    js("import { tag } from '/dep.mjs'; \
                        requestAnimationFrame(t => { \
                          postMessage(tag + ':' + (typeof t === 'number' && t >= 0)); \
                          self.close(); \
                        });"),
                ),
                ("/dep.mjs", js("export const tag = 'mod';")),
                (
                    "/outer.js",
                    js("const inner = new Worker('/inner.js'); \
                        inner.onmessage = e => { postMessage('outer:' + e.data); self.close(); };"),
                ),
                (
                    "/inner.js",
                    js("let n = 0; \
                        requestAnimationFrame(t1 => { \
                          n++; \
                          requestAnimationFrame(t2 => { \
                            n++; \
                            postMessage(n + ':' + (t1 >= 0 && t2 >= t1)); \
                            self.close(); \
                          }); \
                        });"),
                ),
                (
                    "/sw.js",
                    js("onconnect = e => { \
                          const port = e.ports[0]; \
                          const swHas = ('requestAnimationFrame' in self) || ('cancelAnimationFrame' in self); \
                          const child = new Worker('/sw-child.js'); \
                          child.onmessage = m => port.postMessage('sw=' + swHas + ',' + m.data); \
                        };"),
                ),
                (
                    "/sw-child.js",
                    js(
                        "const has = ('requestAnimationFrame' in self) && ('cancelAnimationFrame' in self); \
                        let fired = 0; \
                        const h1 = requestAnimationFrame(() => { fired++; }); \
                        const h2 = requestAnimationFrame(() => { fired++; }); \
                        cancelAnimationFrame(h2); \
                        setTimeout(() => { \
                          postMessage('child=' + has + ':' + h1 + ':' + h2 + ':fired=' + fired); \
                          self.close(); \
                        }, 80);",
                    ),
                ),
            ]
        },
        &[],
    );
    assert_eq!(
        report,
        "3|true|true|true|true|mod:true|outer:2:true|sw=false,child=true:1:2:fired=0"
    );
}

#[test]
fn dedicated_worker_raf_pauses_when_hidden_and_stops_on_terminate() {
    use std::time::Instant;

    use browser::{
        ContentsEvent, NetworkContextParams, NewWindowParams, Profile, RenderProcessHosts,
        RendererFlags, StoragePartition, WebContents,
    };
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use gfx::Size;
    use protocol::TabId;
    use protocol::viz::{CompositorFrameSinkMsg, VizMsg};
    use shell::browser_view::{BrowserView, TabFactory};
    use shell::omnibox::Clipboard;
    use viz::BeginFrameSource;

    struct NoClip;
    impl Clipboard for NoClip {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) {}
    }

    struct Tabs {
        flags: RendererFlags,
        viz: Sender<VizMsg>,
        host: Sender<(Option<TabId>, ContentsEvent)>,
        partition: StoragePartition,
    }

    impl TabFactory for Tabs {
        fn create(
            &mut self,
            hosts: &mut RenderProcessHosts,
            tab: TabId,
        ) -> Result<WebContents, String> {
            let host = self.host.clone();
            let contents = WebContents::new(
                tab,
                hosts,
                self.flags.clone(),
                browser::RendererLauncher::InProcess(shell::SCRIPT_ENGINES),
                self.viz.clone(),
                self.partition.clone(),
                Box::new(move |t, ev| {
                    let _ = host.send((t, ev));
                }),
            )
            .map_err(|e| format!("failed to start renderer: {e}"))?;
            let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
                contents.frame_sink_id(),
                contents.frame_sink_process(),
                contents.frame_sink_client(),
            ));
            Ok(contents)
        }

        fn create_window(
            &mut self,
            _: &mut RenderProcessHosts,
            _: TabId,
            _: &WebContents,
            _: &NewWindowParams,
        ) -> Result<(WebContents, u64), String> {
            Err("unused".to_owned())
        }

        fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
            let sink = contents.frame_sink_id();
            contents.shutdown(hosts);
            let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
        }
    }

    let server = serve(&[
        (
            "/anim",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>
                   let count = 0;
                   let sawHidden = false;
                   let afterVisible = 0;
                   document.addEventListener('visibilitychange', () => {
                     if (document.visibilityState === 'hidden') sawHidden = true;
                   });
                   window.w = new Worker('/tick.js');
                   window.w.onmessage = () => {
                     count++;
                     if (sawHidden && document.visibilityState === 'visible') {
                       afterVisible++;
                       if (afterVisible >= 2) {
                         window.w.terminate();
                         document.title = 'stopped';
                         return;
                       }
                     }
                     document.title = 'f=' + count;
                   };
                 </script>",
            ),
        ),
        (
            "/tick.js",
            js(
                "function tick() { postMessage(1); requestAnimationFrame(tick); }
                requestAnimationFrame(tick);",
            ),
        ),
        (
            "/idle",
            Route::ok("text/html", "<!DOCTYPE html><title>idle</title>"),
        ),
    ]);

    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx): (_, Receiver<(Option<TabId>, ContentsEvent)>) = unbounded();
    let viz_host = host_tx.clone();
    let viz_rx = crate::site_per_process::CheckedByViz::new(viz_rx, viz_host.clone());
    let partition = StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            ..Default::default()
        },
    )
    .expect("partition starts");
    let flags = RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        wait_for_all_pipeline_stages_before_draw: false,
        automation: false,
        user_agent: browser::user_agent(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: Duration::ZERO,
    };
    let mut hosts = RenderProcessHosts::new();
    let mut factory = Tabs {
        flags,
        viz: viz_tx.clone(),
        host: host_tx,
        partition: partition.clone(),
    };
    let first = factory.create(&mut hosts, TabId(0)).expect("tab 0");
    let tab0_sink = first.frame_sink_id();
    let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClip));
    view.set_tab_factory(Box::new(factory));
    view.resize(Size::new(320, 240), 1.0);

    let mut begin_frames = BeginFrameSource::new();
    let mut clients = HashMap::new();
    let mut sink_needs = HashMap::<protocol::viz::FrameSinkId, bool>::new();
    let mut frame_time = 0.0;

    let pump_once =
        |view: &mut BrowserView,
         begin_frames: &mut BeginFrameSource,
         clients: &mut HashMap<protocol::viz::FrameSinkId, protocol::viz::FrameSinkClient>,
         sink_needs: &mut HashMap<protocol::viz::FrameSinkId, bool>,
         frame_time: &mut f64,
         wait: Duration| {
            while let Ok(msg) = viz_rx.try_recv() {
                match msg {
                    VizMsg::RegisterFrameSinkId(sink, _, obs) => {
                        let o = obs.clone();
                        begin_frames.add_client(sink, begin_frames_to(o));
                        clients.insert(sink, obs);
                        sink_needs.insert(sink, false);
                    }
                    VizMsg::InvalidateFrameSinkId(sink) => {
                        begin_frames.remove_client(sink);
                        clients.remove(&sink);
                        sink_needs.remove(&sink);
                    }
                    VizMsg::FrameSink(sink, msg) => {
                        if let CompositorFrameSinkMsg::SetNeedsBeginFrame(needs) = msg {
                            sink_needs.insert(sink, needs);
                        }
                        if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                            local_surface_id,
                            frame,
                        } = &msg
                            && clients.contains_key(&sink)
                        {
                            viz_tells_the_browser(
                                &viz_host,
                                [VizHostMsg::FrameTokenChanged(
                                    sink,
                                    frame.metadata.frame_token,
                                    *local_surface_id,
                                )],
                            );
                        }
                        begin_frames.did_receive(sink, &msg);
                    }
                    _ => {}
                }
            }
            if begin_frames.wants_begin_frame() {
                begin_frames.issue(*frame_time);
                *frame_time += 1000.0 / 60.0;
            }
            if let Ok((tab, ev)) = host_rx.recv_timeout(wait) {
                let _ = view.on_contents_event(tab, ev);
            }
        };

    let parse_count = |v: &BrowserView| -> Option<u32> {
        v.contents(TabId(0))?
            .title()
            .strip_prefix("f=")?
            .parse()
            .ok()
    };

    view.navigate(&server.url("/anim"));
    let deadline = Instant::now() + Duration::from_secs(30);
    while parse_count(&view).unwrap_or(0) < 2 {
        assert!(Instant::now() < deadline, "worker rAF did not advance");
        pump_once(
            &mut view,
            &mut begin_frames,
            &mut clients,
            &mut sink_needs,
            &mut frame_time,
            Duration::from_millis(10),
        );
    }

    // Opening a second foreground tab (`background = false`) hides Tab 0 ->
    // Tab 0 stops requesting BeginFrame.
    let _tab1 = view.open_tab(&server.url("/idle"), false).expect("tab 1");
    let hide_deadline = Instant::now() + Duration::from_secs(10);
    while sink_needs.get(&tab0_sink).copied().unwrap_or(false) {
        assert!(
            Instant::now() < hide_deadline,
            "hidden tab kept requesting BeginFrame"
        );
        pump_once(
            &mut view,
            &mut begin_frames,
            &mut clients,
            &mut sink_needs,
            &mut frame_time,
            Duration::from_millis(10),
        );
    }

    // Re-activating Tab 0 resumes the worker's rAF loop until it hits 6 and terminates.
    assert!(view.activate(TabId(0)));
    let stop_deadline = Instant::now() + Duration::from_secs(30);
    while view.contents(TabId(0)).map(WebContents::title) != Some("stopped")
        || sink_needs.get(&tab0_sink).copied().unwrap_or(false)
    {
        assert!(
            Instant::now() < stop_deadline,
            "timed out waiting for resume+terminate cleanup (title={:?}, needs={:?})",
            view.contents(TabId(0)).map(WebContents::title),
            sink_needs.get(&tab0_sink)
        );
        pump_once(
            &mut view,
            &mut begin_frames,
            &mut clients,
            &mut sink_needs,
            &mut frame_time,
            Duration::from_millis(10),
        );
    }

    view.shutdown();
    partition.close();
}

/// Transferable `ReadableStream`, `WritableStream`, and `TransformStream` work
/// end-to-end across a `DedicatedWorker` (including `terminate()` leaving a
/// pending read unsettled rather than fabricating an error), a `SharedWorker`,
/// and a cross-site iframe (including `WebAssembly.Module` deserialization
/// failure propagating `DataCloneError` in both directions).
#[test]
fn transferable_streams_across_worker_shared_worker_and_cross_site_iframe() {
    let shared_js = r#"
        onconnect = e => {
            const port = e.ports[0];
            port.onmessage = async msg => {
                const { ts } = msg.data;
                const w = ts.writable.getWriter();
                const r = ts.readable.getReader();
                w.write('shared');
                w.close();
                const first = (await r.read()).value;
                const done = (await r.read()).done;
                port.postMessage({ ok: msg.ports.length === 0 && first === 'SHARED' && done });
            };
        };
    "#;
    let cross_child = r#"<!DOCTYPE html>
        <script>
        const wasmBytes = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
        addEventListener('message', async e => {
            if (e.data.kind === 'roundtrip') {
                const portsOk = e.ports.length === 1;
                e.ports[0].postMessage('pong');
                const rsR = e.data.rs.getReader();
                const rsVal = (await rsR.read()).value;
                const rsDone = (await rsR.read()).done;
                const wsW = e.data.ws.getWriter();
                await wsW.write('from-child');
                await wsW.close();
                const tsW = e.data.ts.writable.getWriter();
                const tsR = e.data.ts.readable.getReader();
                tsW.write('oopif');
                tsW.close();
                const tsVal = (await tsR.read()).value;
                const tsDone = (await tsR.read()).done;
                parent.postMessage({
                    kind: 'roundtrip-done',
                    ok: portsOk && rsVal === 'to-child' && rsDone && tsVal === 'OOPIF' && tsDone
                }, '*');
            } else if (e.data.kind === 'wasm-ws') {
                const mod = await WebAssembly.compile(wasmBytes);
                const w = e.data.ws.getWriter();
                w.write(mod);
                const errName = await w.closed.then(() => '', err => err.name);
                parent.postMessage({ kind: 'wasm-ws-done', ok: errName === 'DataCloneError' }, '*');
            } else if (e.data.kind === 'wasm-rs') {
                const r = e.data.rs.getReader();
                const errName = await r.read().then(() => '', err => err.name);
                parent.postMessage({ kind: 'wasm-rs-done', ok: errName === 'DataCloneError' }, '*');
            }
        });
        parent.postMessage({ kind: 'ready' }, '*');
        </script>
    "#;
    let other_server = serve(&[("/child", Route::ok("text/html", cross_child))]);
    let child_url = other_server.url("/child").replace("127.0.0.1", "localhost");
    let page = format!(
        r#"<!DOCTYPE html>
        <script>
        (async () => {{
            const wasmBytes = new Uint8Array([0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00]);
            // 1. DedicatedWorker round-trip + hidden port isolation.
            const dwSrc = `
                onmessage = async e => {{
                    if (e.data.kind === 'work') {{
                        const r = e.data.rs.getReader();
                        const got = (await r.read()).value;
                        const done = (await r.read()).done;
                        const w = e.data.ws.getWriter();
                        await w.write(got + '!');
                        await w.close();
                        const tw = e.data.ts.writable.getWriter();
                        const tr = e.data.ts.readable.getReader();
                        tw.write('dw');
                        tw.close();
                        const tv = (await tr.read()).value;
                        postMessage({{ ok: e.ports.length === 0 && done && tv === 'DW' }});
                    }}
                }};
            `;
            const dw = new Worker('data:text/javascript,' + encodeURIComponent(dwSrc));
            const dwSink = [];
            const dwSinkDone = new Promise(resolve => {{
                const rs = new ReadableStream({{ start(c) {{ c.enqueue('hi'); c.close(); }} }});
                const ws = new WritableStream({{ write(v) {{ dwSink.push(v); }}, close() {{ resolve(); }} }});
                const ts = new TransformStream({{ transform(v, c) {{ c.enqueue(v.toUpperCase()); }} }});
                window._dwReply = new Promise(r => {{ dw.onmessage = e => r(e.data.ok); }});
                dw.postMessage({{ kind: 'work', rs, ws, ts }}, [rs, ws, ts]);
            }});
            const dwOk = (await window._dwReply);
            await dwSinkDone;
            dw.terminate();

            // 2. Worker terminate leaves pending read unsettled (no fabricated error).
            const termSrc = `
                const rs = new ReadableStream({{}});
                postMessage(rs, [rs]);
            `;
            const tw = new Worker('data:text/javascript,' + encodeURIComponent(termSrc));
            const termRs = await new Promise(r => {{ tw.onmessage = e => r(e.data); }});
            let settled = false;
            termRs.getReader().read().then(() => {{ settled = true; }}, () => {{ settled = true; }});
            tw.terminate();
            // Round-trip a fresh worker so queued port-close notifications drain before checking.
            const probe = new Worker('data:text/javascript,postMessage(1)');
            await new Promise(r => {{ probe.onmessage = r; }});
            probe.terminate();
            const terminateOk = !settled;

            // 3. SharedWorker TransformStream transfer.
            const sw = new SharedWorker('/shared.js', 'ts-check');
            const swTs = new TransformStream({{ transform(v, c) {{ c.enqueue(v.toUpperCase()); }} }});
            const swReply = new Promise(r => {{ sw.port.onmessage = e => r(e.data.ok); }});
            sw.port.postMessage({{ ts: swTs }}, [swTs]);
            const swOk = await swReply;
            sw.port.close();

            // 4. Cross-site iframe (127.0.0.1 -> localhost) round-trip and WebAssembly.Module messageerror.
            const waiters = new Map();
            const waitKind = kind => new Promise(r => waiters.set(kind, r));
            addEventListener('message', e => {{
                const fn = waiters.get(e.data && e.data.kind);
                if (fn) {{ waiters.delete(e.data.kind); fn(e.data); }}
            }});
            const ready = waitKind('ready');
            const iframe = document.createElement('iframe');
            iframe.src = '{child_url}';
            document.documentElement.appendChild(iframe);
            await ready;

            const ch = new MessageChannel();
            const pong = new Promise(r => {{ ch.port1.onmessage = e => r(e.data); }});
            const childSink = [];
            const childSinkDone = new Promise(resolve => {{
                const rs = new ReadableStream({{ start(c) {{ c.enqueue('to-child'); c.close(); }} }});
                const ws = new WritableStream({{ write(v) {{ childSink.push(v); }}, close() {{ resolve(); }} }});
                const ts = new TransformStream({{ transform(v, c) {{ c.enqueue(v.toUpperCase()); }} }});
                window._rtDone = waitKind('roundtrip-done');
                iframe.contentWindow.postMessage({{ kind: 'roundtrip', rs, ws, ts }}, '*', [rs, ch.port2, ws, ts]);
            }});
            const rtRes = await window._rtDone;
            await childSinkDone;
            const rtOk = rtRes.ok && (await pong) === 'pong' && childSink.join(',') === 'from-child';
            ch.port1.close();

            const wasmWsDone = waitKind('wasm-ws-done');
            const wasmWs = new WritableStream();
            iframe.contentWindow.postMessage({{ kind: 'wasm-ws', ws: wasmWs }}, '*', [wasmWs]);
            const wasmWsOk = (await wasmWsDone).ok;

            const wasmRsDone = waitKind('wasm-rs-done');
            const mod = await WebAssembly.compile(wasmBytes);
            const wasmRs = new ReadableStream({{ start(c) {{ c.enqueue(mod); }} }});
            iframe.contentWindow.postMessage({{ kind: 'wasm-rs', rs: wasmRs }}, '*', [wasmRs]);
            const wasmRsOk = (await wasmRsDone).ok;

            iframe.remove();
            testRunner.reportHarnessResults([
                dwOk && dwSink.join(',') === 'hi!',
                terminateOk,
                swOk,
                rtOk,
                wasmWsOk,
                wasmRsOk
            ].join(','));
        }})();
        </script>"#
    );
    let server = serve(&[
        ("/", Route::ok("text/html", page)),
        ("/shared.js", js(shared_js)),
    ]);
    let report = headless::run_testharness(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports");
    assert_eq!(report, "true,true,true,true,true,true");
}
