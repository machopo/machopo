//! Sheets that `<style>`s and `<link>`s import (`@import`), loaded over
//! HTTP from a local test server: where their rules apply, what they block
//! while they load, their elements' `load` and `error`, what their requests
//! say, and which are never sent.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use gfx::Size;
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

fn css(css: &str) -> Route {
    Route::ok("text/css", css)
}

fn html(html: &str) -> Route {
    Route::ok("text/html; charset=utf-8", html)
}

/// What the page at `url` reports.
fn report(url: &str) -> String {
    headless::run_testharness(url, Duration::from_secs(30), Default::default())
        .expect("the page reports")
}

/// The paths asked of `server`, but for `/` and the icon, in order.
fn asked(server: &TestServer) -> Vec<String> {
    server
        .requests()
        .iter()
        .map(|request| request.target.clone())
        .filter(|target| target != "/" && target != "/favicon.ico")
        .collect()
}

/// Their rules are where their `@import`s are, whichever comes first; each
/// URL is against its own sheet's.
#[test]
fn rules_apply_in_the_order_of_their_imports() {
    let page = r#"<!DOCTYPE html>
<link rel="stylesheet" href="/css/main.css">
<style>
@import url(/css/style.css) layer(low);
#e { width: 5px }
</style>
<style>
@layer low { #f { width: 6px } }
</style>
<body><div id="a"></div><div id="b"></div><div id="c"></div><div id="d"></div>
<div id="e"></div><div id="f"></div>
<script>
onload = () => {
  const widths = [...document.querySelectorAll('div')].map(at => getComputedStyle(at).width);
  const main = document.styleSheets[0];
  const parts = main.cssRules[0].styleSheet;
  const base = parts.cssRules[0].styleSheet;
  const path = sheet => new URL(sheet.href).pathname;
  testRunner.reportHarnessResults([...widths, path(parts), path(base), base.cssRules.length,
      base.ownerRule.parentStyleSheet === parts, document.styleSheets.length].join(' '));
};
</script>"#;
    let server = server(&[
        ("/", html(page)),
        (
            "/css/main.css",
            css("@import 'parts/all.css'; @import 'late.css'; #a { width: 1px }"),
        ),
        (
            "/css/parts/all.css",
            css("@import '../base.css'; #a, #b { width: 20px }"),
        ),
        // The last to come, the first in order.
        (
            "/css/base.css",
            css("#a, #b, #c, #d { width: 4px } #c { width: 30px }")
                .with_delay(Duration::from_millis(500)),
        ),
        ("/css/late.css", css("#c { width: 3px }")),
        ("/css/style.css", css("#e, #f { width: 60px !important }")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "1px 20px 3px 4px 60px 60px /css/parts/all.css /css/base.css 2 true 3"
    );
}

/// What blocks: an `@import`, however deep, what its element's sheet would:
/// its page's rendering, and the scripts after it if the parser made the
/// element; nothing if the media of any `@import` it is under don't match.
/// Its page's `load` waits for each.
#[test]
fn an_import_blocks_what_its_elements_sheet_would() {
    let page = r#"<!DOCTYPE html>
<style>div { width: 1px }</style>
<script>
window.log = [];
window.w = id => getComputedStyle(document.getElementById(id)).width;
</script>
<style>@import '/slow.css'; @import '/print.css' print; @import '/narrow.css';</style>
<body><div id="a"></div><div id="b"></div><div id="c"></div>
<script>log.push(`style ${w('a')} ${w('b')}`);</script>
<link rel="stylesheet" href="/link.css">
<script>
log.push(`link ${w('b')}`);
const style = document.createElement('style');
style.textContent = "@import '/script.css';";
document.head.append(style);
</script>
<script>
log.push(`script ${w('c')}`);
onload = () => testRunner.reportHarnessResults([...log, `load ${w('c')}`].join(' / '));
</script>"#;
    let slow = |text: &str, seconds| css(text).with_delay(Duration::from_secs(seconds));
    let server = server(&[
        ("/", html(page)),
        ("/slow.css", slow("@import 'slower.css';", 1)),
        ("/slower.css", slow("#a { width: 10px }", 1)),
        ("/print.css", slow("#a { width: 99px }", 4)),
        ("/narrow.css", css("@import 'never.css' (max-width: 1px);")),
        ("/never.css", slow("#a { width: 98px }", 4)),
        ("/link.css", css("@import 'imported.css';")),
        ("/imported.css", slow("#b { width: 20px }", 1)),
        ("/script.css", slow("#c { width: 30px }", 4)),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "style 10px 1px / link 20px / script 1px / load 30px"
    );
}

/// The first frame drawn has what the page's `<style>` imports.
#[test]
fn a_page_is_drawn_with_what_it_imports() {
    let page = "<!DOCTYPE html><style>@import '/a.css'; html, body { margin: 0 }</style>
        <div style='width: 20px; height: 20px; background: red'></div>";
    let server = server(&[
        ("/", html(page)),
        (
            "/a.css",
            css("@import 'b.css';").with_delay(Duration::from_millis(300)),
        ),
        (
            "/b.css",
            css("div { background: green !important }").with_delay(Duration::from_millis(300)),
        ),
    ]);
    let frame = headless::render(&server.url("/"), Size::new(50, 50), 1.0, true).unwrap();
    let at = ((10 * frame.size.width + 10) * 4) as usize;
    assert_eq!(frame.first_pixels[at..at + 4], [0, 128, 0, 255]);
}

/// What script puts in, a `<link>`, a `<style>` that imports (nor what that
/// imports in turn) or an `@import` in the page's own `<style>`, holds no
/// frame: the page is drawn before any comes, as it is parsed and once it is
/// (when it would otherwise stop as it was). Nor does it keep the parser's
/// scripts.
#[test]
fn what_script_puts_in_holds_no_frame() {
    let page = r#"<!DOCTYPE html>
<style id="own">#t { width: 20px }</style>
<script>
const log = [];
const link = document.createElement('link');
link.rel = 'stylesheet';
link.href = '/link.css';
const style = document.createElement('style');
style.textContent = "@import '/style.css';";
document.head.append(link, style);
</script>
<div id="t"></div>
<script>
const t = document.getElementById('t');
const seen = () => `${getComputedStyle(t).width} ${getComputedStyle(t).height}`;
log.push(`parsed ${seen()}`);
// Not `requestAnimationFrame`: its callbacks run in a page whose rendering is
// blocked too.
const drawn = () => new Promise(resolve => {
  const observer = new ResizeObserver(() => { observer.disconnect(); resolve(); });
  observer.observe(t);
});
const loaded = new Promise(resolve => { onload = resolve; });
(async () => {
  await drawn();
  log.push('drawn');
  if (document.readyState === 'loading')
    await new Promise(resolve => document.addEventListener('DOMContentLoaded', resolve));
  // Come, what it imports asked for.
  while (!style.sheet.cssRules[0].styleSheet)
    await new Promise(resolve => setTimeout(resolve, 10));
  own.sheet.insertRule('@import "/inserted.css"');
  t.style.height = '5px';
  // Asked for once this task is over.
  await new Promise(resolve => setTimeout(resolve));
  await drawn();
  log.push(`drawn ${seen()}`);
  fetch('/drawn');
  await loaded;
  testRunner.reportHarnessResults([...log, `loaded ${seen()}`].join(' / '));
})();
</script>"#;
    let held = Gate::new();
    let server = server(&[
        ("/", html(page)),
        ("/link.css", css("#t { width: 30px }").held(&held)),
        ("/style.css", css("@import 'nested.css';")),
        ("/nested.css", css("#t { width: 40px }").held(&held)),
        (
            "/inserted.css",
            css("#t { height: 6px !important }").held(&held),
        ),
        ("/drawn", Route::ok("text/plain", "")),
    ]);
    let result = std::thread::scope(|scope| {
        // Once the page says it was drawn; or, if that waits for the
        // sheets, in the end.
        scope.spawn(|| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while !asked(&server).iter().any(|target| target == "/drawn")
                && Instant::now() < deadline
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            held.open();
        });
        report(&server.url("/"))
    });
    assert_eq!(
        result,
        "parsed 20px 0px / drawn / drawn 20px 5px / loaded 40px 6px"
    );
}

/// `load` at the element once all its sheet imports has come, `error` if any
/// of it, however deep, didn't; what is never asked for, as it would import
/// itself, is no failure. All before the window's `load`.
#[test]
fn an_element_loads_once_all_it_imports_has() {
    let page = r#"<!DOCTYPE html>
<script>
window.log = {};
window.note = event => (log[event.target.id] ??= []).push(event.type);
for (const type of ['load', 'error'])
  document.addEventListener(type, note, true);
</script>
<style id="plain">p {}</style>
<style id="empty"></style>
<style id="text" type="text/plain">p {}</style>
<style id="good">@import '/nested.css';</style>
<style id="missing">@import '/good.css'; @import '/missing.css';</style>
<style id="deep">@import '/deep.css';</style>
<style id="plaintext">@import '/plain.txt';</style>
<style id="broken">@import 'http://[';</style>
<style id="self">@import ''; @import '#x';</style>
<style id="cycle">@import '/cycle-a.css';</style>
<link id="link" rel="stylesheet" href="/nested.css">
<link id="linkmissing" rel="stylesheet" href="/deep.css">
<link id="linkself" rel="stylesheet" href="/self.css">
<svg><style id="svg">p {}</style><style id="svgmissing">@import '/missing.css';</style></svg>
<script>
const made = document.createElement('style');
made.id = 'made';
document.head.append(made);
made.textContent = "@import '/good.css';";
onload = () => {
  const seen = Object.entries(log).map(([id, events]) => `${id} ${events.join('+')}`);
  testRunner.reportHarnessResults(seen.sort().join('\n'));
};
</script>"#;
    let server = server(&[
        ("/", html(page)),
        ("/good.css", css("p {}")),
        (
            "/nested.css",
            css("@import 'good.css'; @import 'good.css';"),
        ),
        ("/deep.css", css("@import 'deeper.css'; p {}")),
        ("/deeper.css", css("@import 'missing.css';")),
        ("/plain.txt", Route::ok("text/plain", "p {}")),
        ("/cycle-a.css", css("@import 'cycle-b.css';")),
        ("/cycle-b.css", css("@import 'cycle-a.css#again'; p {}")),
        ("/self.css", css("@import 'self.css';")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "broken error\ncycle load\ndeep error\nempty load\ngood load\nlink load\nlinkmissing error\n\
         linkself load\nmade load+load\nmissing error\nplain load\nplaintext error\nself load\n\
         svgmissing error"
    );
    let asked = asked(&server);
    let times = |path: &str| asked.iter().filter(|target| *target == path).count();
    assert_eq!(times("/self.css"), 1);
    assert_eq!(times("/cycle-a.css"), 1);
}

/// An element whose sheet imports what is never fetched (itself) has loaded
/// as the scripts it blocked run, as one that imports nothing has; so has
/// each that waited for the same sheet. One given a sheet the page loaded
/// before blocks nothing, and has its `load` by the page's.
#[test]
fn an_element_has_loaded_as_what_it_blocked_runs() {
    let page = r#"<!DOCTYPE html>
<script>window.log = [];</script>
<style onload="log.push('style')">@import '/self.css';</style>
<style onload="log.push('another')">@import '/self.css';</style>
<script>log.push('after style');</script>
<link rel="stylesheet" href="/link.css" onload="log.push('link')">
<script>log.push('after link');</script>
<link rel="stylesheet" href="/self.css" onload="log.push('again')">
<style onload="log.push('again')">@import '/self.css';</style>
<script>
onload = () => testRunner.reportHarnessResults(log.join(', '));
</script>"#;
    let server = server(&[
        ("/", html(page)),
        ("/self.css", css("@import 'self.css';")),
        ("/link.css", css("@import 'link.css';")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "style, another, after style, link, after link, again, again"
    );
    assert_eq!(asked(&server), ["/self.css", "/link.css"]);
}

/// Script's part: a listener added after the `<style>` is in hears its
/// `load`, which never fires in the task that put it in; each later text's
/// too. A sheet that comes is read by script then.
#[test]
fn a_style_script_puts_in_loads_later() {
    let page = r#"<!DOCTYPE html><div id="t"></div>
<script>
onload = async () => {
  const log = [];
  const width = () => getComputedStyle(document.getElementById('t')).width;
  const loaded = style => new Promise(resolve => {
    style.onload = style.onerror = event => resolve(event.type);
  });
  const style = document.createElement('style');
  document.head.append(style);
  style.append('#t { width: 1px }');
  const set = css => { style.firstChild.data = css; };
  let sync = true;
  const first = loaded(style).then(type => log.push(`${type} ${sync} ${width()}`));
  sync = false;
  await first;
  set("@import '/a.css';");
  log.push(`${style.sheet.cssRules[0].styleSheet} ${width()}`);
  log.push(`${await loaded(style)} ${width()}`);
  log.push(style.sheet.cssRules[0].styleSheet.cssRules.length);
  // Another text while that of before loads: only its own `load`.
  set("@import '/never.css';");
  await new Promise(resolve => setTimeout(resolve));
  set("@import '/b.css';");
  log.push(`${await loaded(style)} ${width()}`);
  // The last rule that was loading is deleted.
  set("@import '/never.css'; #t { width: 4px }");
  const last = loaded(style);
  await new Promise(resolve => setTimeout(resolve));
  style.sheet.deleteRule(0);
  log.push(`${await last} ${width()}`);
  // In a shadow tree.
  const host = document.createElement('p');
  document.body.append(host);
  host.attachShadow({ mode: 'open' }).innerHTML =
      '<style>@import "/shadow.css";</style><b id=b></b>';
  log.push(await loaded(host.shadowRoot.firstChild));
  log.push(getComputedStyle(host.shadowRoot.getElementById('b')).height);
  testRunner.reportHarnessResults(log.join(' / '));
};
</script>"#;
    let never = Gate::new();
    let server = server(&[
        ("/", html(page)),
        ("/a.css", css("#t { width: 2px } p {}")),
        ("/b.css", css("#t { width: 3px }")),
        ("/never.css", css("#t { width: 99px }").held(&never)),
        ("/shadow.css", css("#b { display: block; height: 7px }")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "load false 1px / null 784px / load 2px / 2 / load 3px / load 4px / load / 7px"
    );
    never.open();
}

/// An `@import` that script puts in a sheet (`insertRule`) is loaded, against
/// that sheet's URL, and applies where it is; its element hears `load` or
/// `error` again, however deep it is. One deleted at once is never asked
/// for, nor is one in a sheet no element has any more. Script's edits stay
/// as sheets come.
#[test]
fn an_import_script_puts_in_loads() {
    let page = r#"<!DOCTYPE html><link rel="stylesheet" href="/dir/link.css"><style></style>
<div id="t"></div>
<script>
onload = async () => {
  const log = [];
  const style = getComputedStyle(document.getElementById('t'));
  const [link, own] = document.styleSheets;
  const loaded = sheet => new Promise(resolve => {
    sheet.ownerNode.onload = sheet.ownerNode.onerror = event => resolve(event.type);
  });
  own.insertRule('#t { width: 1px }');
  own.insertRule('@import "/a.css"');
  log.push(`${own.cssRules[0].styleSheet} ${style.width}`);
  log.push(`${await loaded(own)} ${style.width} ${style.height}`);
  const a = own.cssRules[0].styleSheet;
  log.push(a.ownerRule === own.cssRules[0] && a.parentStyleSheet === own);

  // In a sheet edited by script, which one that comes leaves so.
  a.insertRule('#t { height: 3px }', a.cssRules.length);
  a.insertRule('@import "/b.css"');
  log.push(`${await loaded(own)} ${style.top} ${style.height} ${a.cssRules.length}`);
  log.push(own.cssRules[0].styleSheet === a);

  link.insertRule('@import "of-link.css"');
  log.push(`${await loaded(link)} ${style.left}`);
  link.insertRule('@import "/gone.css"', 1);
  log.push(`${await loaded(link)} ${link.cssRules[1].styleSheet.cssRules.length}`);

  // Neither of these is asked for.
  own.insertRule('@import "/never.css"');
  own.deleteRule(0);
  own.deleteRule(0);
  a.insertRule('@import "/never.css"');
  log.push(style.height);
  own.insertRule('@import "/last.css"');
  log.push(`${await loaded(own)} ${style.height}`);
  // Disabled, an imported sheet applies all the same.
  const last = own.cssRules[0].styleSheet;
  last.disabled = true;
  log.push(`${last.disabled} ${style.height}`);
  own.disabled = true;
  log.push(style.height);
  testRunner.reportHarnessResults(log.join(' / '));
};
</script>"#;
    let server = server(&[
        ("/", html(page)),
        ("/dir/link.css", css("#t { position: relative }")),
        ("/dir/of-link.css", css("#t { left: 5px }")),
        ("/a.css", css("#t { width: 9px; height: 2px }")),
        ("/b.css", css("#t { height: 9px; top: 4px }")),
        ("/last.css", css("#t { height: 6px }")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "null 1px / load 1px 2px / true / load 4px 3px 3 / true / load 5px / error 0 / 0px / \
         load 6px / true 6px / 0px"
    );
    assert_eq!(
        asked(&server),
        [
            "/dir/link.css",
            "/a.css",
            "/b.css",
            "/dir/of-link.css",
            "/gone.css",
            "/last.css"
        ]
    );
}

/// The same sheet of many elements, here of shadow trees', is fetched once
/// while it is on its way, though its server would have each request ask it,
/// and what it imports is too. Each element has the sheet, its own as far as
/// script sees, and its `load`, by when all have it; one taken out meanwhile
/// takes it from no other. The page is told of one load.
#[test]
fn a_sheet_many_elements_have_is_fetched_once() {
    let page = r#"<!DOCTYPE html><body><script>
const log = [];
const roots = [];
const width = root => getComputedStyle(root.lastChild).width;
const add = html => {
  const host = document.createElement('div');
  const root = host.attachShadow({ mode: 'open' });
  root.innerHTML = `${html}<p></p>`;
  const owner = root.firstChild;
  owner.onload = owner.onerror = event => {
    log.push(`${event.type} ${roots.filter(root => width(root) === '7px').length}`);
  };
  roots.push(root);
  document.body.append(host);
};
const style = '<style>@import "/a.css"; p { height: 1px }</style>';
const link = '<link rel="stylesheet" href="/a.css">';
for (const html of [style, link, style, style, link, link])
  add(html);
(async () => {
  // Asked for once this task is over.
  await new Promise(resolve => setTimeout(resolve));
  const [gone] = roots.splice(0, 1);
  gone.host.remove();
  add(style);
  await fetch('/go');
  await new Promise(resolve => { onload = resolve; });
  const [first, ...others] = roots.map(root => root.firstChild.sheet);
  first.insertRule('p { width: 9px }', first.cssRules.length);
  roots[1].firstChild.sheet.cssRules[0].styleSheet.deleteRule(1);
  log.push(roots.map(width).join(' '));
  log.push(performance.getEntriesByType('resource')
      .filter(entry => entry.name.endsWith('.css')).length);
  testRunner.reportHarnessResults(log.join(' / '));
})();
</script>"#;
    let held = Gate::new();
    let uncached = |text: &str| css(text).with_header("Cache-Control", "no-store");
    let server = server(&[
        ("/", html(page)),
        (
            "/a.css",
            uncached("@import 'b.css'; p { width: 7px }").held(&held),
        ),
        ("/b.css", uncached("p { width: 1px }")),
        ("/go", Route::ok("text/plain", "")),
    ]);
    let url = server.url("/");
    let report = std::thread::scope(|scope| {
        let report = scope.spawn(|| report(&url));
        // The element taken out is, and what script asks for after it came.
        while !asked(&server).iter().any(|path| path == "/go") {
            assert!(!report.is_finished(), "{:?}", report.join());
            std::thread::sleep(Duration::from_millis(10));
        }
        held.open();
        report.join().unwrap()
    });
    let loads = ["load 6"; 6].join(" / ");
    assert_eq!(report, format!("{loads} / 9px 1px 7px 7px 7px 7px / 2"));
    // The first two are on connections of their own: either may come first.
    let mut asked = asked(&server);
    asked[..2].sort();
    assert_eq!(asked, ["/a.css", "/go", "/b.css"]);
}

/// One that waits for a sheet asked for before blocks as it would by
/// itself: the parser's `<link>` holds the scripts after it, and the page's
/// first frame, till that sheet and what it imports are there, though script
/// asked first, whose `<link>` holds nothing.
#[test]
fn a_sheet_asked_for_before_blocks_as_the_later_element_does() {
    let page = r#"<!DOCTYPE html>
<style>
html, body { margin: 0 }
img { display: none }
div { width: 20px; height: 20px; background: red }
</style>
<script>
const link = document.createElement('link');
link.rel = 'stylesheet';
link.href = '/a.css';
document.head.append(link);
</script>
<link rel="stylesheet" href="/a.css">
<img src="/seen">
<div id="t"></div>
"#;
    let script = "<script>
const { width, height } = getComputedStyle(document.getElementById('t'));
testRunner.reportHarnessResults(`${width} ${height}`);
</script>";
    let run = |page: &str, show: &dyn Fn(&str)| {
        let held = Gate::new();
        let green = "div { background: green !important; height: 40px !important }";
        let server = server(&[
            ("/", html(page)),
            (
                "/a.css",
                css("@import 'b.css'; div { width: 40px !important }").held(&held),
            ),
            ("/b.css", css(green).with_delay(Duration::from_millis(300))),
            ("/seen", Route::ok("image/png", "")),
        ]);
        std::thread::scope(|scope| {
            // Once the parser put the second in; or, if that never is asked
            // for, in the end.
            scope.spawn(|| {
                let deadline = Instant::now() + Duration::from_secs(10);
                while !asked(&server).iter().any(|target| target == "/seen")
                    && Instant::now() < deadline
                {
                    std::thread::sleep(Duration::from_millis(10));
                }
                held.open();
            });
            show(&server.url("/"));
        });
        let asked = asked(&server);
        let sheets = asked.iter().filter(|target| target.ends_with(".css"));
        assert_eq!(sheets.count(), 2, "{asked:?}");
    };
    run(&format!("{page}{script}"), &|url| {
        assert_eq!(report(url), "40px 40px");
    });
    // All of it parsed before any sheet comes.
    run(page, &|url| {
        let frame = headless::render(url, Size::new(50, 50), 1.0, true).unwrap();
        let at = ((10 * frame.size.width + 10) * 4) as usize;
        assert_eq!(frame.first_pixels[at..at + 4], [0, 128, 0, 255]);
    });
}

/// A listener of the first element's `load` that has their document go keeps
/// the others from hearing of theirs, as it would if each had a request.
#[test]
fn a_document_that_goes_at_the_first_load_hears_no_other() {
    let page = r#"<!DOCTYPE html><body><script>
const log = [];
// This document's listener, which goes on hearing.
window.watch = inner => inner.addEventListener('load', event => {
  log.push(event.target.id);
  frame.remove();
  setTimeout(() => testRunner.reportHarnessResults(log.join(' ')), 50);
}, true);
const frame = document.createElement('iframe');
frame.src = '/frame';
document.body.append(frame);
</script>"#;
    let frame = r#"<!DOCTYPE html><script>parent.watch(document);</script>
<link id="1" rel="stylesheet" href="/a.css"><link id="2" rel="stylesheet" href="/a.css">"#;
    let server = server(&[
        ("/", html(page)),
        ("/frame", html(frame)),
        ("/a.css", css("p {}")),
    ]);
    assert_eq!(report(&server.url("/")), "1");
    assert_eq!(asked(&server), ["/frame", "/a.css"]);
}

/// Each request's referrer is the sheet it is asked by, by that sheet's
/// policy (its own `Referrer-Policy`; a `<style>`'s, its document's), for a
/// sheet, by no CORS.
#[test]
fn an_imports_request_is_its_sheets() {
    let page = r#"<!DOCTYPE html>
<style>@import '/of-style.css';</style>
<link rel="stylesheet" href="/dir/link.css">
<link rel="stylesheet" href="/dir/no-referrer.css">
<script>onload = () => testRunner.reportHarnessResults('done');</script>"#;
    let server = server(&[
        ("/", html(page).with_header("Referrer-Policy", "origin")),
        ("/of-style.css", css("@import 'nested.css';")),
        ("/nested.css", css("")),
        ("/dir/link.css", css("@import 'of-link.css';")),
        ("/dir/of-link.css", css("")),
        (
            "/dir/no-referrer.css",
            css("@import 'none.css';").with_header("Referrer-Policy", "no-referrer"),
        ),
        ("/dir/none.css", css("")),
    ]);
    report(&server.url("/"));
    let requests = server.requests();
    let referrer = |path: &str| {
        let request = requests
            .iter()
            .find(|request| request.target == path)
            .unwrap_or_else(|| panic!("{path} is asked for"));
        assert_eq!(request.header("sec-fetch-dest"), Some("style"), "{path}");
        assert_eq!(request.header("sec-fetch-mode"), Some("no-cors"), "{path}");
        request.header("referer").map(str::to_owned)
    };
    assert_eq!(referrer("/of-style.css"), Some(server.url("/")), "origin");
    assert_eq!(referrer("/nested.css"), Some(server.url("/of-style.css")));
    assert_eq!(
        referrer("/dir/of-link.css"),
        Some(server.url("/dir/link.css"))
    );
    assert_eq!(referrer("/dir/none.css"), None);
}

/// A sheet that declares no encoding is read in that of the sheet it is
/// imported by, not its document's.
#[test]
fn an_imported_sheet_is_read_in_its_importers_encoding() {
    // "中" in Big5.
    let text = |id: &str| [id.as_bytes(), b" { font-family: '\xA4\xA4' }"].concat();
    let page = r#"<!DOCTYPE html>
<link rel="stylesheet" href="/big5.css">
<div id="a"></div><div id="b"></div><div id="c"></div>
<script>
onload = () => testRunner.reportHarnessResults([...document.querySelectorAll('div')]
    .map(at => getComputedStyle(at).fontFamily).join(' '));
</script>"#;
    let server = server(&[
        ("/", html(page)),
        (
            "/big5.css",
            Route::ok(
                "text/css; charset=big5",
                [
                    &b"@import 'plain.css'; @import 'utf-8.css'; "[..],
                    &text("#a"),
                ]
                .concat(),
            ),
        ),
        ("/plain.css", Route::ok("text/css", text("#b"))),
        (
            "/utf-8.css",
            Route::ok("text/css; charset=utf-8", "#c { font-family: '文' }"),
        ),
    ]);
    assert_eq!(report(&server.url("/")), "中 中 文");
}

/// The document's `style-src` is asked of each, and of what it redirects to;
/// refused, it fails. Another origin's sheet applies, but script can't read
/// it.
#[test]
fn an_import_is_asked_of_the_documents_policy() {
    let other = server(&[
        ("/allowed.css", css("#a { width: 10px }")),
        ("/dir/refused.css", css("#b { width: 20px }")),
    ]);
    let third = server(&[("/third.css", css("#b { width: 30px }"))]);
    let page = r#"<!DOCTYPE html>
<script nonce="n">
window.log = [];
document.addEventListener('securitypolicyviolation', event => {
  log.push(`${event.effectiveDirective} ${new URL(event.blockedURI).pathname}`);
});
const note = event => log.push(`${event.target.id} ${event.type}`);
for (const type of ['load', 'error'])
  document.addEventListener(type, note, true);
</script>
<style nonce="n">div { width: 1px }</style>
<style nonce="n" id="allowed">@import 'OTHER/allowed.css';</style>
<style nonce="n" id="refused">@import 'OTHER/dir/refused.css';</style>
<style nonce="n" id="redirected">@import '/redirect.css';</style>
<div id="a"></div><div id="b"></div>
<script nonce="n">
onload = () => {
  const width = id => getComputedStyle(document.getElementById(id)).width;
  let read;
  try {
    read = document.getElementById('allowed').sheet.cssRules[0].styleSheet.cssRules.length;
  } catch (error) {
    read = error.name;
  }
  testRunner.reportHarnessResults(
      [...log.filter(entry => !entry.startsWith(' ')).sort(), width('a'), width('b'), read]
          .join(' / '));
};
</script>"#
        .replace("OTHER", other.url("").trim_end_matches('/'));
    let policy = format!(
        "style-src 'nonce-n' 'self' {}; script-src 'nonce-n'",
        other.url("/allowed.css")
    );
    let server = server(&[
        (
            "/",
            html(&page).with_header("Content-Security-Policy", &policy),
        ),
        (
            "/redirect.css",
            Route::redirect(302, &third.url("/third.css")),
        ),
    ]);
    let result = report(&server.url("/"));
    assert_eq!(
        result,
        "allowed load / redirected error / refused error / style-src-elem /dir/refused.css / \
         style-src-elem /redirect.css / 10px / 1px / SecurityError"
    );
    assert_eq!(asked(&other), ["/allowed.css"]);
    assert!(asked(&third).is_empty());
}

/// Sheets that import one another without end are fetched so deep, and
/// their element loads.
#[test]
fn imports_are_fetched_so_deep() {
    let page = r#"<!DOCTYPE html><script>let seen = 'none';</script>
<style onload="seen = event.type" onerror="seen = event.type">@import '/1.css';</style><div></div>
<script>
onload = () => {
  const { width, height } = getComputedStyle(document.querySelector('div'));
  testRunner.reportHarnessResults(`${seen} ${width} ${height}`);
};
</script>"#;
    let mut routes = vec![("/".to_owned(), html(page))];
    for level in 1..=140 {
        let own = match level {
            128 => "div { width: 128px }",
            129 => "div { height: 129px }",
            _ => "",
        };
        let next = level + 1;
        routes.push((
            format!("/{level}.css"),
            css(&format!("@import '{next}.css'; {own}")),
        ));
    }
    let server = TestServer::start(routes.into_iter().collect()).expect("test server starts");
    assert_eq!(report(&server.url("/")), "load 128px 0px");
    assert_eq!(asked(&server).len(), 128);
}

/// A sheet put in as an `<iframe>` loads is asked for then, though nothing
/// else happens on the page: a `<link>`'s, and an `@import`'s.
#[test]
fn a_sheet_put_in_as_a_frame_loads_is_asked_for() {
    let page = r#"<!DOCTYPE html><div id="t"></div>
<script>
const frame = document.createElement('iframe');
frame.src = '/frame';
frame.onload = () => {
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = '/a.css';
  const style = document.createElement('style');
  style.textContent = "@import '/b.css';";
  const loaded = at => new Promise(resolve => { at.onload = resolve; });
  Promise.all([loaded(link), loaded(style)]).then(() => {
    const { width, height } = getComputedStyle(document.getElementById('t'));
    testRunner.reportHarnessResults(`${width} ${height}`);
  });
  document.head.append(link, style);
};
document.body.append(frame);
</script>"#;
    let server = server(&[
        ("/", html(page)),
        ("/frame", html("frame")),
        ("/a.css", css("#t { width: 10px }")),
        ("/b.css", css("#t { height: 20px }")),
    ]);
    assert_eq!(report(&server.url("/")), "10px 20px");
}

/// A page of `head` that runs `script`, for which `add(name)` puts in a
/// shadow tree that imports `/<name>.css` and one that links it, and waits
/// for both: `name`, with what they came to if not `load` and `width: 7px`;
/// `told()` is how many loads of sheets the page was told of, `loaded` its
/// `load`.
fn adding(head: &str, script: &str) -> Route {
    html(&format!(
        r#"<!DOCTYPE html>{head}<body><script>
const loaded = new Promise(resolve => {{ onload = resolve; }});
const add = async name => {{
  const owners = [`<style>@import '/${{name}}.css';</style>`,
                  `<link rel="stylesheet" href="/${{name}}.css">`];
  const heard = await Promise.all(owners.map(html => new Promise(resolve => {{
    const host = document.createElement('div');
    const root = host.attachShadow({{ mode: 'open' }});
    root.innerHTML = `${{html}}<p></p>`;
    root.firstChild.onload = root.firstChild.onerror = event =>
      resolve(`${{event.type}} ${{getComputedStyle(root.lastChild).width}}`);
    document.body.append(host);
  }})));
  return heard.every(one => one === 'load 7px') ? name : `${{name}} ${{heard}}`;
}};
const told = () => performance.getEntriesByType('resource')
    .filter(entry => entry.name.endsWith('.css')).length;
{script}
</script>"#
    ))
}

/// A sheet its page loaded is not asked for again while the page loads,
/// though its server would have it asked about each time; after that, only
/// while it is fresh. One not to be kept is each time. The page is told of
/// no load where there was none, and what a sheet imports is as the sheet.
#[test]
fn a_sheet_its_page_loaded_is_used_again() {
    let links = ["stale", "fresh", "never"]
        .map(|name| format!(r#"<link rel="stylesheet" href="/{name}.css">"#))
        .concat();
    let page = adding(
        &links,
        r#"(async () => {
  const log = [];
  for (const name of ['stale', 'fresh', 'never']) log.push(await add(name));
  log.push(told());
  await loaded;
  await fetch('/loaded');
  for (const name of ['stale', 'fresh', 'never']) log.push(await add(name));
  log.push(told());
  testRunner.reportHarnessResults(log.join(' / '));
})();"#,
    );
    let sheet = |cache: &str| {
        css("@import 'part.css'; p { height: 1px }").with_header("Cache-Control", cache)
    };
    let server = server(&[
        ("/", page),
        ("/stale.css", sheet("max-age=0")),
        ("/fresh.css", sheet("max-age=3600")),
        ("/never.css", sheet("no-store")),
        (
            "/part.css",
            css("p { width: 7px }").with_header("Cache-Control", "max-age=3600"),
        ),
        ("/loaded", Route::ok("text/plain", "")),
    ]);
    assert_eq!(
        report(&server.url("/")),
        "stale / fresh / never / 5 / stale / fresh / never / 7"
    );
    let asked = asked(&server);
    let (before, after) = asked.split_at(asked.iter().position(|path| path == "/loaded").unwrap());
    let mut before = before.to_vec();
    before.sort();
    let once = [
        "/fresh.css",
        "/never.css",
        "/never.css",
        "/part.css",
        "/stale.css",
    ];
    assert_eq!(before, once);
    assert_eq!(after, ["/loaded", "/stale.css", "/never.css"]);
}

/// A `data:` sheet is what its URL says, always; one of a blob URL is asked
/// for each time, as that may have been revoked.
#[test]
fn a_local_sheet_is_used_again_unless_its_url_may_go() {
    let page = r#"<!DOCTYPE html><body><p></p><script>
const loaded = new Promise(resolve => { onload = resolve; });
const add = href => new Promise(resolve => {
  const link = document.createElement('link');
  link.rel = 'stylesheet';
  link.href = href;
  link.onload = link.onerror = event => {
    resolve(`${event.type} ${getComputedStyle(document.querySelector('p')).width}`);
    link.remove();
  };
  document.body.append(link);
});
(async () => {
  await loaded;
  const log = [];
  for (let n = 0; n < 2; n++) log.push(await add('data:text/css,p { width: 7px }'));
  const url = URL.createObjectURL(new Blob(['p { width: 8px }'], { type: 'text/css' }));
  for (let n = 0; n < 2; n++) log.push(await add(url));
  URL.revokeObjectURL(url);
  // The browser has heard of it by then.
  await fetch('/heard');
  log.push((await add(url)).split(' ')[0]);
  testRunner.reportHarnessResults(log.join(' / '));
})();
</script>"#;
    let server = server(&[("/", html(page)), ("/heard", Route::ok("text/plain", ""))]);
    assert_eq!(
        report(&server.url("/")),
        "load 7px / load 7px / load 8px / load 8px / error"
    );
}

/// Its origin's cache cleared, what a page keeps of it is too.
#[test]
fn a_cleared_cache_has_a_sheet_asked_for_again() {
    let page = adding(
        r#"<link rel="stylesheet" href="/fresh.css">"#,
        r#"(async () => {
  await loaded;
  const log = [await add('fresh')];
  await fetch('/clear');
  log.push(await add('fresh'), await add('fresh'));
  testRunner.reportHarnessResults(log.join(' / '));
})();"#,
    );
    let server = server(&[
        ("/", page),
        (
            "/fresh.css",
            css("p { width: 7px }").with_header("Cache-Control", "max-age=3600"),
        ),
        (
            "/clear",
            Route::ok("text/plain", "").with_header("Clear-Site-Data", "\"cache\""),
        ),
    ]);
    assert_eq!(report(&server.url("/")), "fresh / fresh / fresh");
    assert_eq!(asked(&server), ["/fresh.css", "/clear", "/fresh.css"]);
}
