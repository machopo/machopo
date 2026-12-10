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
