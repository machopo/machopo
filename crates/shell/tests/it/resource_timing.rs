//! Resource Timing in a whole browser: a `resource` entry for each load a
//! document asked for over HTTP, however it ended (its body read, broken off,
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
const of = (p, w = window) =>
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
const html = images.map(src => `<img src="${src}">`).join('') +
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
