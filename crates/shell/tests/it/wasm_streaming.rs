//! `WebAssembly.compileStreaming()` and `instantiateStreaming()` in a whole
//! browser, in a page and in a worker: a module compiled as its response
//! comes, from the network or script's, and what they refuse. (WPT's
//! `wasm/webapi/` has the kinds of refusals; what it leaves out is here:
//! a body in pieces, its URL in a trace, what `net` breaks off, and a
//! policy.)

use std::collections::HashMap;
use std::time::Duration;

use net::test_server::{Route, TestServer};
use shell::headless;

/// `f()` is 42.
const MODULE: &[u8] = &[
    0, 97, 115, 109, 1, 0, 0, 0, // The magic word, version 1.
    1, 5, 1, 96, 0, 1, 127, // A type: () -> i32.
    3, 2, 1, 0, // A function of it.
    7, 5, 1, 1, 102, 0, 0, // Exported as `f`.
    10, 6, 1, 4, 0, 65, 42, 11, // i32.const 42.
];

/// `f()` traps.
const TRAPS: &[u8] = &[
    0, 97, 115, 109, 1, 0, 0, 0, 1, 5, 1, 96, 0, 1, 127, 3, 2, 1, 0, 7, 5, 1, 1, 102, 0, 0, 10, 5,
    1, 3, 0, 0, 11, // unreachable.
];

/// What the script of a page or a worker runs: `check(name, source, how)`
/// logs what `how` makes of `source()`: what the module's `f` gives, or
/// the error.
const CHECK: &str = "
const log = [];
const check = async (name, source, how = 'compileStreaming') => {
  try {
    const made = await WebAssembly[how](source());
    const instance = made instanceof WebAssembly.Module ? new WebAssembly.Instance(made) : made.instance;
    log.push(name + ': ' + instance.exports.f());
  } catch (e) { log.push(name + ': ' + e.name + ': ' + e.message); }
};
";

fn server(routes: Vec<(&str, Route)>) -> TestServer {
    let routes: HashMap<_, _> = routes
        .into_iter()
        .map(|(path, route)| (path.to_owned(), route))
        .collect();
    TestServer::start(routes).expect("test server starts")
}

/// A page that reports what `script`, the body of an async function after
/// [`CHECK`], logs.
fn page(script: &str) -> Route {
    Route::ok(
        "text/html",
        format!(
            "<!DOCTYPE html><script>{CHECK}
             (async () => {{ {script} }})().then(
               () => testRunner.reportHarnessResults(log.join('\\n')),
               e => testRunner.reportHarnessResults('threw ' + e));</script>"
        ),
    )
}

fn report(url: &str) -> String {
    headless::run_testharness(url, Duration::from_secs(30), Default::default())
        .expect("the page reports")
}

/// From the network, its body coming in two parts, in a page and in a
/// worker; its functions are its URL's in a trace.
#[test]
fn a_module_is_compiled_as_its_response_comes() {
    const FETCHES: &str = "
        await check('compiled', () => fetch('/f.wasm'));
        await check('instantiated', () => fetch('/f.wasm?2'), 'instantiateStreaming');
        const { instance } = await WebAssembly.instantiateStreaming(fetch('/traps.wasm'));
        try { instance.exports.f(); } catch (e) {
          log.push(e.constructor.name + (e.stack.includes('/traps.wasm:wasm-function[0]') ? ' of its URL' : e.stack));
        }";
    let module = |bytes: &[u8]| {
        Route::ok("application/wasm", bytes).with_pause_in_body(21, Duration::from_millis(50))
    };
    let server = server(vec![
        (
            "/",
            page(&format!(
                "{FETCHES}
                 const worker = new Worker('worker.js');
                 log.push('worker:', await new Promise(done => worker.onmessage = e => done(e.data)));"
            )),
        ),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                format!("{CHECK} (async () => {{ {FETCHES} }})().then(() => postMessage(log.join('\\n')), e => postMessage('threw ' + e));"),
            ),
        ),
        ("/f.wasm", module(MODULE)),
        ("/f.wasm?2", module(MODULE)),
        ("/traps.wasm", module(TRAPS)),
    ]);
    let fetched = "compiled: 42\ninstantiated: 42\nRuntimeError of its URL";
    assert_eq!(
        report(&server.url("/")),
        format!("{fetched}\nworker:\n{fetched}")
    );
}

/// Responses script made: whatever their body is made of; what isn't a
/// response of a module, with Chrome's messages; a body that breaks off,
/// its stream's error or the network's.
#[test]
fn what_a_module_is_compiled_from() {
    let bytes = MODULE
        .iter()
        .map(u8::to_string)
        .collect::<Vec<_>>()
        .join(",");
    let server = server(vec![
        (
            "/",
            page(&format!(
                "const M = new Uint8Array([{bytes}]);
                 const of = (body, type = 'application/wasm', status = 200) =>
                   new Response(body, {{ status, headers: {{ 'Content-Type': type }} }});
                 const pieces = n => {{
                   let at = 0;
                   return new ReadableStream({{ pull(c) {{
                     if (at < M.length) c.enqueue(M.slice(at, at += n)); else c.close();
                   }} }});
                 }};
                 await check('bytes', () => of(M));
                 await check('blob', () => of(new Blob([M.slice(0, 9), M.slice(9)])));
                 await check('pieces', () => of(pieces(5)));
                 await check('promise', () => Promise.resolve(of(M)));
                 await check('type in capitals', () => of(M, ' Application/WASM\\t'));
                 await check('type with a parameter', () => of(M, 'application/wasm;'));
                 await check('status', () => of(M, 'application/wasm', 404));
                 await check('bytes alone', () => M);
                 await check('empty', () => of(new Uint8Array()));
                 await check('cut short', () => of(M.slice(0, 20)));
                 await check('read', () => {{ const r = of(M); r.arrayBuffer(); return r; }});
                 await check('locked', () => {{ const r = of(M); r.body.getReader(); return r; }});
                 let taken;
                 await check('taken', () => taken = of(pieces(5)));
                 await check('taken again', () => taken);
                 await check('its error', () => of(new ReadableStream({{ pull(c) {{ c.error(new RangeError('mine')); }} }})));
                 await check('not bytes', () => of(new ReadableStream({{ pull(c) {{ c.enqueue('text'); }} }})));
                 await check('broken off', () => fetch('/broken.wasm'));"
            )),
        ),
        (
            "/broken.wasm",
            Route::ok("application/wasm", MODULE)
                .with_header("Content-Length", "2000")
                .close_delimited(),
        ),
    ]);
    let refused = "TypeError: Failed to execute 'compile' on 'WebAssembly':";
    let reported = report(&server.url("/"));
    let (rest, broken_off) = reported.rsplit_once('\n').unwrap();
    assert_eq!(
        rest,
        format!(
            "bytes: 42\n\
             blob: 42\n\
             pieces: 42\n\
             promise: 42\n\
             type in capitals: 42\n\
             type with a parameter: {refused} Incorrect response MIME type. Expected 'application/wasm'.\n\
             status: {refused} HTTP status code is not ok\n\
             bytes alone: {refused} An argument must be provided, which must be a Response or Promise<Response> object\n\
             empty: CompileError: WebAssembly.compileStreaming(): expected 4 bytes, fell off end @+0\n\
             cut short: CompileError: WebAssembly.compileStreaming(): reached end while decoding section length @+20\n\
             read: {refused} Cannot compile WebAssembly.Module from an already read Response\n\
             locked: {refused} Cannot compile WebAssembly.Module from an already read Response\n\
             taken: 42\n\
             taken again: {refused} Cannot compile WebAssembly.Module from an already read Response\n\
             its error: RangeError: mine\n\
             not bytes: TypeError: Failed to read body: ReadableStream chunk is not a Uint8Array"
        )
    );
    assert!(
        broken_off.starts_with("broken off: TypeError: "),
        "{broken_off}"
    );
}

/// A policy without `'wasm-unsafe-eval'` refuses it, whatever the
/// response.
#[test]
fn a_policy_refuses_it() {
    let script = "await check('compiled', () => fetch('/f.wasm'));";
    let policy = |sources: &str| {
        page(script).with_header(
            "Content-Security-Policy",
            &format!("script-src 'unsafe-inline' {sources}"),
        )
    };
    let server = server(vec![
        ("/", policy("")),
        ("/allowed", policy("'wasm-unsafe-eval'")),
        ("/f.wasm", Route::ok("application/wasm", MODULE)),
    ]);
    assert!(report(&server.url("/")).starts_with("compiled: CompileError: "));
    assert_eq!(report(&server.url("/allowed")), "compiled: 42");
}
