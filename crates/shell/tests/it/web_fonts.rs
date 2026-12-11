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

#[test]
fn font_loading_api_binary_remote_orphan_and_canvas() {
    let ahem_b64 = base64::engine::general_purpose::STANDARD.encode(AHEM);
    let html = format!(
        r#"<!DOCTYPE html>
<meta charset="utf-8">
<style>span {{ font-size: 20px; display: inline-block; }}</style>
<span id="base" style="font-family: sans-serif">iiii</span>
<span id="bin" style="font-family: BinAhem, sans-serif">iiii</span>
<span id="view" style="font-family: ViewAhem, sans-serif">iiii</span>
<span id="orphan" style="font-family: OrphanAhem, sans-serif">iiii</span>
<canvas id="c" width="200" height="40"></canvas>
<script>
  function decodeB64(b64) {{
    const raw = atob(b64);
    const out = new Uint8Array(raw.length);
    for (let i = 0; i < raw.length; i++) out[i] = raw.charCodeAt(i);
    return out;
  }}
  const ahemBytes = decodeB64("{ahem_b64}");
  let orphanResolved = false;
  let loadFiredBeforeOrphan = false;
  const orphanEvents = [];
  document.fonts.addEventListener("loading", () => orphanEvents.push("loading"));
  document.fonts.addEventListener("loadingdone", () => orphanEvents.push("done"));

  const orphanSlow = new FontFace("OrphanAhem", 'url("/orphan-slow.ttf")');
  const orphanPromise = orphanSlow.load().then(face => {{
    orphanResolved = true;
    return face.status;
  }});
  const statusWithOrphan = document.fonts.status;

  window.addEventListener("load", async () => {{
    loadFiredBeforeOrphan = !orphanResolved;
    const orphanEventsAtLoad = orphanEvents.length;
    const w = id => Math.round(document.getElementById(id).getBoundingClientRect().width);
    const base = w("base");

    // 1. ArrayBuffer & offset Uint8Array (mutated right after construction).
    const binFace = new FontFace("BinAhem", ahemBytes.buffer.slice(0));
    const padded = new Uint8Array(ahemBytes.length + 6);
    padded.set(ahemBytes, 3);
    const sliceView = new Uint8Array(padded.buffer, 3, ahemBytes.length);
    const viewFace = new FontFace("ViewAhem", sliceView);
    padded.fill(0);
    document.fonts.add(binFace);
    document.fonts.add(viewFace);
    await Promise.all([binFace.loaded, viewFace.loaded]);
    const binW = w("bin");
    const viewW = w("view");
    const ctx = document.getElementById("c").getContext("2d");
    ctx.font = "20px BinAhem, sans-serif";
    const canvasW = Math.round(ctx.measureText("iiii").width);

    // 2. Invalid and empty BufferSource reject with SyntaxError.
    const badBin = new FontFace("BadBin", new Uint8Array([1, 2, 3, 4]));
    const emptyBin = new FontFace("EmptyBin", new Uint8Array(0));
    const badErr = await badBin.loaded.then(() => "ok", e => e.name);
    const emptyErr = await emptyBin.loaded.then(() => "ok", e => e.name);

    // 3. Remote deduplication, fallback src recovery, and exhaustion.
    const r1 = new FontFace("Shared1", 'url("/shared-ahem.ttf")');
    const r2 = new FontFace("Shared2", 'url("/shared-ahem.ttf")');
    await Promise.all([r1.load(), r2.load()]);
    const fb = new FontFace("FallbackOk", 'url("/missing-1.ttf"), url("/backup-ahem.ttf")');
    await fb.load();
    const gone = new FontFace("Gone", 'url("/missing-only.ttf")');
    gone.load();
    const goneErr = await gone.loaded.then(() => "ok", e => e.name);

    // 4. Orphan finishes cleanly without blocking load, and adding applies immediately.
    const orphanStatus = await orphanPromise;
    document.fonts.add(orphanSlow);
    const orphanW = w("orphan");

    testRunner.reportHarnessResults([
      `base=${{base}}`,
      `statusWithOrphan=${{statusWithOrphan}}`,
      `loadBeforeOrphan=${{loadFiredBeforeOrphan}}`,
      `bin=${{binW}}`,
      `view=${{viewW}}`,
      `canvas=${{canvasW}}`,
      `badErr=${{badErr}}:${{badBin.status}}`,
      `emptyErr=${{emptyErr}}:${{emptyBin.status}}`,
      `shared=${{r1.status}}:${{r2.status}}`,
      `fb=${{fb.status}}`,
      `goneErr=${{goneErr}}:${{gone.status}}`,
      `orphan=${{orphanStatus}}:${{orphanW}}:${{orphanEventsAtLoad}}`,
    ].join(" "));
  }});
</script>"#
    );
    let srv = start_server(&[
        (
            "/index.html",
            Route::ok("text/html; charset=utf-8", html.into_bytes()),
        ),
        (
            "/orphan-slow.ttf",
            Route::ok("font/ttf", AHEM.to_vec()).with_delay(Duration::from_millis(180)),
        ),
        ("/shared-ahem.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        ("/backup-ahem.ttf", Route::ok("font/ttf", AHEM.to_vec())),
    ]);
    let result = headless::run_testharness(
        &srv.url("/index.html"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("font loading API binary/remote page reports");
    let parts: HashMap<&str, &str> = result
        .split_whitespace()
        .map(|entry| entry.split_once('=').expect("key=value"))
        .collect();
    assert!(parts["base"].parse::<i32>().unwrap() < 60, "{result}");
    assert_eq!(parts["statusWithOrphan"], "loaded", "{result}");
    assert_eq!(parts["loadBeforeOrphan"], "true", "{result}");
    assert_eq!(parts["bin"], "80", "{result}");
    assert_eq!(parts["view"], "80", "{result}");
    assert_eq!(parts["canvas"], "80", "{result}");
    assert_eq!(parts["badErr"], "SyntaxError:error", "{result}");
    assert_eq!(parts["emptyErr"], "SyntaxError:error", "{result}");
    assert_eq!(parts["shared"], "loaded:loaded", "{result}");
    assert_eq!(parts["fb"], "loaded", "{result}");
    assert_eq!(parts["goneErr"], "NetworkError:error", "{result}");
    assert_eq!(parts["orphan"], "loaded:80:0", "{result}");

    let requests = srv.requests();
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.target == "/shared-ahem.ttf")
            .count(),
        1,
        "script-created remote FontFace loads must share FontResourceCache"
    );
    assert_eq!(
        requests
            .iter()
            .filter(|r| r.target == "/orphan-slow.ttf")
            .count(),
        1,
        "adding an already-loaded orphan FontFace must not refetch"
    );
}

#[test]
fn font_loading_api_css_connected_bidirectional_match_and_events() {
    let html = r#"<!DOCTYPE html>
<meta charset="utf-8">
<html style="font-weight: 400">
<head></head>
<body>
<iframe id="child"></iframe>
<script>
  function nextTask() {
    return new Promise(resolve => setTimeout(resolve, 0));
  }
  window.addEventListener("load", async () => {
    const log = [];

    // 1. Synchronous visibility after appending <style>, identity across unrelated edits,
    //    and bidirectional descriptor updates (top-level and nested @media).
    const style = document.createElement("style");
    style.textContent = `
      @font-face { font-family: CssSync; src: url("/ahem.ttf"); font-weight: 400; }
      @media all {
        @font-face { font-family: MediaSync; src: url("/ahem.ttf"); font-style: normal; }
      }
    `;
    document.head.appendChild(style);
    const list1 = [...document.fonts];
    const cssFace = list1.find(f => f.family === "CssSync");
    const mediaFace = list1.find(f => f.family === "MediaSync");
    log.push(`sync=${list1.length}`);

    style.sheet.insertRule("body { color: rgb(1, 2, 3); }", 2);
    style.sheet.deleteRule(2);
    log.push(`sameAfterEdit=${[...document.fonts][0] === cssFace}`);

    cssFace.weight = "700";
    const cssRule = style.sheet.cssRules[0];
    log.push(`faceToRule=${cssRule.style.fontWeight}`);
    cssRule.style.fontWeight = "600";
    log.push(`ruleToFace=${cssFace.weight}:${[...document.fonts][0] === cssFace}`);

    const mediaRule = style.sheet.cssRules[1].cssRules[0];
    mediaFace.style = "italic";
    log.push(`mediaToRule=${mediaRule.style.fontStyle}`);
    mediaRule.style.fontStyle = "oblique";
    log.push(`mediaToFace=${mediaFace.style}:${[...document.fonts][1] === mediaFace}`);

    await cssFace.load();
    style.sheet.deleteRule(0);
    log.push(`disconnected=${!document.fonts.has(cssFace)}:${cssFace.status}`);

    // 2. load() / check() unicode-range matching, relative weight against documentElement,
    //    no root element fallback, failed face handling, and tamper resistance.
    const latin = new FontFace("Subset", 'url("/ahem.ttf")', { unicodeRange: "U+0041-005A" });
    const digit = new FontFace("Subset", 'url("/ahem.ttf")', { unicodeRange: "U+0030-0039" });
    const bold = new FontFace("Weights", 'url("/ahem.ttf")', { weight: "700" });
    const light = new FontFace("Weights", 'url("/ahem.ttf")', { weight: "400" });
    const broken = new FontFace("Broken", 'url("/nope.ttf")');
    for (const f of [latin, digit, bold, light, broken]) document.fonts.add(f);

    log.push(`checkBefore=${document.fonts.check("16px Subset", "A")}`);
    log.push(`checkEmpty=${document.fonts.check("16px MissingFace", "A")}:${document.fonts.check("16px Subset", "!")}`);
    const emptyLoad = await document.fonts.load("16px MissingFace");
    log.push(`emptyLoad=${emptyLoad.length}`);

    const origAll = Promise.all;
    Promise.all = () => { throw new Error("tampered Promise.all"); };
    Object.defineProperty(Array.prototype, "0", {
      configurable: true,
      set() { throw new Error("tampered Array.prototype[0]"); },
    });
    const matchedLatin = await document.fonts.load("16px Subset", "AB");
    delete Array.prototype[0];
    Promise.all = origAll;
    log.push(`subset=${matchedLatin.length === 1 && matchedLatin[0] === latin}:${digit.status}:${document.fonts.check("16px Subset", "A")}`);

    document.documentElement.style.fontWeight = "400";
    const matchedBolder = await document.fonts.load("bolder 16px Weights", "x");
    log.push(`bolder=${matchedBolder.length === 1 && matchedBolder[0] === bold}`);

    const savedRoot = document.documentElement;
    savedRoot.remove();
    const noRootOk = document.fonts.check("16px Subset", "A");
    document.appendChild(savedRoot);
    log.push(`noRoot=${noRootOk}`);

    const brokenErr = await document.fonts.load("16px Broken", "x").then(() => "ok", e => e.name);
    log.push(`broken=${brokenErr}:${document.fonts.check("16px Broken", "x")}`);

    // Wait for prior batch task to settle before recording coalesced event order.
    await document.fonts.ready;
    await nextTask();

    // 3. Coalesced event order: loading (single batched event) -> chained load stays
    //    loading -> loadingdone -> loadingerror -> ready.
    const trace = [];
    const e1 = new FontFace("Ev1", 'url("/slow-ev1.ttf")');
    const e2 = new FontFace("Ev2", 'url("/slow-ev2.ttf")');
    const e3 = new FontFace("Ev3", 'url("/slow-ev3.ttf")');
    const eFail = new FontFace("EvFail", 'url("/missing-ev.ttf")');
    for (const f of [e1, e2, e3, eFail]) document.fonts.add(f);
    let chained = false;
    document.fonts.onloading = ev => {
      trace.push(`loading:${ev.fontfaces.map(f => f.family).sort().join(",")}`);
      if (!chained) {
        chained = true;
        e3.load();
      }
    };
    document.fonts.onloadingdone = ev => {
      trace.push(`done:${document.fonts.status}:${ev.fontfaces.map(f => f.family).sort().join(",")}`);
    };
    document.fonts.onloadingerror = ev => {
      trace.push(`error:${ev.fontfaces.map(f => f.family).join(",")}`);
    };
    e1.load();
    e2.load();
    eFail.load();
    const readyPromise = document.fonts.ready;
    readyPromise.then(() => trace.push(`ready:${document.fonts.status}`));
    await readyPromise;
    await nextTask();
    log.push(`events=${trace.join(">")}`);

    // 4. Synchronous cache hit still queues loading -> loadingdone -> ready without loadingerror.
    const hitTrace = [];
    const hitFace = new FontFace("CacheHit", 'url("/ahem.ttf")');
    document.fonts.add(hitFace);
    document.fonts.onloading = ev => hitTrace.push(`l:${ev.fontfaces.length}`);
    document.fonts.onloadingdone = ev => hitTrace.push(`d:${ev.fontfaces.length}`);
    document.fonts.onloadingerror = ev => hitTrace.push(`e:${ev.fontfaces.length}`);
    hitFace.load();
    const hitReady = document.fonts.ready;
    hitReady.then(() => hitTrace.push("r"));
    await hitReady;
    await nextTask();
    log.push(`hit=${hitFace.status}:${hitTrace.join(">")}`);

    // 5. Cross-document attach of a detached script FontFace onto a same-origin iframe.
    const childDoc = document.getElementById("child").contentDocument;
    childDoc.body.innerHTML = '<span id="s" style="font-size:20px;display:inline-block;font-family:CrossAhem,sans-serif">iiii</span>';
    const crossFace = new FontFace("CrossAhem", 'url("/ahem.ttf")');
    childDoc.fonts.add(crossFace);
    await crossFace.load();
    const childW = Math.round(childDoc.getElementById("s").getBoundingClientRect().width);
    log.push(`cross=${childW}`);

    // 6. Reading `document.fonts.ready` right after adding an unloaded script face used by
    //    DOM text flushes layout first so `ready` waits until that fetch completes.
    const lazySpan = document.createElement("span");
    lazySpan.style.cssText = "font-size:20px;display:inline-block;font-family:LazyReadyAhem,sans-serif";
    lazySpan.textContent = "iiii";
    document.body.appendChild(lazySpan);
    const lazyFace = new FontFace("LazyReadyAhem", 'url("/lazy-ready.ttf")');
    document.fonts.add(lazyFace);
    await document.fonts.ready;
    log.push(`lazyReady=${lazyFace.status}:${Math.round(lazySpan.getBoundingClientRect().width)}`);

    testRunner.reportHarnessResults(log.join(" "));
  });
</script>
</body>
</html>"#;
    let srv = start_server(&[
        (
            "/index.html",
            Route::ok("text/html; charset=utf-8", html.as_bytes().to_vec()),
        ),
        ("/ahem.ttf", Route::ok("font/ttf", AHEM.to_vec())),
        (
            "/slow-ev1.ttf",
            Route::ok("font/ttf", AHEM.to_vec()).with_delay(Duration::from_millis(60)),
        ),
        (
            "/slow-ev2.ttf",
            Route::ok("font/ttf", AHEM.to_vec()).with_delay(Duration::from_millis(90)),
        ),
        (
            "/slow-ev3.ttf",
            Route::ok("font/ttf", AHEM.to_vec()).with_delay(Duration::from_millis(120)),
        ),
        (
            "/lazy-ready.ttf",
            Route::ok("font/ttf", AHEM.to_vec()).with_delay(Duration::from_millis(80)),
        ),
    ]);
    let result = headless::run_testharness(
        &srv.url("/index.html"),
        Duration::from_secs(30),
        Default::default(),
    )
    .expect("font loading API css-connected/events page reports");
    let parts: HashMap<&str, &str> = result
        .split_whitespace()
        .map(|entry| entry.split_once('=').expect("key=value"))
        .collect();
    assert_eq!(parts["sync"], "2", "{result}");
    assert_eq!(parts["sameAfterEdit"], "true", "{result}");
    assert_eq!(parts["faceToRule"], "700", "{result}");
    assert_eq!(parts["ruleToFace"], "600:true", "{result}");
    assert_eq!(parts["mediaToRule"], "italic", "{result}");
    assert_eq!(parts["mediaToFace"], "oblique:true", "{result}");
    assert_eq!(parts["disconnected"], "true:loaded", "{result}");
    assert_eq!(parts["checkBefore"], "false", "{result}");
    assert_eq!(parts["checkEmpty"], "true:true", "{result}");
    assert_eq!(parts["emptyLoad"], "0", "{result}");
    assert_eq!(parts["subset"], "true:unloaded:true", "{result}");
    assert_eq!(parts["bolder"], "true", "{result}");
    assert_eq!(parts["noRoot"], "true", "{result}");
    assert_eq!(parts["broken"], "NetworkError:false", "{result}");
    assert_eq!(
        parts["events"], "loading:Ev1,Ev2,EvFail>done:loaded:Ev1,Ev2,Ev3>error:EvFail>ready:loaded",
        "{result}"
    );
    assert_eq!(parts["hit"], "loaded:l:1>d:1>r", "{result}");
    assert_eq!(parts["cross"], "80", "{result}");
    assert_eq!(parts["lazyReady"], "loaded:80", "{result}");
}
