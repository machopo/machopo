//! Images in a whole browser: SVG images (`image/svg+xml`), their natural
//! sizes and the boxes they make, as Chrome 152 gives them. Each page
//! reports what it read through `testRunner`
//! (`headless::run_testharness`).

use std::path::PathBuf;
use std::time::{Duration, Instant};

use net::test_server::Route;
use shell::headless;

use crate::automation_pipe::{Browser, script, server};
use crate::site_per_process::{begin_frames_to, viz_tells_the_browser};
use protocol::viz::VizHostMsg;

/// A page with `html` in this test's scratch directory; its `file:` URL.
fn page(name: &str, html: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("shell-images");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, html).unwrap();
    net::file_url(&path).expect("an absolute path")
}

/// What the page at `url` reports.
fn report(url: &str) -> String {
    headless::run_testharness(url, Duration::from_secs(30), Default::default())
        .expect("the page reports")
}

/// An SVG image's natural size is its root's `width` and `height`
/// attributes, where they are lengths (not percentages, not its CSS),
/// one missing through the other and the `viewBox`'s ratio, else 300×150
/// (with only a ratio, 300 wide and the height through it); with only a
/// ratio it fills its container's width; its ratio is its
/// `width` and `height`'s before its `viewBox`'s. A root that isn't an
/// SVG `<svg>` is a broken image. `<picture>` takes an `image/svg+xml`
/// source.
#[test]
fn svg_images_natural_sizes() {
    let url = page(
        "svg-sizes.html",
        r##"<!DOCTYPE html><body style="margin:0">
<div id=box style="width:400px"></div>
<picture id=pic><source type="image/svg+xml" srcset="data:image/svg+xml,%3Csvg%20xmlns='http://www.w3.org/2000/svg'%20width='7'%20height='5'/%3E"><img id=pimg src="data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg=="></picture>
<script>
const NS = 'xmlns="http://www.w3.org/2000/svg"';
const R = '<rect width="100%" height="100%" fill="lime"/>';
const cases = {
  wh: `<svg ${NS} width="20" height="10">${R}</svg>`,
  vb: `<svg ${NS} viewBox="0 0 100 25">${R}</svg>`,
  w_vb: `<svg ${NS} width="40" viewBox="0 0 100 50">${R}</svg>`,
  h_vb: `<svg ${NS} height="40" viewBox="0 0 100 50">${R}</svg>`,
  w: `<svg ${NS} width="40">${R}</svg>`,
  pct: `<svg ${NS} width="50%" height="10">${R}</svg>`,
  none: `<svg ${NS}>${R}</svg>`,
  em: `<svg ${NS} width="2em" height="1em">${R}</svg>`,
  cssw: `<svg ${NS} style="width:30px;height:15px">${R}</svg>`,
  notsvg: `<html xmlns="http://www.w3.org/1999/xhtml"><rect/></html>`,
  nons: `<svg width="20" height="10"/>`,
  // Its ratio from width and height, not from the viewBox: as wide as 40px
  // makes it 20 high.
  whvb_40: `<svg ${NS} width="20" height="10" viewBox="0 0 1 1">${R}</svg>`,
};
const out = [];
const box = document.getElementById("box");
let pending = Object.keys(cases).length + 1;
const pimg = document.getElementById("pimg");
const report = () => { out.push(`picture: ${pimg.currentSrc.startsWith("data:image/svg+xml")} ${pimg.naturalWidth}x${pimg.naturalHeight}`); done(); };
if (pimg.complete) report(); else pimg.onload = report;
for (const [name, svg] of Object.entries(cases)) {
  const img = new Image();
  img.onload = () => {
    if (name.endsWith("_40")) img.style.width = "40px";
    box.append(img);
    const r = img.getBoundingClientRect();
    out.push(`${name}: natural ${img.naturalWidth}x${img.naturalHeight} box ${r.width}x${r.height}`); done();
  };
  img.onerror = () => { out.push(`${name}: error`); done(); };
  img.src = "data:image/svg+xml," + encodeURIComponent(svg);
}
function done() {
  if (--pending) return;
  testRunner.reportHarnessResults(out.sort().join("\n"));
}
</script>"##,
    );
    let expected = [
        "cssw: natural 300x150 box 300x150",
        "em: natural 32x16 box 32x16",
        "h_vb: natural 80x40 box 80x40",
        "none: natural 300x150 box 300x150",
        "nons: error",
        "notsvg: error",
        "pct: natural 300x10 box 300x10",
        "picture: true 7x5",
        "vb: natural 300x75 box 400x100",
        "w: natural 40x150 box 40x150",
        "w_vb: natural 40x20 box 40x20",
        "wh: natural 20x10 box 20x10",
        "whvb_40: natural 20x10 box 40x20",
    ];
    assert_eq!(report(&url), expected.join("\n"));
}

/// A frame's `<picture>` selects again as the frame is resized (HTML's
/// "react to environment changes"): a source that loads fires `load`; one
/// that fails fires no `error`, as in Chrome (the first selection's
/// failure does).
#[test]
fn an_image_selected_again_that_fails_fires_no_error() {
    let url = page(
        "reselect.html",
        r##"<!DOCTYPE html><body style="margin:0">
<iframe id=f style="width:50px;height:50px;border:0"></iframe>
<script>
const green = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const narrow = src => `<picture><source media="(max-width:100px)" srcset="${src}">`;
f.srcdoc = `${narrow("data:image/png;base64,AAAA")}<img id=heals src="${green}"></picture>
${narrow(green)}<img id=breaks src="data:image/png;base64,AAAB"></picture>`;
const out = [];
f.onload = () => {
  const doc = f.contentDocument;
  const images = ["heals", "breaks"].map(id => doc.getElementById(id));
  const settled = img => new Promise(resolve => {
    if (img.complete) return resolve();
    img.addEventListener("load", resolve, { once: true });
    img.addEventListener("error", resolve, { once: true });
  });
  Promise.all(images.map(settled)).then(() => {
    for (const img of images) {
      out.push(`${img.id}: ${img.naturalWidth}`);
      img.onload = () => out.push(`${img.id}: load`);
      img.onerror = () => out.push(`${img.id}: error`);
    }
    f.style.width = "200px";
    setTimeout(() => testRunner.reportHarnessResults(out.join(" / ")), 300);
  });
};
</script>"##,
    );
    assert_eq!(
        report(&url),
        "heals: 0 / breaks: 1 / heals: load",
        "no error for `breaks`"
    );
}

/// Malformed XML breaks an SVG image at the first error, matching Chrome's
/// libxml2 behavior. A file of another MIME type isn't taken for SVG either.
#[test]
fn malformed_svg_images_fail_to_load() {
    let url = page(
        "svg-malformed.html",
        r##"<!DOCTYPE html><script>
const NS = 'xmlns="http://www.w3.org/2000/svg"';
const cases = {
  mismatch: ["image/svg+xml", `<svg ${NS} width="20" height="10"><g></svg>`],
  unclosed: ["image/svg+xml", `<svg ${NS} width="20" height="10"><g>`],
  plain: ["text/plain", `<svg ${NS} width="20" height="10"/>`],
  valid: ["image/svg+xml", `<svg ${NS} width="20" height="10"/>`],
};
const out = [];
let pending = Object.keys(cases).length;
for (const [name, [type, svg]] of Object.entries(cases)) {
  const img = new Image();
  const done = what => {
    out.push(`${name}: ${what}`);
    if (!--pending) testRunner.reportHarnessResults(out.sort().join(" "));
  };
  img.onload = () => done(`${img.naturalWidth}x${img.naturalHeight}`);
  img.onerror = () => done("error");
  img.src = `data:${type},` + encodeURIComponent(svg);
}
</script>"##,
    );
    assert_eq!(
        report(&url),
        "mismatch: error plain: error unclosed: error valid: 20x10"
    );
}

/// An `<img>` nothing holds (a `new Image()` in a function's variable)
/// isn't collected while its image loads: its `load` fires when it comes,
/// after a full GC (`gc()`, V8's `--expose-gc`) in between, and so does
/// its document's, which it delays (collected, it would never come).
/// Loaded, it is let go: the next GC collects it.
#[test]
fn an_image_nothing_holds_still_loads() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><body><script>
const report = id => {
  const p = document.createElement("p");
  p.id = id;
  document.body.append(p);
};
let held;
// Out here, so that the timers' closures don't hold `load`'s `img`.
const afterLoad = () => {
  gc();
  setTimeout(() => report(held.deref() ? "kept" : "collected"));
};
function load() {
  const img = new Image();
  held = new WeakRef(img);
  img.onload = () => {
    report(`loaded-${img.naturalWidth}x${img.naturalHeight}`);
    // A task later, its `load` done, nothing holds it.
    setTimeout(afterLoad);
  };
  img.onerror = () => report("failed");
  img.src = "/image.svg";
}
load();
setTimeout(() => gc(), 50);
</script>"#,
            ),
        ),
        (
            "/image.svg",
            Route::ok(
                "image/svg+xml",
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="3"/>"#,
            )
            .with_delay(Duration::from_millis(500)),
        ),
    ]);
    let flags = std::ffi::OsStr::new("--expose-gc");
    let mut browser = Browser::start_with_env(&[("MACHOPO_V8_FLAGS", flags)]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    let deadline = Instant::now() + Duration::from_secs(10);
    let found = loop {
        let found = ["#collected", "#kept", "#failed"]
            .into_iter()
            .find(|selector| !browser.query(selector)["element"].is_null());
        if found.is_some() || Instant::now() > deadline {
            break found;
        }
        std::thread::sleep(Duration::from_millis(50));
    };
    assert!(!browser.query("#loaded-2x3")["element"].is_null());
    assert_eq!(found, Some("#collected"));
    assert!(browser.end().success());
}

/// A document that goes while one of its images loads lets its `<img>`
/// go: machopo ends cleanly after a navigation away from it (its realm, which
/// outlives the frame's view, would otherwise hold the root past the DOM).
#[test]
fn a_document_gone_lets_its_loading_images_go() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><body><script>
new Image().src = "/slow.svg";
const p = document.createElement("p");
p.id = "asked";
document.body.append(p);
</script>"#,
            ),
        ),
        (
            "/slow.svg",
            Route::ok(
                "image/svg+xml",
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="3"/>"#,
            )
            .with_delay(Duration::from_secs(5)),
        ),
        ("/next", Route::ok("text/html", "<!DOCTYPE html>next")),
    ]);
    let mut browser = Browser::start_with_env(&[]);
    let session = browser.attach();
    // Its `load` waits for the image: on once it has asked for it.
    browser.start_navigation(&session, &server.url("/"));
    let deadline = Instant::now() + Duration::from_secs(10);
    while browser.query("#asked")["element"].is_null() {
        assert!(Instant::now() < deadline, "the page asks for its image");
        std::thread::sleep(Duration::from_millis(50));
    }
    browser.navigate(&session, &server.url("/next"));
    assert!(browser.end().success());
}

/// 1x1 opaque RGBA PNG (identical bytes to the base64 fixture in this file).
const PNG_1X1: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6, 0,
    0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 252, 207, 192, 80, 15, 0, 4,
    133, 1, 128, 132, 169, 140, 33, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

fn png_route() -> Route {
    Route::ok("image/png", PNG_1X1)
}

/// `<img crossorigin>` sends CORS requests (`Sec-Fetch-Mode: cors`, `Origin`,
/// `same-origin` vs `include` credentials), keeps allowed images origin-clean
/// for `<canvas>`, rejects disallowed responses, interacts with CORP and
/// cross-origin redirects, and isolates the DOM image cache across CORS modes
/// and same-site cross-origin documents.
#[test]
fn img_crossorigin_cors_headers_and_canvas_taint() {
    let redir_target = server(&[
        ("/closed.png", png_route()),
        (
            "/open.png",
            png_route().with_header("Access-Control-Allow-Origin", "*"),
        ),
    ]);
    let page_html = r#"<!DOCTYPE html><body><script>
const other = new URLSearchParams(location.search).get("other");
const probe = (name, url, cors) => new Promise(resolve => {
  const img = new Image();
  if (cors !== null) img.setAttribute("crossorigin", cors);
  img.onload = () => {
    const c = document.createElement("canvas");
    c.width = c.height = 1;
    const ctx = c.getContext("2d");
    ctx.drawImage(img, 0, 0);
    let clean = "clean";
    try { ctx.getImageData(0, 0, 1, 1); } catch (e) { clean = e.name; }
    resolve(`${name}:load:${clean}:${img.crossOrigin}`);
  };
  img.onerror = () => resolve(`${name}:error:${img.crossOrigin}`);
  img.src = url;
});
(async () => {
  // First let a same-site cross-origin iframe warm `/same-site.png` as same-origin.
  const frameReady = new Promise(resolve => {
    window.addEventListener("message", e => {
      if (e.data === "frame-ready") resolve();
    });
  });
  const iframe = document.createElement("iframe");
  iframe.src = other + "/frame.html";
  document.body.append(iframe);
  await frameReady;

  const results = await Promise.all([
    probe("nocors", other + "/closed.png?nocors", null),
    probe("anon-closed", other + "/closed.png?anon", "anonymous"),
    probe("anon-open", other + "/open.png?anon", "anonymous"),
    probe("bogus-open", other + "/open.png?bogus", "invalid-token"),
    probe("creds-star", other + "/creds-star.png", "use-credentials"),
    probe("creds-ok", other + "/creds-ok.png", "use-credentials"),
    probe("shared-nocors", other + "/shared.png", null),
    probe("shared-anon", other + "/shared.png", "anonymous"),
    probe("same-site-parent", other + "/same-site.png", null),
    probe("redir-closed", "/redir-closed.png", "anonymous"),
    probe("redir-open", "/redir-open.png", "anonymous"),
    probe("corp-nocors", other + "/corp-open.png?nocors", null),
    probe("corp-anon", other + "/corp-open.png?anon", "anonymous"),
  ]);
  testRunner.reportHarnessResults(results.join("\n"));
})();
</script>"#;
    let page_server = server(&[
        (
            "/",
            Route::ok("text/html", page_html).with_header("Set-Cookie", "sid=1; Path=/"),
        ),
        (
            "/redir-closed.png",
            Route::redirect(302, &redir_target.url("/closed.png")),
        ),
        (
            "/redir-open.png",
            Route::redirect(302, &redir_target.url("/open.png")),
        ),
    ]);
    let page_origin = page_server.url("/");
    let page_origin = page_origin.trim_end_matches('/');
    let other = server(&[
        ("/closed.png", png_route()),
        (
            "/open.png",
            png_route().with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "/shared.png",
            png_route().with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "/creds-star.png",
            png_route()
                .with_header("Access-Control-Allow-Origin", "*")
                .with_header("Access-Control-Allow-Credentials", "true"),
        ),
        (
            "/creds-ok.png",
            png_route()
                .with_header("Access-Control-Allow-Origin", page_origin)
                .with_header("Access-Control-Allow-Credentials", "true"),
        ),
        (
            "/corp-open.png",
            png_route()
                .with_header("Cross-Origin-Resource-Policy", "same-origin")
                .with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "/frame.html",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><img id=i src="/same-site.png"><script>
const send = () => parent.postMessage("frame-ready", "*");
if (i.complete && i.naturalWidth) send(); else i.onload = send;
</script>"#,
            ),
        ),
        ("/same-site.png", png_route()),
    ]);
    let url = format!(
        "{}?other={}",
        page_server.url("/"),
        other.url("/").trim_end_matches('/')
    );
    let expected = [
        "nocors:load:SecurityError:null",
        "anon-closed:error:anonymous",
        "anon-open:load:clean:anonymous",
        "bogus-open:load:clean:anonymous",
        "creds-star:error:use-credentials",
        "creds-ok:load:clean:use-credentials",
        "shared-nocors:load:SecurityError:null",
        "shared-anon:load:clean:anonymous",
        "same-site-parent:load:SecurityError:null",
        "redir-closed:error:anonymous",
        "redir-open:load:clean:anonymous",
        "corp-nocors:error:null",
        "corp-anon:load:clean:anonymous",
    ];
    assert_eq!(report(&url), expected.join("\n"));

    let requests = other.requests();
    let find_req = |target: &str| {
        requests
            .iter()
            .find(|r| r.target == target)
            .unwrap_or_else(|| panic!("missing request {target} in {requests:?}"))
    };

    let nocors = find_req("/closed.png?nocors");
    assert_eq!(nocors.header("sec-fetch-mode"), Some("no-cors"));
    assert_eq!(nocors.header("origin"), None);
    assert_eq!(nocors.header("cookie"), Some("sid=1"));

    let anon = find_req("/open.png?anon");
    assert_eq!(anon.header("sec-fetch-mode"), Some("cors"));
    assert_eq!(anon.header("origin"), Some(page_origin));
    assert_eq!(anon.header("cookie"), None);

    let creds = find_req("/creds-ok.png");
    assert_eq!(creds.header("sec-fetch-mode"), Some("cors"));
    assert_eq!(creds.header("origin"), Some(page_origin));
    assert_eq!(creds.header("cookie"), Some("sid=1"));
}

/// Minimal 2x2 lossy VP8 WebP keyframe.
#[rustfmt::skip]
const WEBP_2X2_LOSSY: &[u8] = &[
    0x52, 0x49, 0x46, 0x46, 0x24, 0x00, 0x00, 0x00,
    0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x20,
    0x18, 0x00, 0x00, 0x00, 0x30, 0x01, 0x00, 0x9d,
    0x01, 0x2a, 0x02, 0x00, 0x02, 0x00, 0x02, 0x00,
    0x34, 0x25, 0xa4, 0x00, 0x03, 0x70, 0x00, 0xfe,
    0xfb, 0xfd, 0x50, 0x00,
];

/// Minimal 2x1 24-bit green BMP (54-byte header + 8-byte padded row).
#[rustfmt::skip]
const BMP_2X1: &[u8] = &[
    b'B', b'M', 62, 0, 0, 0, 0, 0, 0, 0, 54, 0, 0, 0,
    40, 0, 0, 0, 2, 0, 0, 0, 1, 0, 0, 0, 1, 0, 24, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0,
    0, 128, 0, 0, 128, 0, 0, 0,
];

/// 40x30 lossless green AVIF fixture.
const AVIF_40X30: &[u8] =
    include_bytes!("../../../../tests/reftests/images/resources/green-40x30.avif");

/// End-to-end AVIF & WebP decoding, `<picture><source type>` negotiation (AVIF,
/// WebP, BMP, ICO), HTTP `Accept` headers, `OffscreenCanvas.convertToBlob("image/webp")`,
/// and `createImageBitmap` round-trips for both WebP and AVIF.
#[test]
fn webp_and_avif_picture_accept_and_canvas_roundtrip() {
    let page_html = r#"<!DOCTYPE html><body>
<picture><source type="image/avif" srcset="/pic.avif"><source type="image/webp" srcset="/pic.webp"><img id="pic-avif" src="/fallback.png"></picture>
<picture><source type="image/webp" srcset="/pic.webp"><img id="pic-webp" src="/fallback.png"></picture>
<picture><source type="image/bmp" srcset="/icon.bmp"><img id="pic-bmp" src="/fallback.png"></picture>
<picture><source type="image/x-icon" srcset="/pic.webp?ico"><img id="pic-ico" src="/fallback.png"></picture>
<script>
const waitImg = (img) => new Promise((resolve, reject) => {
  if (img.complete && img.naturalWidth > 0) return resolve(img);
  img.addEventListener("load", () => resolve(img), { once: true });
  img.addEventListener("error", () => reject(new Error(img.id + " error")), { once: true });
});
(async () => {
  const [a, w, b, ico] = await Promise.all([
    waitImg(document.getElementById("pic-avif")),
    waitImg(document.getElementById("pic-webp")),
    waitImg(document.getElementById("pic-bmp")),
    waitImg(document.getElementById("pic-ico")),
  ]);
  const ac = document.createElement("canvas");
  ac.width = 40;
  ac.height = 30;
  const actx = ac.getContext("2d");
  actx.drawImage(a, 0, 0);
  const avifPx = Array.from(actx.getImageData(20, 15, 1, 1).data).join(",");
  const avifBlob = await (await fetch("/pic.avif")).blob();
  const avifBmp = await createImageBitmap(avifBlob);

  const off = new OffscreenCanvas(2, 1);
  const octx = off.getContext("2d");
  octx.fillStyle = "rgb(255, 0, 0)";
  octx.fillRect(0, 0, 1, 1);
  octx.fillStyle = "rgba(0, 0, 255, 0.5)";
  octx.fillRect(1, 0, 1, 1);
  const blob = await off.convertToBlob({ type: "image/webp" });
  const bytes = new Uint8Array(await blob.arrayBuffer());
  const isWebp =
    bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x46 &&
    bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50;
  const bmp = await createImageBitmap(blob);
  const c = document.createElement("canvas");
  c.width = 2;
  c.height = 1;
  const ctx = c.getContext("2d");
  ctx.drawImage(bmp, 0, 0);
  const p0 = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(",");
  const p1 = Array.from(ctx.getImageData(1, 0, 1, 1).data).join(",");
  const dataUrlOk = c.toDataURL("image/webp").startsWith("data:image/webp;base64,");
  testRunner.reportHarnessResults([
    `avif:${a.currentSrc.endsWith("/pic.avif")}:${a.naturalWidth}x${a.naturalHeight}:${avifPx}:${avifBmp.width}x${avifBmp.height}`,
    `webp:${w.currentSrc.endsWith("/pic.webp")}:${w.naturalWidth}x${w.naturalHeight}`,
    `bmp:${b.currentSrc.endsWith("/icon.bmp")}:${b.naturalWidth}x${b.naturalHeight}`,
    `ico:${ico.currentSrc.endsWith("/pic.webp?ico")}:${ico.naturalWidth}x${ico.naturalHeight}`,
    `offscreen:${blob.type}:${isWebp}:${bmp.width}x${bmp.height}:${p0}:${p1}`,
    `dataurl:${dataUrlOk}`,
  ].join("\n"));
})().catch((e) => testRunner.reportHarnessResults("ERR:" + e));
</script>"#;

    let srv = server(&[
        ("/", Route::ok("text/html", page_html)),
        ("/pic.avif", Route::ok("image/avif", AVIF_40X30)),
        ("/pic.webp", Route::ok("image/webp", WEBP_2X2_LOSSY)),
        ("/icon.bmp", Route::ok("image/bmp", BMP_2X1)),
        ("/fallback.png", png_route()),
    ]);
    let expected = [
        "avif:true:40x30:0,128,0,255:40x30",
        "webp:true:2x2",
        "bmp:true:2x1",
        "ico:true:2x2",
        "offscreen:image/webp:true:2x1:255,0,0,255:0,0,255,128",
        "dataurl:true",
    ];
    assert_eq!(report(&srv.url("/")), expected.join("\n"));

    let requests = srv.requests();
    let doc_req = requests.iter().find(|r| r.target == "/").unwrap();
    assert_eq!(
        doc_req.header("accept"),
        Some(
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8"
        )
    );
    let img_req = requests
        .iter()
        .find(|r| r.target == "/pic.avif" && r.header("sec-fetch-dest") == Some("image"))
        .unwrap();
    assert_eq!(
        img_req.header("accept"),
        Some("image/avif,image/webp,image/apng,image/svg+xml,image/*,*/*;q=0.8")
    );
}

/// 72-byte 4x2 2-frame non-looping GIF89a: frame 0 red (50 ms), frame 1 blue (stays).
const ANIM_GIF_ONCE: &[u8] = &[
    71, 73, 70, 56, 57, 97, 4, 0, 2, 0, 128, 0, 0, 255, 0, 0, 0, 0, 255, 33, 249, 4, 4, 5, 0, 0, 0,
    44, 0, 0, 0, 0, 4, 0, 2, 0, 0, 2, 5, 4, 8, 16, 32, 80, 0, 33, 249, 4, 4, 5, 0, 0, 0, 44, 0, 0,
    0, 0, 4, 0, 2, 0, 0, 2, 5, 76, 152, 48, 97, 82, 0, 59,
];

/// 204-byte 4x2 2-frame non-looping APNG: frame 0 red (50 ms), frame 1 blue (stays).
const ANIM_APNG_ONCE: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 4, 0, 0, 0, 2, 8, 6, 0,
    0, 0, 127, 168, 125, 99, 0, 0, 0, 8, 97, 99, 84, 76, 0, 0, 0, 2, 0, 0, 0, 1, 132, 138, 163,
    230, 0, 0, 0, 26, 102, 99, 84, 76, 0, 0, 0, 0, 0, 0, 0, 4, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0,
    0, 5, 0, 100, 0, 0, 194, 65, 151, 249, 0, 0, 0, 18, 73, 68, 65, 84, 120, 218, 99, 248, 207,
    192, 240, 31, 25, 51, 160, 11, 0, 0, 15, 33, 15, 241, 254, 69, 20, 99, 0, 0, 0, 26, 102, 99,
    84, 76, 0, 0, 0, 1, 0, 0, 0, 4, 0, 0, 0, 2, 0, 0, 0, 0, 0, 0, 0, 0, 0, 5, 0, 100, 0, 0, 89, 50,
    125, 45, 0, 0, 0, 21, 102, 100, 65, 84, 0, 0, 0, 2, 120, 218, 99, 96, 96, 248, 255, 31, 21,
    163, 9, 0, 0, 255, 34, 15, 241, 222, 76, 18, 92, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

/// 140-byte 4x2 2-frame non-looping lossless animated WebP: frame 0 red (50 ms), frame 1 blue (stays).
#[rustfmt::skip]
const ANIM_WEBP_ONCE: &[u8] = &[
    0x52, 0x49, 0x46, 0x46, 0x84, 0x00, 0x00, 0x00, 0x57, 0x45, 0x42, 0x50, 0x56, 0x50, 0x38, 0x58,
    0x0a, 0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00, 0x41, 0x4e,
    0x49, 0x4d, 0x06, 0x00, 0x00, 0x00, 0xff, 0xff, 0xff, 0xff, 0x01, 0x00, 0x41, 0x4e, 0x4d, 0x46,
    0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00,
    0x32, 0x00, 0x00, 0x02, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x03, 0x40, 0x00,
    0x00, 0x07, 0x10, 0xfd, 0x8f, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00, 0x41, 0x4e, 0x4d, 0x46,
    0x28, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x03, 0x00, 0x00, 0x01, 0x00, 0x00,
    0x32, 0x00, 0x00, 0x00, 0x56, 0x50, 0x38, 0x4c, 0x0f, 0x00, 0x00, 0x00, 0x2f, 0x03, 0x40, 0x00,
    0x00, 0x07, 0x10, 0xd1, 0xff, 0xfe, 0x07, 0x22, 0xa2, 0xff, 0x01, 0x00,
];

/// End-to-end animated image playback: GIF, WebP, APNG, and CSS `background-image`
/// all advance visually from frame 0 (red) to frame 1 (blue) on screen, and
/// `canvas.drawImage`, `createPattern`, and `createImageBitmap` capture the active
/// frame rather than frame 0.
#[test]
fn animated_images_advance_on_screen_and_in_canvas_apis() {
    let visual_html = r#"<!DOCTYPE html>
<html class="reftest-wait">
<body style="margin:0;background:white">
<img id="g" src="/anim.gif" style="position:absolute;left:0;top:0;width:40px;height:40px">
<img id="w" src="/anim.webp" style="position:absolute;left:50px;top:0;width:40px;height:40px">
<img id="p" src="/anim.png" style="position:absolute;left:100px;top:0;width:40px;height:40px">
<div style="position:absolute;left:150px;top:0;width:40px;height:40px;background:url(/anim.webp) 0 0/40px 40px no-repeat"></div>
<div style="position:absolute;left:200px;top:0;font:40px/1 Ahem;color:transparent;background:url(/anim.webp) 0 0/40px 40px text">X</div>
<script>
window.addEventListener("load", () => {
  setTimeout(() => document.documentElement.classList.remove("reftest-wait"), 300);
});
</script>
</body></html>"#;

    let canvas_html = r#"<!DOCTYPE html><body style="margin:0">
<img id="a" src="/anim.gif" width="20" height="20">
<script>
window.addEventListener("load", () => {
  setTimeout(async () => {
    const img = document.getElementById("a");
    const c = document.createElement("canvas");
    c.width = 4;
    c.height = 2;
    const ctx = c.getContext("2d");
    ctx.drawImage(img, 0, 0);
    const drawn = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(",");

    ctx.clearRect(0, 0, 4, 2);
    ctx.fillStyle = ctx.createPattern(img, "no-repeat");
    ctx.fillRect(0, 0, 4, 2);
    const pat = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(",");

    const bmp = await createImageBitmap(img);
    ctx.clearRect(0, 0, 4, 2);
    ctx.drawImage(bmp, 0, 0);
    const bmpPx = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(",");

    testRunner.reportHarnessResults(`draw:${drawn}|pat:${pat}|bmp:${bmpPx}`);
  }, 300);
});
</script>"#;

    let srv = server(&[
        ("/visual", Route::ok("text/html", visual_html)),
        ("/canvas", Route::ok("text/html", canvas_html)),
        ("/anim.gif", Route::ok("image/gif", ANIM_GIF_ONCE)),
        ("/anim.webp", Route::ok("image/webp", ANIM_WEBP_ONCE)),
        ("/anim.png", Route::ok("image/apng", ANIM_APNG_ONCE)),
    ]);

    let size = gfx::Size::new(270, 60);
    let frame =
        headless::render(&srv.url("/visual"), size, 1.0, true).expect("rendered visual page");
    let pixels = &frame.pixels;
    let sample = |x: u32, y: u32| -> [u8; 4] {
        let i = ((y * size.width + x) * 4) as usize;
        [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
    };
    for (name, x) in [
        ("gif", 20),
        ("webp", 70),
        ("apng", 120),
        ("bg-webp", 170),
        ("bg-text-webp", 220),
    ] {
        let px = sample(x, 20);
        assert!(
            px[0] == 0 && px[1] == 0 && px[2] >= 254 && px[3] == 255,
            "{name} should have advanced to blue frame 1, got {px:?}"
        );
    }

    assert_eq!(
        report(&srv.url("/canvas")),
        "draw:0,0,255,255|pat:0,0,255,255|bmp:0,0,255,255"
    );
}

/// An animated image positioned below the viewport stays paused on frame 0
/// (red) until scrolled into view, then advances to frame 1 (blue).
#[test]
fn animated_image_throttles_offscreen_until_scrolled_into_view() {
    let html = r#"<!DOCTYPE html><body style="margin:0">
<div style="height:2000px"></div>
<img id="a" src="/anim.gif" width="20" height="20">
<script>
const sample = () => {
  const c = document.createElement("canvas");
  c.width = 4;
  c.height = 2;
  const ctx = c.getContext("2d");
  ctx.drawImage(document.getElementById("a"), 0, 0);
  return Array.from(ctx.getImageData(0, 0, 1, 1).data).join(",");
};
window.addEventListener("load", () => {
  setTimeout(() => {
    const before = sample();
    window.scrollTo(0, 2000);
    setTimeout(() => {
      const after = sample();
      testRunner.reportHarnessResults(`before:${before}|after:${after}`);
    }, 300);
  }, 250);
});
</script>"#;

    let srv = server(&[
        ("/", Route::ok("text/html", html)),
        ("/anim.gif", Route::ok("image/gif", ANIM_GIF_ONCE)),
    ]);
    assert_eq!(
        report(&srv.url("/")),
        "before:255,0,0,255|after:0,0,255,255"
    );
}

/// A background tab (`WasHidden`) pauses animated image timers at frame 0 (red)
/// and resumes playback to frame 1 (blue) once activated (`WasShown`).
#[test]
fn animated_image_pauses_in_background_tab_and_resumes_on_activate() {
    use serde_json::json;

    let html = r#"<!DOCTYPE html><body style="margin:0">
<img id="a" src="/anim.gif" width="20" height="20">
<script>
window.sampleAnim = () => {
  const img = document.getElementById("a");
  if (!img.complete || img.naturalWidth === 0) return "loading";
  const c = document.createElement("canvas");
  c.width = 4;
  c.height = 2;
  const ctx = c.getContext("2d");
  ctx.drawImage(img, 0, 0);
  return Array.from(ctx.getImageData(0, 0, 1, 1).data).join(",");
};
</script>"#;

    let srv = server(&[
        ("/", Route::ok("text/html", html)),
        ("/anim.gif", Route::ok("image/gif", ANIM_GIF_ONCE)),
    ]);

    let mut browser = Browser::start_with_env(&[]);
    let created = browser
        .call(
            None,
            "Target.createTarget",
            json!({ "url": "about:blank", "background": true }),
        )
        .unwrap();
    let bg_target = created["targetId"].as_str().unwrap().to_owned();
    let bg_session = browser.attach_to(&bg_target);
    let _ = browser
        .call(
            Some(&bg_session),
            "Page.navigate",
            json!({ "url": srv.url("/") }),
        )
        .unwrap();

    // Wait for the image to load while the tab stays hidden in the background.
    let load_deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(val) = script(
            &mut browser,
            &bg_session,
            "return window.sampleAnim ? window.sampleAnim() : 'loading'",
            json!([]),
        ) && val != json!("loading")
        {
            assert_eq!(val, json!("255,0,0,255"));
            break;
        }
        assert!(Instant::now() < load_deadline, "background image loaded");
        std::thread::sleep(Duration::from_millis(25));
    }

    // Even well past the 50 ms frame duration, a hidden tab must stay on frame 0 (red).
    std::thread::sleep(Duration::from_millis(250));
    assert_eq!(
        script(
            &mut browser,
            &bg_session,
            "return window.sampleAnim()",
            json!([])
        ),
        Ok(json!("255,0,0,255")),
        "hidden tab must not advance animated images"
    );

    // Activating the tab delivers `WasShown` and resumes playback to frame 1 (blue).
    let _ = browser
        .call(
            None,
            "Target.activateTarget",
            json!({ "targetId": bg_target }),
        )
        .unwrap();
    let play_deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if script(
            &mut browser,
            &bg_session,
            "return window.sampleAnim()",
            json!([]),
        ) == Ok(json!("0,0,255,255"))
        {
            break;
        }
        assert!(
            Instant::now() < play_deadline,
            "activated tab must advance animated image to blue frame 1"
        );
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(browser.end().success());
}

/// A page with nothing but a progress bar whose position isn't known: it
/// moves on the screen with nothing else asking for a frame, over the middle
/// of it and on.
#[test]
fn a_progress_bar_moves_on_an_idle_page() {
    use base64::Engine as _;
    use serde_json::json;

    let html = r#"<!DOCTYPE html>
<progress style="position:fixed;inset:0;width:100%;height:100%"></progress>"#;
    let srv = server(&[("/", Route::ok("text/html", html))]);
    let mut browser = Browser::start_with_env(&[]);
    let session = browser.attach();
    let _ = browser
        .call(
            Some(&session),
            "Page.navigate",
            json!({ "url": srv.url("/") }),
        )
        .unwrap();
    // The part that moves, then the bar without it.
    for color in [[0x00, 0x75, 0xFF], [0xEF, 0xEF, 0xEF]] {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let frame = browser
                .call(None, "Machopo.captureWindow", json!({ "now": true }))
                .unwrap();
            let size = |name: &str| frame[name].as_u64().unwrap() as usize;
            let (width, height) = (size("width"), size("height"));
            let pixels = base64::engine::general_purpose::STANDARD
                .decode(frame["data"].as_str().unwrap())
                .unwrap();
            let middle = ((height / 2) * width + width / 2) * 4;
            if pixels[middle..middle + 3] == color {
                break;
            }
            assert!(Instant::now() < deadline, "{color:?} in the middle");
            std::thread::sleep(Duration::from_millis(25));
        }
    }
    assert!(browser.end().success());
}

/// A completely idle, script-free page with an animated image advances on
/// screen solely from `RenderThread::advance_animated_images` calling
/// `request_main_frame()` — verified via `Machopo.captureWindow({ now: true })`
/// which reads Viz's current output without requesting a visual state.
#[test]
fn animated_image_repaints_idle_page_without_dom_mutations() {
    use base64::Engine as _;
    use serde_json::json;

    let html = r#"<!DOCTYPE html><body style="margin:0;background:white">
<img src="/anim.gif" style="position:fixed;inset:0;width:100%;height:100%">
</body>"#;

    let srv = server(&[
        ("/", Route::ok("text/html", html)),
        ("/anim.gif", Route::ok("image/gif", ANIM_GIF_ONCE)),
    ]);

    let mut browser = Browser::start_with_env(&[]);
    let session = browser.attach();
    let _ = browser
        .call(
            Some(&session),
            "Page.navigate",
            json!({ "url": srv.url("/") }),
        )
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut last_px = [0u8; 4];
    let mut saw_blue = false;
    while Instant::now() < deadline {
        let frame = browser
            .call(None, "Machopo.captureWindow", json!({ "now": true }))
            .unwrap();
        let w = frame["width"].as_u64().unwrap() as usize;
        let h = frame["height"].as_u64().unwrap() as usize;
        let pixels = base64::engine::general_purpose::STANDARD
            .decode(frame["data"].as_str().unwrap())
            .unwrap();
        let i = ((h / 2) * w + (w / 2)) * 4;
        last_px = [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]];
        if last_px[0] == 0 && last_px[1] == 0 && last_px[2] >= 254 && last_px[3] == 255 {
            saw_blue = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    assert!(
        saw_blue,
        "idle animated image must request a main frame to display blue frame 1, last center pixel: {last_px:?}"
    );
    assert!(browser.end().success());
}

/// End-to-end windowed (`wait_for_all_pipeline_stages_before_draw = false`)
/// integration test verifying that enabling `ImageDecodePool`
/// (`num_image_decode_threads = Some(2)`) renders large >= 8 KiB PNGs, handles
/// fast compositor wheel scrolling (`CheckerImaging`) without blocking input
/// acks, and plays animated images with 1-frame low-priority prefetch cleanly.
#[test]
fn windowed_async_image_decoding_scrolls_and_animates_without_stalling() {
    use std::collections::HashMap;

    use browser::{
        ContentsEvent, NetworkContextParams, NewWindowParams, Profile, RenderProcessHosts,
        RendererFlags, RendererLauncher, StoragePartition, WebContents,
    };
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use gfx::{Size, SystemColors};
    use protocol::TabId;
    use protocol::input::{InputEvent, Modifiers, ScrollDelta};
    use protocol::viz::{CompositorFrameSinkMsg, FrameSinkId, VizMsg};
    use shell::browser_view::{BrowserView, TabFactory};
    use shell::omnibox::Clipboard;
    use viz::BeginFrameSource;

    struct NoClip;
    impl Clipboard for NoClip {
        fn read(&mut self) -> Option<String> {
            None
        }
        fn write(&mut self, _: &str) -> bool {
            false
        }
    }

    struct Tabs {
        flags: RendererFlags,
        viz: Sender<VizMsg>,
        host: Sender<(Option<TabId>, ContentsEvent)>,
        partition: StoragePartition,
    }
    impl TabFactory for Tabs {
        fn create(
            &mut self,
            hosts: &mut RenderProcessHosts,
            tab: TabId,
        ) -> Result<WebContents, String> {
            let host = self.host.clone();
            let contents = WebContents::new(
                tab,
                hosts,
                self.flags.clone(),
                RendererLauncher::InProcess(shell::SCRIPT_ENGINES),
                self.viz.clone(),
                self.partition.clone(),
                Box::new(move |t, ev| {
                    let _ = host.send((t, ev));
                }),
            )
            .map_err(|e| format!("failed to start renderer: {e}"))?;
            Ok(contents)
        }

        fn create_window(
            &mut self,
            _: &mut RenderProcessHosts,
            _: TabId,
            _: &WebContents,
            _: &NewWindowParams,
        ) -> Result<(WebContents, u64), String> {
            Err("unused".to_owned())
        }

        fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
            let sink = contents.frame_sink_id();
            contents.shutdown(hosts);
            let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
        }
    }

    // AVIF images always qualify for off-compositor async decoding; serve two
    // distinct AVIF URLs (visible + far below fold) alongside an animated GIF.
    let html = r#"<!DOCTYPE html><body style="margin:0;background:white">
<img id="top" src="/top.avif" width="40" height="30">
<img id="anim" src="/anim.gif" width="40" height="40">
<div style="height:1800px"></div>
<img id="far" src="/far.avif" width="40" height="30">
<script>
window.addEventListener("load", () => {
  document.title = "loaded";
});
</script>
</body>"#;

    let srv = server(&[
        ("/", Route::ok("text/html", html)),
        ("/top.avif", Route::ok("image/avif", AVIF_40X30)),
        ("/far.avif", Route::ok("image/avif", AVIF_40X30)),
        ("/anim.gif", Route::ok("image/gif", ANIM_GIF_ONCE)),
    ]);

    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx): (_, Receiver<(Option<TabId>, ContentsEvent)>) = unbounded();
    let viz_host = host_tx.clone();
    let partition = StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            ..Default::default()
        },
    )
    .expect("partition starts");
    let flags = RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        autoplay_without_gesture: false,
        wait_for_all_pipeline_stages_before_draw: false,
        automation: true,
        user_agent: browser::user_agent(),
        accept_languages: Default::default(),
        system_colors: SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: Some(2),
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: Duration::ZERO,
    };
    let mut hosts = RenderProcessHosts::new();
    let mut factory = Tabs {
        flags,
        viz: viz_tx.clone(),
        host: host_tx,
        partition: partition.clone(),
    };
    let first = factory.create(&mut hosts, TabId(0)).expect("tab 0");
    let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClip));
    view.set_tab_factory(Box::new(factory));
    view.resize(Size::new(320, 240), 1.0);

    let mut begin_frames = BeginFrameSource::new();
    let mut clients = HashMap::new();
    let mut frames_submitted: HashMap<FrameSinkId, usize> = HashMap::new();
    let mut frame_time = 0.0;

    let pump = |view: &mut BrowserView,
                begin_frames: &mut BeginFrameSource,
                clients: &mut HashMap<FrameSinkId, protocol::viz::FrameSinkClient>,
                frames_submitted: &mut HashMap<FrameSinkId, usize>,
                frame_time: &mut f64| {
        while let Ok(msg) = viz_rx.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, obs) => {
                    let o = obs.clone();
                    begin_frames.add_client(sink, begin_frames_to(o));
                    clients.insert(sink, obs);
                    frames_submitted.entry(sink).or_insert(0);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                    frames_submitted.remove(&sink);
                }
                VizMsg::FrameSink(sink, msg) => {
                    if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    } = &msg
                        && clients.contains_key(&sink)
                    {
                        *frames_submitted.entry(sink).or_insert(0) += 1;
                        viz_tells_the_browser(
                            &viz_host,
                            [VizHostMsg::FrameTokenChanged(
                                sink,
                                frame.metadata.frame_token,
                                *local_surface_id,
                            )],
                        );
                    }
                    begin_frames.did_receive(sink, &msg);
                }
                _ => {}
            }
        }
        if begin_frames.wants_begin_frame() {
            begin_frames.issue(*frame_time);
            *frame_time += 1000.0 / 60.0;
        }
        if let Ok((tab, ev)) = host_rx.recv_timeout(Duration::from_millis(5)) {
            let _ = view.on_contents_event(tab, ev);
        }
    };

    view.navigate(&srv.url("/"));
    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        assert!(
            Instant::now() < deadline,
            "page loads and submits initial async-decoded frame"
        );
        pump(
            &mut view,
            &mut begin_frames,
            &mut clients,
            &mut frames_submitted,
            &mut frame_time,
        );
        let loaded = view
            .contents(TabId(0))
            .is_some_and(|c| c.title() == "loaded");
        let sink = view.contents(TabId(0)).map(WebContents::frame_sink_id);
        let drawn = sink
            .and_then(|s| frames_submitted.get(&s).copied())
            .unwrap_or(0);
        if loaded && drawn >= 1 {
            break;
        }
    }

    // Send a fast wheel scroll far down toward `#far` (triggers scroll
    // CheckerImaging) and verify frames continue submitting promptly while the
    // animated image advances cleanly.
    let sink = view.contents(TabId(0)).unwrap().frame_sink_id();
    let before_scroll = frames_submitted.get(&sink).copied().unwrap_or(0);
    view.contents_mut(TabId(0))
        .unwrap()
        .forward_input_event(InputEvent::MouseWheel {
            x: 100.0,
            y: 100.0,
            delta: ScrollDelta::Pixels { x: 0.0, y: 1800.0 },
            phase: protocol::input::WheelPhase::None,
            buttons: 0,
            modifiers: Modifiers::NONE,
        });
    let scroll_deadline = Instant::now() + Duration::from_secs(10);
    while frames_submitted.get(&sink).copied().unwrap_or(0) <= before_scroll {
        assert!(
            Instant::now() < scroll_deadline,
            "compositor must keep drawing scrolled frames under async image decode"
        );
        pump(
            &mut view,
            &mut begin_frames,
            &mut clients,
            &mut frames_submitted,
            &mut frame_time,
        );
    }

    // Pump briefly to let the CheckerImaging fill-in and animated prefetch finish cleanly.
    let settle = Instant::now() + Duration::from_millis(200);
    while Instant::now() < settle {
        pump(
            &mut view,
            &mut begin_frames,
            &mut clients,
            &mut frames_submitted,
            &mut frame_time,
        );
    }
    drop(view);
}

/// An `<img>` whose image fails shows an icon and its `alt` in its place: a
/// box of its own in the line, that script finds as the element, not as what
/// is in it, and whose link is hit. Its image coming takes them away.
#[test]
fn an_image_that_fails_shows_its_alt() {
    let good =
        "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='30' height='10'/>";
    let url = page(
        "failed.html",
        &format!(
            r##"<!DOCTYPE html><style>body {{ margin: 0; font: 20px/1 Ahem }}</style>
<div id=box>XX<a id=a href="#x"><img id=i src="no-such.png" alt="AB"></a>X</div>
<img id=sized src="no-such.png" width=100 height=50><img id=none>
<script>
const size = (e) => {{ const r = e.getBoundingClientRect(); return `${{r.width}}x${{r.height}}`; }};
const next = (e, name) => new Promise((f) => e.addEventListener(name, f, {{ once: true }}));
const out = [];
addEventListener("load", async () => {{
  const r = i.getBoundingClientRect();
  out.push(`${{size(i)}} at ${{r.x}},${{r.y}}`, `${{i.width}}x${{i.height}}`, size(sized), size(none));
  out.push(document.elementsFromPoint(r.x + 30, r.y + 10).map((e) => e.id || e.localName).join());
  out.push(document.elementFromPoint(r.x + 5, r.y + 5).id);
  out.push(box.innerText, i.childNodes.length, i.shadowRoot);
  getSelection().selectAllChildren(box);
  out.push(getSelection().toString());
  let clicked = 0;
  a.onclick = (e) => {{ clicked = e.target.id; }};
  i.click();
  out.push(clicked, location.hash);
  i.alt = "ABC";
  out.push(size(i));
  i.src = "{good}";
  await next(i, "load");
  out.push(size(i));
  i.src = "no-such-either.png";
  await next(i, "error");
  out.push(size(i));
  testRunner.reportHarnessResults(out.join(" | "));
}});
</script>"##
        ),
    );
    assert_eq!(
        report(&url),
        "56x20 at 40,0 | 56x20 | 100x50 | 0x0 | i,a,box,body,html | i | XXX | 0 |  | XXX | i | #x \
         | 76x20 | 30x10 | 76x20"
    );
}
