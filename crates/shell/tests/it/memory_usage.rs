//! What each process says its Rust memory is for (`Machopo.getMemory`, with
//! `MACHOPO_MEMORY_PARTS=1`): what something of a known size is charged to, and
//! how little is left that nobody says anything of.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Write as _;
use std::time::{Duration, Instant};

use net::test_server::Route;
use serde_json::{Value, json};

use crate::automation_pipe::{Browser, GPU_PROCESS, script, server};

static LATO: &[u8] = include_bytes!("../../../../resources/test_fonts/Lato-Medium.ttf");
static VIDEO: &[u8] =
    include_bytes!("../../../../tests/reftests/video/resources/quadrants-turned.mp4");

/// What each part has in use in one process, by its name.
type Parts = BTreeMap<String, i64>;

fn start(args: &[&str]) -> Browser {
    let args = [&["--process-per-tab", GPU_PROCESS], args].concat();
    Browser::start_with_args_and_env(&args, &[("MACHOPO_MEMORY_PARTS", "1".as_ref())])
}

/// The processes' parts: the browser's, the GPU's, and the renderer's of the
/// page served from here.
fn parts(browser: &mut Browser) -> [(&'static str, Parts); 3] {
    let read = browser.call(None, "Machopo.getMemory", json!({})).unwrap();
    let processes = read["processes"].as_array().unwrap();
    let of = |name: &'static str, is: &dyn Fn(&Value) -> bool| {
        let process = processes.iter().find(|process| is(process));
        let process = process.unwrap_or_else(|| panic!("no {name}: {read}"));
        let parts = process["parts"].as_array().unwrap().iter();
        let parts = parts.map(|part| {
            let name = part["name"].as_str().unwrap().to_owned();
            (name, part["inUse"].as_i64().unwrap())
        });
        (name, parts.collect())
    };
    [
        of("browser", &|process| process["type"] == "browser"),
        of("GPU", &|process| process["type"] == "GPU"),
        of("renderer", &|process| process["site"] == "http://127.0.0.1"),
    ]
}

fn png(side: u32) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = png::Encoder::new(&mut out, side, side);
    encoder.set_color(png::ColorType::Rgb);
    let pixels: Vec<u8> = (0..side * side * 3).map(|at| (at / 7) as u8).collect();
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&pixels).unwrap();
    drop(writer);
    out
}

/// How much `part` of `process` has.
fn in_use(read: &[(&'static str, Parts)], process: &str, part: &str) -> i64 {
    let (_, parts) = read.iter().find(|(name, _)| *name == process).unwrap();
    *parts.get(part).unwrap_or_else(|| panic!("no {part}"))
}

/// For a person to read, each process's from the largest.
fn said(read: &[(&'static str, Parts)]) -> String {
    let mut text = String::new();
    for (process, parts) in read {
        let mut parts: Vec<_> = parts.iter().filter(|(_, bytes)| **bytes != 0).collect();
        parts.sort_by_key(|(_, bytes)| -**bytes);
        writeln!(text, "{process}: {parts:?}").unwrap();
    }
    text
}

/// What the processes have once `is` holds of it: what was asked of them may
/// still be on its way to where it is kept.
fn parts_once(
    browser: &mut Browser,
    what: &str,
    is: impl Fn(&[(&'static str, Parts)]) -> bool,
) -> [(&'static str, Parts); 3] {
    let start = Instant::now();
    loop {
        let read = parts(browser);
        if is(&read) {
            return read;
        }
        let waited = start.elapsed() > Duration::from_secs(20);
        assert!(!waited, "{what}:\n{}", said(&read));
        std::thread::sleep(Duration::from_millis(50));
    }
}

const MIB: i64 = 1 << 20;

/// Something of a known size makes its own part as much larger, in the process
/// that keeps it, and not twice as much.
#[test]
fn what_is_kept_is_charged_to_what_it_is() {
    const SIDE: u32 = 900;
    let mut zipped = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    zipped.write_all(&vec![b'z'; 8 << 20]).unwrap();
    let body =
        |body: Vec<u8>| Route::ok("text/plain", body).with_header("Cache-Control", "max-age=600");
    let server = server(&[
        ("/", Route::ok("text/html", "<!DOCTYPE html><div></div>")),
        ("/image.png", Route::ok("image/png", png(SIDE))),
        ("/plain", body(vec![b'x'; 4 << 20])),
        (
            "/zipped",
            body(zipped.finish().unwrap()).with_header("Content-Encoding", "gzip"),
        ),
    ]);
    let mut browser = start(&[]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    browser.drawn(&session);

    let pixels = i64::from(SIDE * SIDE * 4);
    let boxes = "document.querySelector('div').innerHTML = '<p>a</p>'.repeat(3000);\
                 document.body.offsetWidth";
    let sheet = "globalThis.sheet = new CSSStyleSheet();\
                 sheet.replaceSync('.a { color: red }'.repeat(20000))";
    let image = "const image = new Image; image.src = '/image.png'; document.body.prepend(image)";
    let canvas = "globalThis.canvas = document.createElement('canvas');\
                  canvas.width = canvas.height = 900; document.body.prepend(canvas);\
                  canvas.getContext('2d').fillRect(0, 0, 800, 800)";
    let made = [
        // Latin-1's a byte each, the others' as UTF-8.
        (
            ("renderer", "DOM"),
            4 * MIB,
            "globalThis.a = new Text('x'.repeat(4 << 20))",
        ),
        (
            ("renderer", "DOM"),
            6 * MIB,
            "globalThis.b = new Text('\u{5b57}'.repeat(2 << 20))",
        ),
        // No fewer than these for a rule and for a box with its text.
        (("renderer", "Style sheets"), 20_000 * 250, sheet),
        (("renderer", "Layout"), 3000 * 4000, boxes),
        (("renderer", "Images"), pixels, image),
        // What it draws on, and the picture of it that the page shows.
        (("renderer", "Canvas"), pixels * 2, canvas),
        // As UTF-16.
        (
            ("browser", "Storage"),
            6 * MIB,
            "localStorage.a = 'x'.repeat(3 << 20)",
        ),
        // What the cache keeps of a body, as it came.
        (
            ("browser", "Network"),
            4 * MIB,
            "fetch('/plain').then(got => got.text())",
        ),
    ];
    for ((process, part), bytes, body) in made {
        let before = in_use(&parts(&mut browser), process, part);
        script(&mut browser, &session, body, json!([])).unwrap();
        browser.drawn(&session);
        let what = format!("{part} of the {process}'s {before} and {bytes} more");
        let more = |read: &[_]| in_use(read, process, part) - before;
        // Some of what there was before may go meanwhile.
        let most = bytes / 10 * 9;
        let read = parts_once(&mut browser, &what, |read| more(read) >= most);
        assert!(more(&read) < bytes * 2, "{what}:\n{}", said(&read));
    }

    // What came undone waits for the page to read it: it doesn't.
    let unread = "globalThis.unread = fetch('/zipped')";
    script(&mut browser, &session, unread, json!([])).unwrap();
    parts_once(&mut browser, "a body not read", |read| {
        in_use(read, "browser", "Decompression") >= MIB
    });
    assert!(browser.end().success());
}

/// On a page with some of everything, what nobody says anything of is less
/// than a hundredth of each process's: more of it is something new that needs a
/// `base::memory::part` where it starts, or a `thread_is`. And every part there
/// has what it had, half of it at least.
#[test]
fn little_is_nobodys() {
    let sheet: String = (0..4000).fold(String::new(), |mut sheet, n| {
        writeln!(sheet, ".a{n} > b:hover, #i{n} {{ margin: {n}px }}").unwrap();
        sheet
    });
    let page = "<!DOCTYPE html><link rel=stylesheet href=/sheet.css>\
        <style>@font-face { font-family: Mine; src: url(/font.ttf) } td { font-family: Mine }</style>\
        <canvas width=600 height=600></canvas><img src=/image.png>\
        <video preload=auto src=/video.mp4></video>\
        <table></table><script>\
        for (let i = 0; i < 400; i++)\
            document.querySelector('table').insertAdjacentHTML('beforeend', \
                `<tr><td>${i}<td>Sphinx of <b>black quartz</b>, judge my vow<td>${i * i}`);\
        document.querySelector('canvas').getContext('2d').fillRect(10, 10, 500, 500);\
        localStorage.a = 'x'.repeat(100000);\
        </script>";
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        ("/sheet.css", Route::ok("text/css", sheet)),
        ("/image.png", Route::ok("image/png", png(700))),
        ("/font.ttf", Route::ok("font/ttf", LATO)),
        ("/video.mp4", Route::ok("video/mp4", VIDEO)),
    ]);
    let mut browser = start(&["--gpu-raster=any"]);
    let session = browser.attach();
    browser.navigate(&session, &server.url("/"));
    browser.drawn(&session);
    let font = i64::try_from(LATO.len()).unwrap();
    // What is known, and for the rest half of what there was.
    let some = [
        ("browser", "UI", 300_000),
        ("browser", "Network", font),
        // What it knows its entries by.
        ("browser", "HTTP cache", 1_500),
        ("browser", "IPC", 80_000),
        ("browser", "Storage", 200_000),
        ("browser", "DevTools", 5_000),
        ("GPU", "IPC", 1_000_000),
        ("GPU", "Raster", 500_000),
        ("GPU", "Viz", 150_000),
        ("renderer", "Layout", 5_000_000),
        ("renderer", "Style", 3_000_000),
        ("renderer", "Style sheets", 1_500_000),
        ("renderer", "Paint", 1_500_000),
        ("renderer", "Canvas", 600 * 600 * 4),
        ("renderer", "Text", 800_000),
        ("renderer", "Compositing", 300_000),
        ("renderer", "DOM", 400_000),
        ("renderer", "Fonts", font),
        ("renderer", "IPC", 200_000),
        // The sheet's text.
        ("renderer", "DevTools", 150_000),
        ("renderer", "Script", 50_000),
        ("renderer", "Media", 10_000),
    ];
    let has_all = |read: &[_]| {
        some.iter()
            .all(|(process, part, bytes)| in_use(read, process, part) >= *bytes)
    };
    let read = parts_once(&mut browser, &format!("{some:?}"), has_all);
    for (process, parts) in &read {
        let all: i64 = parts.values().sum();
        assert!(parts["Other"] * 100 < all, "{process}:\n{}", said(&read));
    }
    assert!(browser.end().success());
}
