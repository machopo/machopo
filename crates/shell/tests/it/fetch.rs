//! `fetch()` in a whole browser, pages and data from a local test server:
//! what the page reports through `testRunner` (`headless::run_testharness`)
//! and what the server saw. The renderer sends the request, the browser's
//! network service loads it, and the response settles the promise.

use std::collections::HashMap;
use std::time::Duration;

use net::test_server::{Route, TestServer};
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

/// What the page at `url` reports.
fn report(url: &str) -> String {
    headless::run_testharness(url, Duration::from_secs(30), Default::default())
        .expect("the page reports")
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

/// A same-origin `fetch()`: the response's status, status text, URL, type
/// and headers (the server's, but `Set-Cookie`; immutable), and its body
/// read as text and as JSON; a 404 resolves too, not ok; a 204's body is
/// null (reading it doesn't use it).
#[test]
fn a_same_origin_fetch() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const r = await fetch('data.json');
                     log.push(r.status, r.statusText, r.ok, r.type, r.redirected, new URL(r.url).pathname);
                     log.push(r.headers.get('content-type'), r.headers.get('x-machopo'), r.headers.has('set-cookie'));
                     try { r.headers.append('a', 'b'); } catch (e) { log.push(e.name); }
                     const data = await r.json();
                     log.push(data.items.join(','));
                     const missing = await fetch('/missing');
                     log.push(missing.status, missing.ok, await missing.text());
                     const empty = await fetch('/empty');
                     log.push(empty.status, JSON.stringify(await empty.text()), empty.bodyUsed);",
                ),
            ),
        ),
        (
            "/data.json",
            Route::ok("application/json", r#"{"items": [1, 2, 3]}"#)
                .with_header("X-Machopo", "yes")
                .with_header("Set-Cookie", "a=b"),
        ),
        ("/missing", Route::new(404, "gone")),
        ("/empty", Route::new(204, "")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "200 / OK / true / basic / false / /data.json / application/json / yes / false / \
         TypeError / 1,2,3 / 404 / false / gone / 204 / \"\" / false"
    );
}

/// What the request carries: the page's headers but a forbidden one
/// (`Cookie`), `Accept: */*` unless the page gives one.
#[test]
fn the_requests_headers() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "await fetch('plain', { headers: { 'X-One': '1', Cookie: 'a=b' } });
                     await fetch('accept', { headers: [['Accept', 'text/x-machopo']] });",
                ),
            ),
        ),
        ("/plain", Route::ok("text/plain", "")),
        ("/accept", Route::ok("text/plain", "")),
    ]);
    assert_eq!(report(&server.url("/")), "");
    let requests = server.requests();
    let plain = requests.iter().find(|r| r.target == "/plain").unwrap();
    assert_eq!(plain.header("x-one"), Some("1"));
    assert_eq!(plain.header("cookie"), None);
    assert_eq!(plain.header("accept"), Some("*/*"));
    let accept = requests.iter().find(|r| r.target == "/accept").unwrap();
    assert_eq!(accept.header("accept"), Some("text/x-machopo"));
}

/// A redirect to the same origin is followed (`redirected`, the final
/// URL, without the fragment it kept). Another origin's resource goes by
/// CORS: one that doesn't allow this origin is a network error (a
/// `TypeError`), straight or by a redirect; one that does is a CORS
/// response, its headers filtered; a `no-cors` request's is opaque. `file:`
/// is a `TypeError`; a `data:` URL is read.
#[test]
fn where_a_fetch_may_go() {
    // Another origin: another port.
    let other = server(&[
        ("/plain", Route::ok("text/plain", "elsewhere")),
        (
            "/open",
            Route::ok("text/plain", "open")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("X-Secret", "1"),
        ),
    ]);
    let elsewhere = other.url("/plain");
    let open = other.url("/open");
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(&format!(
                    "const moved = await fetch('moved#x');
                     log.push(moved.redirected, new URL(moved.url).pathname, await moved.text());
                     log.push(JSON.stringify(new URL(moved.url).hash));
                     for (const [url, init] of [['{elsewhere}', {{}}], ['away', {{}}],
                                                ['file:///etc/hosts', {{}}]]) {{
                       try {{ await fetch(url, init); log.push('fetched'); }} catch (e) {{ log.push(e.name); }}
                     }}
                     const allowed = await fetch('{open}');
                     log.push(allowed.type, allowed.headers.get('content-type'),
                              allowed.headers.has('x-secret'), await allowed.text());
                     const opaque = await fetch('{elsewhere}', {{ mode: 'no-cors' }});
                     log.push(opaque.type, opaque.status, JSON.stringify(opaque.url),
                              [...opaque.headers].length, JSON.stringify(await opaque.text()));
                     const data = await fetch('data:text/plain;charset=utf-8,h%C3%A9');
                     log.push(data.type, data.headers.get('content-type'), await data.text());"
                )),
            ),
        ),
        ("/moved", Route::redirect(302, "/plain")),
        ("/plain", Route::ok("text/plain", "here")),
        ("/away", Route::redirect(302, &elsewhere)),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "true / /plain / here / \"\" / TypeError / TypeError / TypeError / \
         cors / text/plain / false / open / opaque / 0 / \"\" / 0 / \"\" / \
         basic / text/plain;charset=utf-8 / h\u{e9}"
    );
    let targets: Vec<String> = server.requests().into_iter().map(|r| r.target).collect();
    assert_eq!(targets, ["/", "/moved", "/plain", "/away"]);
    // The other origin was asked, with this one's `Origin` but for the
    // `no-cors` request.
    let origin = server.url("").trim_end_matches('/').to_owned();
    let asked: Vec<(String, Option<String>)> = other
        .requests()
        .into_iter()
        .map(|r| (r.target.clone(), r.header("origin").map(str::to_owned)))
        .collect();
    assert_eq!(
        asked,
        [
            ("/plain".to_owned(), Some(origin.clone())),
            ("/plain".to_owned(), Some(origin.clone())),
            ("/open".to_owned(), Some(origin)),
            ("/plain".to_owned(), None),
        ]
    );
}

/// A `fetch()` doesn't hold the page's `load` back: a slow one settles
/// after it.
#[test]
fn a_fetch_does_not_delay_load() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
const log = [];
fetch('slow').then(r => r.text()).then(t => {
  log.push(t);
  testRunner.reportHarnessResults(log.join(' / '));
});
addEventListener('load', () => log.push('load'));
</script>"#,
            ),
        ),
        (
            "/slow",
            Route::ok("text/plain", "fetched").with_delay(Duration::from_millis(500)),
        ),
    ]);
    assert_eq!(report(&server.url("/")), "load / fetched");
}

/// A `fetch()` and the page's own loads number their requests from one
/// count: a stylesheet the page loads while a fetch waits doesn't answer it.
#[test]
fn a_fetch_and_the_pages_loads() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><script>
fetch('slow').then(r => r.text()).then(t => testRunner.reportHarnessResults(t));
</script><link rel="stylesheet" href="style.css">"#,
            ),
        ),
        (
            "/slow",
            Route::ok("text/plain", "fetched").with_delay(Duration::from_millis(500)),
        ),
        ("/style.css", Route::ok("text/css", "p { color: green }")),
    ]);
    assert_eq!(report(&server.url("/")), "fetched");
    let targets: Vec<String> = server.requests().into_iter().map(|r| r.target).collect();
    assert!(targets.contains(&"/style.css".to_owned()), "{targets:?}");
}

/// Any method, with a body (and the `Content-Type` it implies): the server
/// gets them, from a string's `fetch()` and from a `Request`'s; a 303 goes
/// on as a `GET` without the body. A redirect is a `TypeError` for an
/// `error` request, and an opaque-redirect response for a `manual` one.
#[test]
fn methods_bodies_and_redirect_modes() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "let r = await fetch('echo', { method: 'post', body: '{\"a\": 1}',
                                                   headers: { 'Content-Type': 'application/json' } });
                     log.push(r.status, await r.text());
                     r = await fetch(new Request('echo', { method: 'PUT', body: new URLSearchParams('b=2') }));
                     log.push(r.status);
                     r = await fetch('see-other', { method: 'POST', body: 'gone' });
                     log.push(r.redirected, new URL(r.url).pathname);
                     try { await fetch('see-other', { redirect: 'error' }); } catch (e) { log.push(e.name); }
                     r = await fetch('see-other', { redirect: 'manual' });
                     log.push(r.type, r.status, JSON.stringify(r.statusText), new URL(r.url).pathname,
                              [...r.headers].length, JSON.stringify(await r.text()));",
                ),
            ),
        ),
        ("/echo", Route::ok("text/plain", "echoed")),
        ("/see-other", Route::redirect(303, "/echo")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "200 / echoed / 200 / true / /echo / TypeError / opaqueredirect / 0 / \"\" / /see-other / 0 / \"\""
    );
    let requests = server.requests();
    let seen: Vec<(String, String, String, Option<String>)> = requests
        .iter()
        .skip(1)
        .map(|r| {
            (
                r.method.clone(),
                r.target.clone(),
                String::from_utf8(r.body.clone()).unwrap(),
                r.header("content-type").map(str::to_owned),
            )
        })
        .collect();
    let plain =
        |method: &str, target: &str| (method.to_owned(), target.to_owned(), String::new(), None);
    assert_eq!(
        seen,
        [
            (
                "POST".to_owned(),
                "/echo".to_owned(),
                "{\"a\": 1}".to_owned(),
                Some("application/json".to_owned())
            ),
            (
                "PUT".to_owned(),
                "/echo".to_owned(),
                "b=2".to_owned(),
                Some("application/x-www-form-urlencoded;charset=UTF-8".to_owned())
            ),
            (
                "POST".to_owned(),
                "/see-other".to_owned(),
                "gone".to_owned(),
                Some("text/plain;charset=UTF-8".to_owned())
            ),
            plain("GET", "/echo"),
            plain("GET", "/see-other"),
            plain("GET", "/see-other"),
        ]
    );
}

/// A `fetch()` aborted while its response is slow to come rejects with
/// the reason at once, and the browser cancels the load (the server sees
/// it given up); `AbortSignal.timeout()` aborts one too; a response's body
/// can't be read once its signal aborted.
#[test]
fn an_aborted_fetch() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const start = performance.now();
                     const controller = new AbortController();
                     const slow = fetch('slow', { signal: controller.signal });
                     // Late enough for the request to reach the server.
                     setTimeout(() => controller.abort('stop'), 200);
                     try { await slow; } catch (e) { log.push(e, performance.now() - start < 1000); }
                     try { await fetch('slow', { signal: AbortSignal.timeout(200) }); }
                     catch (e) { log.push(e.name); }
                     const later = new AbortController();
                     const r = await fetch('fast', { signal: later.signal });
                     later.abort();
                     try { await r.text(); } catch (e) { log.push('body: ' + e.name); }",
                ),
            ),
        ),
        (
            "/slow",
            Route::ok("text/plain", "late").with_delay(Duration::from_millis(1500)),
        ),
        ("/fast", Route::ok("text/plain", "fast")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "stop / true / TimeoutError / body: AbortError"
    );
    assert_eq!(abandoned(&server, "/slow", 2), 2);
}

/// A renderer has at most 2,700 loads in flight (Chromium's number): one
/// more `fetch()` fails at once with a `TypeError`, and the page goes on;
/// once one is aborted, the next goes out. Those in flight here wait on a
/// server that doesn't answer, another than the page's (a group of its
/// own, whose turns they hold).
#[test]
fn a_fetch_past_the_most_a_renderer_may_have_in_flight() {
    use net::test_server::Gate;
    let gate = Gate::new();
    let silent = server(&[("/held", Route::ok("text/plain", "late").held(&gate))]);
    let held = silent.url("/held");
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(&format!(
                    "const controllers = [];
                     const held = [];
                     let failed = 0;
                     for (let i = 0; i < 2700; i++) {{
                       const controller = new AbortController();
                       controllers.push(controller);
                       const fetched = fetch('{held}?' + i, {{ mode: 'no-cors', signal: controller.signal }});
                       fetched.catch(() => failed++);
                       held.push(fetched);
                     }}
                     try {{ await fetch('{held}?over', {{ mode: 'no-cors' }}); log.push('over: ok'); }}
                     catch (e) {{ log.push('over: ' + e.name); }}
                     // Each is answered in the order it went: one failed at
                     // once was before this one.
                     log.push('failed before: ' + failed);
                     controllers[0].abort();
                     try {{ await held[0]; }} catch (e) {{ log.push('first: ' + e.name); }}
                     const r = await fetch('fast');
                     log.push('after: ' + r.status);"
                )),
            ),
        ),
        ("/fast", Route::ok("text/plain", "fast")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "over: TypeError / failed before: 0 / first: AbortError / after: 200"
    );
    gate.open();
}

/// A frame navigated to another document cancels the `fetch()`es of the
/// one it leaves (its document is discarded), as removing its iframe does.
#[test]
fn a_frame_navigated_away_cancels_its_documents_fetches() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const frame = document.createElement('iframe');
                     frame.srcdoc = `<script>fetch('slow'); parent.ready();<\\/script>`;
                     await new Promise(resolve => { window.ready = resolve; document.documentElement.append(frame); });
                     // Time for the request to reach the server.
                     await new Promise(resolve => setTimeout(resolve, 200));
                     await new Promise(resolve => { frame.onload = resolve; frame.srcdoc = '<p>next</p>'; });
                     log.push('navigated');",
                ),
            ),
        ),
        (
            "/slow",
            Route::ok("text/plain", "late").with_delay(Duration::from_millis(1500)),
        ),
    ]);
    assert_eq!(report(&server.url("/")), "navigated");
    assert_eq!(abandoned(&server, "/slow", 1), 1);
}

/// How many requests of `target` the server saw given up, waiting until
/// there are `expected` (or a few seconds).
fn abandoned(server: &TestServer, target: &str, expected: usize) -> usize {
    let count = || {
        server
            .requests()
            .iter()
            .filter(|r| r.target == target && r.abandoned)
            .count()
    };
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while count() < expected && std::time::Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    count()
}

/// A frame's `fetch()` aborted from another realm (its parent's controller)
/// rejects in its own; removing an iframe cancels its document's
/// `fetch()`es (the server sees them given up), and only theirs: the
/// page's own goes on.
#[test]
fn an_abort_from_another_realm() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "window.controller = new AbortController();
                     const slow = fetch('slow');
                     const frame = document.createElement('iframe');
                     frame.srcdoc = `<script>
                       parent.child = fetch('medium', { signal: parent.controller.signal })
                         .then(() => 'fetched', e => 'child: ' + e);
                       parent.ready();
                     <\\/script>`;
                     // Time for the requests to reach the server, before they go;
                     // 'medium' answers before the page is done, unless cancelled.
                     const settle = () => new Promise(resolve => setTimeout(resolve, 200));
                     await new Promise(resolve => { window.ready = resolve; document.documentElement.append(frame); });
                     await settle();
                     controller.abort('from parent');
                     log.push(await child);
                     const second = document.createElement('iframe');
                     second.srcdoc = `<script>fetch('medium'); parent.ready();<\\/script>`;
                     await new Promise(resolve => { window.ready = resolve; document.documentElement.append(second); });
                     await settle();
                     second.remove();
                     log.push(await (await slow).text());",
                ),
            ),
        ),
        (
            "/slow",
            Route::ok("text/plain", "late").with_delay(Duration::from_millis(1500)),
        ),
        (
            "/medium",
            Route::ok("text/plain", "medium").with_delay(Duration::from_millis(400)),
        ),
    ]);
    assert_eq!(report(&server.url("/")), "child: from parent / late");
    // Both answered before the page was done, had they not been
    // cancelled; the page's own went on.
    assert_eq!(abandoned(&server, "/medium", 2), 2);
    assert_eq!(abandoned(&server, "/slow", 0), 0);
}

/// A cross-origin `fetch()` that isn't simple goes after a preflight the
/// other origin answers for: an `OPTIONS` asking for the method and the
/// headers, then the request; one it doesn't answer for is a `TypeError`,
/// and the request isn't sent.
#[test]
fn a_preflighted_fetch() {
    let other = server(&[
        (
            "OPTIONS /data",
            Route::new(204, "")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Methods", "PUT")
                .with_header("Access-Control-Allow-Headers", "x-machopo"),
        ),
        (
            "/data",
            Route::ok("text/plain", "stored").with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let data = other.url("/data");
    let server = server(&[(
        "/",
        Route::ok(
            "text/html",
            page(&format!(
                "const r = await fetch('{data}', {{ method: 'PUT', headers: {{ 'X-Machopo': '1' }}, body: 'x' }});
                 log.push(r.type, await r.text());
                 try {{ await fetch('{data}', {{ method: 'DELETE' }}); }} catch (e) {{ log.push(e.name); }}"
            )),
        ),
    )]);
    assert_eq!(report(&server.url("/")), "cors / stored / TypeError");
    let seen: Vec<(String, Option<String>, Option<String>)> = other
        .requests()
        .into_iter()
        .map(|r| {
            (
                r.method.clone(),
                r.header("access-control-request-method").map(str::to_owned),
                r.header("access-control-request-headers")
                    .map(str::to_owned),
            )
        })
        .collect();
    let preflight = |method: &str, headers: Option<&str>| {
        (
            "OPTIONS".to_owned(),
            Some(method.to_owned()),
            headers.map(str::to_owned),
        )
    };
    assert_eq!(
        seen,
        [
            // `text/plain;charset=UTF-8`, the string body's, is safelisted.
            preflight("PUT", Some("x-machopo")),
            ("PUT".to_owned(), None, None),
            preflight("DELETE", None),
        ]
    );
}

/// A redirect waits for the renderer to say go on (`FollowRedirect`):
/// while its main thread runs script, the request it leads to isn't sent.
#[test]
fn a_redirect_waits_for_the_renderer() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const moved = fetch('/moved');
                     const end = performance.now() + 1500;
                     while (performance.now() < end) {}
                     const r = await moved;
                     log.push(r.redirected, await r.text());",
                ),
            ),
        ),
        ("/moved", Route::redirect(302, "/plain")),
        ("/plain", Route::ok("text/plain", "plain")),
    ]);
    let url = server.url("/");
    let page = std::thread::spawn(move || report(&url));
    let requested = |path: &str| server.requests().iter().any(|r| r.target == path);
    let start = std::time::Instant::now();
    while !requested("/moved") {
        assert!(start.elapsed() < Duration::from_secs(30), "the fetch goes");
        std::thread::sleep(Duration::from_millis(10));
    }
    // Well inside the page's busy second and a half.
    std::thread::sleep(Duration::from_millis(500));
    assert!(!requested("/plain"), "followed while the renderer was busy");
    assert_eq!(page.join().unwrap(), "true / plain");
    assert!(requested("/plain"));
}

/// What a CORS response shows script of its headers depends on the
/// request: `*` exposes them all, unless its credentials are included.
#[test]
fn a_star_exposes_every_header_but_with_credentials() {
    let page_server = server(&[(
        "/",
        Route::ok(
            "text/html",
            page(
                "const other = new URLSearchParams(location.search).get('other');
                 const omitted = await fetch(other, { credentials: 'omit' });
                 const included = await fetch(other, { credentials: 'include' });
                 log.push(String(omitted.headers.get('x-secret')),
                          String(included.headers.get('x-secret')));",
            ),
        ),
    )]);
    let origin = page_server.url("/");
    let origin = origin.trim_end_matches('/');
    let other = server(&[(
        "/data",
        Route::ok("text/plain", "data")
            .with_header("Access-Control-Allow-Origin", origin)
            .with_header("Access-Control-Allow-Credentials", "true")
            .with_header("Access-Control-Expose-Headers", "*")
            .with_header("X-Secret", "1"),
    )]);
    let url = format!("{}?other={}", page_server.url("/"), other.url("/data"));
    assert_eq!(report(&url), "1 / null");
}

/// A `fetch()`'s `cache` says how it uses the HTTP cache: `only-if-cached`
/// and `force-cache` take the stored response, `no-cache` validates it
/// (`Cache-Control: max-age=0` and its `ETag`), `reload` and `no-store`
/// fetch it again (`Pragma: no-cache`), and `only-if-cached` of nothing
/// stored is a network error.
#[test]
fn a_fetchs_cache_mode() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "const text = async (init) => (await fetch('/d', init)).text();
                     log.push(await text());
                     log.push(await text({ cache: 'only-if-cached', mode: 'same-origin' }));
                     log.push(await text({ cache: 'force-cache' }));
                     log.push(await text({ cache: 'no-cache' }));
                     log.push(await text({ cache: 'reload' }));
                     log.push(await text({ cache: 'no-store' }));
                     try {
                       await fetch('/other', { cache: 'only-if-cached', mode: 'same-origin' });
                     } catch (e) { log.push(e.name); }",
                ),
            ),
        ),
        (
            "/d",
            Route::ok("text/plain", "d")
                .with_header("Cache-Control", "max-age=60")
                .with_header("ETag", "\"v1\"")
                .revalidated(),
        ),
        ("/other", Route::ok("text/plain", "other")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "d / d / d / d / d / d / TypeError"
    );
    let sent: Vec<_> = server
        .requests()
        .into_iter()
        .filter(|request| request.target == "/d")
        .map(|request| {
            (
                request.header("cache-control").map(str::to_owned),
                request.header("pragma").map(str::to_owned),
                request.header("if-none-match").map(str::to_owned),
            )
        })
        .collect();
    let some = |value: &str| Some(value.to_owned());
    assert_eq!(
        sent,
        [
            (None, None, None),
            (some("max-age=0"), None, some("\"v1\"")),
            (some("no-cache"), some("no-cache"), None),
            (some("no-cache"), some("no-cache"), None),
        ]
    );
    assert!(
        server
            .requests()
            .iter()
            .all(|request| request.target != "/other")
    );
}

#[test]
fn streaming_fetch_chunked_byob_cancel_abort_truncated_and_worker() {
    use std::io::{Read as _, Write as _};
    use std::net::{Shutdown, TcpListener};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::{Arc, Condvar, Mutex};

    #[derive(Default)]
    struct Gate {
        open: Mutex<bool>,
        cv: Condvar,
    }
    impl Gate {
        fn release(&self) {
            *self.open.lock().expect("gate lock") = true;
            self.cv.notify_all();
        }
        fn wait(&self, timeout: Duration) -> bool {
            let guard = self.open.lock().expect("gate lock");
            let (guard, _) = self
                .cv
                .wait_timeout_while(guard, timeout, |open| !*open)
                .expect("gate wait");
            *guard
        }
    }

    let listener = TcpListener::bind("127.0.0.1:0").expect("bind streaming fetch server");
    let port = listener.local_addr().expect("server addr").port();
    listener
        .set_nonblocking(true)
        .expect("nonblocking accept listener");

    let stop = Arc::new(AtomicBool::new(false));
    let win_gate = Arc::new(Gate::default());
    let worker_gate = Arc::new(Gate::default());
    let cancel_closed = Arc::new(AtomicBool::new(false));
    let abort_closed = Arc::new(AtomicBool::new(false));

    let worker_js = r#"
        (async () => {
            try {
                const dec = new TextDecoder();
                const res = await fetch('/worker-chunked');
                const reader = res.body.getReader();
                const first = await reader.read();
                const part1 = dec.decode(first.value);
                if (part1 !== 'w1') throw new Error('worker part1=' + part1);
                await fetch('/worker-release');
                let rest = '';
                while (true) {
                    const next = await reader.read();
                    if (next.done) break;
                    rest += dec.decode(next.value);
                }
                self.postMessage(part1 + '+' + rest);
            } catch (e) {
                self.postMessage('ERR:' + e);
            }
        })();
    "#;
    let index_html = page(
        "const dec = new TextDecoder();
         // 1. Resolves and reads chunk 1 strictly before EOF is released.
         const res = await fetch('/chunked');
         const reader = res.body.getReader();
         const c1 = await reader.read();
         log.push(dec.decode(c1.value));
         await fetch('/release');
         let tail = '';
         while (true) {
             const next = await reader.read();
             if (next.done) break;
             tail += dec.decode(next.value);
         }
         log.push(tail);
         // 2. BYOB reader consumes chunked body.
         const byobRes = await fetch('/byob');
         const byobReader = byobRes.body.getReader({ mode: 'byob' });
         let byobOut = '';
         while (true) {
             const step = await byobReader.read(new Uint8Array(3));
             if (step.done) break;
             byobOut += dec.decode(step.value);
         }
         log.push(byobOut);
         // 3. reader.cancel() closes underlying connection.
         const cancelRes = await fetch('/cancel');
         const cancelReader = cancelRes.body.getReader();
         log.push(dec.decode((await cancelReader.read()).value));
         await cancelReader.cancel('stop');
         // 4. AbortController.abort(reason) rejects pending read and closes socket.
         const ac = new AbortController();
         const abortRes = await fetch('/abort', { signal: ac.signal });
         const abortReader = abortRes.body.getReader();
         log.push(dec.decode((await abortReader.read()).value));
         const pendingAbort = abortReader.read().then(() => 'ok', e => String(e));
         ac.abort('bye');
         log.push(await pendingAbort);
         // 5. Truncated chunked stream rejects with TypeError (never clean EOF).
         const truncRes = await fetch('/truncated');
         const truncReader = truncRes.body.getReader();
         let truncResult = 'EOF';
         try {
             while (true) {
                 const step = await truncReader.read();
                 if (step.done) break;
             }
         } catch (e) {
             truncResult = e.constructor.name;
         }
         log.push(truncResult);
         // 6. Dedicated worker streaming fetch resolves before EOF.
         const workerMsg = await new Promise((resolve, reject) => {
             const w = new Worker('/worker.js');
             w.onmessage = e => resolve(e.data);
             w.onerror = e => reject(new Error(e.message || 'worker error'));
         });
         log.push(workerMsg);",
    );

    let stop_srv = Arc::clone(&stop);
    let win_gate_srv = Arc::clone(&win_gate);
    let worker_gate_srv = Arc::clone(&worker_gate);
    let cancel_closed_srv = Arc::clone(&cancel_closed);
    let abort_closed_srv = Arc::clone(&abort_closed);
    let server_thread = std::thread::spawn(move || {
        let mut workers = Vec::new();
        while !stop_srv.load(Ordering::Relaxed) {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(Duration::from_millis(5));
                continue;
            };
            let html = index_html.clone();
            let win_gate = Arc::clone(&win_gate_srv);
            let worker_gate = Arc::clone(&worker_gate_srv);
            let cancel_closed = Arc::clone(&cancel_closed_srv);
            let abort_closed = Arc::clone(&abort_closed_srv);
            workers.push(std::thread::spawn(move || {
                let _ = stream.set_nonblocking(false);
                let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
                let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
                let mut req_buf = [0_u8; 2048];
                let Ok(n) = stream.read(&mut req_buf) else {
                    return;
                };
                let first_line = String::from_utf8_lossy(&req_buf[..n]);
                let path = first_line
                    .lines()
                    .next()
                    .and_then(|line| line.split_whitespace().nth(1))
                    .unwrap_or("/");
                let chunked_head =
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n";
                let wait_peer_close = |stream: &mut std::net::TcpStream, flag: &AtomicBool| {
                    let deadline = std::time::Instant::now() + Duration::from_secs(5);
                    let mut probe = [0_u8; 16];
                    let _ = stream.set_read_timeout(Some(Duration::from_millis(100)));
                    while std::time::Instant::now() < deadline {
                        match stream.read(&mut probe) {
                            Ok(0) => {
                                flag.store(true, Ordering::Release);
                                return;
                            }
                            Ok(_) => {}
                            Err(err)
                                if matches!(
                                    err.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) => {}
                            Err(_) => {
                                flag.store(true, Ordering::Release);
                                return;
                            }
                        }
                    }
                };
                match path {
                    "/" => {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{html}",
                            html.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    "/worker.js" => {
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/javascript\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{worker_js}",
                            worker_js.len()
                        );
                        let _ = stream.write_all(resp.as_bytes());
                    }
                    "/chunked" => {
                        let _ = stream.write_all(chunked_head);
                        let _ = stream.write_all(b"5\r\nhello\r\n");
                        let _ = stream.flush();
                        if win_gate.wait(Duration::from_secs(10)) {
                            let _ = stream.write_all(b"6\r\n world\r\n0\r\n\r\n");
                            let _ = stream.flush();
                        }
                    }
                    "/release" => {
                        win_gate.release();
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        );
                    }
                    "/worker-chunked" => {
                        let _ = stream.write_all(chunked_head);
                        let _ = stream.write_all(b"2\r\nw1\r\n");
                        let _ = stream.flush();
                        if worker_gate.wait(Duration::from_secs(10)) {
                            let _ = stream.write_all(b"2\r\nw2\r\n0\r\n\r\n");
                            let _ = stream.flush();
                        }
                    }
                    "/worker-release" => {
                        worker_gate.release();
                        let _ = stream.write_all(
                            b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                        );
                    }
                    "/byob" => {
                        let _ = stream.write_all(chunked_head);
                        let _ = stream.write_all(b"4\r\nabcd\r\n2\r\nef\r\n0\r\n\r\n");
                        let _ = stream.flush();
                    }
                    "/cancel" => {
                        let _ = stream.write_all(chunked_head);
                        let _ = stream.write_all(b"4\r\nping\r\n");
                        let _ = stream.flush();
                        wait_peer_close(&mut stream, &cancel_closed);
                    }
                    "/abort" => {
                        let _ = stream.write_all(chunked_head);
                        let _ = stream.write_all(b"4\r\npong\r\n");
                        let _ = stream.flush();
                        wait_peer_close(&mut stream, &abort_closed);
                    }
                    "/truncated" => {
                        let _ = stream.write_all(chunked_head);
                        let _ = stream.write_all(b"5\r\nhello\r\n");
                        let _ = stream.flush();
                        let _ = stream.shutdown(Shutdown::Both);
                    }
                    _ => {
                        let _ = stream.write_all(
                            b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                    }
                }
            }));
        }
        for handle in workers {
            let _ = handle.join();
        }
    });

    let result = headless::run_testharness_with_partition(
        &format!("http://127.0.0.1:{port}/"),
        Duration::from_secs(30),
        Default::default(),
        Some(crate::blob_registry::multi_process()),
        |_| {},
    )
    .expect("testharness reports");

    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while (!cancel_closed.load(Ordering::Acquire) || !abort_closed.load(Ordering::Acquire))
        && std::time::Instant::now() < deadline
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    stop.store(true, Ordering::Relaxed);
    win_gate.release();
    worker_gate.release();
    let _ = server_thread.join();

    assert_eq!(
        result,
        "hello /  world / abcdef / ping / pong / bye / TypeError / w1+w2"
    );
    assert!(
        cancel_closed.load(Ordering::Acquire),
        "reader.cancel() should close the server socket"
    );
    assert!(
        abort_closed.load(Ordering::Acquire),
        "AbortController.abort() should close the server socket"
    );
}

/// A beacon's response has no reader, but it is read to its end all the
/// same, a body more than a pipe holds included, and the beacon's
/// keepalive quota comes back then: before, a second beacon is refused
/// and not sent; after, one of the whole quota goes.
#[test]
fn a_beacons_response_is_read_and_its_quota_given_back() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    "log.push(navigator.sendBeacon('/first', 'f'.repeat(65536)));
                     log.push(navigator.sendBeacon('/refused', 's'));
                     while (!navigator.sendBeacon('/after', 'a'.repeat(65536))) {
                         await new Promise(resolve => setTimeout(resolve, 15));
                     }
                     log.push('given back');",
                ),
            ),
        ),
        ("/first", Route::ok("text/plain", "x".repeat(2 << 20))),
        ("/refused", Route::ok("text/plain", "ok")),
        ("/after", Route::ok("text/plain", "ok")),
    ]);
    assert_eq!(report(&server.url("/")), "true / false / given back");
    let requests = server.requests();
    let sent = |target: &str| requests.iter().find(|r| r.target == target);
    assert_eq!(sent("/first").map(|r| r.body.len()), Some(65536));
    assert!(sent("/refused").is_none());
}

/// End-to-end `navigator.sendBeacon()` over a real HTTP server: verifies all
/// six `BodyInit` variants' `Content-Type` headers and body bytes, plus
/// immediate `iframe.remove()` survival across a 307 redirect.
#[test]
fn send_beacon_all_body_types_and_iframe_removal_with_redirect() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                page(
                    r#"
                    const ab = new ArrayBuffer(6);
                    new Uint8Array(ab).set([0x31, 0, 0x32, 0, 0x33, 0]);
                    const u8 = new Uint8Array([9, 8, 7]);
                    const fd = new FormData();
                    fd.append('field', new Blob(['hi']));
                    const sp = new URLSearchParams('k1=v1&k2=v2');

                    log.push(
                        navigator.sendBeacon('/b-empty'),
                        navigator.sendBeacon('/b-str', 'hi!'),
                        navigator.sendBeacon('/b-ab', ab),
                        navigator.sendBeacon('/b-view', u8),
                        navigator.sendBeacon('/b-blob', new Blob(['123'], { type: 'text/plain' })),
                        navigator.sendBeacon('/b-fd', fd),
                        navigator.sendBeacon('/b-sp', sp),
                    );

                    // Immediate iframe.remove() after sendBeacon() across a 307 redirect.
                    const iframe = document.createElement('iframe');
                    document.documentElement.appendChild(iframe);
                    log.push(iframe.contentWindow.navigator.sendBeacon('/b-redir', 'survived'));
                    iframe.remove();

                    // Keep the headless browser's NetworkContext alive until all
                    // eight beacons (including the detached 307 redirect hop) have
                    // completed on the server and applied their marker cookies.
                    const markers = ['b0=1', 'b1=1', 'b2=1', 'b3=1', 'b4=1', 'b5=1', 'b6=1', 'b7=1'];
                    while (!markers.every(m => document.cookie.includes(m))) {
                        await new Promise(resolve => setTimeout(resolve, 15));
                    }
                    "#,
                ),
            ),
        ),
        (
            "/b-empty",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b0=1; Path=/"),
        ),
        (
            "/b-str",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b1=1; Path=/"),
        ),
        (
            "/b-ab",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b2=1; Path=/"),
        ),
        (
            "/b-view",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b3=1; Path=/"),
        ),
        (
            "/b-blob",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b4=1; Path=/"),
        ),
        (
            "/b-fd",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b5=1; Path=/"),
        ),
        (
            "/b-sp",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b6=1; Path=/"),
        ),
        ("/b-redir", Route::redirect(307, "/b-redir-dest")),
        (
            "/b-redir-dest",
            Route::ok("text/plain", "ok").with_header("Set-Cookie", "b7=1; Path=/"),
        ),
    ]);

    assert_eq!(
        report(&server.url("/")),
        "true / true / true / true / true / true / true / true"
    );

    let reqs = server.requests();
    let find = |target: &str| {
        reqs.iter()
            .find(|r| r.target == target)
            .unwrap_or_else(|| panic!("missing request {target}"))
    };

    let r_empty = find("/b-empty");
    assert_eq!(r_empty.method, "POST");
    assert_eq!(r_empty.header("content-type"), None);
    assert!(r_empty.body.is_empty());

    let r_str = find("/b-str");
    assert_eq!(r_str.method, "POST");
    assert_eq!(
        r_str.header("content-type"),
        Some("text/plain;charset=UTF-8")
    );
    assert_eq!(r_str.body, b"hi!");

    let r_ab = find("/b-ab");
    assert_eq!(r_ab.header("content-type"), None);
    assert_eq!(r_ab.body, b"1\x002\x003\x00");

    let r_view = find("/b-view");
    assert_eq!(r_view.header("content-type"), None);
    assert_eq!(r_view.body, &[9, 8, 7]);

    let r_blob = find("/b-blob");
    assert_eq!(r_blob.header("content-type"), Some("text/plain"));
    assert_eq!(r_blob.body, b"123");

    let r_fd = find("/b-fd");
    assert!(
        r_fd.header("content-type")
            .is_some_and(|v| v.starts_with("multipart/form-data; boundary="))
    );
    let fd_body = String::from_utf8_lossy(&r_fd.body);
    assert!(fd_body.contains("name=\"field\"; filename=\"blob\""));
    assert!(fd_body.contains("hi"));

    let r_sp = find("/b-sp");
    assert_eq!(
        r_sp.header("content-type"),
        Some("application/x-www-form-urlencoded;charset=UTF-8")
    );
    assert_eq!(r_sp.body, b"k1=v1&k2=v2");

    let r_redir = find("/b-redir-dest");
    assert_eq!(r_redir.method, "POST");
    assert_eq!(
        r_redir.header("content-type"),
        Some("text/plain;charset=UTF-8")
    );
    assert_eq!(r_redir.body, b"survived");
}

/// Uploads of 1 MiB from a renderer process, which its request's message
/// can't carry (64 KiB of a body is the most it does): the browser pulls
/// the rest from the renderer, again for each attempt. From the page, the
/// page's worker and a sync XHR, again after a 307, and as a form whose
/// file is in memory beside a blob the browser has.
#[test]
fn an_upload_larger_than_its_message_is_pulled_from_the_renderer_each_attempt() {
    const MIB: usize = 1 << 20;
    let page = page(
        r#"
        const big = new Uint8Array(1 << 20).map((_, i) => i % 251);
        const post = async path => (await fetch(path, { method: 'POST', body: big })).status;
        log.push(await post('/up'), await post('/up-307'));
        const worker = new Worker('/worker.js');
        worker.postMessage(big);
        log.push(await new Promise(resolve => worker.onmessage = event => resolve(event.data)));
        const xhr = new XMLHttpRequest();
        xhr.open('POST', '/up-sync', false);
        xhr.send(big);
        log.push(xhr.status);
        const form = new FormData();
        form.append('file', new File([big], 'big.bin'));
        form.append('remote', await testRunner.createTestRemoteBlob('bytes'), 'remote.txt');
        log.push((await fetch('/up-form', { method: 'POST', body: form })).status);
        "#,
    );
    let worker = "onmessage = async event => postMessage(\
        (await fetch('/up-worker', { method: 'POST', body: event.data })).status);";
    let mut routes: Vec<(&str, Route)> = vec![
        ("/", Route::ok("text/html", page)),
        ("/worker.js", Route::ok("text/javascript", worker)),
        ("/up-307", Route::redirect(307, "/up-after")),
    ];
    for path in ["/up", "/up-after", "/up-worker", "/up-sync", "/up-form"] {
        routes.push((path, Route::ok("text/plain", "ok")));
    }
    let server = server(&routes);
    let result = headless::run_testharness_with_partition(
        &server.url("/"),
        Duration::from_secs(30),
        Default::default(),
        Some(crate::blob_registry::multi_process()),
        |partition| {
            partition
                .register_test_blob_bytes("bytes", b"remote bytes".as_slice(), "text/plain")
                .expect("register the remote blob");
        },
    )
    .expect("the page reports");
    assert_eq!(result, "200 / 200 / 200 / 200 / 200");

    let big: Vec<u8> = (0..MIB).map(|i| (i % 251) as u8).collect();
    let requests = server.requests();
    let body = |target: &str| {
        let request = requests
            .iter()
            .find(|request| request.target == target)
            .unwrap_or_else(|| panic!("no request for {target}"));
        assert_eq!(request.method, "POST", "{target}");
        request.body.clone()
    };
    for target in ["/up", "/up-307", "/up-after", "/up-worker", "/up-sync"] {
        assert!(body(target) == big, "the body of {target}");
    }
    let form = body("/up-form");
    let at = form
        .windows(big.len())
        .position(|window| window == big.as_slice())
        .expect("the file is in the form's body");
    let rest = String::from_utf8_lossy(&form[at + big.len()..]);
    assert!(rest.contains("filename=\"remote.txt\""), "{rest}");
    assert!(rest.contains("remote bytes"), "{rest}");
}
