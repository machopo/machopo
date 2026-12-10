//! End-to-end `@font-face` web font loading over local HTTP servers:
//! `Sec-Fetch-Dest: font`, anonymous CORS rejection with fallback to the next
//! `src` candidate, lazy fetching of unreferenced and non-matching
//! `unicode-range` rules, delayed document `load`, `data:` URLs, and `Window`
//! `<canvas>` 2D text measurement.

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use net::test_server::{Route, TestServer};
use shell::headless;

static AHEM: &[u8] = include_bytes!("../../../../resources/test_fonts/Ahem.ttf");
static LATO: &[u8] = include_bytes!("../../../../resources/test_fonts/Lato-Medium.ttf");

fn start_server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| ((*path).to_owned(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

#[test]
fn web_fonts_load_cors_lazy_data_and_canvas() {
    let cross = start_server(&[
        ("/no-cors.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        (
            "/with-cors.ttf",
            Route::ok("font/ttf", AHEM.to_vec()).with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let no_cors_url = cross.url("/no-cors.ttf");
    let with_cors_url = cross.url("/with-cors.ttf");
    let data_url = format!(
        "data:font/ttf;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(AHEM)
    );
    let html = format!(
        r#"<!DOCTYPE html>
<meta charset="utf-8">
<style>
  @font-face {{
    font-family: SameOriginAhem;
    src: url("/ahem-delayed.ttf") format("truetype");
  }}
  @font-face {{
    font-family: UnusedFace;
    src: url("/unused.ttf") format("truetype");
  }}
  @font-face {{
    font-family: CyrillicOnly;
    src: url("/cyrillic.ttf") format("truetype");
    unicode-range: U+0400-04FF;
  }}
  @font-face {{
    font-family: CorsFallback;
    src: url("{no_cors_url}") format("truetype"), url("{with_cors_url}") format("truetype");
  }}
  @font-face {{
    font-family: DataAhem;
    src: url("{data_url}") format("truetype");
  }}
  span {{ font-size: 20px; display: inline-block; }}
</style>
<span id="base" style="font-family: sans-serif">iiii</span>
<span id="same" style="font-family: SameOriginAhem, sans-serif">iiii</span>
<span id="cyr" style="font-family: CyrillicOnly, sans-serif">iiii</span>
<span id="cors" style="font-family: CorsFallback, sans-serif">iiii</span>
<span id="data" style="font-family: DataAhem, sans-serif">iiii</span>
<canvas id="c" width="200" height="40"></canvas>
<script>
  const beforeLoad = Math.round(document.getElementById("same").getBoundingClientRect().width);
  window.addEventListener("load", () => {{
    const w = id => Math.round(document.getElementById(id).getBoundingClientRect().width);
    const ctx = document.getElementById("c").getContext("2d");
    ctx.font = "20px SameOriginAhem, sans-serif";
    const canvasW = Math.round(ctx.measureText("iiii").width);
    testRunner.reportHarnessResults(
      `base=${{w("base")}} before=${{beforeLoad}} same=${{w("same")}} cyr=${{w("cyr")}} cors=${{w("cors")}} data=${{w("data")}} canvas=${{canvasW}}`
    );
  }});
</script>"#
    );
    let main = start_server(&[
        (
            "/index.html",
            Route::ok("text/html; charset=utf-8", html.into_bytes()),
        ),
        (
            "/ahem-delayed.ttf",
            Route::ok("font/ttf", AHEM.to_vec()).with_delay(Duration::from_millis(120)),
        ),
        ("/unused.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        ("/cyrillic.ttf", Route::ok("font/ttf", AHEM.to_vec())),
    ]);

    let result = headless::run_testharness(
        &main.url("/index.html"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("page finishes load and reports");

    let parts: HashMap<&str, i32> = result
        .split_whitespace()
        .map(|entry| {
            let (k, v) = entry.split_once('=').expect("key=value entry");
            (k, v.parse::<i32>().expect("integer width"))
        })
        .collect();
    assert!(
        parts["base"] < 60,
        "expected proportional sans-serif baseline narrower than Ahem: {result}"
    );
    assert_eq!(
        parts["before"], parts["base"],
        "inline measurement before font fetch completes must use fallback width: {result}"
    );
    assert_eq!(
        parts["same"], 80,
        "same-origin web font must finish before window load and widen layout: {result}"
    );
    assert_eq!(
        parts["cyr"], parts["base"],
        "non-matching unicode-range must keep baseline width: {result}"
    );
    assert_eq!(
        parts["cors"], 80,
        "disallowed cross-origin candidate must fall through to ACAO-allowed candidate: {result}"
    );
    assert_eq!(
        parts["data"], 80,
        "data: URL web font must load through unified decoder path: {result}"
    );
    assert_eq!(
        parts["canvas"], 80,
        "Window 2D canvas measureText must resolve loaded @font-face: {result}"
    );

    fn header<'a>(req: &'a net::test_server::Request, name: &str) -> Option<&'a str> {
        req.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
    let main_requests = main.requests();
    let font_req = main_requests
        .iter()
        .find(|req| req.target == "/ahem-delayed.ttf")
        .expect("same-origin font requested");
    assert_eq!(header(font_req, "sec-fetch-dest"), Some("font"));
    assert_eq!(header(font_req, "sec-fetch-mode"), Some("cors"));
    assert!(
        !main_requests.iter().any(|req| req.target == "/unused.ttf"),
        "unreferenced @font-face must not be fetched"
    );
    assert!(
        !main_requests
            .iter()
            .any(|req| req.target == "/cyrillic.ttf"),
        "non-matching unicode-range @font-face must not be fetched"
    );

    let cross_requests = cross.requests();
    for path in ["/no-cors.ttf", "/with-cors.ttf"] {
        let req = cross_requests
            .iter()
            .find(|req| req.target == path)
            .unwrap_or_else(|| panic!("expected cross-origin request for {path}"));
        assert_eq!(header(req, "sec-fetch-dest"), Some("font"));
        assert_eq!(header(req, "sec-fetch-mode"), Some("cors"));
        assert!(
            header(req, "origin").is_some(),
            "cross-origin font request must include Origin header"
        );
    }
}

#[test]
fn web_fonts_dynamic_updates_iframe_isolation_and_shadow_scope() {
    let html = r#"<!DOCTYPE html>
<meta charset="utf-8">
<style id="doc-style">
  @font-face {
    font-family: DocShared;
    src: url("/doc-shared.ttf") format("truetype");
  }
  @font-face {
    font-family: DocForShadow;
    src: url("/doc-for-shadow.ttf") format("truetype");
  }
  span { font-size: 20px; display: inline-block; }
</style>
<span id="base" style="font-family: sans-serif">iiii</span>
<span id="doc-shared" style="font-family: DocShared, sans-serif">iiii</span>
<span id="dyn" style="font-family: DynFace, sans-serif">iiii</span>
<span id="adopted" style="font-family: AdoptedFace, sans-serif">iiii</span>
<span id="frame-leak" style="font-family: IframeOnly, sans-serif">iiii</span>
<span id="shadow-leak" style="font-family: ShadowOnly, sans-serif">iiii</span>
<div id="host"></div>
<iframe id="child" src="/iframe.html"></iframe>
<script>
  const w = el => Math.round(el.getBoundingClientRect().width);
  const waitForWidth = (el, expected) => new Promise(resolve => {
    const check = () => {
      if (w(el) === expected) resolve(w(el));
      else requestAnimationFrame(check);
    };
    check();
  });

  window.addEventListener("load", async () => {
    const base = w(document.getElementById("base"));
    const dyn = document.getElementById("dyn");
    const adopted = document.getElementById("adopted");
    const frameLeak = document.getElementById("frame-leak");
    const shadowLeak = document.getElementById("shadow-leak");

    // 1. Dynamically inserted <style> synced with Lato, then mutated via CSSOM to Ahem.
    const style = document.createElement("style");
    style.textContent = `@font-face { font-family: DynFace; src: url("/lato.ttf") format("truetype"); }`;
    document.head.appendChild(style);
    void w(dyn);
    const rule = style.sheet.cssRules[0];
    rule.style.src = 'url("/dyn-ahem.ttf") format("truetype")';
    const afterMutate = await waitForWidth(dyn, 80);

    // 2. Disabling and re-enabling the stylesheet reverts to fallback and reloads cleanly.
    style.disabled = true;
    const afterDisable = w(dyn);
    style.disabled = false;
    const afterEnable = await waitForWidth(dyn, 80);

    // 3. deleteRule reverts width back to fallback.
    style.sheet.deleteRule(0);
    const afterDelete = w(dyn);

    // 4. Constructed adoptedStyleSheets adds and removes @font-face cleanly.
    const sheet = new CSSStyleSheet();
    sheet.replaceSync(`@font-face { font-family: AdoptedFace; src: url("/adopted-ahem.ttf") format("truetype"); }`);
    document.adoptedStyleSheets = [sheet];
    const afterAdopt = await waitForWidth(adopted, 80);
    document.adoptedStyleSheets = [];
    const afterUnadopt = w(adopted);

    // 5. Same-origin iframe font stays scoped to the child document; removing the iframe stays clean.
    const childEl = document.getElementById("child");
    const iframeW = w(childEl.contentDocument.getElementById("inside"));
    const parentFrameLeak = w(frameLeak);
    childEl.remove();

    // 6. Shadow DOM lazily triggers and inherits document @font-face; shadow-declared @font-face is ignored and does not leak.
    const sr = document.getElementById("host").attachShadow({ mode: "open" });
    sr.innerHTML = `
      <style>
        @font-face { font-family: ShadowOnly; src: url("/shadow-only.ttf") format("truetype"); }
        span { font-size: 20px; display: inline-block; }
      </style>
      <span id="s-doc" style="font-family: DocForShadow, sans-serif">iiii</span>
      <span id="s-own" style="font-family: ShadowOnly, sans-serif">iiii</span>
    `;
    const shadowDocW = await waitForWidth(sr.getElementById("s-doc"), 80);
    const shadowOwnW = w(sr.getElementById("s-own"));
    const lightShadowLeak = w(shadowLeak);

    testRunner.reportHarnessResults([
      `base=${base}`,
      `mutate=${afterMutate}`,
      `disable=${afterDisable}`,
      `enable=${afterEnable}`,
      `del=${afterDelete}`,
      `adopt=${afterAdopt}`,
      `unadopt=${afterUnadopt}`,
      `iframe=${iframeW}`,
      `frameLeak=${parentFrameLeak}`,
      `shadowDoc=${shadowDocW}`,
      `shadowOwn=${shadowOwnW}`,
      `shadowLeak=${lightShadowLeak}`,
    ].join(" "));
  });
</script>"#;
    let iframe_html = r#"<!DOCTYPE html>
<style>
  @font-face { font-family: DocShared; src: url("/doc-shared.ttf") format("truetype"); }
  @font-face { font-family: IframeOnly; src: url("/iframe-ahem.ttf") format("truetype"); }
  span { font-size: 20px; display: inline-block; font-family: IframeOnly, sans-serif; }
</style>
<span id="shared" style="font-family: DocShared, sans-serif">iiii</span>
<span id="inside">iiii</span>"#;
    let srv = start_server(&[
        (
            "/index.html",
            Route::ok("text/html; charset=utf-8", html.as_bytes().to_vec()),
        ),
        (
            "/iframe.html",
            Route::ok("text/html; charset=utf-8", iframe_html.as_bytes().to_vec()),
        ),
        ("/doc-shared.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        ("/doc-for-shadow.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        ("/lato.ttf", Route::ok("font/ttf", LATO.to_vec())),
        ("/dyn-ahem.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        ("/adopted-ahem.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        ("/iframe-ahem.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        ("/shadow-only.ttf", Route::ok("font/ttf", AHEM.to_vec())),
    ]);
    let result = headless::run_testharness(
        &srv.url("/index.html"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("dynamic font page reports");
    let parts: HashMap<&str, i32> = result
        .split_whitespace()
        .map(|entry| {
            let (k, v) = entry.split_once('=').expect("key=value entry");
            (k, v.parse::<i32>().expect("integer width"))
        })
        .collect();
    let base = parts["base"];
    assert!(
        base < 60,
        "expected proportional fallback baseline: {result}"
    );
    assert_eq!(parts["mutate"], 80, "{result}");
    assert_eq!(parts["disable"], base, "{result}");
    assert_eq!(parts["enable"], 80, "{result}");
    assert_eq!(parts["del"], base, "{result}");
    assert_eq!(parts["adopt"], 80, "{result}");
    assert_eq!(parts["unadopt"], base, "{result}");
    assert_eq!(parts["iframe"], 80, "{result}");
    assert_eq!(parts["frameLeak"], base, "{result}");
    assert_eq!(parts["shadowDoc"], 80, "{result}");
    assert_eq!(parts["shadowOwn"], base, "{result}");
    assert_eq!(parts["shadowLeak"], base, "{result}");

    let requests = srv.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.target == "/doc-shared.ttf")
            .count(),
        1,
        "same-origin parent and iframe sharing a @font-face URL must deduplicate in FontResourceCache"
    );
    assert!(
        !requests.iter().any(|r| r.target == "/shadow-only.ttf"),
        "shadow-declared @font-face must remain ignored and unfetched"
    );
}
