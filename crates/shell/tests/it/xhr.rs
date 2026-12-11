//! End-to-end async and synchronous `XMLHttpRequest` integration tests across
//! `Window`, `DedicatedWorker`, `SharedWorker`, streaming `data_pipe` delivery,
//! CORS preflights with `xhr.upload` listeners, timeouts, `overrideMimeType`,
//! `responseType` caching, XML/HTML `responseXML`, HTTP Basic `401` challenge
//! retry, and DevTools `Network`.

use std::collections::HashMap;
use std::time::Duration;

use net::test_server::{Route, TestServer};
use serde_json::{Value, json};
use shell::headless;

use crate::devtools::{evaluate, page as devtools_page};
use crate::remote_debugging::{Client, Machopo};

fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

fn report(url: &str) -> String {
    headless::run_testharness(url, Duration::from_secs(30), Default::default())
        .expect("the page reports")
}

fn html_page(body: &str) -> String {
    format!(
        r#"<!DOCTYPE html><script>
const log = [];
function xhrEvents(xhr, out) {{
  xhr.addEventListener('readystatechange', () => out.push('rs:' + xhr.readyState));
  for (const name of ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend']) {{
    xhr.addEventListener(name, e => out.push(`${{name}}(${{e.loaded}},${{e.total}},${{e.lengthComputable}})`));
  }}
  for (const name of ['loadstart', 'progress', 'abort', 'error', 'load', 'timeout', 'loadend']) {{
    xhr.upload.addEventListener(name, e => out.push(`u.${{name}}(${{e.loaded}},${{e.total}},${{e.lengthComputable}})`));
  }}
}}
(async () => {{ {body} }})().then(
  () => testRunner.reportHarnessResults(log.join(' | ')),
  e => testRunner.reportHarnessResults('THREW: ' + e + (e && e.stack ? '\n' + e.stack : ''))
);
</script>"#
    )
}

#[test]
fn basic_async_get_headers_status_text_and_response_url() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    log.push([
                      XMLHttpRequest.UNSENT,
                      XMLHttpRequest.OPENED,
                      XMLHttpRequest.HEADERS_RECEIVED,
                      XMLHttpRequest.LOADING,
                      XMLHttpRequest.DONE,
                    ].join(','));

                    const ev1 = [];
                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      xhrEvents(x, ev1);
                      x.addEventListener('loadend', () => {
                        log.push(x.status, JSON.stringify(x.statusText));
                        log.push(new URL(x.responseURL).pathname + new URL(x.responseURL).hash);
                        log.push(x.getResponseHeader('x-dup'));
                        log.push(String(x.getResponseHeader('Set-Cookie')));
                        log.push(String(x.getResponseHeader('set-cookie2')));
                        log.push(String(x.getResponseHeader('bad name')));
                        const all = x.getAllResponseHeaders();
                        const lines = all.trim().split('\r\n').filter(l => l.startsWith('x-'));
                        log.push(lines.join(';'));
                        log.push(!all.toLowerCase().includes('set-cookie'));
                        log.push(x.responseText, x.response);
                        resolve();
                      });
                      x.open('GET', '/redir#frag');
                      x.send();
                    });
                    log.push(ev1.join(','));

                    const evEmpty = [];
                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      xhrEvents(x, evEmpty);
                      x.addEventListener('loadend', () => {
                        log.push(x.status, JSON.stringify(x.statusText));
                        resolve();
                      });
                      x.open('GET', '/empty');
                      x.send();
                    });
                    log.push(evEmpty.join(','));

                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      x.onload = () => {
                        log.push(x.status, JSON.stringify(x.statusText));
                        resolve();
                      };
                      x.open('GET', '/custom210');
                      x.send();
                    });
                    "#,
                ),
            ),
        ),
        ("/redir", Route::redirect(302, "/final#ignored")),
        (
            "/final",
            Route::ok("text/plain", "hello")
                .with_reason(b"AWESOME".to_vec())
                .with_header("X-Zulu", "z")
                .with_header("X-Dup", "one")
                .with_header("x-dup", "two")
                .with_header("X-Alpha", "a")
                .with_header("Set-Cookie", "s=1")
                .with_header("Set-Cookie2", "s2=2"),
        ),
        (
            "/empty",
            Route::ok("text/plain", "").with_reason(b"".to_vec()),
        ),
        (
            "/custom210",
            Route::new(210, "ok").with_reason(b"FOOBAR".to_vec()),
        ),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        concat!(
            "0,1,2,3,4 | ",
            "200 | \"AWESOME\" | ",
            "/final | ",
            "one, two | ",
            "null | null | null | ",
            "x-alpha: a;x-dup: one, two;x-zulu: z | ",
            "true | ",
            "hello | hello | ",
            "rs:1,loadstart(0,0,false),rs:2,rs:3,progress(5,5,true),rs:4,load(5,5,true),loadend(5,5,true) | ",
            "200 | \"\" | ",
            "rs:1,loadstart(0,0,false),rs:2,progress(0,0,false),rs:4,load(0,0,false),loadend(0,0,false) | ",
            "210 | \"FOOBAR\""
        )
    );
}

#[test]
fn streaming_progressive_response_text_and_midstream_abort() {
    // UTF-8 BOM + "ab" + first 2 bytes of '星' (E6 98 9F) before pause,
    // remaining byte (9F) + "cd" after pause.
    let mut body = vec![0xEF, 0xBB, 0xBF, b'a', b'b', 0xE6, 0x98, 0x9F, b'c', b'd'];
    let pause_at = 7; // splits 3-byte UTF-8 sequence across chunks
    let stream_route = Route::ok("text/plain; charset=utf-8", body.clone())
        .with_pause_in_body(pause_at, Duration::from_millis(120));
    body.extend_from_slice(b"-long-tail");
    let abort_route =
        Route::ok("text/plain", body).with_pause_in_body(5, Duration::from_millis(400));

    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    // 1. Progressive streaming across a split multi-byte UTF-8 char.
                    const snapshots = [];
                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      x.onprogress = () => snapshots.push(x.readyState + ':' + x.responseText);
                      x.onload = () => {
                        log.push(snapshots.length >= 2);
                        log.push(snapshots[0]);
                        log.push(x.responseText);
                        resolve();
                      };
                      x.open('GET', '/stream');
                      x.send();
                    });

                    // 2. Mid-stream abort() fires [rs:4, abort, loadend] and resets to UNSENT (0).
                    const abortLog = [];
                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      x.onreadystatechange = () => abortLog.push('rs:' + x.readyState);
                      x.onabort = e => abortLog.push(`abort(${e.loaded},${e.total},${e.lengthComputable})`);
                      x.onloadend = e => {
                        abortLog.push(`loadend(${e.loaded},${e.total},${e.lengthComputable})`);
                        setTimeout(() => {
                          abortLog.push('after:' + x.readyState + ':' + x.status + ':' + JSON.stringify(x.responseText));
                          resolve();
                        }, 0);
                      };
                      x.onprogress = () => {
                        if (x.readyState === 3) {
                          x.abort();
                        }
                      };
                      x.open('GET', '/abort-me');
                      x.send();
                    });
                    log.push(abortLog.join(','));
                    "#,
                ),
            ),
        ),
        ("/stream", stream_route),
        ("/abort-me", abort_route),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        "true | 3:ab | ab星cd | rs:1,rs:2,rs:3,rs:4,abort(0,0,false),loadend(0,0,false),after:0:0:\"\""
    );
    assert!(
        srv.wait_for_abandoned("/abort-me", Duration::from_secs(5)),
        "dropping Consumer on mid-stream abort should close the server stream"
    );
}

#[test]
fn abort_inside_loadstart_prevents_network_request() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    const ev = [];
                    const x = new XMLHttpRequest();
                    xhrEvents(x, ev);
                    x.addEventListener('loadstart', () => {
                      x.abort();
                    });
                    x.open('POST', '/never-hit');
                    x.send('Test Message');
                    log.push(x.readyState);
                    log.push(ev.join(','));
                    "#,
                ),
            ),
        ),
        ("/never-hit", Route::ok("text/plain", "nope")),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        "0 | rs:1,loadstart(0,0,false),rs:4,u.abort(0,0,false),u.loadend(0,0,false),abort(0,0,false),loadend(0,0,false)"
    );
    assert!(
        !srv.requests().iter().any(|r| r.target == "/never-hit"),
        "abort() inside synchronous loadstart must not issue a network request"
    );
}

#[test]
fn response_types_and_caching() {
    let mut win1252_xml = b"<?xml version=\"1.0\" encoding=\"windows-1252\"?><r>caf".to_vec();
    win1252_xml.push(0xE9);
    win1252_xml.extend_from_slice(b"</r>");

    let mut bom_json = vec![0xEF, 0xBB, 0xBF];
    bom_json.extend_from_slice(br#"{"k":[1,2]}"#);

    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    async function get(url, rt) {
                      return await new Promise(resolve => {
                        const x = new XMLHttpRequest();
                        x.open('GET', url);
                        if (rt !== undefined) x.responseType = rt;
                        x.onload = () => resolve(x);
                        x.send();
                      });
                    }

                    // Invalid responseType enum is silently ignored.
                    const probe = new XMLHttpRequest();
                    probe.responseType = 'bogus';
                    log.push(JSON.stringify(probe.responseType));

                    // ArrayBuffer cached identity + InvalidStateError on responseText/responseXML.
                    const ab = await get('/bin', 'arraybuffer');
                    log.push(ab.response instanceof ArrayBuffer, ab.response === ab.response);
                    log.push(Array.from(new Uint8Array(ab.response)).join(','));
                    try { void ab.responseText; log.push('no-err'); } catch (e) { log.push(e.name); }
                    try { void ab.responseXML; log.push('no-err'); } catch (e) { log.push(e.name); }
                    try { ab.responseType = 'text'; log.push('no-err'); } catch (e) { log.push(e.name); }

                    // Blob cached identity & type.
                    const bl = await get('/bin', 'blob');
                    log.push(bl.response instanceof Blob, bl.response === bl.response, bl.response.type, bl.response.size);

                    // JSON with UTF-8 BOM + cached identity + invalid JSON -> null.
                    const j = await get('/json', 'json');
                    log.push(j.response === j.response, j.response.k.join(','));
                    const badj = await get('/bad-json', 'json');
                    log.push(badj.response === null);

                    // HTML document parsed only for responseType === 'document', not ''.
                    const h1 = await get('/doc.html', 'document');
                    log.push(h1.response instanceof Document, h1.response === h1.responseXML, h1.response.querySelector('p').textContent, h1.response.contentType);
                    const h2 = await get('/doc.html', '');
                    log.push(h2.responseXML === null);

                    // XML well-formed (including <?xml encoding="windows-1252"?>) + malformed -> null + missing MIME -> text/xml.
                    const xml = await get('/ok.xml', '');
                    log.push(xml.responseXML instanceof XMLDocument, xml.responseXML === xml.responseXML, xml.responseXML.documentElement.textContent, xml.responseXML.characterSet);
                    const badXml = await get('/bad.xml', 'document');
                    log.push(badXml.response === null, badXml.responseXML === null);
                    const noMime = await get('/no-mime', 'document');
                    log.push(noMime.responseXML.documentElement.tagName, noMime.responseXML.contentType);
                    "#,
                ),
            ),
        ),
        (
            "/bin",
            Route::ok("application/octet-stream", vec![1, 2, 3, 4]),
        ),
        ("/json", Route::ok("application/json", bom_json)),
        ("/bad-json", Route::ok("application/json", "{not-json")),
        (
            "/doc.html",
            Route::ok("text/html", "<!doctype html><p>hi</p>"),
        ),
        ("/ok.xml", Route::ok("application/xml", win1252_xml)),
        ("/bad.xml", Route::ok("text/xml", "<a>unclosed")),
        ("/no-mime", Route::new(200, "<root/>")),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        concat!(
            "\"\" | ",
            "true | true | 1,2,3,4 | InvalidStateError | InvalidStateError | InvalidStateError | ",
            "true | true | application/octet-stream | 4 | ",
            "true | 1,2 | true | ",
            "true | true | hi | text/html | true | ",
            "true | true | café | windows-1252 | ",
            "true | true | root | text/xml"
        )
    );
}

#[test]
fn send_body_variants_charset_override_and_validation() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    async function post(path, body, headers = {}) {
                      return await new Promise(resolve => {
                        const x = new XMLHttpRequest();
                        let uLoadStart = false;
                        x.upload.onloadstart = () => { uLoadStart = true; };
                        x.open('POST', path);
                        for (const [k, v] of Object.entries(headers)) x.setRequestHeader(k, v);
                        x.onload = () => resolve(uLoadStart);
                        x.send(body);
                      });
                    }

                    log.push(await post('/str', 'hello'));
                    log.push(await post('/empty', ''));
                    log.push(await post('/bytes', new Uint8Array([9, 8, 7])));
                    log.push(await post('/blob-typed', new Blob(['bb'], { type: 'text/x-custom' })));
                    log.push(await post('/blob-empty-type', new Blob(['cc'])));
                    log.push(await post('/params', new URLSearchParams({ a: '1', b: '2' })));
                    const fd = new FormData();
                    fd.append('field', 'val');
                    log.push(await post('/fd', fd));

                    const hdoc = new DOMParser().parseFromString('<p>doc</p>', 'text/html');
                    log.push(await post('/hdoc', hdoc));
                    const xdoc = document.implementation.createDocument('urn:x', 'root', null);
                    xdoc.documentElement.textContent = 'a&b';
                    log.push(await post('/xdoc', xdoc));

                    // Non-UTF-8 charset rewritten to UTF-8 for String; forbidden Cookie dropped.
                    log.push(await post('/charset', 'é', {
                      'Content-Type': 'text/plain; charset=iso-8859-1',
                      'Cookie': 'forbidden=1',
                      'X-Test': 'one',
                    }));

                    // Non-Document Node falls through to USVString ToString.
                    const div = document.createElement('div');
                    log.push(await post('/div', div));

                    // Method / header errors before and after `open()`.
                    const errX = new XMLHttpRequest();
                    for (const fn of [
                      () => errX.open('BAD METHOD', '/str'),
                      () => errX.open('TRACE', '/str'),
                      () => errX.open('GET', 'http://[::1'),
                      () => errX.setRequestHeader('X-A', '1'),
                      () => errX.open('GET', '/str', false),
                    ]) {
                      try { fn(); log.push('no-err'); } catch (e) { log.push(e.name); }
                    }
                    errX.open('GET', '/str');
                    try { errX.setRequestHeader('bad name', '1'); } catch (e) { log.push(e.name); }
                    "#,
                ),
            ),
        ),
        ("/str", Route::ok("text/plain", "ok")),
        ("/empty", Route::ok("text/plain", "ok")),
        ("/bytes", Route::ok("text/plain", "ok")),
        ("/blob-typed", Route::ok("text/plain", "ok")),
        ("/blob-empty-type", Route::ok("text/plain", "ok")),
        ("/params", Route::ok("text/plain", "ok")),
        ("/fd", Route::ok("text/plain", "ok")),
        ("/hdoc", Route::ok("text/plain", "ok")),
        ("/xdoc", Route::ok("text/plain", "ok")),
        ("/charset", Route::ok("text/plain", "ok")),
        ("/div", Route::ok("text/plain", "ok")),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        "true | false | true | true | true | true | true | true | true | true | true | SyntaxError | SecurityError | SyntaxError | InvalidStateError | no-err | SyntaxError"
    );

    let reqs = srv.requests();
    let find = |path: &str| reqs.iter().find(|r| r.target == path).expect(path);
    assert_eq!(
        find("/str").header("content-type"),
        Some("text/plain;charset=UTF-8")
    );
    assert_eq!(find("/str").body, b"hello");
    assert_eq!(find("/empty").body, b"");
    assert_eq!(find("/empty").header("content-length"), Some("0"));
    assert_eq!(find("/bytes").header("content-type"), None);
    assert_eq!(find("/bytes").body, &[9, 8, 7]);
    assert_eq!(
        find("/blob-typed").header("content-type"),
        Some("text/x-custom")
    );
    assert_eq!(find("/blob-empty-type").header("content-type"), None);
    assert_eq!(
        find("/params").header("content-type"),
        Some("application/x-www-form-urlencoded;charset=UTF-8")
    );
    assert_eq!(find("/params").body, b"a=1&b=2");
    assert!(
        find("/fd")
            .header("content-type")
            .is_some_and(|v| v.starts_with("multipart/form-data; boundary="))
    );
    assert_eq!(
        find("/hdoc").header("content-type"),
        Some("text/html;charset=UTF-8")
    );
    assert!(String::from_utf8_lossy(&find("/hdoc").body).contains("<p>doc</p>"));
    assert_eq!(
        find("/xdoc").header("content-type"),
        Some("application/xml;charset=UTF-8")
    );
    assert_eq!(
        String::from_utf8_lossy(&find("/xdoc").body),
        "<root xmlns=\"urn:x\">a&amp;b</root>"
    );
    assert_eq!(
        find("/charset").header("content-type"),
        Some("text/plain;charset=UTF-8")
    );
    assert_eq!(find("/charset").header("cookie"), None);
    assert_eq!(find("/charset").header("x-test"), Some("one"));
    assert_eq!(find("/div").body, b"[object HTMLDivElement]");
}

#[test]
fn cors_credentials_and_upload_listener_preflight() {
    let other = server(&[
        ("/blocked", Route::ok("text/plain", "secret")),
        (
            "/upload",
            Route::ok("text/plain", "done")
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Methods", "POST, OPTIONS")
                .with_header("Access-Control-Expose-Headers", "X-Visible")
                .with_header("X-Visible", "yes")
                .with_header("X-Hidden", "no"),
        ),
    ]);
    let main_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            html_page(&format!(
                r#"
                // 1. CORS blocked -> error event + status 0.
                const blockedEv = [];
                await new Promise(resolve => {{
                  const x = new XMLHttpRequest();
                  xhrEvents(x, blockedEv);
                  x.addEventListener('loadend', () => {{
                    log.push(x.status, blockedEv.join(','));
                    resolve();
                  }});
                  x.open('GET', {blocked:?});
                  x.send();
                }});

                // 2. Safelisted POST text/plain WITH upload listener forces OPTIONS preflight.
                const upEv = [];
                await new Promise(resolve => {{
                  const x = new XMLHttpRequest();
                  xhrEvents(x, upEv);
                  x.addEventListener('loadend', () => {{
                    log.push(x.status, x.getResponseHeader('x-visible'), String(x.getResponseHeader('x-hidden')));
                    log.push(upEv.join(','));
                    resolve();
                  }});
                  x.open('POST', {upload:?});
                  x.send('payload');
                }});
                "#,
                blocked = other.url("/blocked"),
                upload = other.url("/upload"),
            )),
        ),
    )]);

    assert_eq!(
        report(&main_srv.url("/")),
        concat!(
            "0 | rs:1,loadstart(0,0,false),rs:4,error(0,0,false),loadend(0,0,false) | ",
            "200 | yes | null | ",
            "rs:1,loadstart(0,0,false),u.loadstart(0,7,true),u.progress(7,7,true),u.load(7,7,true),u.loadend(7,7,true),rs:2,rs:3,progress(4,4,true),rs:4,load(4,4,true),loadend(4,4,true)"
        )
    );
    let methods: Vec<String> = other
        .requests()
        .into_iter()
        .filter(|r| r.target == "/upload")
        .map(|r| r.method)
        .collect();
    assert_eq!(methods, vec!["OPTIONS", "POST"]);
}

#[test]
fn timeout_initial_dynamic_reschedule_and_upload_timeout() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    // 1. Timeout before response head fires upload.timeout before xhr.timeout.
                    const t1 = [];
                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      xhrEvents(x, t1);
                      x.timeout = 60;
                      x.addEventListener('loadend', () => {
                        log.push(x.status, t1.join(','));
                        resolve();
                      });
                      x.open('POST', '/slow');
                      x.send('abc');
                    });

                    // 2. Dynamic timeout reschedule after send() triggers timeout.
                    const t2 = [];
                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      x.ontimeout = () => t2.push('timeout');
                      x.onload = () => t2.push('load');
                      x.onloadend = () => resolve();
                      x.open('GET', '/slow2');
                      x.send();
                      x.timeout = 50;
                    });
                    log.push(t2.join(','));

                    // 3. Clearing timeout to 0 after send() cancels the timer.
                    const t3 = [];
                    await new Promise(resolve => {
                      const x = new XMLHttpRequest();
                      x.timeout = 40;
                      x.ontimeout = () => t3.push('timeout');
                      x.onload = () => t3.push('load:' + x.responseText);
                      x.onloadend = () => resolve();
                      x.open('GET', '/medium');
                      x.send();
                      x.timeout = 0;
                    });
                    log.push(t3.join(','));
                    "#,
                ),
            ),
        ),
        (
            "/slow",
            Route::ok("text/plain", "late").with_delay(Duration::from_secs(5)),
        ),
        (
            "/slow2",
            Route::ok("text/plain", "late").with_delay(Duration::from_secs(5)),
        ),
        (
            "/medium",
            Route::ok("text/plain", "ok").with_delay(Duration::from_millis(120)),
        ),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        concat!(
            "0 | rs:1,loadstart(0,0,false),u.loadstart(0,3,true),rs:4,u.timeout(0,0,false),u.loadend(0,0,false),timeout(0,0,false),loadend(0,0,false) | ",
            "timeout | ",
            "load:ok"
        )
    );
}

#[test]
fn override_mime_type_data_blob_and_revoked_blob() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    // overrideMimeType charset & persistence across open().
                    const x = new XMLHttpRequest();
                    x.overrideMimeType('text/plain; charset=windows-1252');
                    await new Promise(resolve => {
                      x.onload = resolve;
                      x.open('GET', '/latin1');
                      x.send();
                    });
                    log.push(x.responseText);
                    try { x.overrideMimeType('text/xml'); } catch (e) { log.push(e.name); }
                    // Persists across second open()!
                    await new Promise(resolve => {
                      x.onload = resolve;
                      x.open('GET', '/latin1');
                      x.send();
                    });
                    log.push(x.responseText);

                    // overrideMimeType forcing XML parsing.
                    const x2 = new XMLHttpRequest();
                    x2.open('GET', '/plain-xml');
                    x2.overrideMimeType('text/xml');
                    await new Promise(resolve => { x2.onload = resolve; x2.send(); });
                    log.push(x2.responseXML.documentElement.tagName);

                    // Unparseable overrideMimeType -> application/octet-stream (no throw).
                    const x3 = new XMLHttpRequest();
                    x3.responseType = 'blob';
                    x3.overrideMimeType('not a mime');
                    x3.open('GET', '/plain-xml');
                    await new Promise(resolve => { x3.onload = resolve; x3.send(); });
                    log.push(x3.response.type);

                    // data: supports GET, POST, HEAD, custom method.
                    for (const m of ['GET', 'POST', 'HEAD', 'UNICORN']) {
                      const d = await new Promise(resolve => {
                        const r = new XMLHttpRequest();
                        r.open(m, 'data:text/plain,abc');
                        r.onload = () => resolve(r.status + ':' + r.responseText);
                        r.send(m === 'POST' ? 'body' : null);
                      });
                      log.push(d);
                    }

                    // blob: valid and revoked.
                    const bUrl = URL.createObjectURL(new Blob(['blob-ok'], { type: 'text/plain' }));
                    const bOk = await new Promise(resolve => {
                      const r = new XMLHttpRequest();
                      r.open('GET', bUrl);
                      r.onload = () => resolve(r.responseText);
                      r.send();
                    });
                    log.push(bOk);
                    URL.revokeObjectURL(bUrl);
                    const bRevoked = await new Promise(resolve => {
                      const r = new XMLHttpRequest();
                      r.open('GET', bUrl);
                      r.onerror = () => resolve('err:' + r.status);
                      r.onload = () => resolve('unexpected');
                      r.send();
                    });
                    log.push(bRevoked);
                    "#,
                ),
            ),
        ),
        (
            "/latin1",
            Route::ok("text/plain; charset=utf-8", vec![b'c', b'a', b'f', 0xE9]),
        ),
        ("/plain-xml", Route::ok("text/plain", "<tag/>")),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        "café | InvalidStateError | café | tag | application/octet-stream | 200:abc | 200:abc | 200: | 200:abc | blob-ok | err:0"
    );
}

#[test]
fn dedicated_worker_shared_worker_and_gc_keepalive() {
    let worker_js = r#"
      async function run() {
        const out = [];
        const x = new XMLHttpRequest();
        out.push('hasXML:' + ('responseXML' in x));
        x.responseType = 'document';
        out.push('rt:' + JSON.stringify(x.responseType));
        const chunks = [];
        await new Promise(resolve => {
          x.onprogress = () => chunks.push(x.responseText);
          x.onload = resolve;
          x.open('GET', '/wstream');
          x.send();
        });
        out.push('streamed:' + (chunks.length >= 2) + ':' + chunks[0] + ':' + x.responseText);

        let uploadLoaded = false;
        await new Promise(resolve => {
          const p = new XMLHttpRequest();
          p.upload.onload = () => { uploadLoaded = true; };
          p.onload = resolve;
          p.open('POST', '/wecho');
          p.send('hi');
        });
        out.push('up:' + uploadLoaded);

        // Regression test: starting a new XHR synchronously inside `onerror`
        // must not re-entrantly borrow `fetches` on the worker thread.
        const chained = await new Promise(resolve => {
          const bad = new XMLHttpRequest();
          bad.onerror = () => {
            const next = new XMLHttpRequest();
            next.onload = () => resolve(next.responseText);
            next.open('GET', '/wecho');
            next.send();
          };
          bad.open('POST', URL.createObjectURL(new Blob(['x'])));
          bad.send();
        });
        out.push('chain:' + chained);
        return out.join(',');
      }
      if (typeof onconnect !== 'undefined') {
        onconnect = e => {
          const port = e.ports[0];
          run().then(res => port.postMessage(res));
        };
      } else {
        run().then(res => postMessage(res));
      }
    "#;

    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    const dw = await new Promise(resolve => {
                      const w = new Worker('/worker.js');
                      w.onmessage = e => resolve(e.data);
                    });
                    log.push('DW=' + dw);

                    const sw = await new Promise(resolve => {
                      const w = new SharedWorker('/worker.js');
                      w.port.onmessage = e => resolve(e.data);
                    });
                    log.push('SW=' + sw);

                    // GC keep-alive: drop all JS references while async XHR is in flight.
                    const kept = await new Promise(resolve => {
                      (() => {
                        const x = new XMLHttpRequest();
                        x.open('GET', '/delayed');
                        x.onload = function() { resolve(this.responseText); };
                        x.send();
                      })();
                      const junk = [];
                      for (let i = 0; i < 4000; i++) junk.push({ a: i, s: 'x'.repeat(64) });
                      void junk.length;
                    });
                    log.push('GC=' + kept);
                    "#,
                ),
            ),
        ),
        ("/worker.js", Route::ok("application/javascript", worker_js)),
        (
            "/wstream",
            Route::ok("text/plain", "first-second")
                .with_pause_in_body(6, Duration::from_millis(100)),
        ),
        ("/wecho", Route::ok("text/plain", "ok")),
        (
            "/delayed",
            Route::ok("text/plain", "alive").with_delay(Duration::from_millis(80)),
        ),
    ]);

    assert_eq!(
        report(&srv.url("/")),
        "DW=hasXML:false,rt:\"\",streamed:true:first-:first-second,up:true,chain:ok | SW=hasXML:false,rt:\"\",streamed:true:first-:first-second,up:true,chain:ok | GC=alive"
    );
}

fn network_events(client: &mut Client, count: usize) -> Vec<Value> {
    let is_end = |event: &Value| {
        matches!(
            event["method"].as_str(),
            Some("Network.loadingFinished" | "Network.loadingFailed")
        )
    };
    let mut events = client.take_events("Network.");
    let mut ended = events.iter().filter(|e| is_end(e)).count();
    while ended < count {
        let event = client.read().expect("devtools event");
        if !event["method"]
            .as_str()
            .is_some_and(|m| m.starts_with("Network."))
        {
            client.keep(event);
            continue;
        }
        if is_end(&event) {
            ended += 1;
        }
        events.push(event);
    }
    events
}

#[test]
fn devtools_network_reports_xhr_type_and_body() {
    let srv = server(&[
        (
            "/",
            Route::ok("text/html", "<!doctype html><body>hi</body>"),
        ),
        (
            "/api",
            Route::ok("application/json", r#"{"ok":true}"#)
                .with_pause_in_body(5, Duration::from_millis(30)),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut client, _target) = devtools_page(&machopo);
    let enabled = client.call(None, "Network.enable", json!({ "maxPostDataSize": 65536 }));
    assert!(enabled.get("result").is_some(), "{enabled}");
    client.call(None, "Page.navigate", json!({ "url": srv.url("/") }));
    let _ = network_events(&mut client, 1);

    evaluate(
        &mut client,
        "(() => { const x = new XMLHttpRequest(); x.open('POST', '/api'); x.send('req=1'); })(); 0",
        None,
    );
    let events = network_events(&mut client, 1);
    let will_send = events
        .iter()
        .find(|e| {
            e["method"] == "Network.requestWillBeSent"
                && e["params"]["request"]["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with("/api"))
        })
        .expect("requestWillBeSent for /api");
    assert_eq!(will_send["params"]["type"], "XHR");
    let req_id = will_send["params"]["requestId"].clone();
    let resp = events
        .iter()
        .find(|e| e["method"] == "Network.responseReceived" && e["params"]["requestId"] == req_id)
        .expect("responseReceived for /api");
    assert_eq!(resp["params"]["type"], "XHR");

    let body = client.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": req_id }),
    );
    assert_eq!(body["result"]["body"], r#"{"ok":true}"#);
    assert_eq!(body["result"]["base64Encoded"], false);

    // Fetch Metadata keeps Sec-Fetch-Dest: empty.
    let api_req = srv
        .requests()
        .into_iter()
        .find(|r| r.target == "/api")
        .expect("server saw /api");
    assert_eq!(api_req.header("sec-fetch-dest"), Some("empty"));
}

#[test]
fn devtools_network_distinguishes_streaming_fetch_from_xhr() {
    let srv = server(&[
        (
            "/",
            Route::ok("text/html", "<!doctype html><body>hi</body>"),
        ),
        (
            "/fetch-api",
            Route::ok("application/json", r#"{"stream":true}"#)
                .with_pause_in_body(6, Duration::from_millis(30)),
        ),
    ]);
    let machopo = Machopo::start();
    let (mut client, _target) = devtools_page(&machopo);
    let enabled = client.call(None, "Network.enable", json!({ "maxPostDataSize": 65536 }));
    assert!(enabled.get("result").is_some(), "{enabled}");
    client.call(None, "Page.navigate", json!({ "url": srv.url("/") }));
    let _ = network_events(&mut client, 1);

    evaluate(
        &mut client,
        "fetch('/fetch-api').then(r => r.text()); 0",
        None,
    );
    let events = network_events(&mut client, 1);
    let will_send = events
        .iter()
        .find(|e| {
            e["method"] == "Network.requestWillBeSent"
                && e["params"]["request"]["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with("/fetch-api"))
        })
        .expect("requestWillBeSent for /fetch-api");
    assert_eq!(will_send["params"]["type"], "Fetch");
    let req_id = will_send["params"]["requestId"].clone();
    let resp = events
        .iter()
        .find(|e| e["method"] == "Network.responseReceived" && e["params"]["requestId"] == req_id)
        .expect("responseReceived for /fetch-api");
    assert_eq!(resp["params"]["type"], "Fetch");

    let body = client.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": req_id }),
    );
    assert_eq!(body["result"]["body"], r#"{"stream":true}"#);
    assert_eq!(body["result"]["base64Encoded"], false);
}

#[test]
fn sync_xhr_window_events_redirects_validation_and_devtools() {
    let cross = server(&[(
        "/cors-post",
        Route::ok("text/plain", "cors-ok").with_header("Access-Control-Allow-Origin", "*"),
    )]);
    let cross_url = cross.url("/cors-post");
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(&format!(
                    r#"
                    // 1. Sync POST follows redirect, skips upload/progress events.
                    const ev = [];
                    const x = new XMLHttpRequest();
                    xhrEvents(x, ev);
                    x.open('POST', '/redir', false);
                    x.send('payload');
                    log.push('body=' + x.responseText);
                    log.push('url_end=' + x.responseURL.endsWith('/final'));
                    log.push('ev=' + ev.join(','));

                    // 2. Sync XHR ignores upload listeners for CORS preflight.
                    const c = new XMLHttpRequest();
                    c.upload.addEventListener('progress', () => {{}});
                    c.open('POST', '{cross_url}', false);
                    c.send('hi');
                    log.push('cors=' + c.responseText);

                    // 3. Window sync validation rules.
                    const errs = [];
                    const checkErr = (label, fn) => {{
                      try {{ fn(); errs.push(label + ':ok'); }}
                      catch (e) {{ errs.push(label + ':' + e.name); }}
                    }};
                    const v1 = new XMLHttpRequest();
                    v1.timeout = 50;
                    checkErr('open_timeout', () => v1.open('GET', '/final', false));
                    const v2 = new XMLHttpRequest();
                    v2.responseType = 'text';
                    checkErr('open_rt', () => v2.open('GET', '/final', false));
                    const v3 = new XMLHttpRequest();
                    v3.open('GET', '/final', false);
                    checkErr('set_timeout_0', () => {{ v3.timeout = 0; }});
                    checkErr('set_rt_empty', () => {{ v3.responseType = ''; }});
                    v3.responseType = 'bogus';
                    v3.withCredentials = true;
                    errs.push('wc=' + v3.withCredentials);
                    v3.send();
                    checkErr('set_rt_done', () => {{ v3.responseType = 'text'; }});
                    log.push('val=' + errs.join(','));

                    // 4. Network error on sync XHR sets readyState=4, fires no error events, throws NetworkError.
                    const errEv = [];
                    const bad = new XMLHttpRequest();
                    xhrEvents(bad, errEv);
                    bad.open('GET', 'data:text/plain;base64,!!!invalid!!!', false);
                    let thrown = 'none';
                    try {{ bad.send(); }} catch (e) {{ thrown = e.name; }}
                    log.push(`err=${{thrown}}:${{bad.readyState}}:${{bad.status}}:${{errEv.join(',')}}`);

                    // 5. Revoked blob URL throws NetworkError synchronously.
                    const blobUrl = URL.createObjectURL(new Blob(['gone']));
                    URL.revokeObjectURL(blobUrl);
                    const rb = new XMLHttpRequest();
                    rb.open('GET', blobUrl, false);
                    let rbErr = 'none';
                    try {{ rb.send(); }} catch (e) {{ rbErr = e.name; }}
                    log.push('blob=' + rbErr);
                    "#
                )),
            ),
        ),
        ("/redir", Route::redirect(307, "/final")),
        ("/final", Route::ok("text/plain", "hello")),
        (
            "/dt",
            Route::ok("text/html", "<!doctype html><body>dt</body>"),
        ),
    ]);
    let out = report(&srv.url("/"));
    assert_eq!(
        out,
        "body=hello | url_end=true | ev=rs:1,rs:4,load(5,5,true),loadend(5,5,true) | \
         cors=cors-ok | \
         val=open_timeout:InvalidAccessError,open_rt:InvalidAccessError,\
         set_timeout_0:InvalidAccessError,set_rt_empty:InvalidAccessError,wc=true,\
         set_rt_done:InvalidStateError | \
         err=NetworkError:4:0:rs:1 | blob=NetworkError"
    );
    let cross_methods: Vec<String> = cross.requests().into_iter().map(|r| r.method).collect();
    assert_eq!(cross_methods, ["POST"]);

    // DevTools reports main-thread sync XHR as "XHR" with redirects and response body.
    let machopo = Machopo::start();
    let (mut client, _target) = devtools_page(&machopo);
    client.call(None, "Network.enable", json!({ "maxPostDataSize": 65536 }));
    client.call(None, "Page.navigate", json!({ "url": srv.url("/dt") }));
    let _ = network_events(&mut client, 1);
    let eval = evaluate(
        &mut client,
        "(() => { const x = new XMLHttpRequest(); x.open('GET', '/redir', false); x.send(); return x.responseText; })()",
        None,
    );
    assert_eq!(eval, "hello");
    let events = network_events(&mut client, 1);
    let initial = events
        .iter()
        .find(|e| {
            e["method"] == "Network.requestWillBeSent"
                && e["params"]["request"]["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with("/redir"))
        })
        .expect("initial requestWillBeSent for /redir");
    assert_eq!(initial["params"]["type"], "XHR");
    let req_id = initial["params"]["requestId"].clone();
    assert!(
        events.iter().any(|e| {
            e["method"] == "Network.requestWillBeSent"
                && e["params"]["requestId"] == req_id
                && e["params"]["redirectResponse"]["status"] == 307
        }),
        "expected redirectResponse event: {events:?}"
    );
    let body = client.call(
        None,
        "Network.getResponseBody",
        json!({ "requestId": req_id }),
    );
    assert_eq!(body["result"]["body"], "hello");
}

#[test]
fn sync_xhr_worker_types_timeout_and_concurrent_async() {
    let worker_js = r#"
      function runChecks() {
        const j = new XMLHttpRequest();
        j.open('GET', '/data.json', false);
        j.responseType = 'document'; // silently ignored in workers
        const afterDoc = j.responseType;
        j.responseType = 'json';
        j.send();

        const b = new XMLHttpRequest();
        b.open('GET', '/bin', false);
        b.responseType = 'arraybuffer';
        b.send();
        const bytes = Array.from(new Uint8Array(b.response)).join(',');

        const bl = new XMLHttpRequest();
        bl.open('GET', '/bin', false);
        bl.responseType = 'blob';
        bl.send();

        const t = new XMLHttpRequest();
        t.open('GET', '/slow', false);
        t.timeout = 80;
        let timeoutErr = 'none';
        try { t.send(); } catch (e) { timeoutErr = e.name; }

        return `doc=${afterDoc},json=${j.response.v},ab=${bytes},blob=${bl.response.size},to=${timeoutErr}:${t.readyState}`;
      }

      if (typeof onconnect !== 'undefined') {
        onconnect = (e) => {
          const port = e.ports[0];
          port.postMessage(runChecks());
        };
      } else {
        // Wait until the first streaming chunk arms `Consumer::watch`, then
        // issue a slower synchronous XHR so the second chunk posts
        // `WorkerTask::XhrBody` while `load_with_timeout` is actively waiting.
        const asyncXhr = new XMLHttpRequest();
        let ranSync = false;
        asyncXhr.open('GET', '/stream', true);
        asyncXhr.timeout = 1500;
        asyncXhr.onprogress = () => {
          if (ranSync) return;
          ranSync = true;
          // Yield once so `read_worker_xhr_stream` hits `Read::Empty` and arms
          // `pipe.watch(...)` before the synchronous XHR blocks the worker.
          setTimeout(() => {
            const quick = new XMLHttpRequest();
            quick.open('GET', '/quick', false);
            quick.send();
            if (quick.responseText !== 'fast') {
              postMessage('bad-quick=' + quick.responseText);
            }
          }, 0);
        };
        asyncXhr.onload = () => {
          postMessage(runChecks() + ',stream_len=' + asyncXhr.responseText.length);
        };
        asyncXhr.ontimeout = () => postMessage('stream-timeout');
        asyncXhr.onerror = () => postMessage('stream-error');
        asyncXhr.send();
      }
    "#;
    let blocker_js = r#"
      postMessage('starting');
      const x = new XMLHttpRequest();
      x.open('GET', '/hang', false);
      x.send();
    "#;
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(
                    r#"
                    const dw = await new Promise((resolve) => {
                      const w = new Worker('/worker.js');
                      w.onmessage = (e) => resolve(e.data);
                      w.onerror = () => resolve('dw-err');
                    });
                    log.push('dw[' + dw + ']');

                    const sw = await new Promise((resolve) => {
                      const w = new SharedWorker('/worker.js');
                      w.port.onmessage = (e) => resolve(e.data);
                      w.onerror = () => resolve('sw-err');
                    });
                    log.push('sw[' + sw + ']');

                    // Terminating a worker blocked inside sync XHR returns cleanly.
                    const bw = new Worker('/blocker.js');
                    await new Promise((resolve) => {
                      bw.onmessage = () => resolve();
                    });
                    bw.terminate();
                    log.push('terminated');
                    "#,
                ),
            ),
        ),
        ("/worker.js", Route::ok("text/javascript", worker_js)),
        ("/blocker.js", Route::ok("text/javascript", blocker_js)),
        ("/data.json", Route::ok("application/json", r#"{"v":42}"#)),
        (
            "/bin",
            Route::ok("application/octet-stream", vec![1u8, 2, 3]),
        ),
        (
            "/quick",
            Route::ok("text/plain", "fast").with_delay(Duration::from_millis(220)),
        ),
        (
            "/stream",
            Route::ok("text/plain", format!("chunk-one{}", "x".repeat(600 * 1024)))
                .with_pause_in_body(9, Duration::from_millis(80)),
        ),
        (
            "/slow",
            Route::ok("text/plain", "late").with_delay(Duration::from_millis(600)),
        ),
        (
            "/hang",
            Route::ok("text/plain", "never").with_delay(Duration::from_secs(5)),
        ),
    ]);
    let out = report(&srv.url("/"));
    assert_eq!(
        out,
        "dw[doc=,json=42,ab=1,2,3,blob=3,to=TimeoutError:4,stream_len=614409] | \
         sw[doc=,json=42,ab=1,2,3,blob=3,to=TimeoutError:4] | terminated"
    );
}

#[test]
fn xhr_basic_auth_challenge_retry_and_cross_origin_block() {
    let challenge = Route::new(401, "unauthorized")
        .with_header("WWW-Authenticate", r#"Basic realm="test""#)
        .with_header("Cache-Control", "no-store");
    let other = server(&[(
        "/cross-auth",
        challenge.clone().then(
            Route::ok("text/plain", "must-not-auth").with_header("Cache-Control", "no-store"),
        ),
    )]);
    let cross_open = server(&[(
        "/cross-401",
        challenge
            .clone()
            .with_header("Access-Control-Allow-Origin", "*")
            .then(
                Route::ok("text/plain", "must-not-auth").with_header("Cache-Control", "no-store"),
            ),
    )]);
    let other_url = other.url("/cross-auth");
    let cross_open_url = cross_open.url("/cross-401");
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                html_page(&format!(
                    r#"
                    const s = new XMLHttpRequest();
                    s.open('GET', '/sync-auth', false, 'user', 'p:ss');
                    s.send();
                    log.push(`sync=${{s.status}}:${{s.responseText}}:clean=${{!s.responseURL.includes('@')}}`);

                    const a = await new Promise((resolve) => {{
                      const x = new XMLHttpRequest();
                      x.open('GET', '/async-auth', true, 'user', 'p:ss');
                      x.onload = () => resolve(`${{x.status}}:${{x.responseText}}:clean=${{!x.responseURL.includes('@')}}`);
                      x.onerror = () => resolve('err');
                      x.send();
                    }});
                    log.push('async=' + a);

                    const h = new XMLHttpRequest();
                    h.open('GET', '/author-wins', false, 'ignored', 'ignored');
                    h.setRequestHeader('Authorization', 'Basic YXV0aG9yOnB3');
                    h.send();
                    log.push(`author=${{h.status}}:${{h.responseText}}`);

                    // Cross-origin open() with user/pass succeeds; send() fails without contacting host.
                    const ca = new XMLHttpRequest();
                    ca.open('GET', '{other_url}', true, 'user', 'pass');
                    const caOpen = ca.readyState;
                    const caStatus = await new Promise((resolve) => {{
                      ca.onloadend = () => resolve(ca.status);
                      ca.send();
                    }});
                    const cs = new XMLHttpRequest();
                    cs.open('GET', '{other_url}', false, 'user', 'pass');
                    let csErr = 'none';
                    try {{ cs.send(); }} catch (e) {{ csErr = e.name; }}
                    // Cross-origin CORS endpoint with ACAO returns 401 without retrying URL credentials.
                    const co = new XMLHttpRequest();
                    co.open('GET', '{cross_open_url}', false, 'user', 'pass');
                    co.send();
                    log.push(`cross=${{caOpen}}:${{caStatus}}:${{csErr}}:open401=${{co.status}}`);
                    "#
                )),
            ),
        ),
        (
            "/sync-auth",
            challenge
                .clone()
                .then(Route::ok("text/plain", "sync-ok").with_header("Cache-Control", "no-store")),
        ),
        (
            "/async-auth",
            challenge
                .then(Route::ok("text/plain", "async-ok").with_header("Cache-Control", "no-store")),
        ),
        (
            "/author-wins",
            Route::ok("text/plain", "header-ok").with_header("Cache-Control", "no-store"),
        ),
    ]);
    let out = report(&srv.url("/"));
    assert_eq!(
        out,
        "sync=200:sync-ok:clean=true | async=200:async-ok:clean=true | \
         author=200:header-ok | cross=1:0:NetworkError:open401=401"
    );
    let auth_headers = |path: &str| -> Vec<Option<String>> {
        srv.requests()
            .into_iter()
            .filter(|r| r.target == path)
            .map(|r| r.header("authorization").map(str::to_owned))
            .collect()
    };
    // "user:p:ss" -> "dXNlcjpwOnNz"
    assert_eq!(
        auth_headers("/sync-auth"),
        [None, Some("Basic dXNlcjpwOnNz".to_owned())]
    );
    assert_eq!(
        auth_headers("/async-auth"),
        [None, Some("Basic dXNlcjpwOnNz".to_owned())]
    );
    assert_eq!(
        auth_headers("/author-wins"),
        [Some("Basic YXV0aG9yOnB3".to_owned())]
    );
    let cross_open_reqs: Vec<Option<String>> = cross_open
        .requests()
        .into_iter()
        .map(|r| r.header("authorization").map(str::to_owned))
        .collect();
    assert_eq!(cross_open_reqs, [None]);
}
