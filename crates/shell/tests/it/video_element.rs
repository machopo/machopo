//! A `<video>` in a whole browser: its file is fetched and decoded by the renderer, whose
//! page has a layer for it, and Viz draws its picture there.

use std::io::{Read as _, Write as _};
use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

use browser::{NetworkContextParams, RenderProcessHosts, RendererFlags, WebContents};
use crossbeam_channel::unbounded;
use protocol::TabId;
use protocol::viz::{DEFAULT_BEGIN_FRAME_INTERVAL_MS, VizMsg};
use shell::browser_view::BrowserView;
use shell::headless::{self, Frame};

use crate::site_per_process::begin_frames_to;

const SIZE: gfx::Size = gfx::Size::new(200, 100);

/// Four colors, held sideways: 64 by 96 as it is shown.
const TURNED: &str = "../../tests/reftests/video/resources/quadrants-turned.mp4";

/// `body` on a page of `test`'s, as it is once loaded.
fn render(test: &str, body: &str) -> Frame {
    headless::render(&page(test, body), SIZE, 1.0, true).expect("drawn")
}

/// Where the page is. The file is beside it as `turned.mp4`, and as `unknown.mp4` with
/// pictures that nobody has heard of. There is no GPU process, so it is of a codec that a
/// renderer decodes by itself on every system.
fn page(test: &str, body: &str) -> String {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("shell-video-element")
        .join(test);
    std::fs::create_dir_all(&dir).unwrap();
    let video = Path::new(env!("CARGO_MANIFEST_DIR")).join(TURNED);
    let mut video = std::fs::read(video).unwrap();
    std::fs::write(dir.join("turned.mp4"), &video).unwrap();
    let kind = video.windows(4).rposition(|at| at == b"vp09").unwrap();
    video[kind] = b'x';
    std::fs::write(dir.join("unknown.mp4"), &video).unwrap();
    let page = dir.join("index.html");
    let html = format!(
        "<!doctype html>
         <style>body {{ margin: 0; background: gray }} video {{ display: block; margin-left: 20px }}</style>
         {body}"
    );
    std::fs::write(&page, html).unwrap();
    net::file_url(&page).expect("an absolute path")
}

/// Checks that the picture is at (20, 0), beside `around`.
fn assert_drawn(frame: &Frame, around: [u8; 3]) {
    // What it is made of isn't RGB: near enough.
    for (x, y, expected) in [
        (10, 10, around),
        (30, 10, [0, 0, 208]),
        (74, 10, [255, 255, 255]),
        (30, 80, [208, 0, 0]),
        (74, 80, [0, 160, 0]),
        (94, 80, around),
    ] {
        let i = (y * SIZE.width as usize + x) * 4;
        let is = &frame.pixels[i..i + 3];
        let is_near = is.iter().zip(expected).all(|(a, b)| a.abs_diff(b) <= 4);
        assert!(is_near, "at {x}, {y}: {is:?}, not {expected:?}");
    }
}

/// Its first picture is there once it says so, before it plays.
#[test]
fn a_page_shows_its_video() {
    let frame = render(
        "script",
        "<video preload=auto src=turned.mp4></video>
         <script>
           const root = document.documentElement;
           root.className = 'reftest-wait';
           document.querySelector('video').onloadeddata = event => {
             document.body.style.background = event.target.videoWidth == 64 ? 'black' : 'red';
             requestAnimationFrame(() => root.className = '');
           };
         </script>",
    );
    assert_drawn(&frame, [0, 0, 0]);
}

/// Its picture as script copies it, of a video that is nowhere on the page: upright, as
/// its page would show it.
#[test]
fn a_canvas_draws_the_picture_of_a_video() {
    for (test, settings, draws) in [
        ("canvas", "", "context.drawImage(video, 0, 0);"),
        (
            "canvas-read",
            "willReadFrequently: true",
            "context.drawImage(video, 0, 0);",
        ),
        (
            "canvas-pattern",
            "",
            "context.fillStyle = context.createPattern(video, 'no-repeat');
             context.fillRect(0, 0, 64, 96);",
        ),
        (
            "canvas-bitmap",
            "",
            "context.drawImage(await createImageBitmap(video), 0, 0);",
        ),
        (
            "canvas-parts",
            "",
            "context.drawImage(await createImageBitmap(video, 32, 0, 32, 96), 32, 0);
             context.drawImage(video, 0, 0, 32, 96, 0, 0, 32, 96);",
        ),
    ] {
        let frame = render(
            test,
            &format!(
                "<style>canvas {{ display: block; margin-left: 20px }}</style>
                 <canvas width=64 height=96></canvas>
                 <script>
                   const root = document.documentElement;
                   root.className = 'reftest-wait';
                   const canvas = document.querySelector('canvas');
                   const context = canvas.getContext('2d', {{ {settings} }});
                   const video = document.createElement('video');
                   video.preload = 'auto';
                   video.src = 'turned.mp4';
                   video.onloadeddata = async () => {{
                     {draws}
                     requestAnimationFrame(() => root.className = '');
                   }};
                 </script>"
            ),
        );
        assert_drawn(&frame, [128, 128, 128]);
    }
}

/// Its poster is where its picture would be, though that is there, till it is sent
/// somewhere: then the picture is.
#[test]
fn a_poster_is_drawn_until_the_video_is_used() {
    for (test, uses) in [("poster", false), ("poster-used", true)] {
        let frame = render(
            test,
            &format!(
                "<video preload=auto src=turned.mp4 poster=\"data:image/svg+xml,
                   <svg xmlns='http://www.w3.org/2000/svg' width='64' height='96'>
                   <rect width='64' height='96' fill='rgb(10,200,30)'/></svg>\"></video>
                 <script>
                   const root = document.documentElement;
                   root.className = 'reftest-wait';
                   const video = document.querySelector('video');
                   const drawn = () => requestAnimationFrame(() => root.className = '');
                   video.onseeked = drawn;
                   video.oncanplaythrough = () => {{
                     video.oncanplaythrough = null;
                     if ({uses}) video.currentTime = 0; else drawn();
                   }};
                 </script>"
            ),
        );
        if uses {
            assert_drawn(&frame, [128, 128, 128]);
            continue;
        }
        for (x, expected) in [(10, [128; 3]), (30, [10, 200, 30]), (74, [10, 200, 30])] {
            let i = (10 * SIZE.width as usize + x) * 4;
            assert_eq!(frame.pixels[i..i + 3], expected, "at {x}");
        }
    }
}

/// Nothing else on the page asks for the frame that has it.
#[test]
fn a_video_that_comes_is_drawn() {
    let frame = render("alone", "<video width=64 height=96 src=turned.mp4></video>");
    assert_drawn(&frame, [128, 128, 128]);
}

/// Another picture is seen at a refresh of the display's while nothing else happens on
/// the page, which still waits for another file.
#[test]
fn a_video_changes_before_its_page_is_loaded() {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    // What is asked for first comes once something else is asked for.
    let server = std::thread::spawn(move || {
        let two: Vec<_> = listener.incoming().take(2).map(Result::unwrap).collect();
        for mut stream in two {
            let mut request = [0; 4096];
            assert!(stream.read(&mut request).unwrap() > 0);
            let answer = b"HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n";
            stream.write_all(answer).unwrap();
        }
    });
    let frame = render(
        "waits",
        &format!(
            "<video preload=auto src=turned.mp4></video>
             <img src='http://127.0.0.1:{port}/first' hidden>
             <script>
               const video = document.querySelector('video');
               video.onloadeddata = () => setTimeout(() => video.currentTime = 0.3, 100);
               video.onseeked = () => setTimeout(() => {{
                 new Image().src = 'http://127.0.0.1:{port}/then';
               }}, 100);
             </script>"
        ),
    );
    server.join().unwrap();
    assert_drawn(&frame, [128, 128, 128]);
}

/// One whose pictures can't be decoded isn't played at all: there may be another.
#[test]
fn a_video_has_another_source() {
    let frame = render(
        "sources",
        "<video><source src=unknown.mp4><source src=turned.mp4></video>",
    );
    assert_drawn(&frame, [128, 128, 128]);
}

/// The user has done nothing on the page.
#[test]
fn a_muted_video_plays_by_itself_where_it_is_seen() {
    let frame = render(
        "muted",
        "<video muted autoplay src=turned.mp4></video>
         <video muted autoplay src=turned.mp4 style='position: absolute; top: 1000px'></video>
         <script>
           const root = document.documentElement;
           root.className = 'reftest-wait';
           const [seen, unseen] = document.querySelectorAll('video');
           seen.onended = () => {
             const waits = unseen.readyState == 4 && unseen.paused && unseen.played.length == 0;
             document.body.style.background = waits ? 'black' : 'red';
             requestAnimationFrame(() => root.className = '');
           };
         </script>",
    );
    assert_drawn(&frame, [0, 0, 0]);
}

/// Its controls are over the picture, which is darker below them.
#[test]
fn a_videos_controls_are_over_its_picture() {
    let frame = render(
        "controls",
        "<div style='height: 4px; background: rgb(0, 0, 208)'></div>
         <video controls preload=auto src=turned.mp4 style='width: 64px; height: 96px'></video>
         <div style='position: absolute; top: 0; left: 100px; width: 90px; height: 90px;
                     overflow: hidden'>
           <video controls preload=auto src=turned.mp4
                  style='width: 180px; height: 200px; margin: -110px 0 0 0'></video>
         </div>",
    );
    let at = |x: usize, y: usize| {
        let i = (y * SIZE.width as usize + x) * 4;
        <[u8; 3]>::try_from(&frame.pixels[i..i + 3]).unwrap()
    };
    let near = |a: [u8; 3], b: [u8; 3]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 16);
    assert!(near(at(30, 6), [0, 0, 208]), "{:?}", at(30, 6));
    let below = at(30, 98);
    assert!(near(below, [16, 0, 0]), "{below:?}");
    // The button that plays: a white triangle, 24px from the left and 48 from
    // the bottom.
    assert!(near(at(100 + 24, 90 - 48), [255; 3]), "{:?}", at(124, 42));
}

/// Nothing else has the page make a frame: the video isn't even in it.
#[test]
fn script_is_told_of_the_pictures_of_a_video() {
    let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/data/pictures.webm");
    let video = std::fs::read(video).unwrap();
    let page = page(
        "callbacks",
        &format!(
            "<canvas width=177 height=145></canvas>
             <script>
               const canvas = document.querySelector('canvas');
               const context = canvas.getContext('2d', {{ willReadFrequently: true }});
               const video = document.createElement('video');
               const pixels = () => {{
                 context.drawImage(video, 0, 0);
                 return context.getImageData(0, 0, 177, 145).data.join();
               }};
               const told = [];
               let same = true;
               video.requestVideoFrameCallback(function each(now, metadata) {{
                 told.push({{ now, ...metadata }});
                 const seen = pixels();
                 // Another one is due by the time that the frame is made; every other
                 // time, for the next one to be told before it is due.
                 while (told.length % 2 && performance.now() < now + 60);
                 requestAnimationFrame(() => same &&= pixels() === seen);
                 video.requestVideoFrameCallback(each);
               }});
               video.onended = function done() {{
                 const last = told.at(-1).mediaTime;
                 if (last < 1.95) return setTimeout(done);
                 const rises = name => told.every((one, at) => !at || told[at - 1][name] < one[name]);
                 const names = ['mediaTime', 'presentedFrames', 'presentationTime', 'expectedDisplayTime'];
                 testRunner.reportHarnessResults([
                   same,
                   told.length > 2 && told.length < 49,
                   names.filter(rises).length,
                   told.every(one => one.width === 177 && one.height === 145),
                   told.some(one => one.now < one.expectedDisplayTime),
                 ].join());
               }};
               video.muted = true;
               // A file of the page's own, whose pictures it may read.
               video.src = URL.createObjectURL(new Blob([new Uint8Array({video:?})]));
               video.play();
             </script>"
        ),
    );
    // Its frames aren't counted: they are made as fast as they can be, one after
    // another, while a picture is waited for.
    let told = headless::run_testharness(&page, Duration::from_secs(30), Default::default());
    assert_eq!(told.unwrap(), "true,true,4,true,true");
}

struct NoClipboard;

impl ui::Clipboard for NoClipboard {
    fn read(&mut self) -> Option<String> {
        None
    }

    fn write(&mut self, _text: &str) -> bool {
        false
    }
}

/// By what the frame's `BeginFrame` says, not by when the renderer comes to it.
#[test]
fn script_has_the_picture_that_is_seen_when_viz_says() {
    /// Far longer than any machine takes to come to a frame.
    const AHEAD: Duration = Duration::from_secs(60);
    let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/data/pictures.webm");
    let video = net::file_url(&video.canonicalize().unwrap()).unwrap();
    let page = page(
        "ahead",
        &format!(
            "<script>
               const video = document.createElement('video');
               video.requestVideoFrameCallback(function each(now, metadata) {{
                 if (metadata.expectedDisplayTime > now + 30000) document.title = 'ahead';
                 video.requestVideoFrameCallback(each);
               }});
               video.muted = video.loop = true;
               video.src = '{video}';
               video.play();
             </script>"
        ),
    );

    let (to_viz, viz) = unbounded::<VizMsg>();
    let (to_view, events) = unbounded();
    let mut hosts = RenderProcessHosts::new();
    let user_agent = browser::user_agent();
    let contents = WebContents::new(
        TabId(0),
        &mut hosts,
        RendererFlags {
            test_fonts: true,
            web_tests: true,
            hide_scrollbars: true,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: true,
            automation: false,
            user_agent: user_agent.clone(),
            accept_languages: Default::default(),
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads: Some(1),
            num_style_threads: None,
            num_image_decode_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: Default::default(),
            new_content_rendering_delay: Duration::ZERO,
        },
        browser::RendererLauncher::InProcess(shell::SCRIPT_ENGINES),
        to_viz.clone(),
        browser::StoragePartition::new(
            &browser::Profile::in_memory(),
            NetworkContextParams {
                user_agent,
                ..Default::default()
            },
        )
        .unwrap(),
        Box::new(move |tab, event| {
            let _ = to_view.send((tab, event));
        }),
    )
    .unwrap();
    let mut view = BrowserView::new(contents, hosts, to_viz, true, Box::new(NoClipboard));
    view.resize(SIZE, 1.0);
    view.navigate(&page);

    let mut begin_frames = viz::BeginFrameSource::new();
    let give_up = Instant::now() + Duration::from_secs(30);
    while view.web_contents().title() != "ahead" {
        assert!(Instant::now() < give_up, "{}", view.web_contents().title());
        for msg in viz.try_iter() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, client) => {
                    begin_frames.add_client(sink, begin_frames_to(client));
                }
                VizMsg::FrameSink(sink, msg) => begin_frames.did_receive(sink, &msg),
                _ => {}
            }
        }
        if begin_frames.wants_begin_frame() {
            let seen_at = ipc::TimeTicks::now().checked_add(AHEAD).unwrap();
            begin_frames.issue_seen_at(0.0, DEFAULT_BEGIN_FRAME_INTERVAL_MS, seen_at);
        }
        if let Ok((tab, event)) = events.recv_timeout(Duration::from_millis(5)) {
            view.on_contents_event(tab, event);
        }
    }
    view.shutdown();
}

/// There are more of them than the screen has frames, and Viz says which it has shown.
#[test]
fn how_many_pictures_nobody_has_seen() {
    let video = Path::new(env!("CARGO_MANIFEST_DIR")).join("../media/tests/data/pictures.webm");
    let video = net::file_url(&video.canonicalize().unwrap()).unwrap();
    let page = page(
        "quality",
        &format!(
            "<video muted></video>
             <script>
               const video = document.querySelector('video');
               let times = 0;
               video.onended = () => {{
                 const {{ totalVideoFrames: total, droppedVideoFrames: dropped }} =
                   video.getVideoPlaybackQuality();
                 times += 1;
                 // It is over in half a second. Where that is one frame of a busy
                 // machine's, there is nothing between two that were shown.
                 if (dropped == 0 && times < 20) {{
                   video.play();
                   return;
                 }}
                 testRunner.reportHarnessResults(
                   total <= 48 * times && 0 < dropped && dropped < total
                     ? 'right' : `${{dropped}} of ${{total}} in ${{times}}`);
               }};
               video.src = '{video}';
               // 96 a second.
               video.playbackRate = 4;
               video.play();
             </script>"
        ),
    );
    let quality = headless::run_testharness(&page, Duration::from_secs(30), Default::default());
    assert_eq!(quality.unwrap(), "right");
}
