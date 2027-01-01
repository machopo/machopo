//! Pages whose tiles and canvases the GPU process draws, in a whole machopo: they look as
//! those the CPU draws do.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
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
        let said = "viz=info,viz::display=debug,compositor=debug,renderer=debug";
        let env = [("RUST_LOG", said.as_ref()), ("NO_COLOR", "1".as_ref())];
        let args = [&[GPU_PROCESS, "--test-fonts"], switches].concat();
        let browser = Browser::start_in(&args, &env, stderr);
        Self { browser, log }
    }

    /// One that has the computer's GPU decode videos.
    fn start_decoding(name: &str, switches: &[&str]) -> Self {
        let log = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("shell-raster-{name}.log"));
        let mut command = Command::new(env!("CARGO_BIN_EXE_machopo"));
        command
            .args(["--remote-debugging-pipe", "--headless", GPU_PROCESS])
            .arg("--test-fonts")
            .args(switches)
            .env("RUST_LOG", "viz=info,compositor=debug,renderer=debug")
            .env("NO_COLOR", "1")
            .stdout(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap());
        let browser = Browser::started(&mut command);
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
        let change = json!({ "expression": change, "awaitPromise": true });
        let done = self.browser.call(Some(session), "Runtime.evaluate", change);
        assert!(done.unwrap().get("exceptionDetails").is_none());
    }

    /// The pictures that the page at `url` comes to as it draws three times, once the GPU
    /// process draws its tiles, if that `is_by_gpu`.
    fn draws(&mut self, is_by_gpu: bool, url: &str) -> [Vec<u8>; 3] {
        let session = self.browser.attach();
        self.browser.navigate(&session, url);
        if is_by_gpu {
            self.capture_after(0);
        }
        [0, 1, 2].map(|n| {
            self.change(&session, &format!("draw({n})"));
            self.browser.capture().1
        })
    }

    /// The GPU process ends, and there is another in its place.
    fn lose_gpu_process(&mut self) {
        let process = gpu_pid(&mut self.browser);
        let crash = json!({ "url": "about:gpucrash" });
        let from_the_address_bar = "Machopo.navigateFromAddressBar";
        self.browser
            .call(None, from_the_address_bar, crash)
            .unwrap();
        let start = Instant::now();
        while gpu_pid(&mut self.browser) == process {
            assert!(start.elapsed() < LONG, "no other in place of {process}");
            std::thread::sleep(Duration::from_millis(20));
        }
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

    let before = gpu.drawn_by_gpu();
    gpu.lose_gpu_process();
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

/// What pages do with what they have drawn on canvases: read it, which of some they do
/// again and again, of one in parts, as it is large; draw it on others, small or not, as it
/// is or repeated; and make files and bitmaps of it. One is drawn on as the page loads,
/// which may be before the GPU process draws any.
const READS: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    canvas { margin: 3px; vertical-align: top; }\
    #large { width: 105px; height: 50px; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=once width=160 height=140></canvas>\
    <canvas id=often width=160 height=140></canvas>\
    <canvas id=source width=160 height=140></canvas>\
    <canvas id=small width=90 height=90></canvas>\
    <canvas id=large width=2100 height=1010></canvas>\
    <canvas id=early width=130 height=130></canvas>\
    <canvas id=copies width=700 height=330></canvas>\
    <script>\
    const [once, often, source, small, large, early, copies] =\
        ['once', 'often', 'source', 'small', 'large', 'early', 'copies']\
            .map(id => document.getElementById(id).getContext('2d'));\
    function shapes(context, n) {\
        context.fillStyle = `rgba(${70 * n}, 120, 200, 0.5)`;\
        context.fillRect(10 + 20 * n, 10, 90, 90);\
        context.beginPath(); context.arc(100, 90 - 15 * n, 30, 0, 5);\
        context.fillStyle = '#c37a'; context.fill();\
    }\
    shapes(early, 0);\
    async function draw(n) {\
        for (const context of [once, often, source]) shapes(context, n);\
        shapes(early, n + 1);\
        if (n == 1) copies.putImageData(once.getImageData(0, 0, 160, 140), 0, 0);\
        copies.putImageData(often.getImageData(20, 0, 100, 100), 170 + 110 * n, 0);\
        shapes(often, n + 1);\
        copies.drawImage(source.canvas, 100 * n, 150, 80, 70);\
        small.drawImage(source.canvas, 10 * n, 0, 80, 70);\
        copies.fillStyle = copies.createPattern(source.canvas, 'repeat');\
        copies.fillRect(300, 110 + 70 * n, 200, 60);\
        large.fillStyle = `rgb(0, ${80 * n}, 90)`; large.fillRect(700 * n, 0, 600, 1010);\
        large.fillStyle = '#fd4'; large.fillRect(700 * n, 995, 600, 9);\
        if (n == 2) copies.putImageData(large.getImageData(1380, 960, 150, 50), 510, 110);\
        const file = new Image;\
        file.src = source.canvas.toDataURL();\
        await file.decode();\
        copies.drawImage(file, 510, 170 + 50 * n, 60, 45);\
        const blob = await new Promise(done => source.canvas.toBlob(done));\
        copies.drawImage(await createImageBitmap(blob), 575, 170 + 50 * n, 60, 45);\
        copies.drawImage(await createImageBitmap(source.canvas), 640, 170 + 50 * n, 60, 45);\
    }\
    </script>";

/// What pages draw canvases on others with: one as it was, whatever it comes to after; a part
/// of it, paler; all of it, much smaller; repeated; on itself; one that is on no page; one of
/// a frame; and those of windows that are closed since, which bitmaps and patterns keep.
const SOURCES: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    canvas, iframe { margin: 3px; vertical-align: top; border: 0; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=source width=160 height=140></canvas>\
    <canvas id=itself width=200 height=150></canvas>\
    <iframe src='/frame' width=160 height=140></iframe>\
    <canvas id=copies width=700 height=330></canvas>\
    <script>\
    const [source, itself, copies] = ['source', 'itself', 'copies']\
        .map(id => document.getElementById(id).getContext('2d'));\
    const nowhere = document.createElement('canvas').getContext('2d');\
    nowhere.canvas.width = 150; nowhere.canvas.height = 130;\
    const kept = [];\
    var opened;\
    function shapes(context, n) {\
        context.fillStyle = `rgba(${70 * n}, 120, 200, 0.5)`;\
        context.fillRect(10 + 20 * n, 10, 90, 90);\
        context.beginPath(); context.arc(100, 90 - 15 * n, 30, 0, 5);\
        context.fillStyle = '#c37a'; context.fill();\
    }\
    async function draw(n) {\
        const framed = frames[0].context;\
        for (const context of [source, itself, nowhere, framed]) shapes(context, n);\
        copies.drawImage(source.canvas, 170 * n, 0);\
        shapes(source, n + 1);\
        copies.globalAlpha = 0.7;\
        copies.drawImage(source.canvas, 20, 20, 100, 90, 5 + 55 * n, 145, 50, 45);\
        copies.globalAlpha = 1;\
        copies.drawImage(source.canvas, 5 + 45 * n, 195, 40, 35);\
        copies.fillStyle = copies.createPattern(source.canvas, 'repeat');\
        copies.fillRect(520, 110 * n, 170, 100);\
        itself.drawImage(itself.canvas, 60, 20, 100, 75);\
        copies.drawImage(nowhere.canvas, 5 + 80 * n, 235, 75, 65);\
        copies.drawImage(framed.canvas, 255 + 70 * n, 145, 65, 56);\
        const other = await new Promise(done => { opened = done; open('/window'); });\
        shapes(other, n);\
        kept.push(await createImageBitmap(other.canvas));\
        kept.push(copies.createPattern(other.canvas, 'no-repeat'));\
        const { defaultView } = other.canvas.ownerDocument;\
        defaultView.close();\
        while (!defaultView.closed) await new Promise(done => setTimeout(done, 5));\
        for (let i = 0; i < kept.length; i += 2) {\
            copies.drawImage(kept[i], 255 + 85 * i, 205, 80, 60);\
            copies.save();\
            copies.translate(255 + 85 * i, 268); copies.fillStyle = kept[i + 1];\
            copies.fillRect(0, 0, 160, 60);\
            copies.restore();\
        }\
    }\
    </script>";

/// The one in its frame, and the one of each window that it opens.
const IN_FRAME: &str = "<!DOCTYPE html><style>body { margin: 0; }</style>\
    <canvas width=150 height=130></canvas>\
    <script>var context = document.querySelector('canvas').getContext('2d');</script>";
const IN_WINDOW: &str = "<!DOCTYPE html><canvas width=160 height=130></canvas>\
    <script>opener.opened(document.querySelector('canvas').getContext('2d'));</script>";

/// Canvases in all that a page does to what is in an element, or under one: made paler, both
/// that are in a group at once; blurred and recolored; masked; mixed with what is behind, by
/// itself or in an element that is; cut by a path, by rounded corners and by a box that is
/// scrolled; seen from aside; smaller, so that its own rounded corners are between pixels; and
/// under a box that blurs what is behind it, and one that inverts a part. They have something
/// at their edges, but not where corners are round: the GPU has only about how much of a pixel
/// a curve covers.
const EFFECTS: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; font: 15px/1.4 Lato;\
           background: repeating-linear-gradient(45deg, #eef 0 20px, #fd9 20px 40px); }\
    section { position: relative; display: inline-block; width: 180px; height: 150px;\
              margin: 4px; vertical-align: top; }\
    canvas { width: 160px; height: 140px; }\
    canvas + canvas { position: absolute; left: 30px; top: 25px; }\
    p { position: absolute; left: 20px; top: 60px; margin: 0; background: #fffa; }\
    #pale { opacity: 0.6; }\
    #filtered { filter: blur(2px) hue-rotate(90deg); }\
    #masked { mask: radial-gradient(circle, #000 40px, #0000 75px); }\
    #mixed { mix-blend-mode: multiply; }\
    #mixing canvas { mix-blend-mode: difference; }\
    #cut { clip-path: polygon(20px 10px, 130px 10px, 130px 60px, 90px 60px, 90px 120px,\
                              20px 120px); }\
    #corners { overflow: hidden; border-radius: 40px; }\
    #scrolled { overflow: scroll; height: 110px; scrollbar-width: none; }\
    #aside { perspective: 300px; } #aside canvas { transform: rotateY(40deg); }\
    #smaller { transform: scale(0.83); transform-origin: 0 0; }\
    #smaller canvas { border-radius: 12px; }\
    #under div { position: absolute; inset: 20px 60px 60px 20px; backdrop-filter: blur(3px); }\
    #under div + div { inset: 90px 20px 20px 50px; backdrop-filter: invert(1); }\
    </style><script>\
    for (const id of 'pale filtered masked mixed mixing cut corners scrolled aside smaller under'\
            .split(' ')) {\
        const canvas = '<canvas width=160 height=140></canvas>';\
        const over = id == 'under' ? '<div></div><div></div>' : '<p>judge my vow</p>';\
        document.write(`<section id=${id}>${canvas}${id == 'pale' ? canvas : ''}${over}</section>`);\
    }\
    document.getElementById('scrolled').scrollTop = 20;\
    const all = [...document.querySelectorAll('canvas')].map(it => it.getContext('2d'));\
    function draw(n) {\
        all.forEach((context, i) => {\
            context.clearRect(30 * n, 0, 50, 140);\
            context.fillStyle = `hsl(${40 * i + 90 * n} 80% 50%)`;\
            context.fillRect(10 + 25 * n, 15, 70, 90);\
            context.beginPath(); context.arc(100, 50 + 20 * n, 35, 0, 7);\
            context.fillStyle = '#07c8'; context.fill();\
            context.fillRect(60, 0, 40, 140); context.fillRect(0, 50, 160, 40);\
        });\
    }\
    </script>";

/// A machopo started with `switches`, and the pictures that the page at `url` comes to, once
/// its tiles are drawn by whom they are to be, as it draws three times.
fn drawn_with(name: &str, switches: &[&str], url: &str) -> (Machopo, [Vec<u8>; 3]) {
    let mut machopo = Machopo::start(name, switches);
    let pictures = machopo.draws(!switches.contains(&"--gpu-raster=off"), url);
    (machopo, pictures)
}

/// There is WebGL where there is no GPU, too.
const ANY_WEBGL: &str = "--webgl=any";

/// What the GPU process draws of `page`, which draws three times, as its own process does.
/// What `others` are, it has at their addresses.
fn draws_canvases_as_the_cpu_does(name: &str, page: &str, others: &[(&str, &str)]) -> Machopo {
    // One for both: the window shows its address.
    let pages = [&[("/", page)], others].concat();
    let pages: Vec<_> = pages
        .iter()
        .map(|(at, page)| (*at, Route::ok("text/html", *page)))
        .collect();
    let server = server(&pages);
    let url = server.url("/");
    let cpu = format!("{name}-off");
    let drawn_by = |name: &str, by: &str| drawn_with(name, &[by, "--gpu-canvas", ANY_WEBGL], &url);
    let (cpu, by_cpu) = drawn_by(&cpu, "--gpu-raster=off");
    assert!(by_cpu.windows(2).all(|two| two[0] != two[1]));
    assert_eq!(cpu.logged("canvases_on_gpu="), 0);
    assert!(cpu.browser.end().success());
    let gpu = format!("{name}-any");
    let (gpu, by_gpu) = drawn_by(&gpu, "--gpu-raster=any");
    for (n, (by_gpu, by_cpu)) in by_gpu.iter().zip(&by_cpu).enumerate() {
        let off = farthest(by_gpu, by_cpu);
        assert!(off <= 8, "{n}: {off}");
    }
    assert!(gpu.logged("canvases_on_gpu=") >= by_gpu.len());
    gpu
}

/// The GPU process draws canvases as their page's own does: those there are as it is told
/// to begin with, each over what it was, and what it does with no other changes.
#[test]
fn the_gpu_process_draws_canvases_as_the_cpu_does() {
    let gpu = draws_canvases_as_the_cpu_does("canvas", CANVASES, &[]);
    assert!(gpu.browser.end().success());
}

/// A canvas that the GPU process draws is on a layer of its own, and what its page does to
/// the element it is in is done to it as to what the page paints.
#[test]
fn effects_are_on_the_canvases_that_the_gpu_process_draws() {
    let gpu = draws_canvases_as_the_cpu_does("canvas-effects", EFFECTS, &[]);
    assert!(gpu.browser.end().success());
}

/// A page has what the GPU process drew on its canvases, as if its own had.
#[test]
fn pages_read_the_canvases_that_the_gpu_process_draws() {
    let gpu = draws_canvases_as_the_cpu_does("canvas-read", READS, &[]);
    assert!(gpu.logged("canvases_read=") > 0);
    assert!(gpu.browser.end().success());
}

/// Canvases are drawn on others, and on themselves, where they are: none is read back. One
/// of a window that is closed is there for those that it is to be drawn on yet.
#[test]
fn canvases_are_drawn_on_others_where_they_are() {
    let others = [("/frame", IN_FRAME), ("/window", IN_WINDOW)];
    let gpu = draws_canvases_as_the_cpu_does("canvas-sources", SOURCES, &others);
    assert_eq!(gpu.logged("canvases_read="), 0);
    assert!(gpu.browser.end().success());
}

/// A canvas that is drawn with what a video shows at one time after another: as it is, some of
/// it larger, smaller, and as a pattern that was made before it went on.
const VIDEOS: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    video { width: 64px; }\
    </style><p>Sphinx of black quartz<p>\
    <video preload=auto muted src=/video></video>\
    <canvas width=760 height=450></canvas>\
    <script>\
    const video = document.querySelector('video');\
    const context = document.querySelector('canvas').getContext('2d');\
    let pattern = '#07c8';\
    async function draw(n) {\
        if (!video.readyState) await new Promise(done => { video.onloadedmetadata = done; });\
        await new Promise(done => {\
            video.onseeked = done;\
            video.currentTime = ([0, 13, 5][n] + 0.5) / 24;\
        });\
        context.globalAlpha = 1;\
        context.drawImage(video, 0, 0);\
        context.globalAlpha = 0.8;\
        context.drawImage(video, 100, 60, 80, 90, 20 + 180 * n, 20, 160, 180);\
        context.drawImage(video, 650, 10 + 70 * n, 100, 56);\
        context.fillStyle = pattern;\
        context.fillRect(10, 370, 700, 70);\
        pattern = context.createPattern(video, 'repeat');\
    }\
    </script>";

/// Has one that `start` starts draw canvases with a video on the GPU, and one that does all
/// of it on the CPU: what the windows of the two have, each time that they are drawn.
fn videos_drawn_by_both(
    name: &str,
    start: fn(&str, &[&str]) -> Machopo,
) -> (Machopo, [[Vec<u8>; 3]; 2]) {
    let data = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/data");
    let video = std::fs::read(data.join("moving.webm")).unwrap();
    let server = server(&[
        ("/", Route::ok("text/html", VIDEOS)),
        ("/video", Route::ok("video/webm", video)),
    ]);
    let url = server.url("/");
    let cpu = format!("{name}-off");
    let (cpu, by_cpu) = drawn_with(&cpu, &["--gpu-raster=off"], &url);
    assert!(by_cpu.windows(2).all(|two| two[0] != two[1]));
    assert!(cpu.browser.end().success());
    let mut gpu = start(
        &format!("{name}-any"),
        &["--gpu-raster=any", "--gpu-canvas"],
    );
    let by_gpu = gpu.draws(true, &url);
    assert!(gpu.logged("canvases_on_gpu=") >= by_gpu.len());
    assert_eq!(gpu.logged("canvases_read="), 0);
    (gpu, [by_gpu, by_cpu])
}

/// Canvases that the GPU process draws are drawn with videos that the page's own decodes.
#[test]
fn canvases_are_drawn_with_videos() {
    let (gpu, [by_gpu, by_cpu]) = videos_drawn_by_both("canvas-videos", Machopo::start);
    for (n, (by_gpu, by_cpu)) in by_gpu.iter().zip(&by_cpu).enumerate() {
        let off = farthest(by_gpu, by_cpu);
        assert!(off <= 8, "{n}: {off}");
    }
    assert!(gpu.browser.end().success());
}

/// And with those that the GPU decodes, where they are: none of their pictures is read back.
/// Four pixels have one color, which the GPU has go over into the next, as a `<video>` is
/// shown, and the CPU doesn't: so the pictures are the same but where a color ends. Were one
/// a pixel aside, they would be further apart than this.
#[test]
#[ignore = "the GPU's driver decodes: run by hand"]
fn canvases_are_drawn_with_the_gpus_videos_where_they_are() {
    let (gpu, [by_gpu, by_cpu]) =
        videos_drawn_by_both("canvas-gpu-videos", Machopo::start_decoding);
    for (n, (by_gpu, by_cpu)) in by_gpu.iter().zip(&by_cpu).enumerate() {
        let off = by_gpu.iter().zip(by_cpu).map(|(a, b)| a.abs_diff(*b));
        let mean = off.map(f64::from).sum::<f64>() / by_gpu.len() as f64;
        assert!(mean <= 1.0, "{n}: {mean}");
    }
    assert_eq!(gpu.logged("a video isn't decoded by the GPU process"), 0);
    assert_eq!(gpu.logged("videos_read="), 0);
    assert!(gpu.browser.end().success());
}

/// A canvas that is drawn with what WebGL has on others: with alpha that its colors are
/// multiplied by, none, and one that they aren't multiplied by; of more colors than sRGB has;
/// as it is at one time after another of the same task; some of it, much smaller, repeated, and
/// as bitmaps, one of which takes it from its canvas.
const WEBGL: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    canvas { margin: 3px; vertical-align: top; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=usual width=150 height=130></canvas>\
    <canvas id=opaque width=150 height=130></canvas>\
    <canvas id=straight width=150 height=130></canvas>\
    <canvas id=vivid width=150 height=130></canvas>\
    <canvas id=copies width=760 height=325></canvas>\
    <script>\
    const webgl = (canvas, how) => canvas.getContext('webgl2', how);\
    const of = (id, how) => webgl(document.getElementById(id), how);\
    const usual = of('usual', { preserveDrawingBuffer: true });\
    const all = [usual, of('opaque', { alpha: false }),\
        of('straight', { premultipliedAlpha: false }), of('vivid', { alpha: false })];\
    all[3].drawingBufferColorSpace = 'display-p3';\
    const nowhere = webgl(new OffscreenCanvas(140, 120));\
    const copies = document.getElementById('copies').getContext('2d');\
    const kept = [];\
    function box(gl, [x, y, width, height], [red, green, blue, alpha]) {\
        const by = gl.getContextAttributes().premultipliedAlpha ? alpha : 1;\
        gl.enable(gl.SCISSOR_TEST);\
        gl.scissor(x, y, width, height);\
        gl.clearColor(red * by, green * by, blue * by, alpha);\
        gl.clear(gl.COLOR_BUFFER_BIT);\
    }\
    function shapes(gl, n) {\
        box(gl, [10 + 20 * n, 10, 90, 70], [0.2 + 0.3 * n, 0.5, 0.8, 0.5]);\
        box(gl, [40, 50 + 10 * n, 60, 50], [0.8, 0.2, 0.4, 1]);\
        box(gl, [5, 110, 30, 15 - 5 * n], [0.1, 0.9, 0.3, 0.75]);\
    }\
    async function draw(n) {\
        for (const gl of [...all, nowhere]) shapes(gl, n);\
        all.forEach((gl, i) => copies.drawImage(gl.canvas, 155 * i, 5 * n));\
        box(usual, [100, 20 * n, 40, 40], [1, 0.8, 0.2, 0.6]);\
        copies.globalAlpha = 0.7;\
        copies.drawImage(usual.canvas, 20, 30, 100, 90, 5 + 60 * n, 150, 55, 50);\
        copies.globalAlpha = 1;\
        all.forEach((gl, i) => copies.drawImage(gl.canvas, 200 + 45 * i, 150 + 40 * n, 40, 35));\
        copies.fillStyle = copies.createPattern(usual.canvas, 'repeat');\
        copies.fillRect(400, 150 + 60 * n, 350, 55);\
        box(usual, [0, 0, 20, 20], [n / 2, 0, 1, 1]);\
        kept.push(await createImageBitmap(usual.canvas));\
        shapes(nowhere, n);\
        kept.push(nowhere.canvas.transferToImageBitmap());\
        kept.forEach((bitmap, i) =>\
            copies.drawImage(bitmap, 5 + 65 * (i % 3), 205 + 60 * (i / 3 | 0), 60, 52));\
    }\
    </script>";

/// Canvases that the GPU process draws are drawn with what WebGL drew there, where that is:
/// none of it is read back.
#[test]
fn canvases_are_drawn_with_what_webgl_drew_where_it_is() {
    let gpu = draws_canvases_as_the_cpu_does("canvas-webgl", WEBGL, &[]);
    assert_eq!(gpu.logged("canvases_read="), 0);
    assert_eq!(gpu.logged("webgl_read="), 0);
    assert!(gpu.browser.end().success());
}

/// Canvases that are small for the GPU, drawn with what it has: one from the first on, one
/// over what it had before, one with what WebGL drew, one with a pattern, and one with
/// another of them; and one that never is. Another canvas is drawn with them all, larger.
const SMALL: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    canvas { margin: 3px; vertical-align: top; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=source width=160 height=140></canvas>\
    <canvas id=webgl width=150 height=130></canvas>\
    <canvas id=copies width=720 height=210></canvas><p>\
    <script>\
    const of = (id, kind) => document.getElementById(id).getContext(kind);\
    const source = of('source', '2d'), copies = of('copies', '2d');\
    const gl = of('webgl', 'webgl');\
    const small = [60, 61, 62, 63, 64, 65].map(width => {\
        const canvas = document.createElement('canvas');\
        canvas.width = width; canvas.height = 50;\
        document.querySelector('p:last-of-type').append(canvas);\
        return canvas.getContext('2d');\
    });\
    function shapes(context, n, by) {\
        context.fillStyle = `rgba(${70 * n}, 120, 200, 0.5)`;\
        context.fillRect((10 + 20 * n) * by, 10 * by, 90 * by, 90 * by);\
        context.beginPath(); context.arc(100 * by, (90 - 15 * n) * by, 30 * by, 0, 5);\
        context.fillStyle = '#c37a'; context.fill();\
    }\
    function draw(n) {\
        const [first, over, webgl, pattern, another, never] = small;\
        shapes(source, n, 1);\
        gl.clearColor(0.4 * n, 0.3, 0.5, 0.75);\
        gl.clear(gl.COLOR_BUFFER_BIT);\
        first.drawImage(source.canvas, 5 + 10 * n, 5, 40, 35);\
        shapes(over, n, 0.4);\
        if (n > 0) over.drawImage(source.canvas, 30, 10 * n, 30, 25);\
        webgl.drawImage(gl.canvas, 5, 5 + 10 * n, 50, 20);\
        pattern.fillStyle = pattern.createPattern(source.canvas, 'repeat');\
        pattern.fillRect(5, 15 * n, 50, 15);\
        another.globalAlpha = 0.8;\
        another.drawImage(first.canvas, 10 * n, 0);\
        shapes(never, n, 0.3);\
        small.forEach((it, i) => copies.drawImage(it.canvas, 120 * i, 70 * n, 115, 65));\
    }\
    </script>";

/// Small canvases are drawn with what the GPU process has where that is, and none of it is
/// read back: those that are go there themselves, with what they had.
#[test]
fn small_canvases_are_drawn_with_what_the_gpu_process_has_where_it_is() {
    let gpu = draws_canvases_as_the_cpu_does("canvas-small", SMALL, &[]);
    assert_eq!(gpu.logged("canvases_read="), 0);
    assert_eq!(gpu.logged("webgl_read="), 0);
    assert!(gpu.browser.end().success());
}

/// WebGL canvases whose textures are made of what 2D canvases have: each way that a page may
/// want it, all of a texture and a part of one, with smaller levels made of it, of a bitmap, of
/// another WebGL canvas, and as it is at one time after another of the same task. One of them
/// is drawn with what was drawn with itself.
const TEXTURES: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    canvas { margin: 3px; vertical-align: top; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=source width=150 height=130></canvas>\
    <canvas id=one width=320 height=270></canvas>\
    <canvas id=two width=270 height=270></canvas>\
    <canvas id=back width=380 height=200></canvas>\
    <script>\
    const of = (id, kind) => document.getElementById(id).getContext(kind);\
    const source = of('source', '2d'), back = of('back', '2d');\
    const nowhere = new OffscreenCanvas(150, 130).getContext('2d');\
    const one = of('one', 'webgl'), two = of('two', 'webgl2');\
    for (const gl of [one, two]) {\
        const program = gl.createProgram();\
        for (const [kind, text] of [[gl.VERTEX_SHADER, `attribute vec2 corner;\
            uniform vec4 place; varying vec2 at; void main() {\
                at = corner; gl_Position = vec4(place.xy + corner * place.zw, 0, 1); }`],\
            [gl.FRAGMENT_SHADER, `precision highp float; uniform sampler2D all;\
            uniform bool multiplies; varying vec2 at; void main() {\
                vec4 color = texture2D(all, at);\
                gl_FragColor = vec4(color.rgb * (multiplies ? color.a : 1.), color.a); }`]]) {\
            const shader = gl.createShader(kind);\
            gl.shaderSource(shader, text);\
            gl.compileShader(shader);\
            gl.attachShader(program, shader);\
        }\
        gl.linkProgram(program);\
        gl.useProgram(program);\
        gl.place = gl.getUniformLocation(program, 'place');\
        gl.multiplies = gl.getUniformLocation(program, 'multiplies');\
        gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());\
        gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), gl.STATIC_DRAW);\
        gl.enableVertexAttribArray(0);\
        gl.vertexAttribPointer(0, 2, gl.FLOAT, false, 0, 0);\
        gl.enable(gl.BLEND);\
        gl.blendFunc(gl.ONE, gl.ONE_MINUS_SRC_ALPHA);\
    }\
    function shows(gl, [x, y, width, height], how, fill) {\
        gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());\
        for (const [name, value] of [['MIN_FILTER', how.levels ? 'LINEAR_MIPMAP_NEAREST' : 'NEAREST'],\
            ['MAG_FILTER', 'NEAREST'], ['WRAP_S', 'CLAMP_TO_EDGE'], ['WRAP_T', 'CLAMP_TO_EDGE']])\
            gl.texParameteri(gl.TEXTURE_2D, gl['TEXTURE_' + name], gl[value]);\
        gl.pixelStorei(gl.UNPACK_FLIP_Y_WEBGL, !!how.flips);\
        gl.pixelStorei(gl.UNPACK_PREMULTIPLY_ALPHA_WEBGL, !!how.multiplied);\
        fill();\
        if (how.levels) gl.generateMipmap(gl.TEXTURE_2D);\
        const { width: w, height: h } = gl.canvas;\
        gl.uniform4f(gl.place, 2 * x / w - 1, 2 * y / h - 1, 2 * width / w, 2 * height / h);\
        gl.uniform1i(gl.multiplies, !how.multiplied);\
        gl.drawArrays(gl.TRIANGLE_STRIP, 0, 4);\
    }\
    const all = (gl, from) => () =>\
        gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, from);\
    function shapes(to, n) {\
        to.clearRect(0, 0, 150, 130);\
        to.fillStyle = `rgb(${60 + 70 * n} 130 200 / 0.6)`;\
        to.fillRect(10 + 15 * n, 10, 90, 70);\
        to.fillStyle = '#c36';\
        to.beginPath();\
        to.arc(60, 75 + 10 * n, 32, 0, 7);\
        to.fill();\
        to.fillStyle = '#2b4b';\
        to.fillRect(90, 100 - 20 * n, 55, 25);\
    }\
    async function draw(n) {\
        shapes(source, n);\
        shapes(nowhere, 2 - n);\
        const bitmap = await createImageBitmap(nowhere.canvas);\
        one.clear(one.COLOR_BUFFER_BIT);\
        two.clear(two.COLOR_BUFFER_BIT);\
        shows(one, [5, 5, 150, 130], {}, all(one, source.canvas));\
        shows(one, [160, 5, 150, 130], { flips: 1 }, all(one, source.canvas));\
        source.fillStyle = '#049c';\
        source.fillRect(5, 40 * n, 60, 30);\
        shows(one, [5, 138, 150, 130], { multiplied: 1 }, all(one, source.canvas));\
        shows(one, [160, 138, 150, 130], { flips: 1, multiplied: 1 }, all(one, nowhere.canvas));\
        back.drawImage(one.canvas, 0, 0, 320, 270, 60 * n, 5, 150, 120);\
        shows(one, [60, 40, 190, 100], { flips: 1 }, all(one, back.canvas));\
        back.drawImage(one.canvas, 220 + 5 * n, 10 + 60 * n, 150, 120);\
        shows(two, [5, 5, 130, 130], { levels: 1, multiplied: 1 }, () => {\
            two.texStorage2D(two.TEXTURE_2D, 3, two.RGBA8, 260, 260);\
            for (const at of [[0, 0], [105, 125]]) two.texSubImage2D(two.TEXTURE_2D, 0, ...at,\
                two.RGBA, two.UNSIGNED_BYTE, source.canvas);\
        });\
        shapes(nowhere, n);\
        shows(two, [110, 5, 150, 130], { multiplied: 1 }, all(two, bitmap));\
        shows(two, [5, 138, 150, 130], { flips: 1, multiplied: 1 }, () => two.texImage2D(two.TEXTURE_2D, 0,\
            two.RGB, two.RGB, two.UNSIGNED_BYTE, source.canvas));\
        shows(one, [0, 0, 60, 60], { flips: 1, multiplied: 1 }, all(one, nowhere.canvas));\
        shows(two, [110, 138, 155, 125], { flips: 1, multiplied: 1 }, all(two, one.canvas));\
        back.drawImage(two.canvas, 5 + 50 * n, 130, 60, 60);\
    }\
    </script>";

/// WebGL's textures have what the GPU process drew on canvases, where that is, and canvases
/// what WebGL drew with those: none of it is read back.
#[test]
fn webgl_has_textures_of_canvases_where_they_are() {
    let gpu = draws_canvases_as_the_cpu_does("canvas-textures", TEXTURES, &[]);
    assert_eq!(gpu.logged("canvases_read="), 0);
    assert_eq!(gpu.logged("webgl_read="), 0);
    assert!(gpu.browser.end().success());
}

/// Canvases that hear in `log` that they are lost, and are drawn again as they are there
/// again: one that is shown, one that isn't, for it wants to be lost, and one that the CPU
/// draws, as it is small. And two that are shown of `OffscreenCanvas`es, one of them a
/// worker's.
const LOST: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    #gone { visibility: hidden; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=back width=160 height=140></canvas>\
    <canvas id=small width=90 height=90></canvas>\
    <canvas id=gone width=160 height=140></canvas><br>\
    <canvas id=near width=160 height=140></canvas>\
    <canvas id=far width=160 height=140></canvas>\
    <canvas id=still width=160 height=140></canvas>\
    <script>\
    function draw(context) {\
        context.fillStyle = '#07c8'; context.fillRect(10, 10, 60, 60);\
        context.beginPath(); context.arc(60, 60, 25, 0, 7);\
        context.fillStyle = '#c37a'; context.fill();\
    }\
    function has(context) { return context.getImageData(20, 20, 1, 1).data[3] > 0; }\
    function listen(name, context, tell) {\
        const { canvas } = context;\
        canvas.oncontextlost = event => {\
            tell(`${name} is lost: ${context.isContextLost()}, ${has(context)}`);\
            if (name == 'gone') event.preventDefault();\
        };\
        canvas.oncontextrestored = () => {\
            tell(`${name} is back: ${!context.isContextLost()}, ${has(context)}`);\
            draw(context);\
        };\
    }\
    const log = [], tell = what => log.push(what);\
    const all = ['back', 'small', 'gone', 'near'].map(id => {\
        const canvas = document.getElementById(id);\
        const offscreen = id == 'near' ? canvas.transferControlToOffscreen() : canvas;\
        const context = offscreen.getContext('2d');\
        listen(id, context, tell);\
        return context;\
    });\
    const far = document.getElementById('far');\
    const worker = new Worker(URL.createObjectURL(new Blob([draw, has, listen, `\
        let context;\
        onmessage = ({ data }) => {\
            if (data) listen('far', context = data.getContext('2d'), postMessage);\
            else draw(context);\
        };`])));\
    worker.onmessage = ({ data }) => tell(data);\
    const farther = far.transferControlToOffscreen();\
    worker.postMessage(farther, [farther]);\
    async function until(is) {\
        while (!is()) await new Promise(done => setTimeout(done, 5));\
    }\
    function shows(id) {\
        const context = new OffscreenCanvas(160, 140).getContext('2d');\
        context.drawImage(document.getElementById(id), 0, 0);\
        return has(context);\
    }\
    const shown = () => until(() => shows('near') && shows('far'));\
    const still = document.getElementById('still').getContext('bitmaprenderer');\
    const its = new OffscreenCanvas(160, 140).getContext('2d');\
    function bitmap() {\
        draw(its);\
        still.transferFromImageBitmap(its.canvas.transferToImageBitmap());\
    }\
    function drawn() {\
        all.forEach(draw);\
        bitmap();\
        worker.postMessage(null);\
        return shown();\
    }\
    async function hear() {\
        const expected = [\
            ...['back', 'near', 'far'].flatMap(name =>\
                [`${name} is lost: true, false`, `${name} is back: true, false`]),\
            'gone is lost: true, false',\
        ];\
        await until(() => log.length >= expected.length);\
        draw(all[2]);\
        await shown();\
        if (shows('still')) throw new Error('its bitmap was there, too');\
        await until(() => !its.isContextLost());\
        bitmap();\
        const are = all.map(context => [context.isContextLost(), has(context)].join());\
        const told = [...log].sort().join() == [...expected].sort().join();\
        if (!told || are.join(' ') != 'false,true false,true true,false false,true')\
            throw new Error(JSON.stringify([log, are]));\
    }\
    </script>";

/// Canvases go with the GPU process that has them: their pages hear of it, and draw them
/// again. What the CPU drew stays. Nobody hears of an `ImageBitmap`, which is as if there was
/// none.
#[test]
fn canvases_are_lost_with_the_gpu_process() {
    let server = server(&[("/", Route::ok("text/html", LOST))]);
    let mut machopo = Machopo::start("canvas-lost", &["--gpu-raster=any", "--gpu-canvas"]);
    let session = machopo.browser.attach();
    machopo.browser.navigate(&session, &server.url("/"));
    machopo.capture_after(0);
    machopo.change(&session, "drawn()");
    let before = machopo.browser.capture().1;
    assert!(machopo.logged("canvases_on_gpu=") > 0);
    machopo.change(&session, "if (log.length) throw 0");

    machopo.lose_gpu_process();
    machopo.change(&session, "hear()");
    let after = machopo.browser.capture().1;
    let off = farthest(&after, &before);
    assert!(off <= 8, "{off}");
    assert!(machopo.browser.end().success());
}

/// A worker with canvases of its own, drawn with each other: `flat`'s and `gl`'s are on two of
/// the page's, which are drawn with theirs, and go to the page as `ImageBitmap`s, or to a third
/// that shows such. Each of those has a mark of the time in its corner.
const DRAWS: &str = "\
    const context = (canvas, kind) => canvas.getContext(kind);\
    const flat = context(new OffscreenCanvas(150, 130), '2d');\
    const gl = context(new OffscreenCanvas(150, 130), 'webgl2');\
    const small = context(new OffscreenCanvas(60, 50), '2d');\
    let lit, scene, kept;\
    function begin(canvases) {\
        [lit, scene, kept] = ['webgl', '2d', 'bitmaprenderer']\
            .map((kind, i) => context(canvases[i], kind));\
        const program = lit.createProgram();\
        for (const [kind, text] of [[lit.VERTEX_SHADER, `attribute vec2 corner;\
            varying vec2 at; void main() {\
                at = corner; gl_Position = vec4(corner * 1.8 - 0.9, 0, 1); }`],\
            [lit.FRAGMENT_SHADER, `precision highp float; uniform sampler2D all;\
            varying vec2 at; void main() { gl_FragColor = texture2D(all, at); }`]]) {\
            const shader = lit.createShader(kind);\
            lit.shaderSource(shader, text);\
            lit.compileShader(shader);\
            lit.attachShader(program, shader);\
        }\
        lit.linkProgram(program);\
        lit.useProgram(program);\
        lit.bindBuffer(lit.ARRAY_BUFFER, lit.createBuffer());\
        lit.bufferData(lit.ARRAY_BUFFER, new Float32Array([0, 0, 1, 0, 0, 1, 1, 1]), lit.STATIC_DRAW);\
        lit.enableVertexAttribArray(0);\
        lit.vertexAttribPointer(0, 2, lit.FLOAT, false, 0, 0);\
        lit.bindTexture(lit.TEXTURE_2D, lit.createTexture());\
        for (const name of ['MIN_FILTER', 'MAG_FILTER'])\
            lit.texParameteri(lit.TEXTURE_2D, lit['TEXTURE_' + name], lit.NEAREST);\
        for (const name of ['WRAP_S', 'WRAP_T'])\
            lit.texParameteri(lit.TEXTURE_2D, lit['TEXTURE_' + name], lit.CLAMP_TO_EDGE);\
        lit.pixelStorei(lit.UNPACK_FLIP_Y_WEBGL, true);\
        lit.pixelStorei(lit.UNPACK_PREMULTIPLY_ALPHA_WEBGL, true);\
    }\
    function box(gl, x, y, width, height, ...color) {\
        gl.enable(gl.SCISSOR_TEST);\
        gl.scissor(x, y, width, height);\
        gl.clearColor(...color);\
        gl.clear(gl.COLOR_BUFFER_BIT);\
        gl.disable(gl.SCISSOR_TEST);\
    }\
    function shapes(n) {\
        flat.fillStyle = `rgb(${60 + 70 * n} 130 200 / 0.6)`;\
        flat.fillRect(10 + 15 * n, 10, 90, 70);\
        flat.fillStyle = '#c36';\
        flat.beginPath();\
        flat.arc(60, 75 + 10 * n, 32, 0, 7);\
        flat.fill();\
        box(gl, 20 + 20 * n, 15, 90, 70, 0.1 + 0.2 * n, 0.3, 0.4, 0.5);\
        box(gl, 60, 50 + 10 * n, 60, 60, 0.8, 0.2, 0.4, 1);\
    }\
    function mark(to, n) {\
        to.fillStyle = `rgb(${40 + 60 * n} 0 0)`;\
        to.fillRect(0, 0, 12, 12);\
    }\
    const red = n => (40 + 60 * n) / 255;\
    function draw(n) {\
        flat.clearRect(0, 0, 150, 130);\
        shapes(n);\
        scene.clearRect(0, 0, 400, 200);\
        scene.drawImage(gl.canvas, 5, 5);\
        scene.drawImage(flat.canvas, 160 + 5 * n, 5, 120, 100);\
        scene.fillStyle = scene.createPattern(gl.canvas, 'repeat');\
        scene.fillRect(5, 140, 390, 55);\
        lit.texImage2D(lit.TEXTURE_2D, 0, lit.RGBA, lit.RGBA, lit.UNSIGNED_BYTE, flat.canvas);\
        lit.clear(lit.COLOR_BUFFER_BIT);\
        lit.drawArrays(lit.TRIANGLE_STRIP, 0, 4);\
        scene.drawImage(lit.canvas, 290, 5, 100, 90);\
        box(lit, 0, 188, 12, 12, red(n), 0, 0, 1);\
        mark(scene, n);\
        small.fillStyle = `rgb(40 ${80 * n} 90)`;\
        small.fillRect(5, 5, 50, 40);\
        const bitmaps = [flat, gl, small].map(it => it.canvas.transferToImageBitmap());\
        shapes(2 - n);\
        mark(flat, n);\
        box(gl, 0, 118, 12, 12, red(n), 0, 0, 1);\
        kept.transferFromImageBitmap((n % 2 ? gl : flat).canvas.transferToImageBitmap());\
        postMessage(bitmaps, bitmaps);\
    }\
    onmessage = ({ data }) => { data.length ? begin(data) : draw(data); };";

const SHOWS: &str = "<!DOCTYPE html><meta charset=utf-8><style>\
    body { margin: 8px; background: #eef; }\
    canvas { margin: 3px; vertical-align: top; }\
    #second { opacity: 0.8; }\
    #own { width: 200px; height: 90px; object-fit: contain; }\
    </style><p>Sphinx of black quartz<p>\
    <canvas id=first></canvas>\
    <canvas id=second></canvas>\
    <canvas id=third></canvas>\
    <canvas id=own></canvas>\
    <canvas id=mine></canvas><p>\
    <canvas id=lit width=220 height=200></canvas>\
    <canvas id=scene width=400 height=200></canvas>\
    <canvas id=kept width=150 height=130></canvas>\
    <script>\
    const of = id => document.getElementById(id);\
    const shown = ['first', 'second', 'third'].map(id => of(id).getContext('bitmaprenderer'));\
    const own = of('own').getContext('bitmaprenderer');\
    const mine = of('mine').transferControlToOffscreen().getContext('bitmaprenderer');\
    const its = new OffscreenCanvas(150, 130).getContext('2d');\
    const worker = new Worker('worker.js');\
    const theirs = ['lit', 'scene', 'kept'];\
    const canvases = theirs.map(id => of(id).transferControlToOffscreen());\
    worker.postMessage(canvases, canvases);\
    async function draw(n) {\
        const drawn = new Promise(done => { worker.onmessage = done; });\
        worker.postMessage(n);\
        (await drawn).data.forEach((bitmap, i) => shown[i].transferFromImageBitmap(bitmap));\
        its.fillStyle = `rgb(200 ${100 * n} 40 / 0.7)`;\
        its.fillRect(10, 10 + 20 * n, 120, 70);\
        own.transferFromImageBitmap(its.canvas.transferToImageBitmap());\
        its.fillStyle = `rgb(${90 * n} 60 200 / 0.6)`;\
        its.fillRect(0, 10, 50 + 40 * n, 100);\
        mine.transferFromImageBitmap(its.canvas.transferToImageBitmap());\
    }\
    function has(id, n) {\
        const context = new OffscreenCanvas(12, 12).getContext('2d');\
        context.drawImage(of(id), 0, 0);\
        const [red, , , alpha] = context.getImageData(6, 6, 1, 1).data;\
        return alpha == 255 && Math.abs(red - 40 - 60 * n) < 3;\
    }\
    async function comes(n) {\
        while (!theirs.every(id => has(id, n)))\
            await new Promise(done => setTimeout(done, 5));\
    }\
    </script>";

/// What a worker draws is where the GPU process has it, whoever draws with it or shows it: 2D
/// canvases and WebGL's, each drawn with the other, and as `ImageBitmap`s, which the page has,
/// or a canvas of the worker's. None of it is read back.
#[test]
fn what_a_worker_draws_is_shown_where_it_is() {
    let server = server(&[
        ("/", Route::ok("text/html", SHOWS)),
        ("/worker.js", Route::ok("text/javascript", DRAWS)),
    ]);
    let url = server.url("/");
    let started = |name: &str, by: &str| {
        let mut machopo = Machopo::start(name, &[by, "--gpu-canvas", ANY_WEBGL]);
        let session = machopo.browser.attach();
        machopo.browser.navigate(&session, &url);
        (machopo, session)
    };
    let (mut cpu, its) = started("canvas-bitmaps-off", "--gpu-raster=off");
    let (mut gpu, session) = started("canvas-bitmaps-any", "--gpu-raster=any");
    gpu.capture_after(0);
    let mut before = Vec::new();
    for n in [0, 1, 2] {
        cpu.change(&its, &format!("draw({n}).then(() => comes({n}))"));
        let (_, by_cpu) = cpu.browser.capture();
        assert!(by_cpu != before);
        gpu.change(&session, &format!("draw({n})"));
        // Nothing of the page's says when what goes past it is there.
        let start = Instant::now();
        loop {
            let (_, by_gpu) = gpu.browser.capture();
            let off = farthest(&by_gpu, &by_cpu);
            if off <= 8 {
                break;
            }
            assert!(start.elapsed() < LONG, "{n}: {off}");
        }
        before = by_cpu;
    }
    assert!(cpu.browser.end().success());
    assert!(gpu.logged("canvases_on_gpu=") > 0);
    assert_eq!(gpu.logged("canvases_read="), 0);
    assert_eq!(gpu.logged("webgl_read="), 0);
    assert!(gpu.browser.end().success());
}

/// A worker that draws on the page's canvas, which the page shows with its next frame; and then
/// 40 frames of a color each once it is told to, `at` the one that it has come to.
const WORKER: &str = "onmessage = ({ data: [canvas, shared] }) => {\
        const at = new Int32Array(shared), its = canvas.getContext('2d');\
        its.fillRect(0, 0, 300, 200);\
        const draw = () => {\
            const n = Atomics.add(at, 0, 1) + 1;\
            its.fillStyle = `rgb(${n * 4}, 200, ${255 - n * 4})`;\
            its.fillRect(0, 0, 300, 200);\
            if (n < 40) requestAnimationFrame(draw);\
            else postMessage('');\
        };\
        requestAnimationFrame(() => requestAnimationFrame(() => {\
            postMessage('');\
            Atomics.wait(at, 1, 0);\
            draw();\
        }));\
    };";

const BUSY: &str = "<!DOCTYPE html><style>body { margin: 0 } canvas { display: block }</style>\
    <canvas id=c width=300 height=200></canvas>\
    <canvas id=its width=300 height=200></canvas><p>Sphinx of black quartz</p><script>\
    const at = new Int32Array(new SharedArrayBuffer(8)), worker = new Worker('worker.js');\
    const hears = () => new Promise(done => { worker.onmessage = done; });\
    const frames = async count => {\
        while (count--) await new Promise(requestAnimationFrame);\
    };\
    let drawn;\
    const start = async () => {\
        const canvas = c.transferControlToOffscreen(), begins = hears();\
        worker.postMessage([canvas, at.buffer], [canvas]);\
        await begins;\
        await frames(3);\
    };\
    const wait = () => {\
        drawn = hears();\
        const begun = performance.now();\
        Atomics.store(at, 1, 1);\
        Atomics.notify(at, 1);\
        while (Atomics.load(at, 0) < 40)\
            if (performance.now() - begun > 60000) throw Error(`at ${at[0]}`);\
    };\
    const end = async () => { await drawn; await frames(3); };\
    const own = async () => {\
        const context = its.transferControlToOffscreen().getContext('2d');\
        for (let n = 1; n <= 40; n++) {\
            context.fillStyle = `rgb(${n * 4}, 100, ${255 - n * 4})`;\
            context.fillRect(0, 0, 300, 200);\
            await frames(1);\
        }\
        await frames(3);\
    };\
    </script>";

/// What a worker draws on a page's canvas is on the screen though the page does something
/// else all the while. What the page itself draws so takes no frames of its own.
#[test]
fn a_workers_canvas_is_shown_past_its_page() {
    let isolated = |content_type, body: &str| {
        Route::ok(content_type, body)
            .with_header("Cross-Origin-Opener-Policy", "same-origin")
            .with_header("Cross-Origin-Embedder-Policy", "require-corp")
    };
    let server = server(&[
        ("/", isolated("text/html", BUSY)),
        ("/worker.js", isolated("text/javascript", WORKER)),
    ]);
    let mut machopo = Machopo::start("canvas-worker", &["--gpu-raster=any", "--gpu-canvas"]);
    let session = machopo.browser.attach();
    machopo.browser.navigate(&session, &server.url("/"));
    machopo.capture_after(0);
    machopo.change(&session, "start()");
    machopo.browser.capture();
    let drawn = |machopo: &Machopo| machopo.logged("viz: frame drawn client_id=0");
    let before = drawn(&machopo);
    machopo.change(&session, "wait()");
    let meanwhile = drawn(&machopo) - before;
    assert!(meanwhile >= 10, "{meanwhile} frames of 40");
    assert!(machopo.logged("canvases_on_gpu=") > 0);
    machopo.change(&session, "end()");
    let shows = |machopo: &mut Machopo, last: [u8; 4]| {
        let (_, pixels) = machopo.browser.capture();
        let (pixels, _) = pixels.as_chunks::<4>();
        let is_it = |it: &&[u8; 4]| it.iter().zip(last).all(|(a, b)| a.abs_diff(b) <= 2);
        let count = pixels.iter().filter(is_it).count();
        assert!(count >= 300 * 200, "{count} of {last:?}");
    };
    shows(&mut machopo, [160, 200, 95, 255]);

    let submitted = |machopo: &Machopo| {
        machopo.logged("Compositor compositor::layer_tree_host_impl: frame submitted frame_token=")
    };
    let (before, drawn_before) = (submitted(&machopo), drawn(&machopo));
    machopo.change(&session, "own()");
    let drawn = drawn(&machopo) - drawn_before;
    assert!(drawn >= 10, "{drawn} frames of 40");
    let submitted = submitted(&machopo) - before;
    assert!(submitted <= 5, "{submitted} of the page's frames");
    shows(&mut machopo, [160, 100, 95, 255]);
    assert!(machopo.browser.end().success());
}
