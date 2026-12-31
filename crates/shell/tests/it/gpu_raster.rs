//! Pages whose tiles and canvases the GPU process draws, in a whole machopo: they look as
//! those the CPU draws do.

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant};

use net::test_server::Route;
use serde_json::json;

use crate::automation_pipe::{Browser, GPU_PROCESS, gpu_pid, server};

/// Longer than the shaders take to compile on a machine as busy as it gets.
const LONG: Duration = Duration::from_secs(60);

/// Shapes, text, layers, a shadow, and patterns of a picture and of a gradient, in many
/// tiles.
const PAGE: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; font: 15px/1.4 Lato; }\
    p { margin: 4px 0; }\
    b { border: 1px solid #07c; border-radius: 6px; padding: 1px 5px; background: #def; }\
    i { opacity: 0.6; color: #a30; }\
    div { height: 60px; margin: 12px; border-radius: 14px;\
          background: linear-gradient(90deg, #fd4, #4df); box-shadow: 0 3px 9px #0006; }\
    div::before { content: ''; display: block; height: 25px; background:\
          url('data:image/svg+xml,<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"14\" \
              height=\"11\"><circle cx=\"6\" cy=\"5\" r=\"4\" fill=\"%23c37\"/></svg>') space; }\
    div::after { content: ''; display: block; height: 30px;\
          background: radial-gradient(#074, #0000) 3px 2px / 9.5px 8px; }\
    </style><body><script>\
    for (let i = 0; i < 24; i++)\
        document.body.insertAdjacentHTML('beforeend', `<p>${i} Sphinx of <b>black quartz</b>, \
            <i>judge my vow</i>; pack my box with <b>five dozen</b> liquor jugs.</p>` +\
            (i % 6 ? '' : '<div></div>'));\
    </script>";

/// What the page does then, one after another: little of it changes.
const CHANGES: [&str; 3] = [
    "document.querySelectorAll('b')[8].style.background = '#fa0'",
    "document.querySelectorAll('i')[5].firstChild.data = 'weigh my oath'",
    "document.querySelectorAll('b')[8].style.background = ''",
];

/// A machopo that logs what its renderers' tiles are drawn by.
struct Machopo {
    browser: Browser,
    log: PathBuf,
}

impl Machopo {
    fn start(name: &str, switches: &[&str]) -> Self {
        let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shell-raster-{name}.log"));
        let stderr = Stdio::from(std::fs::File::create(&log).unwrap());
        let said = "viz=info,compositor=debug,renderer=debug";
        let env = [("RUST_LOG", said.as_ref()), ("NO_COLOR", "1".as_ref())];
        let args = [&[GPU_PROCESS, "--test-fonts"], switches].concat();
        let browser = Browser::start_in(&args, &env, stderr);
        Self { browser, log }
    }

    /// How many times tiles were given the GPU process to draw.
    fn drawn_by_gpu(&self) -> usize {
        self.logged("on_gpu=")
    }

    /// How many times there were some of what `count` is the number of.
    fn logged(&self, count: &str) -> usize {
        let none = format!("{count}0");
        let log = std::fs::read_to_string(&self.log).unwrap();
        log.lines()
            .filter(|line| line.contains(count) && !line.contains(&none))
            .count()
    }

    /// The page of `session` does `change`.
    fn change(&mut self, session: &str, change: &str) {
        let change = json!({ "expression": change });
        let done = self.browser.call(Some(session), "Runtime.evaluate", change);
        assert!(done.unwrap().get("exceptionDetails").is_none());
    }

    /// The window, once tiles were given the GPU process more than `before` times.
    fn capture_after(&mut self, before: usize) -> Vec<u8> {
        let start = Instant::now();
        while self.drawn_by_gpu() <= before {
            assert!(start.elapsed() < LONG, "none after {before}");
            std::thread::sleep(Duration::from_millis(20));
        }
        self.browser.capture().1
    }

    /// The shaders were compiled before a page had any tiles to draw: no picture of one
    /// is of what its own process drew till they were.
    fn compiled_before_the_first_tiles(&self) {
        let log = std::fs::read_to_string(&self.log).unwrap();
        let first = |said: &[&str]| {
            let line = log.lines().position(|l| said.iter().all(|s| l.contains(s)));
            line.unwrap_or_else(|| panic!("no {said:?}"))
        };
        let compiled = first(&["the shaders that draw tiles are compiled"]);
        // By the thread that a page's process does it on, not the window's own.
        let drawn = first(&["Compositor", "prepared tiles"]);
        assert!(compiled < drawn, "{compiled}, {drawn}");
    }

    /// The GPU process draws all that there is on the tiles that it is given.
    fn left_nothing_to_the_cpu(&self) {
        let log = std::fs::read_to_string(&self.log).unwrap();
        for line in log.lines() {
            let count = |name: &str| {
                let (_, count) = line.split_once(name)?;
                count.split(' ').next()?.parse::<usize>().ok()
            };
            if count(" on_gpu=").is_some_and(|on_gpu| on_gpu > 0) {
                assert_eq!(count(" gpu="), count(" rastered="), "{line}");
            }
        }
    }
}

/// The most that a channel of `a` is off `b`'s.
fn farthest(a: &[u8], b: &[u8]) -> u8 {
    assert_eq!(a.len(), b.len());
    a.iter().zip(b).map(|(a, b)| a.abs_diff(*b)).max().unwrap()
}

/// The GPU process draws what the page's own process does: the page there is as it begins
/// to, those that come after, what changes of them, a part of a tile at a time, and each
/// again once another GPU process has taken its place.
#[test]
fn the_gpu_process_draws_pages_as_their_own_do() {
    let server = server(&[("/", Route::ok("text/html", PAGE))]);
    let url = server.url("/");
    let mut cpu = Machopo::start("off", &["--gpu-raster=off"]);
    let session = cpu.browser.attach();
    cpu.browser.navigate(&session, &url);
    let mut by_cpu = vec![cpu.browser.capture().1];
    for change in CHANGES {
        cpu.change(&session, change);
        by_cpu.push(cpu.browser.capture().1);
    }
    assert!(by_cpu.windows(2).all(|two| two[0] != two[1]));
    assert_eq!(cpu.drawn_by_gpu(), 0);
    assert!(cpu.browser.end().success());

    let mut gpu = Machopo::start("any", &["--gpu-raster=any"]);
    let session = gpu.browser.attach();
    gpu.browser.navigate(&session, &url);
    let by_gpu = gpu.capture_after(0);
    let off = farthest(&by_gpu, &by_cpu[0]);
    assert!(off <= 4, "{off}");
    assert_eq!(gpu.logged("parts="), 0);
    gpu.compiled_before_the_first_tiles();
    for (change, by_cpu) in CHANGES.iter().zip(&by_cpu[1..]) {
        let before = gpu.logged("parts=");
        gpu.change(&session, change);
        let off = farthest(&gpu.browser.capture().1, by_cpu);
        assert!(off <= 4, "{change}: {off}");
        assert_eq!(gpu.logged("parts="), before + 1, "{change}");
    }

    let (process, before) = (gpu_pid(&mut gpu.browser), gpu.drawn_by_gpu());
    let crash = json!({ "url": "about:gpucrash" });
    let from_the_address_bar = "Machopo.navigateFromAddressBar";
    gpu.browser.call(None, from_the_address_bar, crash).unwrap();
    let start = Instant::now();
    while gpu_pid(&mut gpu.browser) == process {
        assert!(start.elapsed() < LONG, "no other in place of {process}");
        std::thread::sleep(Duration::from_millis(20));
    }
    let again = gpu.capture_after(before);
    let off = farthest(&again, by_cpu.last().unwrap());
    assert!(off <= 4, "{off}");
    gpu.left_nothing_to_the_cpu();
    assert!(gpu.browser.end().success());
}

/// 2D canvases as a page has them: one drawn again and again over what it has, with shapes,
/// text, a gradient and a picture; one without alpha; one begun anew each time, turned and half
/// transparent; one scaled with its pixels to be seen; one with more on it than is recorded at
/// once; and one so small that the CPU draws it, which the first has a copy of, and one of what
/// is on no page.
const CANVASES: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; font: 15px/1.4 Lato; }\
    canvas { margin: 3px; vertical-align: top; }\
    #pixels { width: 384px; height: 256px; image-rendering: pixelated; }\
    #turned { transform: rotate(4deg); opacity: 0.6; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=over width=300 height=200></canvas>\
    <canvas id=opaque width=200 height=200></canvas>\
    <canvas id=turned width=200 height=150></canvas>\
    <canvas id=pixels width=128 height=128></canvas>\
    <canvas id=many width=260 height=220></canvas>\
    <canvas id=small width=40 height=40></canvas>\
    <script>\
    const context = (id, how) => document.getElementById(id).getContext('2d', how);\
    const over = context('over'), opaque = context('opaque', { alpha: false });\
    const pixels = context('pixels'), many = context('many');\
    const turned = context('turned'), small = context('small');\
    const nowhere = new OffscreenCanvas(150, 130).getContext('2d');\
    const picture = new ImageData(30, 20);\
    picture.data.forEach((_, i) => picture.data[i] = i % 4 == 3 ? 255 : i * 7 % 256);\
    function draw(n) {\
        over.save();\
        over.translate(20 * n, 10 * n);\
        const gradient = over.createLinearGradient(0, 0, 100, 60);\
        gradient.addColorStop(0, '#fd4'); gradient.addColorStop(1, '#4df8');\
        over.fillStyle = gradient;\
        over.fillRect(10, 10, 100, 60);\
        over.beginPath(); over.arc(90, 90, 40, 0, 5); over.lineWidth = 7;\
        over.strokeStyle = '#a30a'; over.stroke();\
        over.fillStyle = '#074'; over.font = '24px Lato'; over.fillText('judge ' + n, 30, 130);\
        over.restore();\
        over.clearRect(140, 10, 20, 20);\
        over.putImageData(picture, 200, 20 + 30 * n);\
        opaque.fillStyle = `rgba(${90 * n}, 80, 200, 0.5)`;\
        opaque.fillRect(20 * n, 30, 90, 90);\
        for (let i = 0; i < 64; i++) {\
            pixels.fillStyle = `rgb(${i * 4}, ${n * 60}, 90)`;\
            pixels.fillRect(i % 8 * 16, i >> 3 << 4, 9, 13);\
        }\
        for (let i = 0; i < 9000; i++) {\
            many.fillStyle = `rgba(${i % 256}, ${n * 80}, 60, 0.3)`;\
            many.beginPath();\
            many.arc(i % 97 * 2.7, i % 83 * 2.7, 4, 0, 7);\
            many.fill();\
        }\
        turned.canvas.width = 200;\
        turned.beginPath(); turned.arc(100, 75, 70, 0, 7); turned.clip();\
        turned.fillStyle = '#c37'; turned.fillRect(20 * n, 0, 110, 150);\
        small.fillStyle = '#07c'; small.fillRect(5 * n, 5 * n, 20, 20);\
        nowhere.fillStyle = '#c70'; nowhere.fillRect(0, 0, 9 * n + 9, 9);\
        over.drawImage(small.canvas, 240, 20 + 50 * n);\
        over.drawImage(nowhere.canvas, 150, 170 + 10 * n);\
    }\
    </script>";

/// The GPU process draws canvases as their page's own does: those there are as it is told
/// to begin with, each over what it was, and what it does with no other changes.
#[test]
fn the_gpu_process_draws_canvases_as_the_cpu_does() {
    let server = server(&[("/", Route::ok("text/html", CANVASES))]);
    let url = server.url("/");
    let draws: Vec<_> = (0..3).map(|n| format!("draw({n})")).collect();
    let drawn_with = |name: &str, switches: &[&str]| {
        let mut machopo = Machopo::start(name, switches);
        let session = machopo.browser.attach();
        machopo.browser.navigate(&session, &url);
        if name != "canvas-off" {
            machopo.capture_after(0);
        }
        let pictures: Vec<_> = draws
            .iter()
            .map(|draw| {
                machopo.change(&session, draw);
                machopo.browser.capture().1
            })
            .collect();
        (machopo, pictures)
    };
    let (cpu, by_cpu) = drawn_with("canvas-off", &["--gpu-raster=off", "--gpu-canvas"]);
    assert!(by_cpu.windows(2).all(|two| two[0] != two[1]));
    assert_eq!(cpu.logged("canvases_on_gpu="), 0);
    let (gpu, by_gpu) = drawn_with("canvas-any", &["--gpu-raster=any", "--gpu-canvas"]);
    for (draw, (by_gpu, by_cpu)) in draws.iter().zip(by_gpu.iter().zip(&by_cpu)) {
        let off = farthest(by_gpu, by_cpu);
        assert!(off <= 8, "{draw}: {off}");
    }
    assert!(gpu.logged("canvases_on_gpu=") >= draws.len());
    assert!(cpu.browser.end().success() && gpu.browser.end().success());
}
