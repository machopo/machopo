//! Resource Timing in a whole browser: a `resource` entry for each load a
//! document or a worker asked for over HTTP, however it ended (its body read, broken off,
//! given up, refused by a policy, found in a cache), there before anyone in
//! the page hears of the end, told by whoever asked, and with no more than the
//! server lets the page know.

use std::time::Duration;

use browser::{HostMappingRules, NetworkContextParams};
use net::test_server::{Gate, Route, TestServer, refused_port};
use shell::headless;

use crate::automation_pipe::server;

static PNG: &[u8] = include_bytes!("../../../../tests/reftests/images/resources/green-40x30.png");
static AHEM: &[u8] = include_bytes!("../../../../resources/test_fonts/Ahem.ttf");

/// `hello hello hello hello hello hello ` in gzip's coding.
static HELLOS: &[u8] = &[
    0x1f, 0x8b, 0x08, 0x00, 0x00, 0x00, 0x00, 0x00, 0x02, 0x0a, 0xcb, 0x48, 0xcd, 0xc9, 0xc9, 0x57,
    0xc8, 0xc0, 0x4b, 0x02, 0x00, 0x25, 0x69, 0xe6, 0x1c, 0x24, 0x00, 0x00, 0x00,
];

/// What the pages' scripts share. `told(path)` is what the entries of `path`
/// say, `none` if there is none: who asked; whether its times are told, in
/// their order; its sizes; its status; how it came, and by what; its type.
const SHARED: &str = r#"
const log = [];
const path = e => { const u = new URL(e.name); return u.pathname + u.search + u.hash; };
const of = (p, w = self) =>
  w.performance.getEntriesByType('resource').filter(e => path(e) === p);
const TIMES = ['startTime', 'fetchStart', 'domainLookupStart', 'domainLookupEnd', 'connectStart',
               'connectEnd', 'requestStart', 'responseStart', 'responseEnd'];
const times = e => TIMES.slice(2, -1).every(k => e[k] === 0) && e.fetchStart === e.startTime ? 'hidden'
  : e.responseEnd > performance.now() ? 'not over'
  : TIMES.every((k, i) => i === 0 || e[k] >= e[TIMES[i - 1]]) ? 'timed' : 'disordered';
const tell = e => [e.initiatorType, times(e), [e.transferSize, e.encodedBodySize, e.decodedBodySize],
                   e.responseStatus, e.deliveryType || '-', e.nextHopProtocol || '-',
                   e.contentType || '-'].join(' ');
const told = (p, w) => of(p, w).map(tell).join(' + ') || 'none';
const until = async ready => { while (!ready()) await new Promise(r => setTimeout(r, 5)); };
const add = (name, set, parent = document.body) => {
  const element = document.createElement(name);
  const ended = new Promise(r => {
    for (const type of ['load', 'error']) element.addEventListener(type, () => r(type));
  });
  for (const [key, value] of Object.entries(set)) element.setAttribute(key, value);
  parent.append(element);
  return { element, ended };
};
"#;

/// A page with `head`, whose script runs `body` (an async function's),
/// reporting what it pushes onto `log`, a line each, or the error it threw.
fn page(head: &str, body: &str) -> Route {
    Route::ok(
        "text/html",
        format!(
            "<!DOCTYPE html>{head}<body><script>{SHARED}
(async () => {{ {body} }})().then(
  () => testRunner.reportHarnessResults(log.join('\\n')),
  e => testRunner.reportHarnessResults('threw ' + e));
</script>"
        ),
    )
}

/// What the page at `url` reports. `*.test` is this computer.
fn report(url: &str) -> String {
    let network = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
            .expect("host mapping parses"),
        ..Default::default()
    };
    headless::run_testharness(url, Duration::from_secs(30), network).expect("the page reports")
}

/// A worker's script, whose `log` once it ran `body` (an async function's), or
/// the error it threw, it posts.
fn worker(body: &str) -> Route {
    script(&format!(
        "{SHARED}(async () => {{ {body} }})().then(() => postMessage(log), e => postMessage(['threw ' + e]));"
    ))
}

/// What a page's script has of a worker: `from(new Worker(...))` is what it
/// posts first.
const FROM: &str = r#"
const from = w => new Promise(r => {
  w.onmessage = e => r(e.data);
  w.onerror = () => r(['error']);
});
"#;

fn png() -> Route {
    Route::ok("image/png", PNG)
}

fn script(source: &str) -> Route {
    Route::ok("text/javascript", source)
}

/// `length` bytes of silence, 16,000 a second, after a header of 44.
fn silence(length: u32) -> Route {
    let mut file = b"RIFF".to_vec();
    file.extend((36 + length).to_le_bytes());
    file.extend(b"WAVEfmt \x10\0\0\0\x01\0\x01\0");
    file.extend(b"\x40\x1f\0\0\x80\x3e\0\0\x02\0\x10\0data");
    file.extend(length.to_le_bytes());
    file.resize(file.len() + length as usize, 0);
    Route::ok("audio/wav", file)
}

/// Who asked, for each kind of load a window makes; and none for what isn't
/// fetched over HTTP.
#[test]
fn each_kind_of_load_says_who_asked() {
    let head = r#"<link rel=stylesheet href=/sheet.css>
<link rel=modulepreload href=/preloaded.js>
<style>@font-face { font-family: a; src: url(/a.ttf) } p { font-family: a }
p { background: url(/background.png) }</style>
<script src=/classic.js></script>"#;
    let body = r#"
document.body.setAttribute('background', '/body.png');
add('p', {}).element.textContent = 'x';
add('img', { src: '/img.png' });
add('img', { srcset: '/srcset.png 1x' });
add('table', { background: '/table.png' }).element.innerHTML = '<td>x';
add('p', { style: 'background: url(/styled.png)' }).element.textContent = 'x';
add('video', { poster: '/poster.png' });
add('video', { src: '/video.wav' });
add('audio', { src: '/audio.wav' });
add('script', { src: '/inserted.js' });
add('script', { type: 'module', src: '/module.js' });
add('link', { rel: 'stylesheet', href: '/inserted.css' });
fetch('/fetch').then(r => r.text());
const xhr = new XMLHttpRequest();
xhr.open('GET', '/xhr');
xhr.send();
const sync = new XMLHttpRequest();
sync.open('GET', '/sync', false);
sync.send();
navigator.sendBeacon('/beacon');
await fetch('data:,x').then(r => r.text());
await fetch(URL.createObjectURL(new Blob(['x']))).then(r => r.text());
await add('img', { src: 'data:image/gif;base64,R0lGODlhAQABAAAAACH5BAAAAAAALAAAAAABAAEAAAIBAAA=' }).ended;
const ALL = 23;
await until(() => performance.getEntriesByType('resource').length >= ALL);
for (const e of performance.getEntriesByType('resource')) log.push(path(e) + ' ' + e.initiatorType);
log.sort();"#;
    let server = server(&[
        ("/", page(head, body)),
        ("/a.ttf", Route::ok("font/ttf", AHEM)),
        ("/audio.wav", silence(4_000)),
        ("/background.png", png()),
        ("/beacon", Route::new(204, "")),
        ("/body.png", png()),
        ("/classic.js", script("")),
        ("/fetch", Route::ok("text/plain", "")),
        ("/from-sheet.png", png()),
        ("/img.png", png()),
        ("/imported.js", script("")),
        ("/inserted.css", Route::ok("text/css", "")),
        ("/inserted.js", script("")),
        ("/lazily.js", script("")),
        (
            "/module.js",
            script("import '/imported.js'; import('/lazily.js');"),
        ),
        ("/poster.png", png()),
        ("/preloaded.js", script("")),
        (
            "/sheet.css",
            Route::ok(
                "text/css",
                "table { font-size: 9px } td { background: url(/from-sheet.png) }",
            ),
        ),
        ("/srcset.png", png()),
        ("/styled.png", png()),
        ("/sync", Route::ok("text/plain", "")),
        ("/table.png", png()),
        ("/video.wav", silence(4_000)),
        ("/xhr", Route::ok("text/plain", "")),
    ]);
    assert_eq!(
        report(&server.url("/")).lines().collect::<Vec<_>>(),
        [
            "/a.ttf css",
            "/audio.wav audio",
            "/background.png css",
            "/beacon beacon",
            "/body.png body",
            "/classic.js script",
            "/fetch fetch",
            "/from-sheet.png css",
            "/img.png img",
            "/imported.js script",
            "/inserted.css link",
            "/inserted.js script",
            "/lazily.js script",
            "/module.js script",
            "/poster.png video",
            "/preloaded.js script",
            "/sheet.css link",
            "/srcset.png img",
            "/styled.png css",
            "/sync xmlhttprequest",
            "/table.png css",
            "/video.wav video",
            "/xhr xmlhttprequest",
        ]
    );
}

/// What an entry says of a response, whose `load` or `error` listener, next
/// `then` or line of script finds it: its times, its sizes before and after its
/// coding was undone, whatever its status; its fragment is of its name.
#[test]
fn an_entry_tells_of_its_response_before_who_asked_hears_of_it() {
    let body = r#"
const seen = p => log.push(p + ': ' + told(p));
const before = performance.now();
await fetch('/text#fragment').then(r => r.text());
seen('/text#fragment');
await fetch('/coded').then(r => r.arrayBuffer());
seen('/coded');
log.push(of('/coded')[0].contentEncoding + ' ' + of('/text#fragment')[0].contentEncoding);
await fetch('/missing').then(r => r.text());
seen('/missing');
await fetch('/empty');
await until(() => of('/empty').length);
seen('/empty');
const xhr = new XMLHttpRequest();
xhr.open('GET', '/xhr');
const done = new Promise(r => xhr.onreadystatechange = () => { if (xhr.readyState === 4) { seen('/xhr'); r(); } });
xhr.send();
await done;
const sync = new XMLHttpRequest();
sync.open('GET', '/sync', false);
sync.send();
seen('/sync');
for (const [name, set] of [['img', { src: '/a.png' }], ['img', { src: '/no.png' }],
                           ['script', { src: '/a.js' }], ['script', { src: '/bad.js', integrity: 'sha256-AAAA' }],
                           ['link', { rel: 'stylesheet', href: '/a.css' }]]) {
  const { element } = add(name, {});
  const p = set.src || set.href;
  await new Promise(r => {
    element.onload = () => { log.push('load ' + p + ': ' + told(p)); r(); };
    element.onerror = () => { log.push('error ' + p + ': ' + told(p)); r(); };
    for (const [key, value] of Object.entries(set)) if (key !== 'src' && key !== 'href') element.setAttribute(key, value);
    element.setAttribute(set.src ? 'src' : 'href', p);
  });
}
const e = of('/text#fragment')[0];
log.push([e.startTime >= before, e.duration === e.responseEnd - e.startTime, e.redirectStart, e.redirectEnd, e.workerStart,
          e.secureConnectionStart, e.renderBlockingStatus, e instanceof PerformanceResourceTiming].join(' '));"#;
    let server = server(&[
        ("/", page("", body)),
        ("/a.css", Route::ok("text/css", "p {}")),
        ("/a.js", script("var a;")),
        ("/a.png", png()),
        ("/bad.js", script("var b;")),
        (
            "/coded",
            Route::ok("application/octet-stream", HELLOS).with_header("Content-Encoding", "GZip"),
        ),
        ("/empty", Route::new(204, "")),
        (
            "/missing",
            Route::new(404, "gone").with_header("Content-Type", "text/csv"),
        ),
        ("/sync", Route::ok("application/ld+json", "12")),
        ("/text", Route::ok("text/plain;charset=utf-8", "hello")),
        ("/xhr", Route::ok("text/xml", "<a/>")),
    ]);
    let png = PNG.len();
    assert_eq!(
        report(&server.url("/")).lines().collect::<Vec<_>>(),
        [
            "/text#fragment: fetch timed 305,5,5 200 - http/1.1 text/plain".to_owned(),
            "/coded: fetch timed 329,29,36 200 - http/1.1 -".to_owned(),
            "gzip ".to_owned(),
            "/missing: fetch timed 304,4,4 404 - http/1.1 -".to_owned(),
            "/empty: fetch timed 300,0,0 204 - http/1.1 -".to_owned(),
            "/xhr: xmlhttprequest timed 304,4,4 200 - http/1.1 application/xml".to_owned(),
            "/sync: xmlhttprequest timed 302,2,2 200 - http/1.1 application/json".to_owned(),
            format!(
                "load /a.png: img timed {},{png},{png} 200 - http/1.1 image/png",
                png + 300
            ),
            "error /no.png: img timed 309,9,9 404 - http/1.1 text/plain".to_owned(),
            "load /a.js: script timed 306,6,6 200 - http/1.1 text/javascript".to_owned(),
            "error /bad.js: script timed 306,6,6 200 - http/1.1 text/javascript".to_owned(),
            "load /a.css: link timed 304,4,4 200 - http/1.1 text/css".to_owned(),
            "true true 0 0 0 0 non-blocking true".to_owned(),
        ]
    );
}

/// Each way a load ends short: before its response came, it tells when it
/// ended and nothing else; after, its times and how it came too, and what came of
/// a body that broke off, but nothing of one that script let go of. Whether
/// script reads a `fetch()`'s body or not, its load is over once all of it came.
#[test]
fn a_load_that_ends_short_tells_what_came() {
    let held = Gate::new();
    let refused = refused_port();
    let nowhere = format!("http://127.0.0.1:{}", refused.port());
    let body = r#"
const seen = (what, p) => log.push(what + ': ' + told(p));
const aborted = new AbortController();
const before = fetch('/held?fetch', { signal: aborted.signal }).catch(e => e.name);
aborted.abort();
seen('fetch, aborted', '/held?fetch');
log.push(await before);
const never = fetch('/held?never', { signal: aborted.signal }).catch(e => e.name);
seen('fetch, aborted before', '/held?never');

const unread = await fetch('/text?unread');
await until(() => of('/text?unread').length);
seen('fetch, unread', '/text?unread');
await unread.body.cancel();
seen('fetch, let go of', '/text?unread');
const cancelled = await fetch('/half?cancel');
await cancelled.body.cancel();
seen('fetch, cancelled', '/half?cancel');
await fetch(`http://b.test:${location.port}/half?opaque`, { mode: 'no-cors' });
seen('fetch, opaque, half', '/half?opaque');
await fetch(`http://b.test:${location.port}/slow?opaque`, { mode: 'no-cors' });
await until(() => of('/slow?opaque').length);
seen('fetch, opaque', '/slow?opaque');
log.push('took ' + (of('/slow?opaque')[0].duration >= 100));
await fetch(`http://b.test:${location.port}/slow?opaque`, { mode: 'no-cors' });
await until(() => of('/slow?opaque').length === 2);
const again = new AbortController();
const partly = await fetch('/half?fetch', { signal: again.signal });
const reader = partly.body.getReader();
await reader.read();
again.abort();
seen('fetch, aborted in its body', '/half?fetch');
await fetch('/broken?fetch').then(r => r.text()).catch(() => 0);
seen('fetch, broken', '/broken?fetch');
await fetch('NOWHERE/fetch').catch(() => 0);
seen('fetch, unreachable', '/fetch');

const send = (url, sync) => {
  const xhr = new XMLHttpRequest();
  xhr.open('GET', url, !sync);
  xhr.ended = new Promise(r => xhr.onloadend = r);
  xhr.send();
  return xhr;
};
const dropped = send('/held?xhr');
dropped.onreadystatechange = () => seen('xhr, aborted', '/held?xhr');
dropped.abort();
const parts = send('/half?xhr');
await new Promise(r => parts.onprogress = r);
parts.abort();
seen('xhr, aborted in its body', '/half?xhr');
const late = new XMLHttpRequest();
late.open('GET', '/held?late');
late.timeout = 20;
await new Promise(r => { late.ontimeout = () => { seen('xhr, timed out', '/held?late'); r(); }; late.send(); });
const broken = send('/broken?xhr');
await new Promise(r => broken.onerror = () => { seen('xhr, broken', '/broken?xhr'); r(); });
const unreachable = send('NOWHERE/xhr');
await new Promise(r => unreachable.onerror = () => { seen('xhr, unreachable', '/xhr'); r(); });
try { send('NOWHERE/sync', true); } catch { seen('sync xhr, unreachable', '/sync'); }

const image = new Image();
image.src = '/held?image';
await new Promise(r => setTimeout(r));
image.src = '';
await until(() => of('/held?image').length);
seen('img, another src', '/held?image');
const unreached = new Image();
await new Promise(r => { unreached.onerror = r; unreached.src = 'NOWHERE/image'; });
seen('img, unreachable', '/image');
const audio = new Audio('/missing.wav');
await new Promise(r => audio.onerror = r);
seen('audio, missing', '/missing.wav');
const sound = new Audio('/held?audio');
await new Promise(r => setTimeout(r));
sound.src = '';
await until(() => of('/held?audio').length);
seen('audio, another src', '/held?audio');
const playing = new Audio('/half.wav');
await new Promise(r => playing.onloadedmetadata = r);
playing.src = '';
await until(() => of('/half.wav').length);
seen('audio, another src in its body', '/half.wav');"#
        .replace("NOWHERE", &nowhere);
    let cors = |route: Route| route.with_header("Access-Control-Allow-Origin", "*");
    let long = "x".repeat(200_000);
    let server = server(&[
        ("/", page("", &body)),
        ("/broken", {
            let route = Route::new(200, "not gzip").with_header("Content-Encoding", "gzip");
            route.with_header("Content-Type", "text/plain")
        }),
        (
            "/half",
            cors(Route::ok("text/plain", long))
                .with_pause_in_body(100_000, Duration::from_secs(20)),
        ),
        (
            "/half.wav",
            silence(400_000).with_pause_in_body(200_000, Duration::from_secs(20)),
        ),
        ("/held", Route::ok("text/plain", "late").held(&held)),
        (
            "/slow",
            Route::ok("text/plain", "x".repeat(4_000))
                .with_header("Cache-Control", "max-age=600")
                .with_pause_in_body(2_000, Duration::from_millis(100)),
        ),
        ("/text", Route::ok("text/plain", "hello")),
    ]);
    let told = report(&server.url("/"));
    held.open();
    let requests = server.requests();
    let slow = requests.iter().filter(|r| r.target == "/slow?opaque");
    assert_eq!(slow.count(), 1, "the second is the HTTP cache's");
    assert_eq!(
        told.lines().collect::<Vec<_>>(),
        [
            "fetch, aborted: fetch hidden 0,0,0 0 - - -",
            "AbortError",
            "fetch, aborted before: none",
            "fetch, unread: fetch timed 305,5,5 200 - http/1.1 text/plain",
            "fetch, let go of: fetch timed 305,5,5 200 - http/1.1 text/plain",
            "fetch, cancelled: fetch timed 300,0,0 0 - http/1.1 -",
            "fetch, opaque, half: none",
            "fetch, opaque: fetch hidden 0,0,0 0 - - -",
            "took true",
            "fetch, aborted in its body: fetch timed 300,0,0 0 - http/1.1 -",
            "fetch, broken: fetch timed 308,8,0 200 - http/1.1 text/plain",
            "fetch, unreachable: fetch hidden 0,0,0 0 - - -",
            "xhr, aborted: xmlhttprequest hidden 0,0,0 0 - - -",
            "xhr, aborted in its body: xmlhttprequest timed 300,0,0 0 - http/1.1 -",
            "xhr, timed out: xmlhttprequest hidden 0,0,0 0 - - -",
            "xhr, broken: xmlhttprequest timed 308,8,0 200 - http/1.1 text/plain",
            "xhr, unreachable: xmlhttprequest hidden 0,0,0 0 - - -",
            "sync xhr, unreachable: xmlhttprequest hidden 0,0,0 0 - - -",
            "img, another src: img hidden 0,0,0 0 - - -",
            "img, unreachable: img hidden 0,0,0 0 - - -",
            "audio, missing: audio timed 300,0,0 0 - http/1.1 -",
            "audio, another src: audio hidden 0,0,0 0 - - -",
            "audio, another src in its body: audio timed 300,0,0 0 - http/1.1 -",
        ]
    );
}

/// What a document's policy refuses is over as it began; but a `fetch()` and a
/// beacon, whose policy Chrome asks before there is a load, have no entry. One
/// refused where its redirect leads took as long as it did.
#[test]
fn a_refused_load_is_over_as_it_began() {
    let head = r#"<meta http-equiv=Content-Security-Policy
content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; connect-src http://127.0.0.1:*/start">
<style>@font-face { font-family: a; src: url(/font) } p { font-family: a; background: url(/background) }</style>"#;
    let body = r#"
add('p', {}).element.textContent = 'x';
add('img', { src: '/image' });
add('script', { src: '/script' });
add('script', { type: 'module', src: '/module' });
add('link', { rel: 'stylesheet', href: '/sheet' });
const xhr = new XMLHttpRequest();
xhr.open('GET', '/xhr');
const failed = new Promise(r => xhr.onerror = () => { log.push('in its listener ' + told('/xhr')); r(); });
xhr.send();
await failed;
const sync = new XMLHttpRequest();
sync.open('GET', '/sync', false);
try { sync.send(); } catch { log.push('after it threw ' + told('/sync')); }
navigator.sendBeacon('/beacon');
await fetch('/fetch').catch(() => 0);
await fetch('/start').catch(() => 0);
await until(() => ['/image', '/script', '/module', '/sheet', '/font', '/background'].every(p => of(p).length));
await new Promise(r => setTimeout(r, 50));
const all = performance.getEntriesByType('resource')
  .map(e => path(e) + ' ' + tell(e) + (e.duration === 0 ? ' at once' : ' later')).sort();
log.push(...all);"#;
    let server = server(&[
        ("/", page(head, body)),
        (
            "/start",
            Route::redirect(302, "http://b.test:1/refused").with_delay(Duration::from_millis(20)),
        ),
    ]);
    assert_eq!(
        report(&server.url("/")).lines().collect::<Vec<_>>(),
        [
            "in its listener xmlhttprequest hidden 0,0,0 0 - - -",
            "after it threw xmlhttprequest hidden 0,0,0 0 - - -",
            "/background css hidden 0,0,0 0 - - - at once",
            "/font css hidden 0,0,0 0 - - - at once",
            "/image img hidden 0,0,0 0 - - - at once",
            "/module script hidden 0,0,0 0 - - - at once",
            "/script script hidden 0,0,0 0 - - - at once",
            "/sheet link hidden 0,0,0 0 - - - at once",
            "/start fetch hidden 0,0,0 0 - - - later",
            "/sync xmlhttprequest hidden 0,0,0 0 - - - at once",
            "/xhr xmlhttprequest hidden 0,0,0 0 - - - at once",
        ]
    );
}

/// Another origin's response tells the page when it started and ended, unless
/// its server says the page's origin may know the rest
/// (`Timing-Allow-Origin`), at each redirect too; what it is, if the page may
/// read it. A redirect's times are told then.
#[test]
fn another_origins_server_says_what_the_page_may_know() {
    let body = r#"
const OTHER = `http://b.test:${location.port}`;
const seen = async (what, p, options) => {
  await fetch(p, options).then(r => r.text()).catch(() => 0);
  log.push(what + ': ' + told(p.replace(OTHER, '')));
};
await seen('by CORS', OTHER + '/cors');
await seen('by CORS, allowed', OTHER + '/cors-allowed');
await seen('CORS says no', OTHER + '/allowed');
for (const p of ['/image', '/image-allowed']) {
  await add('img', { src: OTHER + p }).ended;
  log.push('no-cors ' + p + ': ' + told(p));
}
await seen('redirected', '/to-same');
const e = of('/to-same')[0];
log.push([e.redirectStart === e.startTime, e.redirectEnd >= e.redirectStart + 15,
          e.fetchStart >= e.redirectEnd].join(' '));
await seen('redirected to another', '/to-cors');
await seen('redirected to another, allowed', '/to-allowed');
await seen('redirected by another', OTHER + '/back');
await seen('not followed', '/to-same?manual', { redirect: 'manual' });
await seen('not allowed', '/to-same?error', { redirect: 'error' });
const sync = new XMLHttpRequest();
sync.open('GET', '/to-same?sync', false);
sync.send();
const s = of('/to-same?sync')[0];
log.push('sync: ' + tell(s) + ' ' + (s.redirectEnd >= s.redirectStart + 15 && s.fetchStart >= s.redirectEnd));"#;
    let cors = |route: Route| route.with_header("Access-Control-Allow-Origin", "*");
    let allowed = |route: Route| route.with_header("Timing-Allow-Origin", "*");
    let text = || Route::ok("text/plain", "hello");
    let slow = |to: &str| Route::redirect(302, to).with_delay(Duration::from_millis(20));
    let server = server(&[
        ("/", page("", body)),
        ("/allowed", allowed(text())),
        ("/back", cors(Route::redirect(302, "/cors-allowed"))),
        ("/cors", cors(text())),
        ("/cors-allowed", allowed(cors(text()))),
        ("/image", png()),
        ("/image-allowed", allowed(png())),
        ("/text", text()),
        ("/to-same", slow("/text")),
    ]);
    let other = |path: &str| server.url_for_host("b.test", path);
    server.serve("/to-cors", slow(&other("/cors")));
    server.serve("/to-allowed", slow(&other("/cors-allowed")));
    let png = PNG.len();
    assert_eq!(
        report(&server.url_for_host("a.test", "/"))
            .lines()
            .collect::<Vec<_>>(),
        [
            "by CORS: fetch hidden 0,0,0 200 - - text/plain".to_owned(),
            "by CORS, allowed: fetch timed 305,5,5 200 - http/1.1 text/plain".to_owned(),
            "CORS says no: fetch hidden 0,0,0 0 - - -".to_owned(),
            "no-cors /image: img hidden 0,0,0 0 - - -".to_owned(),
            format!(
                "no-cors /image-allowed: img timed {},{png},{png} 0 - http/1.1 -",
                png + 300
            ),
            "redirected: fetch timed 305,5,5 200 - http/1.1 text/plain".to_owned(),
            "true true true".to_owned(),
            "redirected to another: fetch hidden 0,0,0 200 - - text/plain".to_owned(),
            "redirected to another, allowed: fetch timed 305,5,5 200 - http/1.1 text/plain"
                .to_owned(),
            "redirected by another: fetch hidden 0,0,0 200 - - text/plain".to_owned(),
            "not followed: fetch hidden 0,0,0 0 - - -".to_owned(),
            "not allowed: fetch hidden 0,0,0 0 - - -".to_owned(),
            "sync: xmlhttprequest timed 305,5,5 200 - http/1.1 text/plain true".to_owned(),
        ]
    );
}

/// A response of the HTTP cache's took nothing on the wire, or a head if its
/// server was asked; how long it is stored is told of either.
#[test]
fn a_cached_response_says_so() {
    let body = r#"
for (const p of ['/fresh', '/asked'])
  for (let i = 0; i < 2; i++) await fetch(p).then(r => r.text());
log.push(told('/fresh'), told('/asked'));"#;
    let server = server(&[
        ("/", page("", body)),
        (
            "/asked",
            Route::ok("text/plain", "hello")
                .with_header("ETag", "\"a\"")
                .with_header("Cache-Control", "no-cache")
                .revalidated(),
        ),
        (
            "/fresh",
            Route::ok("text/plain", HELLOS)
                .with_header("Content-Encoding", "gzip")
                .with_header("Cache-Control", "max-age=600"),
        ),
    ]);
    assert_eq!(
        report(&server.url("/")).lines().collect::<Vec<_>>(),
        [
            "fetch timed 329,29,36 200 - http/1.1 text/plain + \
             fetch timed 0,29,36 200 cache - text/plain",
            "fetch timed 305,5,5 200 - http/1.1 text/plain + \
             fetch timed 300,5,5 200 cache - text/plain",
        ]
    );
}

/// An image and a font that another document of the origin loaded, or is
/// loading, are found in the renderer: each document that does is told once,
/// from when it asked to when it had it, as of one of the cache's; what the
/// server hides stays so.
#[test]
fn what_another_document_loaded_is_told_of_once() {
    let gates = [Gate::new(), Gate::new()];
    let body = r#"
const frame = async html => {
  const { element, ended } = add('iframe', { srcdoc: html });
  await ended;
  return element.contentWindow;
};
const OTHER = `http://b.test:${location.port}`;
const font = p => `<style>@font-face { font-family: a; src: url(${p}) } p { font-family: a }</style><p>x</p>`;
const images = ['/a.png', OTHER + '/hidden.png', '/no.png'];
await Promise.all(images.map(src => add('img', { src }).ended));
document.body.insertAdjacentHTML('beforeend', font('/a.ttf'));
await until(() => of('/a.ttf').length);
log.push('own: ' + told('/a.png') + ' / ' + told('/a.ttf'));
await document.fonts.ready;
// Asked for once its clock has moved: at 0, as coarse as it is, the times
// would look hidden.
const html = '<script>while (performance.now() < 1) {}<\/script>' +
  images.map(src => `<img src="${src}">`).join('') +
  '<input type=image src=/a.png><p style="background: url(/a.png)">' + font('/a.ttf');
const other = await frame(html);
await until(() => of('/a.png', other).length && of('/a.ttf', other).length);
other.document.body.insertAdjacentHTML('beforeend', font('/a.ttf').replaceAll(': a', ': c'));
await until(() => [...other.document.fonts].filter(f => f.status === 'loaded').length === 2);
const once = e => e.duration === 0 ? ' at once' : ' later';
for (const p of ['/a.png', '/hidden.png', '/a.ttf'])
  log.push('found ' + p + ': ' + of(p, other).map(e => tell(e) + once(e)).join(' + '));

add('img', { src: '/held.png' });
document.body.insertAdjacentHTML('beforeend', font('/held.ttf').replaceAll(': a', ': b'));
await fetch('/started');
const { element } = add('iframe', { srcdoc: '<img src=/held.png><img src=/held.png>' + font('/held.ttf') });
await until(() => element.contentDocument.images.length === 2 && element.contentDocument.querySelector('p')?.offsetHeight);
log.push('waiting: ' + told('/held.png', element.contentWindow));
await fetch('/open');
await until(() => of('/held.png', element.contentWindow).length && of('/held.ttf', element.contentWindow).length);
for (const p of ['/held.png', '/held.ttf'])
  log.push('joined ' + p + ': ' + of(p, element.contentWindow).map(e => tell(e) + once(e)).join(' + '));"#;
    let server = server(&[
        ("/", page("", body)),
        ("/a.png", png()),
        ("/a.ttf", Route::ok("font/ttf", AHEM)),
        ("/held.png", png().held(&gates[0])),
        ("/held.ttf", Route::ok("font/ttf", AHEM).held(&gates[1])),
        ("/hidden.png", png()),
        ("/open", Route::ok("text/plain", "")),
        ("/started", Route::ok("text/plain", "")),
    ]);
    let url = server.url_for_host("a.test", "/");
    let told = opening(&server, &url, "/open", &gates);
    let (png, ttf) = (PNG.len(), AHEM.len());
    assert_eq!(
        told.lines().collect::<Vec<_>>(),
        [
            format!(
                "own: img timed {},{png},{png} 200 - http/1.1 image/png / \
                 css timed {},{ttf},{ttf} 200 - http/1.1 -",
                png + 300,
                ttf + 300
            ),
            format!("found /a.png: img timed 0,{png},{png} 200 cache - image/png at once"),
            "found /hidden.png: img hidden 0,0,0 0 - - - at once".to_owned(),
            format!("found /a.ttf: css timed 0,{ttf},{ttf} 200 cache - - at once"),
            "waiting: none".to_owned(),
            format!("joined /held.png: img timed 0,{png},{png} 200 cache - image/png later"),
            format!("joined /held.ttf: css timed 0,{ttf},{ttf} 200 cache - - later"),
        ]
    );
}

/// What the page at `url` reports, `gates` opened once `server` was asked for
/// `path`.
fn opening(server: &TestServer, url: &str, path: &str, gates: &[Gate]) -> String {
    std::thread::scope(|scope| {
        let reported = scope.spawn(|| report(url));
        while !reported.is_finished() {
            if server
                .requests()
                .iter()
                .any(|request| request.target == path)
            {
                gates.iter().for_each(Gate::open);
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        reported.join().expect("the page reports")
    })
}

/// What a stylesheet that script may not read asks for isn't told of, whatever
/// its server allows; what one that it may read, by CORS, does, is.
#[test]
fn what_an_unreadable_sheet_asks_for_is_not_told() {
    let body = r#"
const OTHER = `http://b.test:${location.port}`;
document.body.innerHTML = '<p class=a>x</p><p class=b>x</p>';
await add('link', { rel: 'stylesheet', href: OTHER + '/opaque.css' }, document.head).ended;
await add('link', { rel: 'stylesheet', crossorigin: '', href: OTHER + '/cors.css' }, document.head).ended;
await until(() => ['/cors.png', '/cors.ttf'].every(p => of(p).length));
await fetch('/asked').then(r => r.text());
await new Promise(r => setTimeout(r, 50));
log.push(...performance.getEntriesByType('resource').map(e => path(e) + ' ' + e.initiatorType).sort());"#;
    let allowed = |route: Route| {
        route
            .with_header("Access-Control-Allow-Origin", "*")
            .with_header("Timing-Allow-Origin", "*")
    };
    let sheet = |class: &str, name: &str| {
        Route::ok(
            "text/css",
            format!(
                "@font-face {{ font-family: {name}; src: url({name}.ttf) }}
                 .{class} {{ font-family: {name}; background: url({name}.png) }}"
            ),
        )
    };
    let server = server(&[
        ("/", page("", body)),
        ("/cors.css", allowed(sheet("b", "cors"))),
        ("/cors.png", allowed(png())),
        ("/cors.ttf", allowed(Route::ok("font/ttf", AHEM))),
        (
            "/opaque.css",
            sheet("a", "opaque").with_header("Timing-Allow-Origin", "*"),
        ),
        ("/opaque.png", allowed(png())),
        ("/opaque.ttf", allowed(Route::ok("font/ttf", AHEM))),
    ]);
    // The page asks for this once it has what it is told of; it isn't told of
    // the others, so the server says whether they came.
    server.serve("/asked", Route::ok("text/plain", ""));
    let told = report(&server.url_for_host("a.test", "/"));
    assert_eq!(
        told.lines().collect::<Vec<_>>(),
        [
            "/asked fetch",
            "/cors.css link",
            "/cors.png css",
            "/cors.ttf css",
            "/opaque.css link",
        ]
    );
    for path in ["/opaque.png", "/opaque.ttf"] {
        assert!(
            server
                .requests()
                .iter()
                .any(|request| request.target == path),
            "{path} was asked for"
        );
    }
}

/// Whether nothing was rendered till it came: a sheet of the head's that
/// applies, though the parser was past it when it was asked for, a script that
/// the parser waited for there.
#[test]
fn what_blocked_rendering_says_so() {
    let head = r#"<link rel=stylesheet href=/head.css>
<link rel=stylesheet href=/print.css media=print>
<script src=/head.js></script>
<script src=/deferred.js defer></script>
<script src=/async.js async></script>
<script type=module src=/module.js></script>
<script>
const link = document.createElement('link');
link.rel = 'stylesheet';
link.href = '/inserted.css';
document.head.append(link);
</script>
<body><link rel=stylesheet href=/body.css><script src=/body.js></script>"#;
    let body = r#"
await until(() => performance.getEntriesByType('resource').length === 9);
log.push(...performance.getEntriesByType('resource').map(e => path(e) + ' ' + e.renderBlockingStatus).sort());"#;
    let css = || Route::ok("text/css", "p {}");
    let short = r#"<!doctype html><link rel=stylesheet href=/short.css><body>
<link rel=stylesheet href=/body.css>"#;
    let framed = format!(
        r#"{body}
const {{ element, ended }} = add('iframe', {{ src: '/short' }});
await ended;
const entries = element.contentWindow.performance.getEntriesByType('resource');
log.push(...entries.map(e => 'short: ' + path(e) + ' ' + e.renderBlockingStatus).sort());"#
    );
    let server = server(&[
        ("/", page(head, &framed)),
        ("/short", Route::ok("text/html", short)),
        ("/short.css", css()),
        ("/async.js", script("")),
        ("/body.css", css()),
        ("/body.js", script("")),
        ("/deferred.js", script("")),
        ("/head.css", css()),
        ("/head.js", script("")),
        ("/inserted.css", css()),
        ("/module.js", script("")),
        ("/print.css", css()),
    ]);
    assert_eq!(
        report(&server.url("/")).lines().collect::<Vec<_>>(),
        [
            "/async.js non-blocking",
            "/body.css non-blocking",
            "/body.js non-blocking",
            "/deferred.js non-blocking",
            "/head.css blocking",
            "/head.js blocking",
            "/inserted.css non-blocking",
            "/module.js non-blocking",
            "/print.css non-blocking",
            "short: /body.css non-blocking",
            "short: /short.css blocking",
        ]
    );
}

/// The observers of `resource` are told too, `buffered` ones of those before,
/// though script reads `performance` only then; those of a document that has
/// gone aren't told to the next.
#[test]
fn observers_are_told_and_each_document_of_its_own() {
    let body = r#"
await add('img', { src: '/a.png' }).ended;
const seen = [];
await new Promise(r => new PerformanceObserver(list => {
  seen.push(...list.getEntries().map(path));
  if (seen.includes('/b.png')) r();
  else add('img', { src: '/b.png' });
}).observe({ type: 'resource', buffered: true }));
log.push(seen.join(' '));
const { element, ended } = add('iframe', { src: '/child' });
await ended;
const first = element.contentWindow.performance;
log.push('child: ' + first.getEntriesByType('resource').map(path).join(' '));
log.push('parent: ' + performance.getEntriesByType('resource').filter(e => path(e) === '/c.png').length);"#;
    let server = server(&[
        ("/", page("", body)),
        ("/a.png", png()),
        ("/b.png", png()),
        ("/c.png", png()),
        (
            "/child",
            Route::ok("text/html", "<!DOCTYPE html><img src=/c.png>"),
        ),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "/a.png /b.png\nchild: /c.png\nparent: 0"
    );
}

/// What a document was still loading as its frame went, or another came in its
/// place, ended then: its own `performance`, if script kept it, says so.
#[test]
fn a_document_that_went_is_told_what_ended_with_it() {
    let held = Gate::new();
    let body = r#"
const gone = async (how, go) => {
  const { element, ended } = add('iframe', { srcdoc: '<p>x' });
  await ended;
  const { contentWindow: inner, contentDocument: doc } = element;
  const own = inner.performance;
  inner.fetch('/held?' + how).catch(() => 0);
  doc.body.append(Object.assign(doc.createElement('img'), { src: '/held?' + how }));
  await new Promise(r => setTimeout(r));
  log.push(how + ', before: ' + own.getEntriesByType('resource').length);
  go(element);
  await until(() => own.getEntriesByType('resource').length === 2);
  log.push(how + ': ' + own.getEntriesByType('resource').map(tell).sort().join(' / '));
};
await gone('removed', element => element.remove());
await gone('navigated', element => element.srcdoc = 'other');
log.push('here: ' + performance.getEntriesByType('resource').length);"#;
    let server = server(&[
        ("/", page("", body)),
        ("/held", Route::ok("text/plain", "late").held(&held)),
    ]);
    let told = report(&server.url("/"));
    held.open();
    let ended = "fetch hidden 0,0,0 0 - - - / img hidden 0,0,0 0 - - -";
    assert_eq!(
        told,
        format!(
            "removed, before: 0\nremoved: {ended}\n\
             navigated, before: 0\nnavigated: {ended}\nhere: 0"
        )
    );
}

/// A worker's `performance` tells of what it loads, as a window's does, and the
/// page's of none of it: one that ran, or failed, by the next line of script or
/// before its listener.
#[test]
fn a_worker_is_told_of_what_it_loads() {
    let held = Gate::new();
    let refused = refused_port();
    let nowhere = format!("http://127.0.0.1:{}", refused.port());
    let work = r#"
const seen = (what, p) => log.push(what + ': ' + told(p));
const failing = f => { try { f(); log.push('ran'); } catch (e) { return e.name; } };
const OTHER = `http://b.test:${location.port}`;
importScripts('/imported.js');
log.push('told ' + imported);
failing(() => importScripts('/missing.js'));
seen('importScripts, missing', '/missing.js');
failing(() => importScripts('NOWHERE/import.js'));
seen('importScripts, unreachable', '/import.js');
importScripts('/to-import.js');
const moved = of('/to-import.js')[0];
log.push('importScripts, moved: ' + tell(moved) + ' ' + (moved.redirectEnd >= moved.redirectStart + 15 && moved.fetchStart >= moved.redirectEnd));

await fetch('/text').then(r => r.text());
seen('fetch', '/text');
await fetch('/text?whole', { integrity: 'sha256-LPJNul+wow4m6DsqxbninhsWHlwfp0JecwQzYpOLmCQ=' });
seen('fetch, checked', '/text?whole');
await fetch('/empty');
await until(() => of('/empty').length);
seen('fetch, empty', '/empty');
await fetch('/to-text').then(r => r.text());
const e = of('/to-text')[0];
log.push('fetch, moved: ' + tell(e) + ' ' + (e.redirectEnd >= e.redirectStart + 15 && e.fetchStart >= e.redirectEnd));
await fetch('/to-text?manual', { redirect: 'manual' });
seen('fetch, not followed', '/to-text?manual');
await fetch(OTHER + '/slow', { mode: 'no-cors' });
log.push('early ' + told('/slow'));
await until(() => of('/slow').length);
seen('fetch, opaque', '/slow');
log.push('took ' + (of('/slow')[0].duration >= 100));
const aborted = new AbortController();
const before = fetch('/held?fetch', { signal: aborted.signal }).catch(e => e.name);
aborted.abort();
seen('fetch, aborted', '/held?fetch');
log.push(await before);
const cancelled = await fetch('/half?cancel');
await cancelled.body.cancel();
seen('fetch, cancelled', '/half?cancel');
await fetch('/broken?fetch').then(r => r.text()).catch(() => 0);
seen('fetch, broken', '/broken?fetch');
await fetch('NOWHERE/fetch').catch(() => 0);
seen('fetch, unreachable', '/fetch');

const send = (url, sync, timeout = 0) => {
  const xhr = new XMLHttpRequest();
  xhr.open('GET', url, !sync);
  xhr.timeout = timeout;
  xhr.ended = new Promise(r => xhr.onloadend = () => { seen('xhr, in its listener', url.replace('NOWHERE', '')); r(); });
  xhr.send();
  return xhr;
};
await send('/xhr').ended;
await send('/broken?xhr').ended;
await send('NOWHERE/xhr-unreachable').ended;
await send('/held?late', false, 20).ended;
const parts = send('/half?xhr');
await new Promise(r => parts.onprogress = r);
parts.abort();
failing(() => send('/sync', true));
seen('sync xhr', '/sync');
failing(() => send('/held?sync', true, 20));
seen('sync xhr, timed out', '/held?sync');
failing(() => send('NOWHERE/sync-unreachable', true));
seen('sync xhr, unreachable', '/sync-unreachable');

await import('/module.js');
seen('import()', '/module.js');
seen('its import', '/dep.js');
await import('/missing-module.js').catch(() => 0);
seen('import(), missing', '/missing-module.js');"#
        .replace("NOWHERE", &nowhere);
    let body = format!(
        "{FROM}
const w = new Worker('/w.js');
log.push(...await from(w));
log.push('page: ' + performance.getEntriesByType('resource').map(path));"
    );
    let text = || Route::ok("text/plain", "hello");
    let late = |to: &str| Route::redirect(302, to).with_delay(Duration::from_millis(20));
    let long = "x".repeat(200_000);
    let server = server(&[
        ("/", page("", &body)),
        ("/broken", {
            let route = Route::new(200, "not gzip").with_header("Content-Encoding", "gzip");
            route.with_header("Content-Type", "text/plain")
        }),
        ("/dep.js", script("export {};")),
        ("/empty", Route::new(204, "")),
        (
            "/half",
            Route::ok("text/plain", long).with_pause_in_body(100_000, Duration::from_secs(20)),
        ),
        ("/held", text().held(&held)),
        (
            "/imported.js",
            script("self.imported ??= told('/imported.js');"),
        ),
        ("/module.js", script("import '/dep.js';")),
        (
            "/slow",
            Route::ok("text/plain", "x".repeat(4_000))
                .with_header("Timing-Allow-Origin", "*")
                .with_pause_in_body(2_000, Duration::from_millis(100)),
        ),
        ("/sync", text()),
        ("/text", text()),
        ("/to-import.js", late("/imported.js")),
        ("/to-text", late("/text")),
        ("/w.js", worker(&work)),
        ("/xhr", text()),
    ]);
    let told = report(&server.url("/"));
    held.open();
    assert_eq!(
        told.lines().collect::<Vec<_>>(),
        [
            "told other timed 339,39,39 200 - http/1.1 text/javascript",
            "importScripts, missing: other timed 309,9,9 404 - http/1.1 text/plain",
            "importScripts, unreachable: other hidden 0,0,0 0 - - -",
            "importScripts, moved: other timed 339,39,39 200 - http/1.1 text/javascript true",
            "fetch: fetch timed 305,5,5 200 - http/1.1 text/plain",
            "fetch, checked: fetch timed 305,5,5 200 - http/1.1 text/plain",
            "fetch, empty: fetch timed 300,0,0 204 - http/1.1 -",
            "fetch, moved: fetch timed 305,5,5 200 - http/1.1 text/plain true",
            "fetch, not followed: fetch hidden 0,0,0 0 - - -",
            "early none",
            "fetch, opaque: fetch timed 4300,4000,4000 0 - http/1.1 -",
            "took true",
            "fetch, aborted: fetch hidden 0,0,0 0 - - -",
            "AbortError",
            "fetch, cancelled: fetch timed 300,0,0 0 - http/1.1 -",
            "fetch, broken: fetch timed 308,8,0 200 - http/1.1 text/plain",
            "fetch, unreachable: fetch hidden 0,0,0 0 - - -",
            "xhr, in its listener: xmlhttprequest timed 305,5,5 200 - http/1.1 text/plain",
            "xhr, in its listener: xmlhttprequest timed 308,8,0 200 - http/1.1 text/plain",
            "xhr, in its listener: xmlhttprequest hidden 0,0,0 0 - - -",
            "xhr, in its listener: xmlhttprequest hidden 0,0,0 0 - - -",
            "xhr, in its listener: xmlhttprequest timed 300,0,0 0 - http/1.1 -",
            "xhr, in its listener: xmlhttprequest timed 305,5,5 200 - http/1.1 text/plain",
            "ran",
            "sync xhr: xmlhttprequest timed 305,5,5 200 - http/1.1 text/plain",
            "sync xhr, timed out: xmlhttprequest hidden 0,0,0 0 - - -",
            "sync xhr, unreachable: xmlhttprequest hidden 0,0,0 0 - - -",
            "import(): script timed 317,17,17 200 - http/1.1 text/javascript",
            "its import: script timed 310,10,10 200 - http/1.1 text/javascript",
            "import(), missing: script timed 309,9,9 404 - http/1.1 text/plain",
            "page: /w.js",
        ]
    );
}

/// The script of a dedicated worker, and what its module graph imports, are
/// told of to whoever made it, before the worker's first message; a script that
/// couldn't be had is not, nor one that is not of HTTP. A shared worker's are
/// told to nobody, but what it loads itself is to it.
#[test]
fn a_workers_script_is_told_of_to_whoever_made_it() {
    let body = format!(
        "{FROM}
const made = async (url, options) => {{
  const [first] = await from(new Worker(url, options));
  log.push(url.split(':')[0] + ' ' + first + ': ' + told(url));
}};
await made('/w.js');
log.push(of('/w.js')[0].serverTiming.map(t => t.name + t.duration).join());
await made('/moved.js');
log.push('moved ' + of('/moved.js')[0].redirectStart + ' ' + told('/w.js').split(' + ').length);
await made('/m.js', {{ type: 'module' }});
for (const p of ['/dep.js', '/data.json', '/to-dep.js']) log.push('  ' + p + ': ' + told(p));
const e = of('/to-dep.js')[0];
log.push('  moved ' + (e.redirectEnd >= e.redirectStart + 15 && e.fetchStart >= e.redirectEnd));
await made('/bad.js', {{ type: 'module' }});
log.push('  /missing.js: ' + told('/missing.js'));
await made('/missing.js?script');
await made('/other.js');
await made('data:text/javascript,postMessage([\"data\"])');
log.push('outer ' + await from(new Worker('/outer.js')) + ': ' + told('/inner.js'));
const shared = new SharedWorker('/shared.js', {{ type: 'module' }});
log.push('shared ' + (await from(shared.port)).join(', ') + ': ' + told('/shared.js') + ', ' + told('/shared-dep.js'));"
    );
    let late = |to: &str| Route::redirect(302, to).with_delay(Duration::from_millis(20));
    // Its message comes while it still runs.
    let ran = "postMessage(['ran', performance.getEntriesByType('resource').length]); \
               for (const t = performance.now(); performance.now() < t + 100;);";
    let module = format!(
        "import '/dep.js'; import '/to-dep.js'; \
         import d from '/data.json' with {{ type: 'json' }}; {ran}"
    );
    let server = server(&[
        ("/", page("", &body)),
        ("/bad.js", script("import '/missing.js';")),
        ("/data.json", Route::ok("application/json", "{}")),
        ("/dep.js", script("export {};")),
        ("/inner.js", script("postMessage(['inner']);")),
        ("/m.js", script(&module)),
        ("/moved.js", late("/w.js")),
        ("/other.js", Route::redirect(302, "http://b.test:1/w.js")),
        (
            "/outer.js",
            worker(&format!(
                "{FROM}
const [inner] = await from(new Worker('/inner.js'));
log.push(inner + ' ' + told('/inner.js'));"
            )),
        ),
        (
            "/shared.js",
            script(
                "import '/shared-dep.js'; \
                 onconnect = async ({ ports: [port] }) => { \
                   await fetch('/text').then(r => r.text()); \
                   port.postMessage(performance.getEntriesByType('resource') \
                     .map(e => new URL(e.name).pathname + ' ' + e.initiatorType)); \
                 };",
            ),
        ),
        ("/shared-dep.js", script("export {};")),
        ("/text", Route::ok("text/plain", "hello")),
        ("/to-dep.js", late("/dep.js")),
        (
            "/w.js",
            script(ran).with_header("Server-Timing", "render;dur=3"),
        ),
    ]);
    let (ran, module) = (ran.len(), module.len());
    assert_eq!(
        report(&server.url("/")).lines().collect::<Vec<_>>(),
        [
            format!(
                "/w.js ran: other timed {},{ran},{ran} 200 - http/1.1 text/javascript",
                ran + 300
            ),
            "render3".to_owned(),
            format!(
                "/moved.js ran: other timed {},{ran},{ran} 200 - http/1.1 text/javascript",
                ran + 300
            ),
            "moved 0 1".to_owned(),
            format!(
                "/m.js ran: other timed {},{module},{module} 200 - http/1.1 text/javascript",
                module + 300
            ),
            "  /dep.js: script timed 310,10,10 200 - http/1.1 text/javascript".to_owned(),
            "  /data.json: script timed 302,2,2 200 - http/1.1 application/json".to_owned(),
            "  /to-dep.js: script timed 310,10,10 200 - http/1.1 text/javascript".to_owned(),
            "  moved true".to_owned(),
            "/bad.js error: other timed 321,21,21 200 - http/1.1 text/javascript".to_owned(),
            "  /missing.js: script timed 309,9,9 404 - http/1.1 text/plain".to_owned(),
            "/missing.js?script error: none".to_owned(),
            "/other.js error: none".to_owned(),
            "data data: none".to_owned(),
            "outer inner other timed 323,23,23 200 - http/1.1 text/javascript: none".to_owned(),
            "shared /text fetch: none, none".to_owned(),
        ]
    );
}

/// What a worker's own policy refuses is over as it began, as a document's is
/// (`a_refused_load_is_over_as_it_began`): but a `fetch()` and an
/// `importScripts()`, whose policy is asked before there is a load, have no
/// entry. A static import that its creator's policy refuses is its creator's.
#[test]
fn a_workers_refused_load_is_over_as_it_began() {
    let work = r#"
const xhr = new XMLHttpRequest();
xhr.open('GET', '/xhr');
const failed = new Promise(r => xhr.onerror = r);
xhr.send();
await failed;
const sync = new XMLHttpRequest();
sync.open('GET', '/sync', false);
try { sync.send(); } catch { log.push('after it threw ' + told('/sync')); }
await fetch('/fetch').catch(() => 0);
try { importScripts('/import.js'); } catch {}
await import('/module.js').catch(() => 0);
const source = new EventSource('/events');
await new Promise(r => source.onerror = r);
log.push(...performance.getEntriesByType('resource')
  .map(e => path(e) + ' ' + tell(e) + (e.duration === 0 ? ' at once' : ' later')).sort());"#;
    let body = format!(
        "{FROM}
log.push(...await from(new Worker('/w.js')));
log.push(await from(new Worker('/m.js', {{ type: 'module' }})) + ' ' + of('/refused.js').map(e => tell(e) + ' ' + e.duration));"
    );
    let server = server(&[
        (
            "/",
            page("", &body).with_header("Content-Security-Policy", "worker-src 'self'"),
        ),
        ("/m.js", script("import 'http://b.test:1/refused.js';")),
        (
            "/w.js",
            worker(work).with_header("Content-Security-Policy", "default-src 'none'"),
        ),
    ]);
    assert_eq!(
        report(&server.url("/")).lines().collect::<Vec<_>>(),
        [
            "after it threw xmlhttprequest hidden 0,0,0 0 - - -",
            "/events other hidden 0,0,0 0 - - - at once",
            "/module.js script hidden 0,0,0 0 - - - at once",
            "/sync xmlhttprequest hidden 0,0,0 0 - - - at once",
            "/xhr xmlhttprequest hidden 0,0,0 0 - - - at once",
            "error script hidden 0,0,0 0 - - - 0",
        ]
    );
}

/// Each connection of an `EventSource`, a page's or a worker's, is told of once
/// it is over: with what came of it if its server ended it, as a load that was
/// given up if the script closed it, or the response wasn't one it takes.
#[test]
fn each_connection_of_an_event_source_is_told_of() {
    let held = Gate::new();
    let refused = refused_port();
    let nowhere = format!("http://127.0.0.1:{}", refused.port());
    let work = r#"
const OTHER = `http://b.test:${location.port}`;
const event = (source, type) => new Promise(r => source.addEventListener(type, r, { once: true }));
const again = new EventSource('/ends');
await event(again, 'message');
await event(again, 'error');
log.push('ended: ' + told('/ends') + ' ' + of('/ends')[0].redirectEnd);
await event(again, 'open');
await event(again, 'error');
again.close();
log.push('and again: ' + of('/ends').length);
const open = new EventSource('/open');
await event(open, 'message');
log.push('open: ' + told('/open'));
open.close();
await until(() => of('/open').length);
log.push('closed: ' + told('/open'));
const early = new EventSource('/held');
early.close();
await until(() => of('/held').length);
log.push('closed before it opened: ' + told('/held'));
for (const [what, url] of [['missing', '/missing'], ['not one', '/text'], ['unreachable', 'NOWHERE/events'],
                           ['no CORS', OTHER + '/ends?no'], ['CORS', OTHER + '/cors'], ['moved', '/to-ends']]) {
  const source = new EventSource(url);
  await event(source, 'error');
  source.close();
  const p = url.replace(OTHER, '').replace('NOWHERE', '');
  await until(() => of(p).length);
  log.push(what + ': ' + told(p));
}
const e = of('/to-ends')[0];
log.push([e.redirectStart === e.startTime, e.redirectEnd >= e.redirectStart + 15, e.fetchStart === e.redirectEnd].join(' '));"#
        .replace("NOWHERE", &nowhere);
    let events = || Route::ok("text/event-stream", "retry: 20\ndata: x\n\n");
    let server = server(&[
        ("/", page("", &work)),
        (
            "/cors",
            events().with_header("Access-Control-Allow-Origin", "*"),
        ),
        ("/ends", events()),
        ("/held", events().held(&held)),
        (
            "/open",
            Route::ok("text/event-stream", "data: x\n\ndata: y\n\n")
                .with_pause_in_body(9, Duration::from_secs(20)),
        ),
        ("/text", Route::ok("text/plain", "hello")),
        (
            "/to-ends",
            Route::redirect(302, "/ends").with_delay(Duration::from_millis(20)),
        ),
        ("/w.js", worker(&work)),
        (
            "/worker",
            page(
                "",
                &format!("{FROM} log.push(...await from(new Worker('/w.js')));"),
            ),
        ),
    ]);
    // Neither has to wait for the other.
    let told = std::thread::scope(|scope| {
        ["/", "/worker"]
            .map(|path| {
                let url = server.url(path);
                scope.spawn(move || report(&url))
            })
            .map(|reported| reported.join().expect("the page reports"))
    });
    held.open();
    for told in told {
        assert_eq!(
            told.lines().collect::<Vec<_>>(),
            [
                "ended: other timed 319,19,19 200 - http/1.1 text/event-stream 0",
                "and again: 2",
                "open: none",
                "closed: other timed 300,0,0 0 - http/1.1 -",
                "closed before it opened: other hidden 0,0,0 0 - - -",
                "missing: other timed 300,0,0 0 - http/1.1 -",
                "not one: other timed 300,0,0 0 - http/1.1 -",
                "unreachable: other hidden 0,0,0 0 - - -",
                "no CORS: other hidden 0,0,0 0 - - -",
                "CORS: other hidden 0,0,0 200 - - text/event-stream",
                "moved: other timed 319,19,19 200 - http/1.1 text/event-stream",
                "true true true",
            ]
        );
    }
}

/// What a server says it measured (`Server-Timing`), of the page, of what it
/// asked for, of what the HTTP cache kept, and of what another origin's server
/// lets it know the times of.
#[test]
fn a_server_says_what_it_measured() {
    let body = r#"
const OTHER = `http://b.test:${location.port}`;
const measured = e => e.serverTiming.map(t => [t.name, t.duration, t.description].join('/')).join() || 'nothing';
log.push('page: ' + measured(performance.getEntriesByType('navigation')[0]));
for (const p of ['/kept', '/kept']) await fetch(p).then(r => r.text());
log.push('kept: ' + of('/kept').map(measured).join(' + '));
const half = await fetch('/half');
await half.body.cancel();
log.push('cancelled: ' + of('/half').map(measured));
for (const p of ['/hidden', '/allowed']) {
  await fetch(OTHER + p).then(r => r.text());
  log.push(p + ': ' + of(p).map(measured));
}"#;
    let text = || Route::ok("text/plain", "hello");
    let cors = |route: Route| route.with_header("Access-Control-Allow-Origin", "*");
    let server = server(&[
        (
            "/",
            page("", body)
                .with_header("Server-Timing", "render;dur=12.5")
                .with_header("Server-Timing", "db;desc=\"two queries\""),
        ),
        (
            "/allowed",
            cors(text())
                .with_header("Timing-Allow-Origin", "*")
                .with_header("Server-Timing", "a"),
        ),
        (
            "/half",
            Route::ok("text/plain", "x".repeat(200_000))
                .with_header("Server-Timing", "b;dur=1")
                .with_pause_in_body(100_000, Duration::from_secs(20)),
        ),
        ("/hidden", cors(text()).with_header("Server-Timing", "c")),
        (
            "/kept",
            text()
                .with_header("Cache-Control", "max-age=600")
                .with_header("Server-Timing", "d;dur=2"),
        ),
    ]);
    assert_eq!(
        report(&server.url_for_host("a.test", "/"))
            .lines()
            .collect::<Vec<_>>(),
        [
            "page: render/12.5/,db/0/two queries",
            "kept: d/2/ + d/2/",
            "cancelled: b/1/",
            "/hidden: nothing",
            "/allowed: a/0/",
        ]
    );
}

/// What the pages with iframes share: `frame(src, set)` adds one, whose `loads`
/// has what the page's entries said of `src` at each of its `load`s.
const FRAMES: &str = r#"
const SAME_SITE = `http://sub.a.test:${location.port}`, OTHER = `http://b.test:${location.port}`;
const bare = src => src.replace(/^http:\/\/[^/]+/, '');
const frame = (src, set = {}) => {
  const element = document.createElement('iframe');
  for (const [key, value] of Object.entries(set)) element.setAttribute(key, value);
  element.loads = [];
  element.onload = () => element.loads.push(told(bare(element.getAttribute('src') ?? '')));
  if (src !== undefined) element.src = src;
  document.body.append(element);
  return element;
};
const loaded = (element, times = 1) => until(() => element.loads.length >= times);
const all = () => performance.getEntriesByType('resource')
  .filter(e => e.initiatorType === 'iframe').map(e => path(e) + ' ' + times(e))
  .sort().join(' + ') || 'none';
const clear = () => performance.clearResourceTimings();
"#;

fn page_with_frames(head: &str, body: &str) -> Route {
    page(head, &format!("{FRAMES}{body}"))
}

/// An iframe's document is in its page's `performance` by the iframe's `load`,
/// wherever it was loaded: all of it, if it is the page's own server's; all but
/// what it is, if another's lets the page's origin know; else when it started
/// and that it is over.
#[test]
fn an_iframes_document_is_told_of_as_far_as_its_server_lets_it() {
    let body = r#"
for (const [src, set] of [
  ['/html'], ['/missing'], ['/html#there'], ['/html', { sandbox: '' }], ['/to-same'],
  [SAME_SITE + '/html'], [SAME_SITE + '/allowed'], [OTHER + '/html'], [OTHER + '/allowed'],
  [OTHER + '/allowed', { sandbox: 'allow-scripts' }],
  ['/to-other'], ['/to-other-allowed'], [OTHER + '/back'], [OTHER + '/back-allowed'],
]) {
  const element = frame(src, set);
  await loaded(element);
  const after = told(bare(src));
  const measured = of(bare(src)).flatMap(e => e.serverTiming.map(m => m.name)).join();
  log.push(src.replace(SAME_SITE, 'same-site ').replace(OTHER, 'other ') + ': '
           + element.loads.join(' then ') + (after === element.loads[0] ? '' : ' then ' + after)
           + ' ' + (measured || '-'));
  element.remove();
  clear();
}
const before = performance.now();
const slow = frame('/slow');
const asked = performance.now();
await loaded(slow);
const [e] = of('/slow');
log.push([e.startTime >= before && e.startTime <= asked, e.responseStart >= e.startTime + 20,
          e.responseEnd >= e.responseStart + 20, e.responseEnd <= performance.now()].join(' '));
clear();
const since = performance.now();
await loaded(frame(OTHER + '/slow'));
const [hidden] = of('/slow');
log.push([hidden.startTime >= since, hidden.duration >= 40,
          hidden.responseEnd <= performance.now()].join(' '));
clear();
const redirected = frame('/to-same');
await loaded(redirected);
const [r] = of('/to-same');
log.push([r.redirectStart === r.startTime, r.redirectEnd >= r.redirectStart + 15,
          r.fetchStart >= r.redirectEnd].join(' '));"#;
    let html = |text: &str| Route::ok("text/html", text).with_header("Server-Timing", "m");
    let allowed = |route: Route| route.with_header("Timing-Allow-Origin", "*");
    let slow = |to: &str| Route::redirect(302, to).with_delay(Duration::from_millis(20));
    let server = server(&[
        ("/", page_with_frames("", body)),
        ("/allowed", allowed(html("hello"))),
        ("/html", html("hello")),
        (
            "/slow",
            html(&"x".repeat(100_000))
                .with_delay(Duration::from_millis(25))
                .with_pause_in_body(50_000, Duration::from_millis(25)),
        ),
        ("/to-same", slow("/html")),
    ]);
    let (page, other) = ("a.test", "b.test");
    for (from, to) in [
        ("/to-other", server.url_for_host(other, "/html")),
        ("/to-other-allowed", server.url_for_host(other, "/allowed")),
        ("/back", server.url_for_host(page, "/allowed")),
    ] {
        server.serve(from, slow(&to));
    }
    let back = slow(&server.url_for_host(page, "/allowed"));
    server.serve("/back-allowed", allowed(back));
    let own = "iframe timed 305,5,5 200 - http/1.1 text/html m";
    let let_know = "iframe timed 305,5,5 0 - http/1.1 - m";
    let hidden = "iframe hidden 0,0,0 0 - - - -";
    assert_eq!(
        report(&server.url_for_host(page, "/"))
            .lines()
            .collect::<Vec<_>>(),
        [
            format!("/html: {own}"),
            "/missing: iframe timed 309,9,9 404 - http/1.1 text/plain -".to_owned(),
            format!("/html#there: {own}"),
            format!("/html: {own}"),
            format!("/to-same: {own}"),
            format!("same-site /html: {hidden}"),
            format!("same-site /allowed: {let_know}"),
            format!("other /html: {hidden}"),
            format!("other /allowed: {let_know}"),
            format!("other /allowed: {let_know}"),
            format!("/to-other: {hidden}"),
            format!("/to-other-allowed: {let_know}"),
            format!("other /back: {hidden}"),
            format!("other /back-allowed: {let_know}"),
            "true true true true".to_owned(),
            "true true true".to_owned(),
            "true true true".to_owned(),
        ]
    );
}

/// One whose document was refused, or never came, is told of with its `load`
/// as well, though of the page's own server: when it started, and that it is
/// over. One that shows nothing fires none, and is told of if it was answered;
/// not one that is no load over HTTP, or broke off.
#[test]
fn an_iframe_that_shows_no_document_is_told_of_if_it_was_loaded() {
    let refused = refused_port();
    let body = r#"
for (const src of [REFUSED, '/framed-by-nobody', '/no-ancestors', OTHER + '/refused-by-policy',
                   '/to-refused']) {
  const element = frame(src);
  await loaded(element);
  log.push(src.replace(REFUSED, 'refused').replace(OTHER, 'other ') + ': ' + element.loads);
  element.remove();
  clear();
}
for (const src of ['/nothing', OTHER + '/nothing-allowed']) {
  const element = frame(src);
  await until(() => of(bare(src)).length);
  log.push(bare(src) + ': ' + told(bare(src)) + ' ' + element.loads.length);
  element.remove();
  clear();
}
const silent = [OTHER + '/nothing', '/short'].map(src => frame(src));
const local = ['data:text/html,x', URL.createObjectURL(new Blob(['x'], { type: 'text/html' })),
               'about:blank', undefined].map(src => frame(src));
local.push(frame(undefined, { srcdoc: 'x' }));
for (const element of local) await loaded(element);
await until(() => silent[1].contentDocument.readyState === 'complete');
const last = frame('/html');
await loaded(last);
log.push(all(), silent.map(element => element.loads.length).join());"#;
    let policy = "<meta http-equiv=Content-Security-Policy content=\"frame-src 'self' data: blob: \
                  http://b.test:PORT/nothing http://b.test:PORT/nothing-allowed REFUSED\">";
    let html = || Route::ok("text/html", "hello");
    let allowed = |route: Route| route.with_header("Timing-Allow-Origin", "*");
    let server = server(&[
        (
            "/framed-by-nobody",
            html().with_header("X-Frame-Options", "DENY"),
        ),
        ("/html", html()),
        (
            "/no-ancestors",
            html().with_header("Content-Security-Policy", "frame-ancestors 'none'"),
        ),
        ("/nothing", Route::new(204, "")),
        ("/nothing-allowed", allowed(Route::new(204, ""))),
        ("/refused-by-policy", allowed(html())),
        (
            "/short",
            html()
                .close_delimited()
                .with_header("Content-Length", "200"),
        ),
    ]);
    let refused = format!("http://a.test:{}/refused", refused.port());
    let port = server.url("/");
    let port = port.trim_end_matches('/').rsplit(':').next().unwrap();
    server.serve("/to-refused", Route::redirect(302, &refused));
    server.serve(
        "/",
        page_with_frames(
            &policy.replace("PORT", port).replace("REFUSED", &refused),
            &format!("const REFUSED = '{refused}';{body}"),
        ),
    );
    let hidden = "iframe hidden 0,0,0 0 - - -";
    assert_eq!(
        report(&server.url_for_host("a.test", "/"))
            .lines()
            .collect::<Vec<_>>(),
        [
            format!("refused: {hidden}"),
            format!("/framed-by-nobody: {hidden}"),
            format!("/no-ancestors: {hidden}"),
            format!("other /refused-by-policy: {hidden}"),
            format!("/to-refused: {hidden}"),
            "/nothing: iframe timed 300,0,0 204 - http/1.1 text/plain 0".to_owned(),
            "/nothing-allowed: iframe timed 300,0,0 0 - http/1.1 - 0".to_owned(),
            "/html timed".to_owned(),
            "0,0".to_owned(),
        ]
    );
}

/// Each time the page's `<iframe>` asks, by its `src`; not when its document
/// goes elsewhere, whoever makes it go, or the page's script sets its
/// `location`. What it asks for in place of what is still on its way is told of
/// alone, and nothing of what was on its way as it went.
#[test]
fn only_what_the_iframe_asks_for_is_told_of() {
    let body = r#"
const element = frame('/html?1');
await loaded(element);
element.src = '/html?2';
await loaded(element, 2);
element.src = '/html?2';
await loaded(element, 3);
log.push('src: ' + all());
clear();
element.contentWindow.location = '/html?3';
await loaded(element, 4);
element.contentWindow.location.reload();
await loaded(element, 5);
element.name = 'named';
const link = document.createElement('a');
link.href = '/html?4';
link.target = 'named';
document.body.append(link);
link.click();
await loaded(element, 6);
log.push('others: ' + all());
const both = [frame(OTHER + '/html?1'), frame('/html?2')];
for (const element of both) await loaded(element);
log.push('at once: ' + all());
clear();
const other = frame(OTHER + '/allowed?1');
await loaded(other);
other.src = OTHER + '/allowed?2';
await loaded(other, 2);
other.src = '/html?3';
await loaded(other, 3);
log.push('from another site: ' + all());
clear();
const goes = frame('/goes');
await until(() => goes.contentWindow.location.pathname === '/html'
                  && goes.contentDocument.readyState === 'complete' && goes.loads.length);
log.push('it goes itself: ' + all());
clear();
for (const [what, change] of [
  ['another', e => { e.src = '/html?5'; }],
  ['none', e => e.removeAttribute('src')],
  ['markup', e => { e.srcdoc = 'x'; }],
  ['data', e => { e.src = 'data:text/html,x'; }],
  ['script', e => { e.src = 'javascript:1'; }],
]) {
  const element = frame('/held?' + what);
  await fetch('/asked?' + what);
  change(element);
  await loaded(element);
  log.push('in place, ' + what + ': ' + all());
  element.remove();
  clear();
}
const removed = frame('/held?removed');
removed.remove();
document.body.append(removed);
removed.remove();
// Answered as the script is busy, and gone before that is heard of.
let gone;
do {
  gone?.remove();
  clear();
  gone = frame('/late');
  await new Promise(resolve => setTimeout(resolve));
} while (of('/late').length);
for (const since = performance.now(); performance.now() < since + 150;) {}
gone.remove();
const moved = frame('/html?moved');
const parent = document.createElement('p');
document.body.append(parent);
parent.append(moved);
await loaded(moved);
log.push('moved: ' + all());
clear();
frame('/held?stopped').contentWindow.stop();
const last = frame('/html?last');
await loaded(last);
log.push('stopped: ' + all());"#;
    let html = || Route::ok("text/html", "hello");
    let held = Gate::new();
    let server = server(&[
        ("/", page_with_frames("", body)),
        ("/allowed", html().with_header("Timing-Allow-Origin", "*")),
        ("/asked", Route::ok("text/plain", "")),
        (
            "/goes",
            Route::ok(
                "text/html",
                "<script>onload = () => { location = '/html?away'; }</script>",
            ),
        ),
        ("/held", html().held(&held)),
        ("/html", html()),
        ("/late", html().with_delay(Duration::from_millis(50))),
    ]);
    assert_eq!(
        report(&server.url_for_host("a.test", "/"))
            .lines()
            .collect::<Vec<_>>(),
        [
            "src: /html?1 timed + /html?2 timed + /html?2 timed",
            "others: none",
            "at once: /html?1 hidden + /html?2 timed",
            "from another site: /allowed?1 timed + /allowed?2 timed + /html?3 timed",
            "it goes itself: /goes timed",
            "in place, another: /html?5 timed",
            "in place, none: none",
            "in place, markup: none",
            "in place, data: none",
            "in place, script: none",
            "moved: /html?moved timed",
            "stopped: /html?last timed",
        ]
    );
    held.open();
}

/// An `<iframe>` sent to a fragment of the document it shows loads nothing; if
/// that is another origin's, whose URL the page mustn't learn, it is told of as
/// a load, as the `load` it fires says.
#[test]
fn a_fragment_of_another_origins_document_is_told_of_as_a_load() {
    let body = r#"
const own = frame('/html');
await loaded(own);
clear();
own.src = '/html#there';
await until(() => own.contentWindow.location.hash === '#there');
own.contentWindow.location.reload();
await loaded(own, 2);
log.push(all());
for (const origin of [SAME_SITE, OTHER]) {
  const element = frame(origin + '/html');
  await loaded(element);
  clear();
  element.src = origin + '/html#there';
  await loaded(element, 2);
  log.push(all());
}"#;
    let server = server(&[
        ("/", page_with_frames("", body)),
        ("/html", Route::ok("text/html", "hello")),
    ]);
    assert_eq!(
        report(&server.url_for_host("a.test", "/"))
            .lines()
            .collect::<Vec<_>>(),
        ["none", "/html#there hidden", "/html#there hidden",]
    );
}
