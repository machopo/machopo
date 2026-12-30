//! End-to-end integration tests for `window.visualViewport` (including viewport
//! `resize` and `scroll` event ordering across top-level windows and iframes)
//! and subtree-scoped `window.stop()` (including multi-process OOPIF routing).

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::Duration;

use browser::{ChildProcess, HostMappingRules, NetworkContextParams, RendererLauncher};
use net::test_server::{Route, TestServer};
use shell::automation::Context;
use shell::headless;
use shell::windowless;

fn start_server(routes: &[(&str, Route)]) -> TestServer {
    let map: HashMap<String, Route> = routes
        .iter()
        .map(|(path, route)| ((*path).to_owned(), route.clone()))
        .collect();
    TestServer::start(map).expect("test server starts")
}

fn multi_process_launcher() -> RendererLauncher {
    RendererLauncher::Process {
        start: Arc::new(|| {
            let mut command = Command::new(crate::renderer_process::MACHOPO);
            command
                .arg(shell::RENDERER_PROCESS_SWITCH)
                .stdin(Stdio::null());
            ChildProcess::new(command)
        }),
        wasm_engine: false,
    }
}

fn scratch_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("shell-window-apis-{name}"));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn iframe_resize_and_viewport_scroll_event_ordering() {
    let dir = scratch_dir("vv-order");
    let path = dir.join("index.html");
    std::fs::write(
        &path,
        r#"<!DOCTYPE html>
<style>
  html, body { margin: 0; height: 2000px; }
  iframe { width: 300px; height: 200px; border: 0; display: block; }
  .scroller { width: 120px; height: 120px; overflow: auto; }
  .spacer { width: 60px; height: 800px; }
</style>
<iframe id="f" srcdoc="<!DOCTYPE html><p>hi</p>"></iframe>
<div id="s1" class="scroller"><div class="spacer"></div></div>
<div id="s2" class="scroller"><div class="spacer"></div></div>
<script>
const oneRaf = (win) => new Promise((resolve) => win.requestAnimationFrame(resolve));
onload = async () => {
  const iframe = document.getElementById('f');
  const win = iframe.contentWindow;
  const initResizes = [];
  win.onresize = () => initResizes.push('w');
  win.visualViewport.onresize = () => initResizes.push('v');
  const initialSize = `${win.visualViewport.width}x${win.visualViewport.height}`;
  await oneRaf(win);

  const resizeOrder = [];
  win.onresize = () => resizeOrder.push('window-attr');
  win.addEventListener('resize', () => resizeOrder.push('window-listener'));
  win.visualViewport.onresize = () => resizeOrder.push('vv-attr');
  win.visualViewport.addEventListener('resize', () => resizeOrder.push('vv-listener'));
  iframe.style.width = '420px';
  iframe.style.height = '260px';
  iframe.offsetWidth;
  await oneRaf(win);
  const resizedSize = `${win.visualViewport.width}x${win.visualViewport.height}`;

  const scrollOrder = [];
  const s1 = document.getElementById('s1');
  const s2 = document.getElementById('s2');
  s1.addEventListener('scroll', () => scrollOrder.push('s1'));
  window.onscroll = () => scrollOrder.push('window-scroll');
  window.visualViewport.onscroll = () => scrollOrder.push('vv-scroll');
  s2.addEventListener('scroll', () => scrollOrder.push('s2'));
  s1.scrollTop = 100;
  window.scrollTo(0, 150);
  s2.scrollTop = 100;
  await oneRaf(window);

  testRunner.reportHarnessResults([
    initialSize,
    initResizes.length,
    resizeOrder.join(','),
    resizedSize,
    scrollOrder.join(','),
    window.visualViewport.pageTop,
  ].join('|'));
};
</script>"#,
    )
    .unwrap();
    let url = net::file_url(&path).unwrap();
    let result = headless::run_testharness(&url, Duration::from_secs(30), Default::default())
        .expect("page reports");
    assert_eq!(
        result,
        "300x200|0|window-attr,window-listener,vv-attr,vv-listener|420x260|s1,window-scroll,vv-scroll,s2|150"
    );
}

#[test]
fn top_level_resize_fires_window_before_visual_viewport() {
    let dir = scratch_dir("top-resize");
    std::fs::write(
        dir.join("resize.html"),
        r#"<!DOCTYPE html>
<div id="out">init</div>
<script>
const log = [];
let beforeW = 0;
let beforeH = 0;
window.onresize = () => log.push('win-attr');
window.addEventListener('resize', () => log.push('win-listener'));
window.visualViewport.onresize = () => log.push('vv-attr');
window.visualViewport.addEventListener('resize', () => {
  log.push('vv-listener');
  const grew = window.visualViewport.width === beforeW + 160
    && window.visualViewport.height === beforeH + 120
    && window.visualViewport.width === window.innerWidth
    && window.visualViewport.height === window.innerHeight;
  document.getElementById('out').textContent = log.join(',') + ':' + grew;
});
onload = () => {
  beforeW = window.visualViewport.width;
  beforeH = window.visualViewport.height;
};
</script>"#,
    )
    .unwrap();
    let scenario = shell::scenario::parse(
        "window size=800x600\n\
         navigate resize.html\n\
         wait-loaded\n\
         resize 960 720\n\
         wait-text #out \"win-attr,win-listener,vv-attr,vv-listener:true\"\n",
    )
    .expect("scenario parses");
    let context = Context {
        base: dir.clone(),
        out: Some(dir.join("out")),
        mac: false,
        block_popups: None,
        storage_access_prompts: None,
        javascript_dialogs: None,
        ui_animations: None,
    };
    windowless::run(&scenario, &context, &crate::windowless::options())
        .expect("top-level resize fires window before visualViewport");
}

#[test]
fn window_stop_isolates_sibling_iframe_and_aborts_parser() {
    let srv = start_server(&[
        (
            "/index",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html>
<iframe id="a"></iframe>
<iframe id="b"></iframe>
<iframe id="p" src="/parser-stop"></iframe>
<script>
const a = document.getElementById('a');
const b = document.getElementById('b');
const p = document.getElementById('p');
let aLoaded = false;
a.onload = () => { aLoaded = true; };
b.onload = () => {
  testRunner.reportHarnessResults([
    aLoaded,
    a.contentWindow.location.href,
    b.contentDocument.body.textContent.trim(),
    p.contentDocument.readyState,
    Boolean(p.contentWindow.__ranAfterStop),
  ].join('|'));
};
a.src = '/slow-a';
b.src = '/ok-b';
a.contentWindow.stop();
</script>"#,
            ),
        ),
        (
            "/slow-a",
            Route::ok("text/html", "<p>late-a</p>").with_delay(Duration::from_secs(30)),
        ),
        ("/ok-b", Route::ok("text/html", "<p>ok-b</p>")),
        (
            "/parser-stop",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><script>window.stop();</script><script>window.__ranAfterStop = true;</script>",
            ),
        ),
    ]);
    let result = headless::run_testharness(
        &srv.url("/index"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("page reports");
    assert_eq!(result, "false|about:blank|ok-b|complete|false");
}

#[test]
fn cross_process_oopif_window_stop_isolates_siblings_and_reaches_descendant() {
    let srv = start_server(&[
        (
            "/index",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html>
<iframe id="b"></iframe>
<iframe id="c"></iframe>
<script>
const port = location.port;
const b = document.getElementById('b');
const c = document.getElementById('c');
const log = [];
window.addEventListener('message', (e) => {
  if (e.data === 'b-ready') {
    c.onload = () => {
      log.push('c-loaded');
      b.contentWindow.postMessage('arm-sub', '*');
    };
    c.src = `http://c.test:${port}/sibling-ok`;
    b.contentWindow.postMessage('stop-self', '*');
  } else if (e.data === 'b-sub-armed') {
    window.stop();
    b.contentWindow.postMessage('ping', '*');
  } else if (typeof e.data === 'string' && e.data.startsWith('pong:')) {
    log.push(e.data);
    testRunner.reportHarnessResults(log.join('|'));
  }
});
b.src = `http://b.test:${port}/child`;
</script>"#,
            ),
        ),
        (
            "/child",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html>
<iframe id="sub"></iframe>
<script>
const sub = document.getElementById('sub');
let subLoaded = false;
sub.onload = () => { subLoaded = true; };
window.addEventListener('message', (e) => {
  if (e.data === 'stop-self') {
    window.stop();
  } else if (e.data === 'arm-sub') {
    sub.src = '/slow-sub';
    parent.postMessage('b-sub-armed', '*');
  } else if (e.data === 'ping') {
    parent.postMessage(`pong:${subLoaded}:${sub.contentWindow.location.href}`, '*');
  }
});
parent.postMessage('b-ready', '*');
</script>"#,
            ),
        ),
        (
            "/slow-sub",
            Route::ok("text/html", "<p>late-sub</p>").with_delay(Duration::from_secs(30)),
        ),
        ("/sibling-ok", Route::ok("text/html", "<p>sibling-ok</p>")),
    ]);
    let network = NetworkContextParams {
        host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
            .expect("host mapping parses"),
        ..Default::default()
    };
    let result = headless::run_testharness_with_partition(
        &srv.url_for_host("a.test", "/index"),
        Duration::from_secs(30),
        network,
        Some(multi_process_launcher()),
        |_| {},
    )
    .expect("cross-process OOPIF stop page reports");
    assert_eq!(result, "c-loaded|pong:false:about:blank");
}
