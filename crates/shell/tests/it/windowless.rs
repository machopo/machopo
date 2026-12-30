//! Scenarios in a browser window without the platform's window
//! (`shell::windowless`): the scenario runner's commands, against pages
//! written for each test, with Viz's thread, its `BeginFrame`s and real
//! time.

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use crossbeam_channel::{Receiver, unbounded};
use gfx::{PointF, Size};
use protocol::TabId;
use protocol::automation::{
    AttachToTarget, Bounds, CaptureWindow, Command, DispatchMouseEvent, GetTargetInfo, Message,
    Method, Navigate, QueryElement, SetUiAnimations, SetWindowBounds,
};
use protocol::renderer::RendererHostMsg;
use protocol::viz::{BeginFrameArgs, DEFAULT_BEGIN_FRAME_INTERVAL_MS, DisplayMsg, VizMsg};
use shell::automation::{Context, Failure};
use shell::automation_session::{AutomationSession, ClientEvent, ClientId, Input, Outbox};
use shell::browser_view::{self, UiFrameSinkEvent};
use shell::browser_window::{self, BrowserWindow};
use shell::omnibox::Clipboard;
use shell::windowless::{self, Options};

/// A directory of its own for `test`, with `pages` (name, markup) in it.
fn pages(test: &str, pages: &[(&str, &str)]) -> base::ScopedTempDir {
    let dir = base::ScopedTempDir::new(&format!("windowless-{test}")).unwrap();
    for (name, markup) in pages {
        std::fs::write(dir.path().join(name), markup).unwrap();
    }
    dir
}

fn run_in(dir: &Path, scenario: &str) -> Result<(), Failure> {
    run_with(dir, scenario, false)
}

/// [`run_in`], with macOS's keyboard shortcuts if `mac`.
fn run_with(dir: &Path, scenario: &str, mac: bool) -> Result<(), Failure> {
    run_with_options(dir, scenario, mac, &options())
}

/// The runner's options in these tests: Viz in a GPU process of its own,
/// machopo started as one, as machopo has by default and the runs of the
/// scenarios have. Said rather than left to the default, which falls back
/// to threads; and not this test's executable, which finds its GPU slowly
/// among the many in its folder.
pub(crate) fn options() -> Options {
    Options {
        gpu_process: Some(machopo(false)),
        ..Options::default()
    }
}

fn run_with_options(
    dir: &Path,
    scenario: &str,
    mac: bool,
    options: &Options,
) -> Result<(), Failure> {
    let scenario = shell::scenario::parse(scenario).expect("the scenario parses");
    let context = Context {
        base: dir.to_owned(),
        out: Some(dir.join("out")),
        mac,
        block_popups: None,
        storage_access_prompts: None,
        javascript_dialogs: None,
        ui_animations: None,
    };
    windowless::run(&scenario, &context, options)
}

const BUTTON: &str = "<!DOCTYPE html><style>html, body { margin: 0 } \
    #b { display: block; width: 100px; height: 40px; background: blue }</style>\
    <title>one</title><span id=b onclick='clicked()'></span><p id=out>not yet</p>\
    <script>let clicks = 0; \
    function clicked() { document.getElementById('out').textContent = `clicked ${++clicks}`; }\
    </script>";

#[test]
fn clicks_go_to_the_element_and_waits_see_the_change() {
    let temp = pages("click", &[("one.html", BUTTON)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate one.html\nwait-loaded\nwait-text #out \"not yet\"\n\
         click #b\nwait-text #out \"clicked 1\"\nclick #b\nwait-text #out \"clicked 2\"",
    )
    .unwrap();
}

/// Keys go where the window sends them: F6 to the address field, typing
/// into it, Enter navigating.
#[test]
fn keys_type_in_the_address_field() {
    let temp = pages(
        "keys",
        &[
            ("one.html", BUTTON),
            ("two.html", "<!DOCTYPE html><p id=where>page two</p>"),
        ],
    );
    let dir = temp.path();
    let two = shell::to_url(&dir.join("two.html").to_string_lossy());
    run_in(
        dir,
        &format!(
            "navigate one.html\nwait-loaded\nkey F6\ntype \"{two}\"\nkey Enter\n\
             wait-loaded\nwait-text #where \"page two\""
        ),
    )
    .unwrap();
}

/// The page has the system's focus while its web view has the keys: the
/// address field taking them takes it (the window gets `blur`), a click in
/// the page gives it back (`focus`).
#[test]
fn the_address_field_takes_the_pages_focus() {
    let page = "<!DOCTYPE html><p id=out>start</p>\
        <span id=b style='display: block; width: 100px; height: 40px'>b</span>\
        <script>const log = []; for (const type of ['focus', 'blur']) \
        addEventListener(type, e => { if (e.target === window) { log.push(type); \
        document.getElementById('out').textContent = log.join(' ') + ' ' + document.hasFocus(); } });\
        </script>";
    let temp = pages("focus", &[("one.html", page)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate one.html\nwait-loaded\nwait-text #out \"start\"\nkey F6\n\
         wait-text #out \"blur false\"\nclick #b\nwait-text #out \"blur focus true\"",
    )
    .unwrap();
}

/// Tab from the address field goes into the page, to its first focusable
/// element; Tab past its last gives the address field the keys back (the
/// page's window gets `blur`); Shift+Tab from it goes to the page's last.
const TABS: &str = "<!DOCTYPE html><p id=out>start</p><p id=keys></p>\
    <div id=a tabindex=0>a</div><div id=b tabindex=0>b</div>\
    <script>const log = []; const note = name => () => { log.push(name); \
    document.getElementById('out').textContent = log.join(' '); }; \
    document.getElementById('a').addEventListener('focus', note('a')); \
    document.getElementById('b').addEventListener('focus', note('b')); \
    addEventListener('blur', e => { if (e.target === window) note('blur')(); }); \
    const keys = document.getElementById('keys'); \
    addEventListener('keyup', e => keys.textContent += e.key);</script>";

const TAB_SCENARIO: &str = "navigate one.html\nwait-loaded\nkey F6\nwait-text #out \"blur\"\n\
    key Tab\nwait-text #out \"blur a\"\nkey Tab\nwait-text #out \"blur a b\"\n\
    wait-text #keys \"Tab\"\n\
    key Tab\nwait-text #out \"blur a b blur\"\n\
    key shift+Tab\nwait-text #out \"blur a b blur b\"";

/// A key's key-up goes where its key-down went: the address field's keys
/// (F6, the Tab out of it) don't reach the page. Tab past the last element
/// goes to the browser (`TakeFocus`), and Shift+Tab from the address field
/// into the page's last (`SetInitialFocus`).
#[test]
fn tab_goes_between_the_address_field_and_the_page() {
    let temp = pages("tab", &[("one.html", TABS)]);
    let dir = temp.path();
    run_in(dir, TAB_SCENARIO).unwrap();
}

/// `click` is a click of its own however soon it comes after the last;
/// `dblclick` clicks twice, the second a double click.
#[test]
fn clicks_and_double_clicks() {
    let page = "<!DOCTYPE html><p id=out></p><div id=b style='height: 50px'>b</div>\
        <script>const out = document.getElementById('out'); \
        const note = e => out.textContent += (out.textContent ? ' ' : '') + e.type + ':' + e.detail; \
        addEventListener('click', note); addEventListener('dblclick', note);</script>";
    let temp = pages("dblclick", &[("one.html", page)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate one.html\nwait-loaded\nclick #b\nclick #b\ndblclick #b\n\
         wait-text #out \"click:1 click:1 click:1 click:2 dblclick:2\"",
    )
    .unwrap();
}

/// A wheel scrolls what is under the pointer; the frames show it.
#[test]
fn a_wheel_scrolls_and_the_frames_differ() {
    let tall = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
        <div id=top style='height: 300px; background: red'></div>\
        <div style='height: 2000px; background: green'></div>";
    let temp = pages("wheel", &[("tall.html", tall)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate tall.html\nwait-loaded\ncapture top\n\
         wheel #top 0 200\nexpect-differs top",
    )
    .unwrap();
}

/// Within an element's box, only what changes there counts.
#[test]
fn frames_differ_where_an_element_changed() {
    let boxes = "<!DOCTYPE html><style>div { width: 50px; height: 50px; background: red }</style>\
        <div id=a></div><div id=b onclick='this.setAttribute(`style`, `background: green`)'></div>";
    let temp = pages("region", &[("boxes.html", boxes)]);
    let dir = temp.path();
    let start = "navigate boxes.html\nwait-loaded\ncapture before\nclick #b\n";
    run_in(dir, &format!("{start}expect-differs before #b")).unwrap();
    // At 2x the box is in device pixels.
    run_in(
        dir,
        &format!("window scale=2\n{start}expect-differs before #b"),
    )
    .unwrap();
    let failure = run_in(
        dir,
        &format!("{start}timeout 0.5\nexpect-differs before #a"),
    )
    .unwrap_err();
    assert_eq!(failure.message, "#a still looks as it did at \"before\"");
}

#[test]
fn screenshots_are_saved_at_the_windows_size() {
    let temp = pages("screenshot", &[("one.html", BUTTON)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate one.html\nwait-loaded\nscreenshot first\nresize 300 200\nscreenshot small.png",
    )
    .unwrap();
    let size = |name: &str| {
        let decoder = png::Decoder::new(std::io::BufReader::new(
            std::fs::File::open(dir.join("out").join(name)).unwrap(),
        ));
        let info = decoder.read_info().unwrap();
        (info.info().width, info.info().height)
    };
    assert_eq!(size("first.png"), (800, 600));
    assert_eq!(size("small.png"), (300, 200));
}

/// Viz in a GPU process of its own, machopo started as one: input finds
/// the page's element by the hit-test regions the GPU process sends, and
/// the screenshot read back from it has the page as drawn.
#[test]
fn viz_in_a_gpu_process_draws_the_window() {
    let temp = pages("gpu-process", &[("one.html", BUTTON)]);
    let dir = temp.path();
    run_with_options(
        dir,
        "navigate one.html\nwait-loaded\nclick #b\nwait-text #out \"clicked 1\"\nscreenshot drawn",
        false,
        &options(),
    )
    .unwrap();
    let (pixels, _) = screenshot(dir, "drawn");
    let blue = pixels
        .as_chunks::<4>()
        .0
        .iter()
        .filter(|pixel| **pixel == [0, 0, 255, 255])
        .count();
    // #b, 100 by 40 CSS px at 1x.
    assert_eq!(blue, 100 * 40);

    // The run starts the one it is told: there is none at this path.
    let missing = Options {
        gpu_process: Some(shell::GpuProcess {
            executable: dir.join("no machopo"),
            falls_back: false,
        }),
        ..Options::default()
    };
    assert!(run_with_options(dir, "navigate one.html", false, &missing).is_err());

    // The window has one, as it was told; and none unless it is told.
    let (mut window, _, _) = browser();
    let gpu_process = window.gpu_process_id();
    assert!(gpu_process.is_some_and(|pid| pid != std::process::id()));
    window.shutdown();
    let (mut window, _, _) = browser_with(1.0, None);
    assert_eq!(window.gpu_process_id(), None);
    window.shutdown();
}

/// Renderers that are processes of their own, machopo started as them, as the runs of
/// the scenarios have: they reach the GPU process by themselves, so every system's
/// decoders are there for what a page plays.
#[test]
fn renderer_processes_have_the_gpu_processs_decoders() {
    let asks = "<!DOCTYPE html><p id=out></p><script>\
        out.textContent = document.createElement('video')\
            .canPlayType('video/mp4; codecs=\"avc1.42c00a, mp4a.40.2\"');</script>";
    let temp = pages("renderer-process", &[("asks.html", asks)]);
    let dir = temp.path();
    let shell::GpuProcess { executable, .. } = machopo(false);
    let processes = Options {
        renderer_process: Some(executable),
        ..options()
    };
    let scenario = "navigate asks.html\nwait-loaded\nwait-text #out \"probably\"";
    run_with_options(dir, scenario, false, &processes).unwrap();

    // The run starts what it is told: there is none at this path.
    let missing = Options {
        renderer_process: Some(dir.join("no machopo")),
        ..options()
    };
    let scenario = "timeout 1\nnavigate asks.html\nwait-loaded";
    assert!(run_with_options(dir, scenario, false, &missing).is_err());
}

/// A GPU process by default that has gone too often lately falls back to
/// Viz threads of the browser's: the window has no GPU process from then
/// on, and its page is drawn as before, by the same renderer process,
/// which sends what it draws by the browser now. One that doesn't start at
/// all falls back as the window starts.
#[test]
fn a_gpu_process_by_default_that_cant_run_falls_back_to_viz_in_the_browser() {
    let temp = pages("gpu-fallback", &[("one.html", BUTTON)]);
    let dir = temp.path();
    let (mut window, host_rx, ui_frame_sink) = browser_with(1.0, Some(machopo(true)));
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&window, outbox);
    let url = shell::to_url(&dir.join("one.html").to_string_lossy());
    let navigate = Method::MachopoNavigateFromAddressBar(Navigate { url });
    session.command(command(1, navigate), &mut window);
    session.command(command(2, Method::MachopoWaitForLoad), &mut window);
    let mut pump =
        |window: &mut BrowserWindow, what: &str, done: &dyn Fn(&BrowserWindow) -> bool| {
            pumped_until(window, &mut session, &host_rx, &ui_frame_sink, what, done);
        };
    pump(&mut window, "the load", &|_| answered(&messages, 2));
    let renderers = renderer_pids(&window);
    for crash in 1..=3 {
        pump(&mut window, "the GPU process to run", &|window| {
            window.gpu_info().is_some()
        });
        let gone = window.gpu_process_id().expect("a GPU process");
        window
            .viz()
            .debug_gpu_process(protocol::gpu_channel::GpuDebug::Crash)
            .unwrap();
        pump(&mut window, "the GPU process gone", &|window| {
            window.gpu_process_id() != Some(gone)
        });
        assert_eq!(
            window.gpu_process_id().is_some(),
            crash < 3,
            "crash {crash}"
        );
    }
    assert!(!window.viz().is_process());
    // #b, 100 by 40 CSS px at 1x, once the page is drawn again.
    drawn_blue(&mut window, &mut pump, 100 * 40);
    assert_eq!(
        renderer_pids(&window),
        renderers,
        "the same renderer processes"
    );
    window.shutdown();

    let (mut window, host_rx, ui_frame_sink) = browser_with(
        1.0,
        Some(shell::GpuProcess {
            executable: dir.join("no machopo"),
            falls_back: true,
        }),
    );
    assert_eq!(window.gpu_process_id(), None);
    assert!(!window.viz().is_process());
    window.shutdown();
    drop((host_rx, ui_frame_sink));
}

/// The window's own UI is animated only if its driver says so.
#[test]
fn a_driver_says_whether_the_ui_is_animated() {
    let (mut window, _host_rx, _ui_frame_sink) = browser_with(1.0, None);
    let (outbox, _messages) = unbounded();
    let mut session = AutomationSession::new(&window, outbox);
    assert_eq!(window.view().animation_mode(), ui::AnimationMode::Off);
    for (enabled, mode) in [
        (true, ui::AnimationMode::Full),
        (false, ui::AnimationMode::Off),
    ] {
        let set = Method::MachopoSetUiAnimations(SetUiAnimations { enabled });
        session.command(command(1, set), &mut window);
        assert_eq!(window.view().animation_mode(), mode);
    }
    window.shutdown();
}

/// Runs the window's loop until what it is given says, naming what it
/// waits for.
type Pump<'a> = dyn FnMut(&mut BrowserWindow, &str, &dyn Fn(&BrowserWindow) -> bool) + 'a;

/// Waits for Viz to draw `blue` pixels of `#b`'s blue in the window's
/// output, as copies of what it draws show; panics past 30 seconds.
fn drawn_blue(window: &mut BrowserWindow, pump: &mut Pump<'_>, blue: usize) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    let mut seen = 0;
    while seen != blue {
        assert!(
            std::time::Instant::now() < deadline,
            "{seen} pixels of blue drawn"
        );
        let copy = Rc::new(Cell::new(None));
        let answer = Rc::clone(&copy);
        window.request_copy_of_output(move |result| answer.set(Some(result)));
        let answered = Rc::clone(&copy);
        pump(window, "a copy of the output", &|_| {
            let taken = answered.take();
            let came = taken.is_some();
            answered.set(taken);
            came
        });
        seen = copy.take().flatten().map_or(0, |copy| {
            copy.pixels
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|pixel| **pixel == [0, 0, 255, 255])
                .count()
        });
    }
}

/// The window's renderer processes, by their ids.
fn renderer_pids(window: &BrowserWindow) -> Vec<u32> {
    let mut pids: Vec<u32> = window
        .view()
        .tabs()
        .filter_map(|tab| tab.renderer_pid(window.view().hosts()))
        .collect();
    pids.sort_unstable();
    pids
}

/// Takes what the window's tabs and Viz tell it, as the platform's loop
/// does, and the renderers' messages to `session`, until `done`; panics
/// past 30 seconds, naming `what`.
fn pumped_until(
    window: &mut BrowserWindow,
    session: &mut AutomationSession,
    host_rx: &Receiver<(Option<TabId>, browser::ContentsEvent)>,
    ui_frame_sink: &Receiver<UiFrameSinkEvent>,
    what: &str,
    done: &dyn Fn(&BrowserWindow) -> bool,
) {
    let deadline = std::time::Instant::now() + Duration::from_secs(30);
    while !done(window) {
        crossbeam_channel::select! {
            recv(host_rx) -> event => {
                let (tab, event) = event.expect("the tabs are there");
                for (tab, msg) in window.on_contents_event(tab, event).unwrap() {
                    session.on_renderer_message(tab, &msg, window);
                }
            }
            recv(ui_frame_sink) -> event => match event.expect("the UI's sink is there") {
                UiFrameSinkEvent::BeginFrame(args) => window.on_ui_begin_frame(args),
                UiFrameSinkEvent::ContextLost => window.view_mut().did_lose_context(),
            },
            recv(crossbeam_channel::at(deadline)) -> _ => panic!("timed out waiting for {what}"),
        }
    }
}

fn begin_frame() -> BeginFrameArgs {
    BeginFrameArgs {
        sequence: 1,
        frame_time: 0.0,
        interval_ms: DEFAULT_BEGIN_FRAME_INTERVAL_MS,
        seen_at: ipc::TimeTicks::now(),
    }
}

/// Viz is told the platform window's own scale with the output's size,
/// whatever the scale the UI is laid out at (`--scale`): a layer Viz draws
/// into in another process is that many pixels a point. A change of the
/// window's scale alone is told at the next `BeginFrame`.
#[test]
fn viz_is_told_the_windows_own_scale_with_the_outputs_size() {
    let (sent, to_viz) = unbounded();
    let mut window = BrowserWindow::start(
        browser_window::Options {
            test_fonts: true,
            automation: true,
            ..Default::default()
        },
        Size::new(400, 300),
        1.0,
        browser::GpuLauncher::Detached {
            sent,
            fall_back: None,
            presentation: None,
        },
        Box::new(NoClipboard),
        Box::new(|_, _| {}),
        Box::new(|_| {}),
    )
    .unwrap();
    let resizes = || {
        to_viz
            .try_iter()
            .filter_map(|msg| match msg {
                VizMsg::Display(DisplayMsg::Resize(size, scale)) => Some((size, scale)),
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(resizes(), []);
    window.set_output_scale(2.0);
    window.resize(Size::new(800, 600), 1.0);
    assert_eq!(resizes(), [(Size::new(800, 600), 2.0)]);
    window.on_ui_begin_frame(begin_frame());
    assert_eq!(resizes(), []);
    window.set_output_scale(1.0);
    window.on_ui_begin_frame(begin_frame());
    assert_eq!(resizes(), [(Size::new(800, 600), 1.0)]);
    window.on_ui_begin_frame(begin_frame());
    assert_eq!(resizes(), []);
    window.shutdown();
}

/// A GPU process given macOS's window draws into a layer of its own, with
/// nothing of the window in its process, and tells the browser which, for
/// the window to show.
#[cfg(target_os = "macos")]
#[test]
fn a_gpu_process_says_where_it_draws_the_window() {
    let size = Size::new(400, 300);
    let (host_tx, host_rx) = unbounded();
    let gpu = shell::gpu_process_launcher(
        PathBuf::from(env!("CARGO_BIN_EXE_machopo")),
        protocol::gpu_channel::GpuOutput::Window {
            size,
            scale: 2.0,
            background: gfx::Color::WHITE,
            readback: true,
            dmabuf: None,
        },
        None,
        None,
        None,
    );
    let mut window = BrowserWindow::start(
        browser_window::Options {
            test_fonts: true,
            automation: true,
            ..Default::default()
        },
        size,
        1.0,
        gpu,
        Box::new(NoClipboard),
        Box::new(move |tab, msg| {
            let _ = host_tx.send((tab, msg));
        }),
        Box::new(|_| {}),
    )
    .unwrap();
    assert!(window.gpu_process_id().is_some());
    let context = loop {
        if let Some(context) = window.ca_layer_params() {
            break context;
        }
        let (tab, event) = host_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        window.on_contents_event(tab, event).unwrap();
    };
    assert_ne!(context.0, 0);
    window.shutdown();
}

/// What stands in for Windows' window: it gives each GPU process two
/// surfaces, no window showing them, and hears what the process says.
#[cfg(windows)]
struct Surfaces(crossbeam_channel::Sender<(u64, protocol::gpu_channel::PresentationMsg)>);

#[cfg(windows)]
impl browser::GpuPresentation for Surfaces {
    fn connect(
        &self,
        _: Box<dyn Fn(protocol::gpu_channel::BufferId) + Send + Sync>,
    ) -> Result<browser::GpuConnected, String> {
        let surfaces = viz_platform::windows::WindowSurfaces::new()?;
        Ok(browser::GpuConnected {
            generation: 7,
            surfaces: Some(protocol::gpu_channel::CompositionSurfaces {
                content: surfaces.content.into(),
                backdrop: surfaces.backdrop.into(),
            }),
        })
    }

    fn take(
        &self,
        generation: u64,
        msg: protocol::gpu_channel::PresentationMsg,
    ) -> Result<(), String> {
        self.0.send((generation, msg)).map_err(|e| e.to_string())
    }

    fn hand_over(&self) {}

    fn close(&self) {}
}

/// A GPU process given Windows' window draws into the surfaces the browser
/// gives it, whose handles cross to it, with nothing of the window in its
/// process, and says once that there is a frame in them, however many it
/// draws; what it draws is read back.
#[cfg(windows)]
#[test]
fn a_gpu_process_draws_into_the_windows_surfaces_and_says_so_once() {
    let size = Size::new(400, 300);
    let (host_tx, host_rx) = unbounded();
    let (said, presentation) = unbounded();
    let gpu = shell::gpu_process_launcher(
        PathBuf::from(env!("CARGO_BIN_EXE_machopo")),
        protocol::gpu_channel::GpuOutput::Window {
            size,
            scale: 1.0,
            background: gfx::Color::WHITE,
            readback: true,
            dmabuf: None,
        },
        None,
        None,
        Some(std::sync::Arc::new(Surfaces(said))),
    );
    let mut window = BrowserWindow::start(
        browser_window::Options {
            test_fonts: true,
            automation: true,
            ..Default::default()
        },
        size,
        1.0,
        gpu,
        Box::new(NoClipboard),
        Box::new(move |tab, msg| {
            let _ = host_tx.send((tab, msg));
        }),
        Box::new(|_| {}),
    )
    .unwrap();
    assert!(window.gpu_process_id().is_some());
    for _ in 0..3 {
        let copied = Rc::new(Cell::new(None));
        let copy = Rc::clone(&copied);
        window.request_copy_of_output(move |output| copy.set(Some(output)));
        let output = loop {
            if let Some(output) = copied.take() {
                break output.expect("the output is read back");
            }
            let (tab, event) = host_rx.recv_timeout(Duration::from_secs(30)).unwrap();
            window.on_contents_event(tab, event).unwrap();
        };
        assert_eq!(output.size, size);
        window
            .viz()
            .send(VizMsg::Display(DisplayMsg::ForceRedraw))
            .unwrap();
    }
    window.shutdown();
    let said: Vec<_> = presentation.try_iter().collect();
    assert!(
        matches!(
            said.as_slice(),
            [(7, protocol::gpu_channel::PresentationMsg::FirstFrame)]
        ),
        "{said:?}"
    );
}

/// A `wait-change` right after input compares with the element before the
/// input, which has changed it by the time the page is looked at (`platform`
/// lines between them don't count); any other compares with when it began.
#[test]
fn a_change_the_input_made_is_waited_for() {
    let temp = pages("change", &[("one.html", BUTTON)]);
    let dir = temp.path();
    let start = "navigate one.html\nwait-loaded\n";
    run_in(dir, &format!("{start}click #b\nwait-change #out")).unwrap();
    run_in(
        dir,
        &format!("{start}click #b\nplatform all\nwait-change #out"),
    )
    .unwrap();
    // The short timeout only for the wait meant to fail: with the other
    // tests' pages loading meanwhile, the click's box can take longer.
    for after in ["wait-text #out \"clicked 1\"", "wait-change #out"] {
        let failure = run_in(
            dir,
            &format!("{start}click #b\n{after}\ntimeout 0.3\nwait-change #out"),
        )
        .unwrap_err();
        assert_eq!(failure.line, 6, "after {after}");
        assert!(
            failure.message.starts_with("#out didn't change"),
            "{failure}"
        );
    }
}

/// A failed check names its line and what it saw instead.
#[test]
fn failures_name_the_line_and_what_was_seen() {
    let temp = pages(
        "failures",
        &[
            ("one.html", BUTTON),
            (
                "far.html",
                "<!DOCTYPE html><style>body { margin: 0 }</style>\
                 <div style='height: 2000px'></div><p id=far style='height: 3000px'>far</p>",
            ),
        ],
    );
    let dir = temp.path();
    let start = "navigate one.html\nwait-loaded\ntimeout 0.3\n";
    let failure = run_in(dir, &format!("{start}wait-text #out \"clicked 1\"")).unwrap_err();
    assert_eq!(failure.line, 4);
    assert_eq!(
        failure.message,
        "#out never had the text \"clicked 1\"; it had \"not yet\""
    );
    let failure = run_in(dir, &format!("{start}wait-text #none \"x\"")).unwrap_err();
    assert_eq!(failure.message, "nothing matched #none");
    let failure = run_in(dir, &format!("{start}click #none")).unwrap_err();
    assert_eq!(failure.message, "nothing matching #none has a box");
    // Taller than the window: scrolled to, its center is still below it,
    // and no click goes off the page, to nothing.
    let failure = run_in(dir, "navigate far.html\nwait-loaded\nclick #far").unwrap_err();
    assert_eq!(failure.line, 3);
    assert!(
        failure.message.starts_with("the center of #far, ("),
        "{failure}"
    );
    let failure = run_in(dir, &format!("{start}wait-change #out")).unwrap_err();
    assert!(
        failure.message.starts_with("#out didn't change"),
        "{failure}"
    );
    // The capture with the default timeout: with the other tests' pages
    // loading meanwhile, the first frame can take longer than the short one.
    let failure = run_in(
        dir,
        "navigate one.html\nwait-loaded\ncapture a\ntimeout 0.3\nexpect-differs a",
    )
    .unwrap_err();
    assert_eq!(
        (failure.line, failure.message.as_str()),
        (5, "the window still looks as it did at \"a\"")
    );
    let failure = run_in(dir, &format!("{start}expect-differs b")).unwrap_err();
    assert_eq!(failure.message, "nothing was captured as \"b\"");
}

/// A click at an element below the window scrolls it into view first, as
/// WebDriver's does; in view, it doesn't scroll again.
#[test]
fn a_click_scrolls_its_element_into_view() {
    let far = BUTTON.replace("<span id=b", "<div style='height: 2000px'></div><span id=b");
    let temp = pages("click-scrolls", &[("far.html", &far)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate far.html\nwait-loaded\nclick #b\nwait-text #out \"clicked 1\"\n\
         click #b\nwait-text #out \"clicked 2\"",
    )
    .unwrap();
}

/// The pixels of a screenshot, RGBA, and its width.
fn screenshot(dir: &Path, name: &str) -> (Vec<u8>, u32) {
    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(dir.join("out").join(format!("{name}.png"))).unwrap(),
    ));
    let mut reader = decoder.read_info().unwrap();
    let mut pixels = vec![0; reader.output_buffer_size().unwrap()];
    let info = reader.next_frame(&mut pixels).unwrap();
    pixels.truncate(info.buffer_size());
    (pixels, info.width)
}

/// `scroll-to` scrolls an element below the window into view, and what is
/// captured after it shows it; one in view already stays where it is.
#[test]
fn scroll_to_brings_an_element_into_view() {
    let page = "<!DOCTYPE html><style>html, body { margin: 0 } div { height: 100px }</style>\
        <div style='background: red'></div><div id=near style='background: lime'></div>\
        <div style='height: 2000px'></div>\
        <div id=far style='height: 2000px; background: blue'></div>";
    let temp = pages("scroll-to", &[("page.html", page)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate page.html\nwait-loaded\nscreenshot top\nscroll-to #near\nscreenshot near\n\
         scroll-to #far\nscreenshot far",
    )
    .unwrap();
    let (top, width) = screenshot(dir, "top");
    assert_eq!(screenshot(dir, "near").0, top, "#near was in view");
    // The bottom row of the window: the spacer, then #far.
    let bottom = |pixels: &[u8]| {
        let i = (pixels.len() / 4 - width as usize / 2) * 4;
        pixels[i..i + 3].to_vec()
    };
    assert_eq!(bottom(&top), [255, 255, 255]);
    assert_eq!(bottom(&screenshot(dir, "far").0), [0, 0, 255]);
}

/// `scroll-to` waits for its element to have a box, as `click` does.
#[test]
fn scroll_to_waits_for_its_element() {
    let page = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
        <div style='height: 2000px'></div><script>setTimeout(() => {\
        const late = document.createElement('div'); late.id = 'late';\
        late.setAttribute('style', 'height: 2000px; background: blue');\
        document.body.appendChild(late); }, 300);</script>";
    let temp = pages("scroll-to-late", &[("page.html", page)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate page.html\nwait-loaded\nscroll-to #late\nscreenshot late",
    )
    .unwrap();
    let (pixels, width) = screenshot(dir, "late");
    let i = (pixels.len() / 4 - width as usize / 2) * 4;
    assert_eq!(pixels[i..i + 3], [0, 0, 255]);
}

/// Run from a file, relative paths are the file's; parse errors name their
/// line.
#[test]
fn scenario_files() {
    let temp = pages(
        "files",
        &[
            ("one.html", BUTTON),
            (
                "good.txt",
                "navigate one.html\nwait-loaded\nwait-text #out \"not yet\"",
            ),
            ("bad.txt", "navigate one.html\nfly"),
        ],
    );
    let dir = temp.path();
    windowless::run_file(&dir.join("good.txt"), None, false, &options()).unwrap();
    let failure = windowless::run_file(&dir.join("bad.txt"), None, false, &options()).unwrap_err();
    assert_eq!(failure.to_string(), "line 2: unknown command `fly`");
}

/// An element that appears later is clicked once it has a box.
#[test]
fn a_click_waits_for_its_element() {
    let late = "<!DOCTYPE html><p id=out>waiting</p><script>setTimeout(() => {\
        const b = document.createElement('p');\
        b.setAttribute('id', 'late');\
        b.textContent = 'late';\
        b.addEventListener('click', () => document.getElementById('out').textContent = 'late clicked');\
        document.body.appendChild(b);\
        }, 300);</script>";
    let temp = pages("late", &[("late.html", late)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate late.html\nwait-loaded\nclick #late\nwait-text #out \"late clicked\"",
    )
    .unwrap();
}

/// Modifiers are held for their key only. A key with Ctrl is a shortcut and
/// doesn't reach the page, so Ctrl+End doesn't scroll; the End after it
/// does.
#[test]
fn modifiers_are_held_for_their_key() {
    // Stripes of different heights, so every scroll position looks different.
    let stripes: String = (1..=60)
        .map(|i| {
            format!(
                "<div style='height: {}px; background: {}'></div>",
                20 + i,
                ["red", "blue", "white"][i % 3]
            )
        })
        .collect();
    let tall = format!("<!DOCTYPE html><style>html, body {{ margin: 0 }}</style>{stripes}");
    let temp = pages("modifiers", &[("tall.html", &tall)]);
    let dir = temp.path();
    let start = "navigate tall.html\nwait-loaded\ncapture top\nkey ctrl+End\n";
    let failure = run_in(dir, &format!("{start}timeout 0.5\nexpect-differs top")).unwrap_err();
    assert_eq!(
        failure.message,
        "the window still looks as it did at \"top\""
    );
    run_in(dir, &format!("{start}key End\nexpect-differs top")).unwrap();
}

/// No clipboard: these tests don't copy.
struct NoClipboard;

impl Clipboard for NoClipboard {
    fn read(&mut self) -> Option<String> {
        None
    }
    fn write(&mut self, _: &str) -> bool {
        false
    }
}

/// A browser window, what its tabs tell the embedder, and what Viz tells
/// its own UI's sink.
type Browser = (
    BrowserWindow,
    Receiver<(Option<TabId>, browser::ContentsEvent)>,
    Receiver<UiFrameSinkEvent>,
);

/// A browser window without the platform's, for the tests that drive its
/// session themselves.
fn browser() -> Browser {
    browser_at(1.0)
}

/// [`browser`], 400×300 physical px at `scale`, Viz in a GPU process of
/// its own as in [`options`].
fn browser_at(scale: f32) -> Browser {
    browser_with(scale, Some(machopo(false)))
}

/// machopo, which is started as the GPU process, falling back or not.
fn machopo(falls_back: bool) -> shell::GpuProcess {
    shell::GpuProcess {
        executable: PathBuf::from(env!("CARGO_BIN_EXE_machopo")),
        falls_back,
    }
}

/// [`browser_at`], Viz a GPU process of its own as `gpu_process` says if
/// it is given, else threads of this process.
fn browser_with(scale: f32, gpu_process: Option<shell::GpuProcess>) -> Browser {
    let size = Size::new(400, 300);
    let (host_tx, host_rx) = unbounded();
    let (browser, ui_frame_sink) = windowless::start(
        browser_window::Options {
            test_fonts: true,
            automation: true,
            ..Default::default()
        },
        size,
        scale,
        gpu_process,
        Box::new(NoClipboard),
        Box::new(move |tab, msg| {
            let _ = host_tx.send((tab, msg));
        }),
    )
    .unwrap();
    (browser, host_rx, ui_frame_sink)
}

fn command(id: i32, method: Method) -> Command {
    Command {
        id,
        session_id: None,
        method,
    }
}

/// Command `id`'s answer, if the outbox has had it; what is before it is
/// passed over.
fn answer(messages: &Receiver<Message>, id: i32) -> Option<Result<serde_json::Value, String>> {
    messages.try_iter().find_map(|message| match message {
        Message::Response(response) if response.id == id => {
            Some(response.result.map_err(|error| error.message))
        }
        _ => None,
    })
}

/// Whether the outbox has had command `id`'s answer, which succeeded.
fn answered(messages: &Receiver<Message>, id: i32) -> bool {
    messages.try_iter().any(|message| match message {
        Message::Response(response) if response.id == id => {
            assert!(response.result.is_ok(), "{response:?}");
            true
        }
        _ => false,
    })
}

/// `Machopo.waitForLoad` is answered once the navigation's `DidFinishLoad` has
/// come, and at once for one that has.
#[test]
fn waiting_for_a_load_waits_for_did_finish_load() {
    let temp = pages("load", &[("one.html", BUTTON)]);
    let dir = temp.path();
    let (mut browser, host_rx, _ui_frame_sink) = browser();
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let url = shell::to_url(&dir.join("one.html").to_string_lossy());
    let navigate = Method::MachopoNavigateFromAddressBar(Navigate { url });
    assert!(
        session
            .command(command(1, navigate), &mut browser)
            .is_none()
    );
    assert!(answered(&messages, 1));
    assert!(
        session
            .command(command(2, Method::MachopoWaitForLoad), &mut browser)
            .is_none()
    );
    loop {
        // Nothing answers it but `DidFinishLoad`, which the session hasn't had.
        assert!(!answered(&messages, 2));
        let (tab, event) = host_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        let mut finished = false;
        for (tab, msg) in browser.on_contents_event(tab, event).unwrap() {
            session.on_renderer_message(tab, &msg, &mut browser);
            if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                finished = true;
            }
        }
        if finished {
            break;
        }
    }
    assert!(answered(&messages, 2));
    session.command(command(3, Method::MachopoWaitForLoad), &mut browser);
    assert!(answered(&messages, 3));
    browser.shutdown();
}

/// `primary` is Cmd with macOS's shortcuts and Ctrl with the others':
/// either way it takes the address field.
#[test]
fn primary_is_the_platforms_shortcut_key() {
    let temp = pages(
        "primary",
        &[
            ("one.html", BUTTON),
            ("two.html", "<!DOCTYPE html><p id=where>page two</p>"),
        ],
    );
    let dir = temp.path();
    let two = shell::to_url(&dir.join("two.html").to_string_lossy());
    let scenario = format!(
        "navigate one.html\nwait-loaded\nkey primary+l\ntype \"{two}\"\nkey Enter\n\
         wait-text #where \"page two\""
    );
    run_with(dir, &scenario, true).unwrap();
    run_with(dir, &scenario, false).unwrap();
}

/// A `platform` block's steps run only with that platform's shortcuts.
#[test]
fn platform_blocks() {
    let temp = pages("platform", &[("one.html", BUTTON)]);
    let dir = temp.path();
    let scenario = "navigate one.html\nwait-loaded\ntimeout 0.3\n\
        platform mac\nwait-text #out \"mac\"\n\
        platform other\nwait-text #out \"other\"\n\
        platform all\nwait-text #out \"not yet\"";
    assert_eq!(run_with(dir, scenario, true).unwrap_err().line, 5);
    assert_eq!(run_with(dir, scenario, false).unwrap_err().line, 7);
    let without_all = scenario.replace("wait-text #out \"not yet\"", "wait-text #out \"all\"");
    let blocks_only = "navigate one.html\nwait-loaded\nplatform mac\nplatform other\nplatform all\nwait-text #out \"not yet\"";
    run_with(dir, blocks_only, true).unwrap();
    assert_eq!(run_with(dir, &without_all, true).unwrap_err().line, 5);
}

/// `wait-busy` waits until script keeps the main thread busy; a page that
/// never is fails it.
#[test]
fn waiting_until_the_page_is_busy() {
    let busy = "<!DOCTYPE html><style>#b { display: block; height: 40px; background: blue }</style>\
        <span id=b onclick='busy()'></span><p id=out>idle</p><script>function busy() {\
        const end = Date.now() + 1500; while (Date.now() < end) {}\
        document.getElementById('out').textContent = 'done'; }</script>";
    let temp = pages("busy", &[("busy.html", busy)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate busy.html\nwait-loaded\nclick #b\nwait-busy\nwait-text #out \"done\"",
    )
    .unwrap();
    let failure = run_in(
        dir,
        "navigate busy.html\nwait-loaded\ntimeout 0.5\nwait-busy",
    )
    .unwrap_err();
    assert_eq!(failure.message, "the page never got busy");
    // While it is busy, a frame showing the page waits for the main thread;
    // `now` takes the next drawn.
    let busy = "navigate busy.html
wait-loaded
click #b
wait-busy
timeout 0.5
";
    run_in(
        dir,
        &format!(
            "{busy}capture first now
screenshot shot now"
        ),
    )
    .unwrap();
    // Without `now`, the frame that shows the click's change: the click
    // isn't handled yet.
    let failure = run_in(dir, &format!("{busy}capture first")).unwrap_err();
    assert_eq!(
        failure.message,
        "the page hasn't handled the input given it, so no frame shows it: is it busy (then add `now`)?"
    );
}

#[test]
fn the_scenario_sets_the_windows_size() {
    let temp = pages("size", &[("one.html", BUTTON)]);
    let dir = temp.path();
    run_in(
        dir,
        "window size=320x240 scale=1.5\nnavigate one.html\nwait-loaded\nscreenshot sized",
    )
    .unwrap();
    let decoder = png::Decoder::new(std::io::BufReader::new(
        std::fs::File::open(dir.join("out").join("sized.png")).unwrap(),
    ));
    let info = decoder.read_info().unwrap();
    assert_eq!((info.info().width, info.info().height), (480, 360));
}

/// A click right after a change that moves its element goes where the
/// element is now: the next element is looked for once the renderer has
/// handled the click that changed the page, with the frame that shows the
/// change. Before that wait, a frame drawn between looking for the target
/// and clicking it sent some clicks to the line added above it (most runs
/// of `windowless`, though seldom this test alone).
#[test]
fn a_click_follows_an_element_a_change_just_moved() {
    let page = "<!DOCTYPE html><style>html, body { margin: 0 } p { margin: 0; height: 30px }</style>\
        <p id=grow onclick='grow()'>grow</p><div id=lines></div>\
        <p id=target onclick='hit()'>target</p><p id=out>none</p><script>\
        function grow() { const p = document.createElement('p'); p.textContent = 'line';\
        document.getElementById('lines').appendChild(p); }\
        let hits = 0; function hit() { document.getElementById('out').textContent = String(++hits); }\
        requestAnimationFrame(function frame() { requestAnimationFrame(frame); });</script>";
    let temp = pages("moved", &[("moved.html", page)]);
    let dir = temp.path();
    // Tall enough for the target after the last line added.
    let mut scenario = String::from("window size=800x1400\nnavigate moved.html\nwait-loaded\n");
    // Each click moves the target down by its own height: a click at its
    // old place lands on the line added above it. The animation keeps main
    // frames coming, so one may be drawn between the target's box being
    // asked for and the click.
    for _ in 0..40 {
        scenario.push_str("click #grow\nclick #target\n");
    }
    scenario.push_str("timeout 1\nwait-text #out \"40\"");
    run_in(dir, &scenario).unwrap();
}

/// What is asked about the page waits for the input given it to be
/// handled: while a click's listener keeps the page busy, looking for an
/// element times out on that, not on an unanswered query.
#[test]
fn a_query_waits_for_the_input_given() {
    let busy = "<!DOCTYPE html><style>#b { display: block; height: 40px; background: blue }</style>\
        <span id=b onclick='busy()'></span><p id=out>idle</p><script>function busy() {\
        const end = Date.now() + 1500; while (Date.now() < end) {}\
        document.getElementById('out').textContent = 'done'; }</script>";
    let temp = pages("input-handled", &[("busy.html", busy)]);
    let dir = temp.path();
    let failure = run_in(
        dir,
        "navigate busy.html\nwait-loaded\nclick #b\ntimeout 0.3\nwait-text #out \"done\"",
    )
    .unwrap_err();
    assert_eq!(
        failure.message,
        "the page hasn't handled the input given it: is it busy?"
    );
    // Once it has, the query sees what the listener did.
    run_in(
        dir,
        "navigate busy.html\nwait-loaded\nclick #b\nwait-text #out \"done\"",
    )
    .unwrap();
}

/// Each tab's loads are its own: waiting for the shown tab's isn't
/// answered by another tab's, and another tab's renderer going leaves the
/// wait alone.
#[test]
fn waiting_for_a_load_waits_for_the_shown_tabs() {
    let temp = pages("tab-loads", &[("one.html", BUTTON)]);
    let dir = temp.path();
    let (mut browser, host_rx, _ui_frame_sink) = browser();
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let until_loaded = |browser: &mut BrowserWindow, session: &mut AutomationSession, of: TabId| loop {
        let (tab, event) = host_rx.recv_timeout(Duration::from_secs(30)).unwrap();
        for (tab, msg) in browser.on_contents_event(tab, event).unwrap() {
            session.on_renderer_message(tab, &msg, browser);
            if tab == of && matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                return;
            }
        }
    };
    // The first tab's second navigation has loaded.
    let url = shell::to_url(&dir.join("one.html").to_string_lossy());
    for id in 1..=2 {
        let navigate = Method::MachopoNavigateFromAddressBar(Navigate { url: url.clone() });
        session.command(command(id, navigate), &mut browser);
        until_loaded(&mut browser, &mut session, TabId(0));
    }
    // A new tab's first hasn't.
    browser.view_mut().run(browser_view::Command::NewTab);
    session.command(command(3, Method::MachopoWaitForLoad), &mut browser);
    assert!(!answered(&messages, 3));
    // Another tab's load, however late a navigation, is another tab's.
    let other = RendererHostMsg::DidFinishLoad {
        navigation_id: 99,
        failed_subresources: protocol::FailedSubresourceList::new(),
        reftest_wait: false,
    };
    session.on_renderer_message(TabId(0), &other, &mut browser);
    assert!(!answered(&messages, 3));
    session.on_renderer_message(TabId(0), &RendererHostMsg::RendererGone, &mut browser);
    assert!(!answered(&messages, 3));
    until_loaded(&mut browser, &mut session, TabId(1));
    assert!(answered(&messages, 3));
    browser.shutdown();
}

/// The window's bounds are CSS px, as `Browser.Bounds` are: at 2x, the
/// 400×300 physical px window is 200×150; a size not given stays.
#[test]
fn the_windows_bounds_are_css_px() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser_at(2.0);
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let window = Method::BrowserGetWindowForTarget(GetTargetInfo::default());
    session.command(command(1, window), &mut browser);
    let bounds = answer(&messages, 1).unwrap().unwrap()["bounds"].clone();
    assert_eq!(
        (bounds["width"].as_u64(), bounds["height"].as_u64()),
        (Some(200), Some(150))
    );
    let set = Method::BrowserSetWindowBounds(SetWindowBounds {
        window_id: 1,
        bounds: Bounds {
            width: Some(100),
            ..Bounds::default()
        },
    });
    let (input, _) = session.command(command(2, set), &mut browser).unwrap();
    assert_eq!(
        input,
        Input::SetBounds {
            window_state: None,
            origin: None,
            width: Some(100.0),
            height: Some(150.0),
        }
    );
    // Only one coordinate: the other stays where the window is.
    browser.view_mut().move_to(PointF::new(10.0, 20.0));
    let set = Method::BrowserSetWindowBounds(SetWindowBounds {
        window_id: 1,
        bounds: Bounds {
            left: Some(-30),
            ..Bounds::default()
        },
    });
    let (input, _) = session.command(command(3, set), &mut browser).unwrap();
    assert_eq!(
        input,
        Input::SetBounds {
            window_state: None,
            origin: Some(PointF::new(-30.0, 20.0)),
            width: None,
            height: None,
        }
    );
    browser.shutdown();
}

/// CDP `Browser.setWindowBounds` / `Browser.getWindowForTarget` `windowState`
/// handling: rejects `fullscreen` combined with geometry, preserves
/// pre-fullscreen normal bounds across idempotent calls, and restores saved
/// origin/size (with explicit overrides) on `normal` or geometry-only exit.
#[test]
fn cdp_window_state_fullscreen_and_normal_bounds_roundtrip() {
    use gfx::{RectF, SizeF};
    use protocol::automation::WindowState;
    use protocol::renderer::ScreenInfo;

    let (mut browser, _host_rx, _ui_frame_sink) = browser_at(2.0);
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);

    browser.view_mut().move_to(PointF::new(15.0, 25.0));
    browser.view_mut().set_screen_info(Some(ScreenInfo {
        rect: RectF::new(0.0, 0.0, 1280.0, 720.0),
        color_depth: 24,
    }));

    // Starts in `normal` windowState.
    let get = || Method::BrowserGetWindowForTarget(GetTargetInfo::default());
    session.command(command(1, get()), &mut browser);
    let bounds = answer(&messages, 1).unwrap().unwrap()["bounds"].clone();
    assert_eq!(bounds["windowState"], "normal");

    // Empty `{}` while normal answers immediately with no Input emitted.
    let empty = Method::BrowserSetWindowBounds(SetWindowBounds {
        window_id: 1,
        bounds: Bounds::default(),
    });
    assert!(session.command(command(2, empty), &mut browser).is_none());
    assert!(answer(&messages, 2).unwrap().is_ok());

    // `fullscreen` combined with any geometry is rejected with INVALID_PARAMS.
    for bad in [
        Bounds {
            window_state: Some(WindowState::Fullscreen),
            width: Some(500),
            ..Bounds::default()
        },
        Bounds {
            window_state: Some(WindowState::Fullscreen),
            left: Some(10),
            ..Bounds::default()
        },
    ] {
        let req = Method::BrowserSetWindowBounds(SetWindowBounds {
            window_id: 1,
            bounds: bad,
        });
        assert!(session.command(command(3, req), &mut browser).is_none());
        let err = answer(&messages, 3).unwrap().unwrap_err();
        assert!(err.contains("fullscreen"), "unexpected error: {err}");
    }

    // Enter fullscreen: emits Input::SetBounds with window_state: Fullscreen.
    let enter = Method::BrowserSetWindowBounds(SetWindowBounds {
        window_id: 1,
        bounds: Bounds {
            window_state: Some(WindowState::Fullscreen),
            ..Bounds::default()
        },
    });
    let (input, _) = session.command(command(4, enter), &mut browser).unwrap();
    assert_eq!(
        input,
        Input::SetBounds {
            window_state: Some(WindowState::Fullscreen),
            origin: None,
            width: None,
            height: None,
        }
    );

    // Entering browser fullscreen saves pre-fullscreen bounds; resizing to
    // monitor and re-entering fullscreen keeps the original saved bounds.
    browser.view_mut().set_browser_fullscreen(true);
    assert_eq!(
        browser.view().saved_normal_bounds(),
        Some((PointF::new(15.0, 25.0), SizeF::new(200.0, 150.0)))
    );
    browser.view_mut().move_to(PointF::new(0.0, 0.0));
    browser.resize(Size::new(2560, 1440), 2.0);
    browser.view_mut().set_browser_fullscreen(true);
    assert_eq!(
        browser.view().saved_normal_bounds(),
        Some((PointF::new(15.0, 25.0), SizeF::new(200.0, 150.0)))
    );

    session.command(command(5, get()), &mut browser);
    let bounds = answer(&messages, 5).unwrap().unwrap()["bounds"].clone();
    assert_eq!(bounds["windowState"], "fullscreen");

    // Geometry-only while fullscreen exits fullscreen and uses saved normal
    // height (150), NOT monitor height (720).
    let partial_w = Method::BrowserSetWindowBounds(SetWindowBounds {
        window_id: 1,
        bounds: Bounds {
            width: Some(500),
            ..Bounds::default()
        },
    });
    let (input, _) = session
        .command(command(6, partial_w), &mut browser)
        .unwrap();
    assert_eq!(
        input,
        Input::SetBounds {
            window_state: Some(WindowState::Normal),
            origin: None,
            width: Some(500.0),
            height: Some(150.0),
        }
    );

    // Partial origin while fullscreen falls back to saved normal top (25), NOT 0.
    let partial_x = Method::BrowserSetWindowBounds(SetWindowBounds {
        window_id: 1,
        bounds: Bounds {
            left: Some(40),
            ..Bounds::default()
        },
    });
    let (input, _) = session
        .command(command(7, partial_x), &mut browser)
        .unwrap();
    assert_eq!(
        input,
        Input::SetBounds {
            window_state: Some(WindowState::Normal),
            origin: Some(PointF::new(40.0, 25.0)),
            width: None,
            height: None,
        }
    );

    // Explicit `windowState: "normal"` restores saved bounds and clears flag.
    let exit = Method::BrowserSetWindowBounds(SetWindowBounds {
        window_id: 1,
        bounds: Bounds {
            window_state: Some(WindowState::Normal),
            ..Bounds::default()
        },
    });
    let (input, _) = session.command(command(8, exit), &mut browser).unwrap();
    assert_eq!(
        input,
        Input::SetBounds {
            window_state: Some(WindowState::Normal),
            origin: None,
            width: None,
            height: None,
        }
    );
    let saved = browser.view_mut().exit_all_fullscreen();
    assert_eq!(
        saved,
        Some((PointF::new(15.0, 25.0), SizeF::new(200.0, 150.0)))
    );
    assert!(!browser.view().wants_window_fullscreen());
    assert!(browser.view().saved_normal_bounds().is_none());
    browser.shutdown();
}

/// What waits for the shown tab's renderer fails once it has gone: a
/// query, a capture, a scroll waiting for its frame and input waiting to be
/// handled. A load of the browser's navigation on its way waits still: the
/// navigation goes on, to commit in a new renderer.
#[test]
fn a_renderer_gone_fails_what_waits_for_it() {
    let temp = pages("gone", &[("one.html", BUTTON)]);
    let dir = temp.path();
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let url = shell::to_url(&dir.join("one.html").to_string_lossy());
    session.command(
        command(1, Method::MachopoNavigateFromAddressBar(Navigate { url })),
        &mut browser,
    );
    let query = || QueryElement {
        selector: "#b".into(),
        frame: None,
    };
    // None of them answered: the renderer's messages aren't given to the
    // session.
    let waits = [
        Method::MachopoWaitForLoad,
        Method::MachopoQueryElement(query()),
        Method::MachopoCaptureWindow(CaptureWindow { now: false }),
        Method::MachopoScrollIntoViewIfNeeded(query()),
    ];
    for (id, method) in (2..).zip(waits) {
        assert!(session.command(command(id, method), &mut browser).is_none());
    }
    // And a press waiting for the renderer to handle it, as a click from
    // the driver does.
    let attach = Method::TargetAttachToTarget(AttachToTarget {
        target_id: session.target_id(TabId(0)).expect("the tab is seen"),
        flatten: true,
    });
    session.command(command(6, attach), &mut browser);
    let attached = answer(&messages, 6).expect("attached").unwrap();
    let press = Command {
        id: 7,
        session_id: attached["sessionId"].as_str().map(str::to_owned),
        method: Method::InputDispatchMouseEvent(DispatchMouseEvent {
            kind: "mousePressed".into(),
            x: 10.0,
            y: 10.0,
            button: Some("left".into()),
            buttons: 1,
            click_count: 1,
            ..DispatchMouseEvent::default()
        }),
    };
    assert!(session.command(press, &mut browser).is_none());
    let gone = RendererHostMsg::RendererGone;
    session.on_renderer_message(TabId(0), &gone, &mut browser);
    let answers: Vec<_> = messages.try_iter().collect();
    assert!(
        !answers
            .iter()
            .any(|message| matches!(message, Message::Response(response) if response.id == 2)),
        "the load waits: {answers:?}"
    );
    for id in [3, 4, 5, 7] {
        let answered = answers.iter().find_map(|message| match message {
            Message::Response(response) if response.id == id => Some(&response.result),
            _ => None,
        });
        let error = answered.unwrap_or_else(|| panic!("{id} wasn't answered: {answers:?}"));
        assert_eq!(
            error.as_ref().unwrap_err().message,
            "the tab's renderer has gone"
        );
    }
    browser.shutdown();
}

/// Closing a tab fails its pending waits (both forwarded CDP commands and
/// automation waits) with `Inspected target navigated or closed` directly on
/// tab removal, without relying on a late `RendererGone`.
#[test]
fn closing_a_tab_fails_its_pending_waits() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    browser.view_mut().run(browser_view::Command::NewTab);
    let closed_tab = browser.view().web_contents().tab();
    assert!(
        session
            .command(command(1, Method::MachopoWaitForLoad), &mut browser)
            .is_none()
    );
    let target_id = session.target_id(closed_tab).expect("the new tab is seen");
    let attach = Method::TargetAttachToTarget(AttachToTarget {
        target_id: target_id.clone(),
        flatten: true,
    });
    session.command(command(2, attach), &mut browser);
    let attached = answer(&messages, 2).expect("attached").unwrap();
    let session_id = attached["sessionId"].as_str().map(str::to_owned);
    let eval = Command {
        id: 3,
        session_id: session_id.clone(),
        method: Method::Other {
            name: "Runtime.evaluate".into(),
            params: serde_json::json!({ "expression": "1 + 1" }),
        },
    };
    assert!(session.command(eval, &mut browser).is_none());
    // Close the tab from the UI side without delivering any `RendererGone`.
    assert!(browser.view_mut().close(closed_tab));
    session.sync(&mut browser);
    let answers: Vec<_> = messages.try_iter().collect();
    for id in [1, 3] {
        let answered = answers.iter().find_map(|message| match message {
            Message::Response(response) if response.id == id => Some(&response.result),
            _ => None,
        });
        let error = answered.unwrap_or_else(|| panic!("{id} wasn't answered: {answers:?}"));
        assert_eq!(
            error.as_ref().unwrap_err().message,
            "Inspected target navigated or closed"
        );
    }
    browser.shutdown();
}

/// A runner sends what it came to, then its commands' channel closes:
/// both may be there when `drive` looks, and what it came to wins.
#[test]
fn what_the_runner_came_to_wins_over_its_channel_closing() {
    let (mut browser, host_rx, ui_frame_sink) = browser();
    let (outbox, _messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    // `select!` picks among what is ready at random.
    for _ in 0..20 {
        let (_, commands) = unbounded();
        let (done_tx, done) = unbounded();
        done_tx.send("came to").unwrap();
        let ended = windowless::drive(
            &mut browser,
            &mut session,
            &host_rx,
            &ui_frame_sink,
            &commands,
            &crossbeam_channel::never(),
            &done,
            1.0,
        );
        assert!(matches!(ended, windowless::Ended::Done(Some("came to"))));
    }
    browser.shutdown();
}

/// Viz that can't draw ends the run with its error, as closing does.
#[test]
fn viz_that_cant_draw_ends_the_run() {
    let (mut browser, _host_rx, ui_frame_sink) = browser();
    let (outbox, _messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let (host_tx, host_rx) = unbounded();
    host_tx
        .send((
            None,
            browser::ContentsEvent::Gpu(browser::GpuHostEvent::GpuFailed("no device".into())),
        ))
        .unwrap();
    // Then nothing more: a run that went on past it ends as the renderers'
    // messages stop.
    drop(host_tx);
    let (_commands_tx, commands) = unbounded();
    let ended = windowless::drive::<()>(
        &mut browser,
        &mut session,
        &host_rx,
        &ui_frame_sink,
        &commands,
        &crossbeam_channel::never(),
        &crossbeam_channel::never(),
        1.0,
    );
    assert!(matches!(ended, windowless::Ended::GpuFailed(error) if error == "no device"));
    browser.shutdown();
}

/// A copy still waiting as the browser shuts down gets none then, not
/// when the browser goes: machopo may end at once, and what the callback
/// holds (an automation reply, the pipe's writer waiting on it) is let go.
#[test]
fn a_copy_waiting_at_shutdown_gets_none() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    let answered = Rc::new(Cell::new(None));
    let into = Rc::clone(&answered);
    browser.request_copy_of_output(move |copy| into.set(Some(copy.is_none())));
    assert_eq!(answered.get(), None);
    browser.shutdown();
    assert_eq!(answered.get(), Some(true));
}

/// Shut down, the window's Viz has ended (what it drew is finished, its
/// GPU device let go): nothing reads what is sent it.
#[test]
fn viz_has_ended_once_the_browser_is_shut_down() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    browser.shutdown();
    assert!(
        browser
            .viz()
            .send(VizMsg::Display(DisplayMsg::ForceRedraw))
            .is_err()
    );
}

/// A remote debugging client of a window a person uses (no driver): the
/// browser's methods are there, the `Machopo` domain isn't; one that has gone
/// takes its sessions with it.
#[test]
fn without_a_driver_there_is_no_machopo_domain() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    let mut session = AutomationSession::for_remote_debugging(&browser);
    let connect = |session: &mut AutomationSession, browser: &mut BrowserWindow| {
        let (outbox, messages) = unbounded::<Message>();
        let (accepted, client) = unbounded::<Option<ClientId>>();
        session.client_event(
            ClientEvent::Connect {
                outbox: Outbox::from(outbox),
                page: None,
                accepted: Box::new(move |client| accepted.send(client).unwrap()),
            },
            browser,
        );
        (client.recv().unwrap().expect("connected"), messages)
    };
    let (client, messages) = connect(&mut session, &mut browser);
    let send =
        |session: &mut AutomationSession, browser: &mut BrowserWindow, client, id, method| {
            session.client_event(
                ClientEvent::Command(client, Ok(command(id, method))),
                browser,
            );
        };
    send(
        &mut session,
        &mut browser,
        client,
        1,
        Method::MachopoGetTitle,
    );
    let refused = messages.try_iter().find_map(|message| match message {
        Message::Response(response) if response.id == 1 => Some(response.result),
        _ => None,
    });
    assert_eq!(
        refused.expect("answered").unwrap_err().code,
        protocol::automation::METHOD_NOT_FOUND
    );
    send(
        &mut session,
        &mut browser,
        client,
        2,
        Method::BrowserGetVersion,
    );
    let version = answer(&messages, 2).expect("answered").unwrap();
    assert!(
        version["product"]
            .as_str()
            .unwrap()
            .starts_with("Headlessmachopo/")
    );

    let attach = Method::TargetAttachToTarget(AttachToTarget {
        target_id: session.target_id(TabId(0)).expect("the tab is seen"),
        flatten: true,
    });
    send(&mut session, &mut browser, client, 3, attach);
    let attached = answer(&messages, 3).expect("answered").unwrap();
    let id = attached["sessionId"].as_str().unwrap().to_owned();
    session.client_event(ClientEvent::Disconnect(client), &mut browser);
    // The same session id, from another client, is no session.
    let (other, others) = connect(&mut session, &mut browser);
    let enable = Command {
        id: 4,
        session_id: Some(id),
        method: Method::PageEnable,
    };
    session.client_event(ClientEvent::Command(other, Ok(enable)), &mut browser);
    let refused = others.try_iter().find_map(|message| match message {
        Message::Response(response) if response.id == 4 => Some(response.result),
        _ => None,
    });
    assert_eq!(
        refused.expect("answered").unwrap_err().code,
        protocol::automation::SESSION_NOT_FOUND
    );
    // Nor is the tab attached any more.
    session.client_event(
        ClientEvent::Command(other, Ok(command(5, Method::TargetGetTargets))),
        &mut browser,
    );
    let targets = answer(&others, 5).expect("answered").unwrap();
    assert_eq!(targets["targetInfos"][0]["attached"], false);
    browser.shutdown();
}

/// A page's DevTools message from a renderer reaches the session's client
/// as it is, with the session's id; one for a session of another tab, one
/// that isn't a JSON object, and one over the limit are dropped (a
/// renderer is not to be trusted).
#[test]
fn a_renderers_devtools_messages_are_checked() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let attach = Method::TargetAttachToTarget(AttachToTarget {
        target_id: session.target_id(TabId(0)).expect("the tab is seen"),
        flatten: true,
    });
    session.command(command(1, attach), &mut browser);
    let id = answer(&messages, 1).expect("answered").unwrap()["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let mut from = |session: &mut AutomationSession, tab, message: String| {
        session.on_renderer_message(
            tab,
            &RendererHostMsg::DevToolsMessage {
                session: id.clone(),
                message,
            },
            &mut browser,
        );
    };
    from(
        &mut session,
        TabId(0),
        r#"{"id": 2, "result": {"x": 1}}"#.to_owned(),
    );
    let passed = messages.try_iter().collect::<Vec<_>>();
    assert_eq!(passed.len(), 1, "{passed:?}");
    let Message::Raw { session_id, object } = &passed[0] else {
        panic!("{passed:?}");
    };
    assert_eq!(session_id.as_deref(), Some(id.as_str()));
    assert_eq!(object["result"]["x"], 1);
    // Another tab's renderer, not JSON, too long.
    from(
        &mut session,
        TabId(1),
        r#"{"id": 3, "result": {}}"#.to_owned(),
    );
    from(&mut session, TabId(0), "[3]".to_owned());
    let mut huge = String::from(r#"{"id": 4, "result": ""#);
    huge.push_str(&"x".repeat(256 << 20));
    huge.push_str(r#""}"#);
    from(&mut session, TabId(0), huge);
    assert!(messages.try_iter().next().is_none());
    browser.shutdown();
}

/// A shadow tree's `<link>` is loaded and applies to its tree.
#[test]
fn a_shadow_trees_link_loads() {
    let page = "<!DOCTYPE html><div id=host></div><p id=out>loading</p><script>\
        const root = document.getElementById('host').attachShadow({ mode: 'open' });\
        const link = document.createElement('link');\
        link.setAttribute('rel', 'stylesheet');\
        link.setAttribute('href', 'shadow.css');\
        root.appendChild(link);\
        const box = document.createElement('div');\
        root.appendChild(box);\
        window.addEventListener('load', () => {\
          document.getElementById('out').textContent = `width ${box.offsetWidth}`;\
        });</script>";
    let temp = pages(
        "next-dom-shadow-link",
        &[
            ("page.html", page),
            ("shadow.css", "div { width: 120px; height: 10px }"),
        ],
    );
    let dir = temp.path();
    run_in(
        dir,
        "navigate page.html\nwait-loaded\nwait-text #out \"width 120\"",
    )
    .unwrap();
}

/// On the DOM: a control's UA shadow tree is built before the frame's
/// style, so its content is laid out: an input button as wide as its
/// label, the parser's and one script inserts (a script's geometry asks
/// for the layout, which builds it too).
#[test]
fn a_controls_tree_is_built() {
    let page = "<!DOCTYPE html><input type=submit id=a value='a fairly long label'><p id=out>loading</p><script>\
        const b = document.body.appendChild(document.createElement('input'));\
        b.type = 'submit';\
        b.value = 'another fairly long label';\
        const now = b.offsetWidth;\
        window.addEventListener('load', () => {\
          const a = document.getElementById('a').offsetWidth;\
          document.getElementById('out').textContent = a > 80 && now > 80 ? 'wide' : `narrow ${a} ${now}`;\
        });</script>";
    let temp = pages("next-dom-control-tree", &[("page.html", page)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate page.html\nwait-loaded\nwait-text #out \"wide\"",
    )
    .unwrap();
}

/// On the DOM (`Options::next_dom`): the title the browser shows,
/// and a script's change to it; `scroll-to` an element in view (nothing
/// moves), one in a scroller, one below the window (the screenshots show
/// them) and a click that scrolls its element into view first; the text a
/// wait sees; nothing in a child frame.
#[test]
fn a_scenario() {
    let page = "<!DOCTYPE html><title> one\n page </title>\
        <style>html, body { margin: 0 } div { height: 100px }</style>\
        <div style='opacity: 0.99'><div id=box style='overflow: auto'><div style='height: 1000px'></div>\
        <div id=inner style='background: red'></div></div></div>\
        <div style='height: 200px'></div><div id=near style='background: lime'></div>\
        <div style='height: 1600px'></div>\
        <div id=far style='height: 2000px; background: blue'></div>\
        <div style='height: 2000px'></div>\
        <span id=b style='display: block; width: 100px; height: 40px; background: lime'></span>\
        <p id=out>not yet</p>\
        <script>let clicks = 0; document.getElementById('b').addEventListener('click', () => {\
          document.getElementById('out').textContent = `clicked ${++clicks}`;\
          document.querySelector('title').textContent = 'two';\
        });</script>";
    let temp = pages("next-dom", &[("page.html", page)]);
    let dir = temp.path();
    run_in(
        dir,
        "navigate page.html\nwait-loaded\nwait-title \"one page\"\nscreenshot top\n\
         scroll-to #near\nscreenshot near\nscroll-to #inner\nscreenshot inner\n\
         scroll-to #far\nscreenshot far\nclick #b\nwait-text #out \"clicked 1\"\nwait-title \"two\"",
    )
    .unwrap();
    // The bottom row of the window: the spacer, then #far.
    let bottom = |(pixels, width): (Vec<u8>, u32)| {
        let i = (pixels.len() / 4 - width as usize / 2) * 4;
        pixels[i..i + 3].to_vec()
    };
    let top = screenshot(dir, "top");
    assert_eq!(screenshot(dir, "near").0, top.0, "#near was in view");
    // #inner in its scroller's view, at the top of the window: a scroller
    // in an effect is no layer of its own, and is painted scrolled.
    let red = |(pixels, width): (Vec<u8>, u32)| {
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .skip(width as usize / 2)
            .step_by(width as usize)
            .any(|pixel| pixel[0] > 250 && pixel[1] < 10 && pixel[2] < 10)
    };
    assert!(!red(top.clone()));
    assert!(
        red(screenshot(dir, "inner")),
        "#inner scrolled into its scroller's view"
    );
    assert_eq!(bottom(top), [255, 255, 255]);
    assert_eq!(bottom(screenshot(dir, "far")), [0, 0, 255]);
    // What isn't an iframe has no child frame: nothing is in one.
    let failure = run_in(
        dir,
        "navigate page.html\nwait-loaded\ntimeout 1\nframe #b\nwait-text #out \"not yet\"",
    )
    .unwrap_err();
    assert!(failure.message.contains("#out"), "{failure:?}");
}

/// `window block-popups=on` enables popup blocking in windowless scenarios and
/// `window block-popups=off` keeps unprompted popups allowed.
#[test]
fn window_block_popups_setting_controls_unprompted_popups() {
    let page = "<!DOCTYPE html><title>host</title><p id=out>pending</p><script>\
        const opened = window.open('child.html');\
        document.getElementById('out').textContent = opened ? 'opened' : 'blocked';\
        </script>";
    let child = "<!DOCTYPE html><title>child</title><p id=child>ok</p>";
    let temp = pages(
        "block-popups",
        &[("page.html", page), ("child.html", child)],
    );
    let dir = temp.path();
    run_in(
        dir,
        "window block-popups=on\nnavigate-site a.test page.html\nwait-loaded\n\
         wait-title \"host\"\nwait-text #out \"blocked\"",
    )
    .unwrap();
    run_in(
        dir,
        "window block-popups=off\nnavigate-site a.test page.html\n\
         wait-title \"child\"\nwait-text #child \"ok\"",
    )
    .unwrap();
}

/// A screenshot of what the renderer let go of the request for (its local
/// root went as the request came) fails, as one whose target closed.
#[test]
fn a_screenshot_whose_frame_is_let_go_fails() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let attach = Method::TargetAttachToTarget(AttachToTarget {
        target_id: session.target_id(TabId(0)).expect("the tab is seen"),
        flatten: true,
    });
    session.command(command(1, attach), &mut browser);
    let id = answer(&messages, 1).expect("answered").unwrap()["sessionId"]
        .as_str()
        .unwrap()
        .to_owned();
    let capture = Command {
        id: 2,
        session_id: Some(id),
        method: Method::PageCaptureScreenshot(Default::default()),
    };
    session.command(capture, &mut browser);
    // The session's first visual state: its numbers start at 1. Another's
    // failure is not this one's.
    let failed = |request_id| browser::ContentsEvent::VisualStateFailed { request_id };
    session.on_contents_event(TabId(0), &failed(2), &mut browser);
    assert!(answer(&messages, 2).is_none());
    session.on_contents_event(TabId(0), &failed(1), &mut browser);
    let failed = answer(&messages, 2).expect("answered");
    assert_eq!(failed.unwrap_err(), "Inspected target navigated or closed");
    browser.shutdown();
}

/// A command passed to the renderer is answered once, by the renderer's
/// answer as it is; one its client no longer waits for (its session
/// detached, or it disconnected) by nothing, the renderer's answer
/// included.
#[test]
fn a_command_passed_to_the_renderer_is_answered_once() {
    #[derive(Debug, PartialEq)]
    enum Then {
        Detach,
        Disconnect,
        Wait,
    }
    let (mut browser, host_rx, _ui_frame_sink) = browser();
    let mut session = AutomationSession::new(&browser, Outbox::new(|_| true));
    let target_id = session.target_id(TabId(0)).expect("the tab is seen");
    let evaluate = |id, session_id: &str| Command {
        id,
        session_id: Some(session_id.to_owned()),
        method: Method::Other {
            name: "Runtime.evaluate".into(),
            params: serde_json::json!({ "expression": "1 + 1" }),
        },
    };
    for then in [Then::Detach, Then::Disconnect, Then::Wait] {
        let (outbox, messages) = unbounded::<Message>();
        let (accepted, client) = unbounded::<Option<ClientId>>();
        session.client_event(
            ClientEvent::Connect {
                outbox: Outbox::from(outbox),
                page: None,
                accepted: Box::new(move |client| accepted.send(client).unwrap()),
            },
            &mut browser,
        );
        let client = client.recv().unwrap().expect("connected");
        let attach = Method::TargetAttachToTarget(AttachToTarget {
            target_id: target_id.clone(),
            flatten: true,
        });
        session.client_event(
            ClientEvent::Command(client, Ok(command(1, attach))),
            &mut browser,
        );
        let id = answer(&messages, 1).expect("answered").unwrap()["sessionId"]
            .as_str()
            .unwrap()
            .to_owned();
        session.client_event(
            ClientEvent::Command(client, Ok(evaluate(2, &id))),
            &mut browser,
        );
        match then {
            Then::Detach => {
                let detach =
                    Method::TargetDetachFromTarget(protocol::automation::DetachFromTarget {
                        session_id: Some(id.clone()),
                        target_id: None,
                    });
                session.client_event(
                    ClientEvent::Command(client, Ok(command(3, detach))),
                    &mut browser,
                );
            }
            Then::Disconnect => {
                session.client_event(ClientEvent::Disconnect(client), &mut browser);
            }
            Then::Wait => {}
        }
        // Wait until the renderer sends its evaluation reply on the wire, then
        // pass it through `BrowserView`: a detached or disconnected session's
        // reply must be dropped before reaching `AutomationSession`, while a
        // live session's reply is forwarded once.
        let start = std::time::Instant::now();
        let mut answered = false;
        while !answered {
            assert!(
                start.elapsed() < Duration::from_secs(30),
                "the renderer answers"
            );
            let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(50)) else {
                continue;
            };
            let is_reply = matches!(
                &event,
                browser::ContentsEvent::Renderer {
                    msg: RendererHostMsg::DevToolsMessage { session, message },
                    ..
                } if *session == id && message.contains(r#""id":2"#)
            );
            answered |= is_reply;
            if let Some(tab) = tab
                && !matches!(event, browser::ContentsEvent::Renderer { .. })
            {
                session.on_contents_event(tab, &event, &mut browser);
            }
            for (tab, msg) in browser.on_contents_event(tab, event).unwrap() {
                if is_reply && then != Then::Wait {
                    assert!(
                        !matches!(
                            &msg,
                            RendererHostMsg::DevToolsMessage { session, .. } if *session == id
                        ),
                        "detached session {id} reply must be dropped by BrowserView"
                    );
                }
                session.on_renderer_message(tab, &msg, &mut browser);
            }
        }
        // All the client was told since it attached, at once: a wait for
        // one answer passes over what comes before it.
        let told: Vec<Message> = messages.try_iter().collect();
        if then == Then::Detach {
            assert!(
                told.iter().any(|message| matches!(
                    message,
                    Message::Response(response) if response.id == 3 && response.result.is_ok()
                )),
                "{told:?}"
            );
        }
        let of_evaluate: Vec<&Message> = told
            .iter()
            .filter(|message| match message {
                Message::Response(response) => response.id == 2,
                Message::Raw { object, .. } => object.get("id") == Some(&serde_json::json!(2)),
                _ => false,
            })
            .collect();
        if then == Then::Wait {
            // The renderer's, whatever it says.
            assert!(
                matches!(&of_evaluate[..], [Message::Raw { .. }]),
                "{then:?}: {told:?}"
            );
        } else {
            assert!(of_evaluate.is_empty(), "{then:?}: {told:?}");
        }
    }
    browser.shutdown();
}

/// A WebDriver command its renderer didn't answer fails, saying why: here
/// its answer was longer than a message may be.
#[test]
fn a_webdriver_command_the_renderer_fails_is_answered_so() {
    let (mut browser, _host_rx, _ui_frame_sink) = browser();
    let (outbox, messages) = unbounded();
    let mut session = AutomationSession::new(&browser, outbox);
    let query = Method::MachopoQueryElement(QueryElement {
        selector: "#b".into(),
        frame: None,
    });
    assert!(session.command(command(1, query), &mut browser).is_none());
    // The session's first WebDriver command: its numbers start at 1.
    let (renderer, id) = browser
        .view_mut()
        .contents_mut(TabId(0))
        .unwrap()
        .webdriver_request(1)
        .expect("asked of the renderer");
    let failed = browser::ContentsEvent::Renderer {
        renderer,
        local_root: None,
        msg: RendererHostMsg::RequestFailed {
            id,
            owner: protocol::request::RequestOwner::Ui,
            reason: protocol::request::RequestFailure::ReplyRefused,
        },
    };
    for (tab, msg) in browser.view_mut().on_contents_event(Some(TabId(0)), failed) {
        session.on_renderer_message(tab, &msg, &mut browser);
    }
    session.sync(&mut browser);
    assert_eq!(
        answer(&messages, 1),
        Some(Err("the answer is longer than a message may be".to_owned()))
    );
    browser.shutdown();
}
