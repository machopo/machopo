//! `<canvas>`'s 2D context in a whole browser: what its members record is
//! drawn (the `canvas` crate's steps, played by `raster`), before each
//! frame; a draw alone asks for the frame that shows it.

use std::collections::HashMap;
use std::path::PathBuf;

use crate::site_per_process::{begin_frames_to, viz_tells_the_browser};
use net::test_server::{Route, TestServer};
use protocol::viz::VizHostMsg;
use shell::headless;

/// `page` in this test's scratch directory, as a `file:` URL.
fn site(test: &str, page: &str) -> String {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("shell-canvas")
        .join(test);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("index.html");
    std::fs::write(&path, page).unwrap();
    net::file_url(&path).expect("an absolute path")
}

const SIZE: gfx::Size = gfx::Size::new(400, 200);

/// Rects with colors, `globalAlpha`, compositing and `clearRect`, under
/// transforms; paths of every kind filled by both rules and stroked with
/// widths, caps, joins and dashes; a clip saved and restored; an opaque
/// canvas sized by CSS; `currentcolor`; a canvas whose new width cleared
/// it, drawn again; an inline one, atomic; gradients of the three kinds,
/// a shadow, `putImageData` whole and in part, `setTransform`'s dictionary;
/// `drawImage` of canvases (one whose bitmap is on the canvas raster
/// thread) and of an `<img>`, scaled and in part, smoothed and not;
/// patterns of a canvas, repeated both ways and one, through a transform;
/// `Path2D`s of path data and of `roundRect`, added through a transform,
/// filled and clipped to; the context's `roundRect`; text filled and
/// stroked, its font relative to the canvas's style, aligned by the
/// canvas's `dir`, spaced, squeezed to a `maxWidth`.
const PAGE: &str = r#"<!DOCTYPE html>
<style>
body { margin: 0 } body > canvas { position: absolute; top: 0 }
</style>
<canvas id=a width=100 height=80 style="left: 0"></canvas>
<canvas id=b width=100 height=80 style="left: 100px"></canvas>
<canvas id=c width=40 height=20 style="left: 200px; width: 80px; height: 40px"></canvas>
<canvas id=d width=50 height=50 style="left: 300px; color: green"></canvas>
<p style="position: absolute; top: 100px; left: 0; margin: 0">a <canvas id=e width=20 height=20></canvas> b</p>
<canvas id=f width=200 height=80 style="left: 100px; top: 100px"></canvas>
<canvas id=g width=100 height=100 style="left: 300px; top: 100px"></canvas>
<canvas id=h width=50 height=100 style="left: 350px"></canvas>
<canvas id=i width=100 height=50 style="left: 200px; top: 45px; font-size: 8px" dir=rtl></canvas>
<script>
const ctx = id => document.getElementById(id).getContext('2d', id == 'c' ? {alpha: false} : {});

const a = ctx('a');
a.fillStyle = 'red';
a.fillRect(5, 5, 50, 40);
a.globalAlpha = 0.5;
a.fillStyle = 'blue';
a.fillRect(30, 20, 50, 40);
a.globalAlpha = 1;
a.globalCompositeOperation = 'multiply';
a.fillStyle = 'rgb(255 255 0)';
a.fillRect(20, 30, 40, 40);
// Not composited: it clears under any mode.
a.globalCompositeOperation = 'copy';
a.clearRect(10, 10, 10, 10);
a.globalCompositeOperation = 'source-over';
a.save();
a.translate(70, 60);
a.rotate(Math.PI / 6);
a.scale(1.5, 0.5);
a.lineWidth = 4;
a.lineJoin = 'round';
a.strokeStyle = 'purple';
a.strokeRect(-10, -10, 20, 20);
a.restore();
a.transform(1, 0.2, 0, 1, 0, 0);
a.setTransform(1, 0, 0, 1, 0, 0);
a.fillStyle = 'teal';
a.fillRect(85, 0, 10, 10);

const b = ctx('b');
b.beginPath();
b.moveTo(10, 10);
b.lineTo(60, 10);
b.quadraticCurveTo(80, 30, 60, 50);
b.bezierCurveTo(40, 70, 20, 60, 10, 40);
b.closePath();
b.rect(20, 20, 20, 20);
b.fillStyle = 'orange';
b.fill('evenodd');
b.beginPath();
b.arc(75, 20, 15, 0, Math.PI * 1.5, false);
b.lineWidth = 5;
b.lineCap = 'round';
b.setLineDash([6, 4]);
b.lineDashOffset = 3;
b.strokeStyle = 'navy';
b.stroke();
b.setLineDash([]);
b.beginPath();
b.moveTo(10, 75);
b.arcTo(50, 50, 90, 75, 20);
b.lineJoin = 'bevel';
b.lineCap = 'square';
b.lineWidth = 3;
b.miterLimit = 2;
b.stroke();
b.save();
b.beginPath();
b.ellipse(70, 60, 20, 10, Math.PI / 8, 0, Math.PI * 2);
b.clip();
b.fillStyle = 'rgba(0, 128, 0, 0.75)';
b.fillRect(40, 40, 60, 40);
b.restore();
b.fillStyle = 'black';
b.fillRect(95, 75, 5, 5);

const c = ctx('c');
c.fillStyle = '#ff00ff';
c.fillRect(5, 5, 20, 10);
c.globalCompositeOperation = 'destination-out';
c.fillRect(10, 8, 5, 5);

const e = ctx('e');
e.fillStyle = 'lime';
e.fillRect(0, 0, 20, 20);

const f = ctx('f');
const linear = f.createLinearGradient(0, 0, 60, 0);
linear.addColorStop(0, 'red');
linear.addColorStop(0.5, 'rgba(0, 0, 255, 0.5)');
linear.addColorStop(1, 'lime');
f.fillStyle = linear;
f.fillRect(0, 0, 60, 30);
const radial = f.createRadialGradient(90, 20, 2, 95, 25, 18);
radial.addColorStop(0, 'yellow');
radial.addColorStop(1, 'purple');
f.save();
f.fillStyle = radial;
f.shadowColor = 'rgba(0, 0, 0, 0.6)';
f.shadowOffsetX = 4;
f.shadowOffsetY = 6;
f.shadowBlur = 3;
f.beginPath();
f.arc(95, 25, 18, 0, Math.PI * 2);
f.fill();
f.restore();
const conic = f.createConicGradient(Math.PI / 4, 150, 30);
conic.addColorStop(0, 'orange');
conic.addColorStop(1, 'teal');
f.strokeStyle = conic;
f.lineWidth = 6;
f.strokeRect(130, 10, 40, 40);
const block = f.createImageData(20, 10);
for (let i = 0; i < block.data.length; i += 4) block.data.set([0, 128, 255, i % 8 ? 255 : 100], i);
f.putImageData(block, 10, 50);
f.putImageData(block, 40, 50, 5, 2, 10, 6);
f.setTransform({a: 1, d: 1, e: 70, f: 60});
f.fillStyle = 'black';
f.fillRect(0, 0, 10, 10);

const canvas = document.getElementById('d');
const d = ctx('d');
d.fillStyle = 'red';
d.fillRect(0, 0, 50, 50);
canvas.width = 40;
d.fillStyle = 'currentcolor';
d.fillRect(5, 5, 20, 20);
d.strokeStyle = 'currentcolor';
d.beginPath();
d.rect(10, 30, 20, 10);
d.stroke();

const g = ctx('g');
g.drawImage(document.getElementById('a'), 0, 0, 50, 40);
g.imageSmoothingEnabled = false;
g.drawImage(document.getElementById('b'), 10, 10, 30, 30, 50, 0, 50, 50);
const tile = document.createElement('canvas');
tile.width = tile.height = 6;
const t = tile.getContext('2d');
t.fillStyle = 'red';
t.fillRect(0, 0, 3, 3);
t.fillStyle = 'blue';
t.fillRect(3, 3, 3, 3);
const pattern = g.createPattern(tile, 'repeat');
pattern.setTransform({a: 2, d: 2, e: 1});
g.fillStyle = pattern;
g.fillRect(0, 50, 50, 50);
g.strokeStyle = g.createPattern(tile, 'repeat-x');
g.lineWidth = 8;
g.strokeRect(60, 60, 20, 20);
// Red, lime / blue, yellow.
const img = new Image();
img.onload = () => {
  g.drawImage(img, 84, 52);
  g.imageSmoothingEnabled = true;
  g.drawImage(img, 0, 0, 2, 1, 86, 86, 12, 12);
};
const h = ctx('h');
h.fillStyle = 'blue';
h.fill(new Path2D('M0 0 H40 L0 40 Z'));
const round = new Path2D();
round.roundRect(5, 50, 40, 40, 10);
const moved = new Path2D();
moved.addPath(round, {f: 2});
h.save();
h.clip(moved);
h.fillStyle = 'lime';
h.fillRect(0, 50, 50, 50);
h.restore();
h.beginPath();
h.roundRect(30, 5, 15, 15, [3, {x: 2, y: 4}]);
h.fillStyle = 'red';
h.fill('evenodd');
const i = ctx('i');
i.font = 'bold 2.5em sans-serif';
i.fillStyle = 'navy';
i.fillText('Machopo', 2, 20);
i.font = 'italic 12px serif';
i.letterSpacing = '2px';
i.textAlign = 'start';
i.textBaseline = 'top';
i.strokeText('rtl', 98, 25);
i.direction = 'ltr';
i.textAlign = 'center';
i.fillText('squeezed', 50, 48, 30);
img.src = 'data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAACCAYAAABytg0kAAAAF0lEQVR4nGP4z8DwHwwZGP7///+f4T8AR8oI+P1do8oAAAAASUVORK5CYII=';
</script>"#;

/// The page drawn headless is, pixel for pixel, as drawn by the run that
/// sends input first (none here).
#[test]
fn drawn_the_same_by_both_headless_runs() {
    let url = site("drawn", PAGE);
    let rendered = headless::render(&url, SIZE, 1.0, true).expect("drawn");
    let after_input = headless::render_after_input(&url, SIZE, 1.0, true, &[]).expect("drawn");
    assert_eq!(rendered.size, after_input.size);
    let differ: Vec<(usize, usize)> = rendered
        .pixels
        .chunks(4)
        .zip(after_input.pixels.chunks(4))
        .enumerate()
        .filter(|(_, (a, b))| a != b)
        .map(|(i, _)| (i % SIZE.width as usize, i / SIZE.width as usize))
        .collect();
    assert!(
        differ.is_empty(),
        "{} pixels differ, the first at {:?}",
        differ.len(),
        differ.first()
    );
    // Drawn at all: a's red, b's orange, c's magenta, d's green.
    let pixel = |x: usize, y: usize| {
        let i = (y * SIZE.width as usize + x) * 4;
        <[u8; 4]>::try_from(&after_input.pixels[i..i + 4]).unwrap()
    };
    assert_eq!(pixel(7, 7), [255, 0, 0, 255]);
    assert_eq!(pixel(12, 12), [255, 255, 255, 255], "cleared");
    assert_eq!(pixel(112, 12), [255, 165, 0, 255]);
    assert_eq!(pixel(212, 12), [255, 0, 255, 255]);
    assert_eq!(pixel(310, 10), [0, 128, 0, 255]);
    let lime = (0..SIZE.width as usize)
        .filter(|&x| pixel(x, 110) == [0, 255, 0, 255])
        .count();
    assert_eq!(lime, 20, "the inline one, 20px wide");
    // f's gradient starts red; its `putImageData` block is opaque blue.
    let [r, g, b, _] = pixel(101, 101);
    assert!(
        r > 200 && g < 30 && b < 30,
        "the gradient's start: {r},{g},{b}"
    );
    assert_eq!(pixel(111, 151), [0, 128, 255, 255], "the block put");
    // g: a's red, scaled down; the pattern's red tile at 1, 2× (red at
    // 301..307, blue at 307..313); the image's top left red, its bottom
    // right yellow.
    assert_eq!(pixel(304, 104), [255, 0, 0, 255], "a, drawn in g");
    assert_eq!(pixel(302, 152), [255, 0, 0, 255], "the pattern's red");
    assert_eq!(pixel(309, 158), [0, 0, 255, 255], "the pattern's blue");
    // The stroke's pattern repeats along x only, its tile above the
    // stroke: nothing there (Skia's decal), where clamped down its blue
    // column would be.
    assert_eq!(pixel(363, 175), [255, 255, 255, 255], "below the tile");
    assert_eq!(pixel(384, 152), [255, 0, 0, 255], "the image's red");
    assert_eq!(pixel(385, 153), [255, 255, 0, 255], "the image's yellow");
    // h: a `Path2D` of path data filled; a rounded one, moved down 2,
    // clipped to (its corner out); the context's `roundRect`.
    assert_eq!(pixel(355, 5), [0, 0, 255, 255], "the path data's");
    assert_eq!(pixel(375, 72), [0, 255, 0, 255], "in the clip");
    assert_eq!(
        pixel(356, 53),
        [255, 255, 255, 255],
        "the clip's round corner"
    );
    assert_eq!(pixel(387, 12), [255, 0, 0, 255], "the context's roundRect");
    // i: text drawn at all.
    let inked = (200..300)
        .flat_map(|x| (45..95).map(move |y| (x, y)))
        .filter(|&(x, y)| pixel(x, y) != [255, 255, 255, 255])
        .count();
    assert!(inked > 100, "i's text: {inked} pixels");
}

/// A timer's draw, which changes nothing else, asks for a frame: the page is
/// done once there was one after it, which it sees by the time of its animations.
#[test]
fn a_draw_asks_for_a_frame() {
    let url = site(
        "frame",
        r#"<!DOCTYPE html>
<html class="reftest-wait">
<body style="margin: 0">
<canvas id=c width=10 height=10 style="display: block"></canvas>
<script>
const ctx = document.getElementById('c').getContext('2d');
const frame = () => document.timeline.currentTime;
// Those that it has as it loads are over by then.
onload = () => setTimeout(() => {
  ctx.fillRect(0, 0, 10, 10);
  const before = frame();
  const wait = () => {
    if (frame() === before) setTimeout(wait, 10);
    else document.documentElement.className = '';
  };
  wait();
}, 300);
</script>"#,
    );
    let frame = headless::render_after_input(&url, SIZE, 1.0, true, &[]).expect("drawn");
    assert_eq!(&frame.pixels[..4], [0, 0, 0, 255]);
}

/// What a canvas in no document drew is kept, and drawn once it is in
/// the frame's; a new `width` is laid out at once, the bitmap cleared
/// and drawn again at its new size.
#[test]
fn drawn_once_shown_at_its_new_size() {
    let url = site(
        "shown",
        r#"<!DOCTYPE html>
<html class="reftest-wait">
<body style="margin: 0">
<div id=d style="height: 10px"></div>
<canvas id=c width=10 height=10 style="display: block"></canvas>
<script>
const detached = document.createElement('canvas');
detached.width = detached.height = 10;
detached.style.display = 'block';
detached.getContext('2d').fillRect(0, 0, 10, 10);
const c = document.getElementById('c');
const ctx = c.getContext('2d');
ctx.fillRect(0, 0, 10, 10);
onload = () => {
  setTimeout(() => {
    document.getElementById('d').appendChild(detached);
    c.width = 20;
    ctx.fillStyle = 'lime';
    ctx.fillRect(10, 0, 10, 10);
  }, 100);
  setTimeout(() => document.documentElement.className = '', 400);
};
</script>"#,
    );
    let frame = headless::render_after_input(&url, SIZE, 1.0, true, &[]).expect("drawn");
    let pixel = |x: usize, y: usize| {
        let i = (y * SIZE.width as usize + x) * 4;
        <[u8; 4]>::try_from(&frame.pixels[i..i + 4]).unwrap()
    };
    assert_eq!(pixel(5, 5), [0, 0, 0, 255], "the detached one");
    assert_eq!(pixel(5, 15), [255, 255, 255, 255], "cleared");
    assert_eq!(pixel(15, 15), [0, 255, 0, 255], "at its new width");
}

/// A canvas drawn again once it is on the screen, and one whose control
/// went to an `OffscreenCanvas` on the main thread, its frame committed
/// again: each painted again into the page's tiles, the new pixels shown
/// in place of the ones drawn before. Both are red once loaded; the press,
/// which goes once the loaded page is drawn, turns them lime.
#[test]
fn drawn_again_once_shown() {
    let url = site(
        "again",
        r#"<!DOCTYPE html>
<body style="margin: 0">
<canvas id=c width=10 height=10 style="display: block"></canvas>
<canvas id=p width=10 height=10 style="display: block"></canvas>
<script>
const ctx = document.getElementById('c').getContext('2d');
const placeholder = document.getElementById('p').transferControlToOffscreen().getContext('2d');
const fill = color => {
  for (const context of [ctx, placeholder]) {
    context.fillStyle = color;
    context.fillRect(0, 0, 10, 10);
  }
};
onload = () => fill('red');
onmousedown = () => fill('lime');
</script>"#,
    );
    let button = protocol::input::MouseButton::Left;
    let press = protocol::input::InputEvent::MouseDown {
        x: 50.0,
        y: 50.0,
        button,
        buttons: button.buttons_bit(),
        modifiers: protocol::input::Modifiers::NONE,
        click_count: 1,
    };
    let loaded = headless::render(&url, SIZE, 1.0, true).expect("drawn");
    let frame = headless::render_after_input(&url, SIZE, 1.0, true, &[press]).expect("drawn");
    for (name, frame, want) in [
        ("loaded", &loaded, [255, 0, 0, 255]),
        ("pressed", &frame, [0, 255, 0, 255]),
    ] {
        let pixel = |x: usize, y: usize| {
            let i = (y * SIZE.width as usize + x) * 4;
            <[u8; 4]>::try_from(&frame.pixels[i..i + 4]).unwrap()
        };
        assert_eq!(pixel(5, 5), want, "{name}: the canvas");
        assert_eq!(pixel(5, 15), want, "{name}: the placeholder");
    }
}

/// `getImageData` reads what was drawn (the bitmap on the canvas raster
/// thread: the main thread waits for its snapshot), what `putImageData`
/// wrote over it after, and after the second read, the bitmap taken back
/// to the main thread, the same; `willReadFrequently`'s, drawn here all
/// along (what was recorded drawn before the pixels are written), the same.
#[test]
fn pixels_are_read_back() {
    let url = site(
        "read",
        r#"<!DOCTYPE html>
<canvas id=c width=4 height=4></canvas>
<canvas id=w width=4 height=4></canvas>
<script>
const read = (ctx, x, y) => Array.from(ctx.getImageData(x, y, 1, 1).data).join(',');
const log = [];
for (const [id, options] of [['c', {}], ['w', {willReadFrequently: true}]]) {
  const ctx = document.getElementById(id).getContext('2d', options);
  ctx.fillStyle = 'rgba(255, 0, 0, 0.5)';
  ctx.fillRect(0, 0, 2, 2);
  const green = ctx.createImageData(1, 1);
  green.data.set([0, 255, 0, 255]);
  ctx.putImageData(green, 1, 1);
  log.push(read(ctx, 0, 0), read(ctx, 1, 1), read(ctx, 2, 2));
  ctx.fillStyle = 'blue';
  ctx.fillRect(1, 1, 1, 1);
  log.push(read(ctx, 1, 1), read(ctx, 0, 0));
}
testRunner.reportHarnessResults(log.join(' '));
</script>"#,
    );
    let report =
        headless::run_testharness(&url, std::time::Duration::from_secs(30), Default::default())
            .expect("the page reports");
    let one = "255,0,0,128 0,255,0,255 0,0,0,0 0,0,255,255 255,0,0,128";
    assert_eq!(report, format!("{one} {one}"));
}

/// A 2×2 PNG: red, lime / blue, yellow.
const PNG: &[u8] = &[
    0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x02, 0x00, 0x00, 0x00, 0x02, 0x08, 0x06, 0x00, 0x00, 0x00, 0x72, 0xb6, 0x0d,
    0x24, 0x00, 0x00, 0x00, 0x17, 0x49, 0x44, 0x41, 0x54, 0x78, 0x9c, 0x63, 0xf8, 0xcf, 0xc0, 0xf0,
    0x1f, 0x0c, 0x19, 0x18, 0xfe, 0xff, 0xff, 0xff, 0x9f, 0xe1, 0x3f, 0x00, 0x47, 0xca, 0x08, 0xf8,
    0xfd, 0x5d, 0xa3, 0xca, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae, 0x42, 0x60, 0x82,
];

/// An image from another origin, loaded without CORS, leaves a canvas
/// that draws it not origin-clean (its pixels can't be read: the
/// renderer's request is from the document's origin, so the network
/// service taints the response); one from the document's own origin
/// doesn't.
#[test]
fn another_origins_image_taints() {
    let other = TestServer::start(HashMap::from([(
        "/other.png".to_owned(),
        Route::ok("image/png", PNG),
    )]))
    .expect("a server");
    let page = format!(
        r#"<!DOCTYPE html>
<img id=same src="same.png"><img id=other src="{}">
<script>
onload = () => {{
  const log = [];
  for (const id of ['same', 'other']) {{
    const ctx = document.createElement('canvas').getContext('2d');
    ctx.drawImage(document.getElementById(id), 0, 0);
    try {{
      log.push(Array.from(ctx.getImageData(1, 1, 1, 1).data).join(','));
    }} catch (e) {{
      log.push(e.name);
    }}
  }}
  testRunner.reportHarnessResults(log.join(' '));
}};
</script>"#,
        other.url("/other.png")
    );
    let server = TestServer::start(HashMap::from([
        ("/".to_owned(), Route::ok("text/html", page)),
        ("/same.png".to_owned(), Route::ok("image/png", PNG)),
    ]))
    .expect("a server");
    let report = headless::run_testharness(
        &server.url("/"),
        std::time::Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports");
    assert_eq!(report, "255,255,0,255 SecurityError");
}

/// `toDataURL` and `toBlob` of a canvas whose bitmap is on the canvas
/// raster thread (the main thread waits for its snapshot for the URL; the
/// encoder thread waits for the blob's) and of one drawn here: the URL a
/// PNG that decodes to the pixels; a blob of the bitmap as it was at the
/// call (the same PNG as the URL's, not what was drawn after), its
/// callbacks called in the order of the calls; a JPEG's of its type.
#[test]
fn exported_as_files() {
    let url = site(
        "export",
        r#"<!DOCTYPE html>
<canvas id=c width=2 height=1></canvas>
<canvas id=w width=2 height=1></canvas>
<script>
const bytes = blob => blob.arrayBuffer().then(buffer => Array.from(new Uint8Array(buffer)).join(','));
const decoded = url => new Promise(resolve => {
  const img = document.createElement('img');
  img.onload = () => {
    const ctx = document.createElement('canvas').getContext('2d');
    ctx.drawImage(img, 0, 0);
    resolve(Array.from(ctx.getImageData(0, 0, 2, 1).data).join(','));
  };
  img.src = url;
});
const blob = (canvas, ...args) => new Promise(resolve => canvas.toBlob(resolve, ...args));
const order = [];
const files = [];
for (const [id, options] of [['c', {}], ['w', {willReadFrequently: true}]]) {
  const canvas = document.getElementById(id);
  const ctx = canvas.getContext('2d', options);
  ctx.fillStyle = 'lime';
  ctx.fillRect(0, 0, 2, 1);
  ctx.fillStyle = 'red';
  ctx.fillRect(0, 0, 1, 1);
  const url = canvas.toDataURL();
  const png = blob(canvas).then(b => { order.push(`${id} png`); return b; });
  const jpeg = blob(canvas, 'image/jpeg', 0.9).then(b => { order.push(`${id} jpeg`); return b; });
  ctx.fillStyle = 'blue';
  ctx.fillRect(0, 0, 2, 1);
  const after = blob(canvas).then(b => { order.push(`${id} after`); return b; });
  files.push(Promise.all([png, jpeg, after]).then(async ([png, jpeg, after]) => [
    url, await decoded(url), png.type, await bytes(png), jpeg.type,
    (await bytes(jpeg)).split(',').slice(0, 2).join(','), await bytes(after) !== await bytes(png),
  ].join(' ')));
}
Promise.all(files).then(files => testRunner.reportHarnessResults([order.join(','), ...files].join('\n')));
</script>"#,
    );
    let report =
        headless::run_testharness(&url, std::time::Duration::from_secs(30), Default::default())
            .expect("the page reports");
    let mut lines = report.lines();
    assert_eq!(
        lines.next(),
        Some("c png,c jpeg,c after,w png,w jpeg,w after")
    );
    for line in lines {
        let [url, pixels, png_type, png, jpeg_type, jpeg_start, changed] =
            line.split(' ').collect::<Vec<_>>()[..]
        else {
            panic!("a canvas's files: {line}");
        };
        assert_eq!(pixels, "255,0,0,255,0,255,0,255", "{line}");
        let base64 = url
            .strip_prefix("data:image/png;base64,")
            .expect("a PNG's URL");
        let file = {
            use base64::Engine;
            base64::engine::general_purpose::STANDARD
                .decode(base64)
                .expect("base64")
        };
        let blob: Vec<u8> = png.split(',').map(|byte| byte.parse().unwrap()).collect();
        assert_eq!(
            blob, file,
            "the blob is the bitmap at the call, as the URL is"
        );
        assert_eq!(
            (png_type, jpeg_type, jpeg_start, changed),
            ("image/png", "image/jpeg", "255,216", "true")
        );
    }
}

/// `measureText` lays the text out with the frame's fonts, its ink from
/// the glyphs' outlines: wider text is wider, ink on both sides of a
/// centered alignment point, above the baseline, the font's ascent above
/// its ink.
#[test]
fn text_is_measured() {
    let url = site(
        "measure",
        r#"<!DOCTYPE html>
<canvas id=c></canvas>
<script>
const ctx = document.getElementById('c').getContext('2d');
ctx.font = '20px sans-serif';
ctx.textAlign = 'center';
const m = ctx.measureText('Machopo');
const wider = ctx.measureText('MachopoMachopo');
testRunner.reportHarnessResults([
  m.width > 20, wider.width > m.width, m.actualBoundingBoxLeft > 5, m.actualBoundingBoxRight > 5,
  m.actualBoundingBoxAscent > 5, m.fontBoundingBoxAscent >= m.actualBoundingBoxAscent,
].join(' '));
</script>"#,
    );
    let report =
        headless::run_testharness(&url, std::time::Duration::from_secs(30), Default::default())
            .expect("the page reports");
    assert_eq!(report, "true true true true true true");
}

/// End-to-end `OffscreenCanvas` 2D drawing, text shaping/rendering, and
/// `convertToBlob()` across `Window`, `DedicatedWorker` (including nested),
/// and `SharedWorker` (worker-only renderer process).
#[test]
fn offscreen_canvas_works_in_window_worker_and_shared_worker() {
    let worker_js = r#"
async function runCheck(label) {
  const off = new OffscreenCanvas(40, 20);
  const ctx = off.getContext('2d');
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(0, 0, 20, 20);
  ctx.fillStyle = '#ff0000';
  ctx.fillRect(20, 0, 20, 20);
  const pxL = Array.from(ctx.getImageData(5, 5, 1, 1).data).join(',');
  const pxR = Array.from(ctx.getImageData(25, 5, 1, 1).data).join(',');
  ctx.font = '16px sans-serif';
  const m = ctx.measureText('Machopo');
  const txt = new OffscreenCanvas(80, 24);
  const tctx = txt.getContext('2d');
  tctx.font = '16px sans-serif';
  tctx.fillStyle = '#0000ff';
  tctx.fillText('A', 2, 18);
  const tdata = tctx.getImageData(0, 0, 80, 24).data;
  let blueInk = false;
  for (let i = 0; i < tdata.length; i += 4) {
    if (tdata[i + 2] > 0 && tdata[i + 3] > 0) { blueInk = true; break; }
  }
  // Snapshot immutability across convertToBlob.
  const pngP = off.convertToBlob();
  const jpgP = off.convertToBlob({ type: 'image/jpeg', quality: NaN });
  const jpgDefP = off.convertToBlob({ type: 'image/jpeg' });
  ctx.fillStyle = '#000000';
  ctx.fillRect(0, 0, 40, 20);
  const afterP = off.convertToBlob();
  const [png, jpg, jpgDef, after] = await Promise.all([pngP, jpgP, jpgDefP, afterP]);
  const pngBytes = new Uint8Array(await png.arrayBuffer());
  const jpgBytes = new Uint8Array(await jpg.arrayBuffer());
  const afterBytes = new Uint8Array(await after.arrayBuffer());
  const isPng = pngBytes[0] === 137 && pngBytes[1] === 80 && pngBytes[2] === 78 && pngBytes[3] === 71;
  const isJpg = jpgBytes[0] === 255 && jpgBytes[1] === 216;
  const snapDiff = pngBytes.length !== afterBytes.length || pngBytes.some((b, i) => b !== afterBytes[i]);
  return [
    label, pxL === '0,255,0,255', pxR === '255,0,0,255', m.width > 20, blueInk,
    png.type === 'image/png', isPng, jpg.type === 'image/jpeg', isJpg,
    jpg.size === jpgDef.size, snapDiff,
  ].join(':');
}
self.onmessage = async (e) => {
  if (e.data === 'nested') {
    const res = await runCheck('nested');
    self.postMessage(res);
    return;
  }
  const own = await runCheck('worker');
  const child = new Worker('/worker.js');
  const nested = await new Promise(resolve => {
    child.onmessage = ev => resolve(ev.data);
    child.postMessage('nested');
  });
  child.terminate();
  self.postMessage(own + '|' + nested);
};
"#;
    let shared_js = r#"
self.onconnect = async (e) => {
  const port = e.ports[0];
  const off = new OffscreenCanvas(30, 16);
  const ctx = off.getContext('2d');
  ctx.fillStyle = 'rgb(10, 20, 30)';
  ctx.fillRect(0, 0, 30, 16);
  const px = Array.from(ctx.getImageData(2, 2, 1, 1).data).join(',');
  ctx.font = '16px sans-serif';
  const widthOk = ctx.measureText('Machopo').width > 20;
  const blob = await off.convertToBlob({ type: 'image/png' });
  const bytes = new Uint8Array(await blob.arrayBuffer());
  const isPng = bytes[0] === 137 && bytes[1] === 80 && bytes[2] === 78 && bytes[3] === 71;
  port.postMessage(['shared', px === '10,20,30,255', widthOk, blob.type === 'image/png', isPng].join(':'));
};
"#;
    let html = r#"<!DOCTYPE html>
<canvas id="dst" width="20" height="10"></canvas>
<script>
(async () => {
  // Window OffscreenCanvas drawn onto HTML <canvas> and exported to Blob.
  const off = new OffscreenCanvas(20, 10);
  const octx = off.getContext('2d');
  octx.fillStyle = '#00ff00';
  octx.fillRect(0, 0, 10, 10);
  octx.fillStyle = '#0000ff';
  octx.fillRect(10, 0, 10, 10);
  const dst = document.getElementById('dst').getContext('2d');
  dst.drawImage(off, 0, 0);
  const wPx = Array.from(dst.getImageData(2, 2, 1, 1).data).join(',') + ';' +
              Array.from(dst.getImageData(12, 2, 1, 1).data).join(',');
  octx.font = '16px sans-serif';
  const wTextOk = octx.measureText('Machopo').width > 20;
  const wBlob = await off.convertToBlob();
  const wBytes = new Uint8Array(await wBlob.arrayBuffer());
  const wIsPng = wBytes[0] === 137 && wBytes[1] === 80 && wBytes[2] === 78 && wBytes[3] === 71;
  const winLine = ['win', wPx === '0,255,0,255;0,0,255,255', wTextOk, wBlob.type === 'image/png', wIsPng].join(':');

  const worker = new Worker('/worker.js');
  const workerLine = await new Promise(resolve => {
    worker.onmessage = ev => resolve(ev.data);
    worker.postMessage('go');
  });
  worker.terminate();

  const sw = new SharedWorker('/shared.js');
  const sharedLine = await new Promise(resolve => {
    sw.port.onmessage = ev => resolve(ev.data);
  });

  testRunner.reportHarnessResults([winLine, workerLine, sharedLine].join('\n'));
})();
</script>"#;

    let mut routes = HashMap::new();
    routes.insert("/".into(), Route::ok("text/html", html));
    routes.insert("/worker.js".into(), Route::ok("text/javascript", worker_js));
    routes.insert("/shared.js".into(), Route::ok("text/javascript", shared_js));
    let server = TestServer::start(routes).expect("test server");
    let report = headless::run_testharness(
        &server.url("/"),
        std::time::Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports");
    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(lines.len(), 3, "unexpected report:\n{report}");
    assert_eq!(lines[0], "win:true:true:true:true");
    assert_eq!(
        lines[1],
        "worker:true:true:true:true:true:true:true:true:true:true|nested:true:true:true:true:true:true:true:true:true:true"
    );
    assert_eq!(lines[2], "shared:true:true:true:true");
}

/// End-to-end `ImageBitmap`, `createImageBitmap()` (Blob, `<img>`, `<canvas>`,
/// `OffscreenCanvas`, `ImageBitmap`, `ImageData`, crop, resize, flipY,
/// `premultiplyAlpha: "none"`), `transferToImageBitmap()`, and
/// `ImageBitmapRenderingContext` across Window, DedicatedWorker, and SharedWorker.
#[test]
fn image_bitmap_and_bitmap_renderer_end_to_end() {
    let worker_js = r#"
self.onmessage = async (e) => {
  const resp = await fetch('/img.png');
  const blob = await resp.blob();
  const fromBlob = await createImageBitmap(blob);
  const flipped = await createImageBitmap(blob, { imageOrientation: 'flipY' });
  const resized = await createImageBitmap(fromBlob, { resizeWidth: 8, resizeQuality: 'high' });
  const off = new OffscreenCanvas(10, 6);
  const ctx = off.getContext('2d');
  ctx.fillStyle = '#00ff00';
  ctx.fillRect(0, 0, 10, 6);
  const transferred = off.transferToImageBitmap();
  const brCanvas = new OffscreenCanvas(2, 2);
  const br = brCanvas.getContext('bitmaprenderer');
  br.transferFromImageBitmap(transferred);
  // Intrinsic size comes from the transferred bitmap (10x6), not 2x2.
  const fromBr = await createImageBitmap(brCanvas);
  const check = new OffscreenCanvas(10, 6);
  const cctx = check.getContext('2d');
  cctx.drawImage(fromBr, 0, 0);
  const px = Array.from(cctx.getImageData(2, 2, 1, 1).data).join(',');
  // Unpremultiplied ImageData preserves rgb values when alpha=128.
  const id = new ImageData(new Uint8ClampedArray([64, 128, 255, 128]), 1, 1);
  const unpremul = await createImageBitmap(id, { premultiplyAlpha: 'none' });
  const ucheck = new OffscreenCanvas(1, 1).getContext('2d');
  ucheck.drawImage(unpremul, 0, 0);
  const upx = Array.from(ucheck.getImageData(0, 0, 1, 1).data);
  const upxOk = Math.abs(upx[0] - 64) <= 2 && Math.abs(upx[1] - 128) <= 2 && upx[2] >= 253 && upx[3] === 128;
  // Undecodable blob rejects with InvalidStateError.
  let badErr = 'none';
  try { await createImageBitmap(new Blob(['nope'])); } catch (err) { badErr = err.name; }
  fromBlob.close();
  flipped.close();
  self.postMessage([
    resized.width === 8 && resized.height === 8,
    transferred.width === 0,
    fromBr.width === 10 && fromBr.height === 6,
    px === '0,255,0,255',
    upxOk,
    badErr === 'InvalidStateError',
  ].join(':'));
};
"#;
    let shared_js = r#"
self.onconnect = async (e) => {
  const port = e.ports[0];
  const off = new OffscreenCanvas(6, 4);
  const ctx = off.getContext('2d');
  ctx.fillStyle = 'rgb(255, 0, 0)';
  ctx.fillRect(0, 0, 6, 2);
  ctx.fillStyle = 'rgb(0, 0, 255)';
  ctx.fillRect(0, 2, 6, 2);
  const flipped = await createImageBitmap(off, 0, 0, 6, 4, { imageOrientation: 'flipY' });
  const dst = new OffscreenCanvas(6, 4).getContext('2d');
  dst.drawImage(flipped, 0, 0);
  const top = Array.from(dst.getImageData(1, 0, 1, 1).data).join(',');
  const bot = Array.from(dst.getImageData(1, 3, 1, 1).data).join(',');
  port.postMessage([top === '0,0,255,255', bot === '255,0,0,255'].join(':'));
};
"#;
    let html = r#"<!DOCTYPE html>
<img id="img" src="/img.png">
<script>
onload = async () => {
  const img = document.getElementById('img');
  // Window HTMLImageElement + negative crop + out-of-bounds transparent pad.
  const bmpImg = await createImageBitmap(img, 4, 4, -4, -4);
  const c = document.createElement('canvas');
  c.width = 4; c.height = 4;
  const ctx = c.getContext('2d');
  ctx.drawImage(bmpImg, 0, 0);
  const px0 = Array.from(ctx.getImageData(0, 0, 1, 1).data).join(',');
  const px1 = Array.from(ctx.getImageData(1, 1, 1, 1).data).join(',');
  const px3 = Array.from(ctx.getImageData(3, 3, 1, 1).data).join(',');

  // HTMLCanvasElement bitmaprenderer preserves semi-transparent alpha on drawImage.
  const semi = document.createElement('canvas');
  semi.width = 4; semi.height = 4;
  const sctx = semi.getContext('2d');
  sctx.fillStyle = 'rgba(0, 255, 0, 0.5)';
  sctx.fillRect(0, 0, 4, 4);
  const sbmp = await createImageBitmap(semi);
  const brc = document.createElement('canvas');
  brc.width = 4; brc.height = 4;
  const br = brc.getContext('bitmaprenderer', { alpha: false });
  br.transferFromImageBitmap(sbmp);
  const read = document.createElement('canvas');
  read.width = 4; read.height = 4;
  const rctx = read.getContext('2d');
  rctx.drawImage(brc, 0, 0);
  const rpx = Array.from(rctx.getImageData(1, 1, 1, 1).data);
  const semiOk = rpx[0] === 0 && rpx[1] >= 254 && rpx[2] === 0 && Math.abs(rpx[3] - 128) <= 1;

  // Verify createImageBitmap resolves in a task (after microtasks).
  const order = [];
  const p = createImageBitmap(semi).then(() => order.push('bmp'));
  Promise.resolve().then(() => order.push('micro'));
  await p;

  const w = new Worker('/worker.js');
  const wRes = await new Promise(r => { w.onmessage = ev => r(ev.data); w.postMessage('go'); });
  w.terminate();

  const sw = new SharedWorker('/shared.js');
  const swRes = await new Promise(r => { sw.port.onmessage = ev => r(ev.data); });

  testRunner.reportHarnessResults([
    [bmpImg.width === 4 && bmpImg.height === 4, px0 === '255,0,0,255' && px1 === '255,255,0,255', px3 === '0,0,0,0', semiOk, order.join(',') === 'micro,bmp'].join(':'),
    wRes,
    swRes,
  ].join('\n'));
};
</script>"#;

    let mut routes = HashMap::new();
    routes.insert("/".into(), Route::ok("text/html", html));
    routes.insert("/img.png".into(), Route::ok("image/png", PNG));
    routes.insert("/worker.js".into(), Route::ok("text/javascript", worker_js));
    routes.insert("/shared.js".into(), Route::ok("text/javascript", shared_js));
    let server = TestServer::start(routes).expect("test server");
    let report = headless::run_testharness(
        &server.url("/"),
        std::time::Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports");
    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(lines.len(), 3, "unexpected report:\n{report}");
    assert_eq!(lines[0], "true:true:true:true:true");
    assert_eq!(lines[1], "true:true:true:true:true:true");
    assert_eq!(lines[2], "true:true");
}

/// End-to-end Stage 3 verification: DedicatedWorker placeholder canvas drawing,
/// async resize + computed style propagation, `self.close()` final frame flush,
/// `bitmaprenderer` placeholder commit, and cross-process SharedWorker transfer
/// (plain `OffscreenCanvas` + `ImageBitmap` succeed with alpha-type preserved,
/// while placeholder-linked `OffscreenCanvas` fires `messageerror`).
#[test]
fn transfer_control_to_offscreen_worker_and_shared_worker_end_to_end() {
    let draw_worker = r#"
let off, ctx;
self.onmessage = e => {
  if (e.data.kind === 'init') {
    off = e.data.canvas;
    ctx = off.getContext('2d');
    ctx.fillStyle = 'rgb(0, 255, 0)';
    ctx.fillRect(0, 0, off.width, off.height);
    self.postMessage('green');
  } else if (e.data.kind === 'resize') {
    off.width = 24;
    off.height = 16;
    ctx.fillStyle = 'rgb(0, 0, 255)';
    ctx.fillRect(0, 0, 24, 16);
    self.postMessage('blue');
  } else if (e.data.kind === 'close-draw') {
    const c = e.data.canvas;
    const cctx = c.getContext('2d');
    c.width = 14;
    c.height = 10;
    cctx.fillStyle = 'rgb(255, 0, 0)';
    cctx.fillRect(0, 0, 14, 10);
    self.close();
  } else if (e.data.kind === 'br') {
    const c = e.data.canvas;
    const br = c.getContext('bitmaprenderer');
    br.transferFromImageBitmap(e.data.bitmap);
    self.postMessage('br-done');
  }
};
"#;

    let shared_js = r#"
onconnect = ev => {
  const port = ev.ports[0];
  port.onmessage = async e => {
    if (e.data.kind === 'plain') {
      const off = e.data.canvas;
      const okSize = off.width === 12 && off.height === 8;
      const ctx = off.getContext('2d');
      ctx.fillStyle = 'rgb(255, 0, 0)';
      ctx.fillRect(0, 0, 12, 8);
      const bmp = off.transferToImageBitmap();
      // Preserve premultiplyAlpha: 'none' across process boundary.
      const raw = new ImageData(new Uint8ClampedArray([200, 100, 50, 0]), 1, 1);
      const unpremul = await createImageBitmap(raw, { premultiplyAlpha: 'none' });
      port.postMessage({ okSize, bmp, unpremul }, [bmp, unpremul]);
    }
  };
  port.onmessageerror = () => {
    port.postMessage('placeholder-messageerror');
  };
};
"#;

    let html = r#"<!doctype html><meta charset=utf-8><body>
<canvas id="c" width="10" height="10"></canvas>
<canvas id="closec" width="6" height="6"></canvas>
<canvas id="brc" width="8" height="8"></canvas>
<canvas id="localc" width="8" height="8"></canvas>
<script>
function sample(el, x, y) {
  const r = document.createElement('canvas');
  r.width = Math.max(1, el.width);
  r.height = Math.max(1, el.height);
  const rctx = r.getContext('2d');
  rctx.drawImage(el, 0, 0);
  return Array.from(rctx.getImageData(x, y, 1, 1).data).join(',');
}
function waitUntil(pred) {
  return new Promise(resolve => {
    function step() {
      if (pred()) resolve();
      else requestAnimationFrame(step);
    }
    requestAnimationFrame(step);
  });
}
(async () => {
  // 1. DedicatedWorker placeholder draw & resize.
  const c = document.getElementById('c');
  const off = c.transferControlToOffscreen();
  const w = new Worker('/worker.js');
  w.postMessage({ kind: 'init', canvas: off }, [off]);
  const detachedOk = off.width === 0 && off.height === 0;
  await waitUntil(() => sample(c, 5, 5) === '0,255,0,255');
  w.postMessage({ kind: 'resize' });
  await waitUntil(() => c.width === 24 && c.height === 16 && sample(c, 20, 12) === '0,0,255,255');
  const style = getComputedStyle(c);
  const styleOk = style.width === '24px' && style.height === '16px';
  const snap = await createImageBitmap(c);
  const snapOk = snap.width === 24 && snap.height === 16;
  const dataUrlOk = c.toDataURL().startsWith('data:image/png;base64,');
  snap.close();

  // 2. Worker bitmaprenderer placeholder commit.
  const brc = document.getElementById('brc');
  const broff = brc.transferControlToOffscreen();
  const src = new OffscreenCanvas(8, 8);
  const sctx = src.getContext('2d');
  sctx.fillStyle = 'rgb(255, 255, 0)';
  sctx.fillRect(0, 0, 8, 8);
  const ybmp = src.transferToImageBitmap();
  w.postMessage({ kind: 'br', canvas: broff, bitmap: ybmp }, [broff, ybmp]);
  await waitUntil(() => sample(brc, 4, 4) === '255,255,0,255');
  w.terminate();

  // 3. Final frame drawn right before self.close() is still committed.
  const closec = document.getElementById('closec');
  const closeOff = closec.transferControlToOffscreen();
  const w2 = new Worker('/worker.js');
  w2.postMessage({ kind: 'close-draw', canvas: closeOff }, [closeOff]);
  await waitUntil(() => closec.width === 14 && closec.height === 10 && sample(closec, 7, 5) === '255,0,0,255');

  // 4. Main-thread placeholder commits asynchronously (not synchronously).
  const localc = document.getElementById('localc');
  const localOff = localc.transferControlToOffscreen();
  const lctx = localOff.getContext('2d');
  localOff.width = 18;
  localOff.height = 12;
  lctx.fillStyle = 'rgb(12, 34, 56)';
  lctx.fillRect(0, 0, 18, 12);
  const asyncNotSync = localc.width === 8 && localc.height === 8;
  await waitUntil(() => localc.width === 18 && localc.height === 12 && sample(localc, 9, 6) === '12,34,56,255');

  // 5. Cross-process SharedWorker: plain OffscreenCanvas + ImageBitmap round-trip,
  //    placeholder OffscreenCanvas fires messageerror without crashing.
  const sw = new SharedWorker('/shared.js');
  const plain = new OffscreenCanvas(12, 8);
  const plainReply = await new Promise(resolve => {
    sw.port.onmessage = ev => resolve(ev.data);
    sw.port.postMessage({ kind: 'plain', canvas: plain }, [plain]);
  });
  const swBmpOk = plainReply.okSize
    && plainReply.bmp instanceof ImageBitmap
    && plainReply.bmp.width === 12
    && plainReply.bmp.height === 8
    && plainReply.unpremul.width === 1
    && plainReply.unpremul.height === 1;
  const check = document.createElement('canvas');
  check.width = 12; check.height = 8;
  const chCtx = check.getContext('2d');
  chCtx.drawImage(plainReply.bmp, 0, 0);
  const swRedOk = Array.from(chCtx.getImageData(6, 4, 1, 1).data).join(',') === '255,0,0,255';
  const phCross = document.createElement('canvas').transferControlToOffscreen();
  const phErr = await new Promise(resolve => {
    sw.port.onmessage = ev => resolve(ev.data);
    sw.port.postMessage({ kind: 'ph', canvas: phCross }, [phCross]);
  });

  testRunner.reportHarnessResults([
    [detachedOk, styleOk, snapOk, dataUrlOk, asyncNotSync].join(':'),
    [swBmpOk, swRedOk, phErr === 'placeholder-messageerror'].join(':'),
  ].join('\n'));
})();
</script></body>"#;

    let mut routes = HashMap::new();
    routes.insert("/".into(), Route::ok("text/html", html));
    routes.insert(
        "/worker.js".into(),
        Route::ok("text/javascript", draw_worker),
    );
    routes.insert("/shared.js".into(), Route::ok("text/javascript", shared_js));
    let server = TestServer::start(routes).expect("test server");
    let report = headless::run_testharness(
        &server.url("/"),
        std::time::Duration::from_secs(30),
        Default::default(),
    )
    .expect("the page reports");
    let lines: Vec<&str> = report.lines().collect();
    assert_eq!(lines.len(), 2, "unexpected report:\n{report}");
    assert_eq!(lines[0], "true:true:true:true:true");
    assert_eq!(lines[1], "true:true:true");
}

#[test]
fn dedicated_worker_placeholder_flush_is_vsync_gated_coalesced_and_flushed_on_close() {
    use std::time::{Duration, Instant};

    use browser::{
        ContentsEvent, NetworkContextParams, NewWindowParams, Profile, RenderProcessHosts,
        RendererFlags, StoragePartition, WebContents,
    };
    use crossbeam_channel::{Receiver, Sender, unbounded};
    use gfx::Size;
    use protocol::TabId;
    use protocol::viz::{CompositorFrameSinkMsg, VizMsg};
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
                browser::RendererLauncher::InProcess(shell::SCRIPT_ENGINES),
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

    let worker_js = r#"
let off, ctx;
self.onmessage = e => {
  if (e.data.kind === 'init') {
    off = e.data.canvas;
    ctx = off.getContext('2d');
    self.postMessage('inited');
  } else if (e.data.kind === 'draw') {
    ctx.fillStyle = e.data.color;
    ctx.fillRect(0, 0, off.width, off.height);
    self.postMessage('ack');
  } else if (e.data.kind === 'ping') {
    self.postMessage('pong');
  } else if (e.data.kind === 'raf-orange') {
    requestAnimationFrame(() => {
      ctx.fillStyle = 'rgb(255, 128, 0)';
      ctx.fillRect(0, 0, off.width, off.height);
      self.postMessage('raf-done');
    });
    self.postMessage('raf-armed');
  } else if (e.data.kind === 'close-purple') {
    const c = e.data.canvas;
    c.width = 14;
    c.height = 10;
    const g = c.getContext('2d');
    g.fillStyle = 'rgb(128, 0, 255)';
    g.fillRect(0, 0, 14, 10);
    self.close();
  }
};
"#;

    let html = r#"<!doctype html><meta charset=utf-8><body>
<canvas id="c" width="10" height="10"></canvas>
<canvas id="closec" width="6" height="6"></canvas>
<script>
const c = document.getElementById('c');
const closec = document.getElementById('closec');
const off = c.transferControlToOffscreen();
const w = new Worker('/worker.js');
function sample(el, x, y) {
  const r = document.createElement('canvas');
  r.width = Math.max(1, el.width);
  r.height = Math.max(1, el.height);
  const g = r.getContext('2d');
  g.drawImage(el, 0, 0);
  return Array.from(g.getImageData(x, y, 1, 1).data).join(',');
}
function pollTimer(pred, onDone) {
  if (pred()) onDone();
  else setTimeout(() => pollTimer(pred, onDone), 1);
}
window.startCoalesce = () => {
  let acks = 0;
  w.onmessage = e => {
    if (e.data === 'ack') {
      acks++;
      if (acks === 3) w.postMessage({ kind: 'ping' });
    } else if (e.data === 'pong') {
      // One macrotask turn lets any spurious end-of-task PlaceholderFrames task run.
      setTimeout(() => {
        document.title = 'before:' + sample(c, 5, 5);
        pollTimer(
          () => sample(c, 5, 5) === '0,0,255,255',
          () => { document.title = 'after-vsync:blue'; }
        );
      }, 0);
    }
  };
  w.postMessage({ kind: 'draw', color: 'rgb(255, 0, 0)' });
  w.postMessage({ kind: 'draw', color: 'rgb(0, 255, 0)' });
  w.postMessage({ kind: 'draw', color: 'rgb(0, 0, 255)' });
};
window.startRaf = () => {
  w.onmessage = e => {
    if (e.data === 'raf-armed') {
      document.title = 'raf-armed';
    } else if (e.data === 'raf-done') {
      pollTimer(
        () => sample(c, 5, 5) === '255,128,0,255',
        () => { document.title = 'after-raf:orange'; }
      );
    }
  };
  w.postMessage({ kind: 'raf-orange' });
};
window.startClose = () => {
  const closeOff = closec.transferControlToOffscreen();
  const w2 = new Worker('/worker.js');
  w2.postMessage({ kind: 'close-purple', canvas: closeOff }, [closeOff]);
  pollTimer(
    () => closec.width === 14 && closec.height === 10 && sample(closec, 7, 5) === '128,0,255,255',
    () => { document.title = 'after-close:purple'; }
  );
};
w.onmessage = e => {
  if (e.data === 'inited') document.title = 'ready';
};
w.postMessage({ kind: 'init', canvas: off }, [off]);
</script></body>"#;

    let mut routes = HashMap::new();
    routes.insert("/".into(), Route::ok("text/html", html));
    routes.insert("/worker.js".into(), Route::ok("text/javascript", worker_js));
    let server = TestServer::start(routes).expect("test server");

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
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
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
    let eval = |view: &mut BrowserView, id: u64, body: &str| {
        view.contents_mut(TabId(0))
            .expect("tab 0")
            .webdriver(
                id,
                None,
                protocol::webdriver::WebDriverCommand::ExecuteScript {
                    body: body.to_owned(),
                    args: Vec::new(),
                    is_async: false,
                },
            )
            .expect("execute script");
    };
    let current_needs =
        |v: &BrowserView, needs: &HashMap<protocol::viz::FrameSinkId, bool>| -> bool {
            v.contents(TabId(0))
                .and_then(|c| needs.get(&c.frame_sink_id()).copied())
                .unwrap_or(false)
        };

    let mut begin_frames = BeginFrameSource::new();
    let mut clients = HashMap::new();
    let mut sink_needs = HashMap::<protocol::viz::FrameSinkId, bool>::new();
    let mut frame_time = 0.0;

    let pump =
        |view: &mut BrowserView,
         begin_frames: &mut BeginFrameSource,
         clients: &mut HashMap<protocol::viz::FrameSinkId, protocol::viz::FrameSinkClient>,
         sink_needs: &mut HashMap<protocol::viz::FrameSinkId, bool>,
         frame_time: &mut f64,
         issue_frames: bool| {
            while let Ok(msg) = viz_rx.try_recv() {
                match msg {
                    VizMsg::RegisterFrameSinkId(sink, _, obs) => {
                        let o = obs.clone();
                        begin_frames.add_client(sink, begin_frames_to(o));
                        clients.insert(sink, obs);
                        sink_needs.insert(sink, false);
                    }
                    VizMsg::InvalidateFrameSinkId(sink) => {
                        begin_frames.remove_client(sink);
                        clients.remove(&sink);
                        sink_needs.remove(&sink);
                    }
                    VizMsg::FrameSink(sink, msg) => {
                        if let CompositorFrameSinkMsg::SetNeedsBeginFrame(needs) = msg {
                            sink_needs.insert(sink, needs);
                        }
                        if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                            local_surface_id,
                            frame,
                        } = &msg
                            && clients.contains_key(&sink)
                        {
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
            if issue_frames && begin_frames.wants_begin_frame() {
                begin_frames.issue(*frame_time);
                *frame_time += 1000.0 / 60.0;
            }
            if let Ok((tab, ev)) = host_rx.recv_timeout(Duration::from_millis(5)) {
                let _ = view.on_contents_event(tab, ev);
            }
        };

    let wait_cond = |view: &mut BrowserView,
                     begin_frames: &mut BeginFrameSource,
                     clients: &mut HashMap<
        protocol::viz::FrameSinkId,
        protocol::viz::FrameSinkClient,
    >,
                     sink_needs: &mut HashMap<protocol::viz::FrameSinkId, bool>,
                     frame_time: &mut f64,
                     issue_frames: bool,
                     msg: &str,
                     cond: &mut dyn FnMut(
        &BrowserView,
        &HashMap<protocol::viz::FrameSinkId, bool>,
    ) -> bool| {
        let deadline = Instant::now() + Duration::from_secs(20);
        while !cond(view, sink_needs) {
            assert!(
                Instant::now() < deadline,
                "{msg} (title={:?}, needs={:?})",
                view.contents(TabId(0)).map(WebContents::title),
                view.contents(TabId(0))
                    .and_then(|c| sink_needs.get(&c.frame_sink_id()).copied())
            );
            pump(
                view,
                begin_frames,
                clients,
                sink_needs,
                frame_time,
                issue_frames,
            );
        }
    };

    // 1. Load page, wait until worker initialized and compositor is completely idle.
    view.navigate(&server.url("/"));
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        true,
        "initial ready+idle",
        &mut |v, needs| {
            v.contents(TabId(0)).map(WebContents::title) == Some("ready")
                && !current_needs(v, needs)
        },
    );

    // 2. With BeginFrames HELD, run 3 consecutive worker draw tasks + a causal
    //    `ping`/`pong` fence: placeholder MUST remain blank (0,0,0,0) while the
    //    worker asks the compositor for a BeginFrame (`needs == true`).
    eval(&mut view, 1, "window.startCoalesce();");
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        false,
        "held draws + BeginFrame request",
        &mut |v, needs| {
            v.contents(TabId(0))
                .is_some_and(|c| c.title().starts_with("before:"))
                && current_needs(v, needs)
        },
    );
    assert_eq!(
        view.contents(TabId(0)).map(WebContents::title),
        Some("before:0,0,0,0"),
        "placeholder must not commit between BeginFrames across 3 worker tasks"
    );

    // 3. Issue a SINGLE BeginFrame: worker coalesces and commits final blue.
    assert!(begin_frames.issue(frame_time) > 0);
    frame_time += 1000.0 / 60.0;
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        false,
        "single BeginFrame commits blue",
        &mut |v, _| v.contents(TabId(0)).map(WebContents::title) == Some("after-vsync:blue"),
    );

    // Drain the main-thread repaint triggered by applying the placeholder frame.
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        true,
        "idle after blue commit",
        &mut |v, needs| !current_needs(v, needs),
    );

    // 4. Worker rAF callback draws orange and flushes on the SAME BeginFrame.
    eval(&mut view, 2, "window.startRaf();");
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        false,
        "rAF armed",
        &mut |v, needs| {
            v.contents(TabId(0)).map(WebContents::title) == Some("raf-armed")
                && current_needs(v, needs)
        },
    );
    assert!(begin_frames.issue(frame_time) > 0);
    frame_time += 1000.0 / 60.0;
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        false,
        "same BeginFrame commits rAF orange",
        &mut |v, _| v.contents(TabId(0)).map(WebContents::title) == Some("after-raf:orange"),
    );

    // Drain main-thread repaint so BeginFrames are idle again.
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        true,
        "idle before close test",
        &mut |v, needs| !current_needs(v, needs),
    );

    // 5. Final draw followed immediately by `self.close()` MUST commit even
    //    with ZERO BeginFrames issued.
    eval(&mut view, 3, "window.startClose();");
    wait_cond(
        &mut view,
        &mut begin_frames,
        &mut clients,
        &mut sink_needs,
        &mut frame_time,
        false,
        "self.close() flushes without waiting for BeginFrame",
        &mut |v, _| v.contents(TabId(0)).map(WebContents::title) == Some("after-close:purple"),
    );

    view.shutdown();
    partition.close();
}
