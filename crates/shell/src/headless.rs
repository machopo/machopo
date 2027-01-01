//! The full pipeline, headless, for end-to-end tests: a page loaded in a
//! tab of its own, and the frame Viz would have presented read back, drawn
//! on the process's GPU device. Its `BeginFrame`s are virtual, so a page
//! comes out the same on every run (as content_shell's web test mode).

use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use base::memory::{self, Part};
use base::numerics::saturated_cast;
use browser::{
    ClipboardReadAnswer, ContentsEvent, NetworkContextParams, RenderProcessHosts, RendererFlags,
    Route, StoragePartition, WebContents,
};
use crossbeam_channel::{Sender, unbounded};
use gfx::Size;
use protocol::input::InputEvent;
use protocol::renderer::RendererHostMsg;
use protocol::viz::{
    CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, CopyOutputRequestId, CopyOutputResult,
    FrameSinkClient, VizHostMsg, VizMsg,
};
use protocol::{LocalFrameToken, TabId};
use viz::{BeginFrameSource, Display, GpuSharedImages, WgpuRenderer};

/// The first frame that shows a navigation fully loaded.
pub struct Frame {
    /// Physical pixels.
    pub size: Size,
    /// RGBA8, premultiplied, tightly packed.
    pub pixels: Vec<u8>,
    /// The last title the renderer reported, if any.
    pub title: Option<String>,
    /// The URL shown: the one committed, or the one a link to a fragment
    /// changed it to.
    pub url: Option<String>,
    /// Frames Viz drew for the navigation, this one included. More than
    /// one means the page showed before it finished loading; how many it
    /// takes to load depends on when the begin frames come (a main frame
    /// is asked for as each task ends), so a test of what was drawn before
    /// the load reads `first_pixels`.
    pub frames_drawn: usize,
    /// The first frame drawn, as `pixels` (empty if none was): what showed
    /// before anything else did; and how long after the navigation began.
    pub first_pixels: Vec<u8>,
    pub first_drawn_after: Option<Duration>,
    /// The subresources that failed to load (see `DidFinishLoad`).
    pub failed_subresources: Vec<String>,
}

const FRAME_TIMEOUT: Duration = Duration::from_secs(30);

/// Real-time cadence for advancing pending surface activation deadlines in
/// headless mode (matching `VizCompositorThread`'s 60 Hz `BeginFrame` tick so
/// deadlines neither burn in 0 ms virtual loops nor stall forever).
const DEADLINE_TICK_INTERVAL: Duration = Duration::from_micros(16_667);

/// What the headless loop waits on: frames for Viz, and messages from the
/// renderer. They come on two channels; forwarding both into one keeps
/// their order and lets one `recv` wait for either.
enum Event {
    Viz(VizMsg),
    /// From a renderer: the tab's, or one it ended.
    /// Boxed: renderer host messages are much bigger than the other events.
    Host(
        browser::RendererId,
        Option<LocalFrameToken>,
        Box<RendererHostMsg>,
    ),
    /// What a renderer's IO thread found bad.
    Bad(browser::RendererId, browser::BadMessageReason),
    /// A frame's navigation's redirect, response, body's data or end.
    /// Boxed: a navigation's response is much bigger than the other events.
    Navigation(Box<ContentsEvent>),
    /// A `WebContents::request_visual_state` call converged across every live
    /// unthrottled local root and Viz confirmed each participating frame token.
    VisualStateReady {
        request_id: u64,
        frame_token: Option<u64>,
    },
    /// A `WebContents::request_visual_state` call failed: the main local
    /// root's renderer let it go.
    VisualStateFailed {
        request_id: u64,
    },
    /// An input event routed by `WebContents` was acknowledged, coalesced, or
    /// drained on crash/detach/swap.
    InputEventAck {
        frame_token: Option<u64>,
        synthetic: bool,
    },
    /// A `WebContents::request_idle_frame` call settled across every live
    /// unthrottled local root.
    IdleFrameReady {
        frame_token: Option<u64>,
    },
    /// A `WebContents::request_idle_frame` call failed: the main local
    /// root's renderer let it go.
    IdleFrameFailed,
    /// Validated clipboard read from a renderer paste shortcut.
    ReadClipboard(protocol::input::ClipboardToken),
    /// Validated clipboard write from a renderer copy/cut shortcut, and the
    /// origin whose text it is.
    WriteClipboard {
        text: String,
        origin: Option<url::Origin>,
    },
    /// A page's script wrote the clipboard.
    WriteClipboardText {
        request: browser::ClipboardWriteRequest,
        origin: url::Origin,
        text: String,
    },
    /// A page's script wants its text.
    ReadClipboardText(browser::ClipboardRead),
    /// What headless doesn't look at.
    Other,
}

/// Navigates a new tab to `url` and returns the frame Viz draws once the
/// page and its subresources have loaded (`DidFinishLoad`). Each call gets
/// its own renderer (and so its own V8 isolate). `test_fonts`: see
/// `RendererFlags`.
pub fn render(
    url: &str,
    viewport_size: Size,
    device_scale_factor: f32,
    test_fonts: bool,
) -> Result<Frame, String> {
    render_after_input(url, viewport_size, device_scale_factor, test_fonts, &[])
}

/// How many frames a loaded page may take to remove `reftest-wait`: ten
/// seconds of (virtual) animation time.
const MAX_REFTEST_WAIT_FRAMES: u32 = 600;

/// How long, in real time, a loaded page may take to remove
/// `reftest-wait`: WPT's timeout for a reftest (wptrunner's). The frames'
/// limit only counts while the page animates; one that has stopped asking
/// for frames may still remove it from a timer or an event, so it gets
/// this long. (Chromium's web tests likewise time out a test that never
/// finishes, after 6 s in a release build.)
pub const REFTEST_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

/// Like [`render`], with `reftest_wait_timeout` instead of
/// [`REFTEST_WAIT_TIMEOUT`]: for tests of the timeout that don't wait as
/// long.
pub fn render_with_reftest_wait_timeout(
    url: &str,
    viewport_size: Size,
    reftest_wait_timeout: Duration,
) -> Result<Frame, String> {
    drive(
        url,
        viewport_size,
        1.0,
        true,
        &[],
        crate::SCRIPT_ENGINES,
        None,
        REFTEST_WAIT_TIMEOUT.min(reftest_wait_timeout),
        NetworkContextParams::default(),
        None,
        None,
    )
    .map(|(frame, _)| frame)
}

/// Like [`render`], with custom `network` settings and its renderers (the
/// page's, and one for each site of its cross-site `<iframe>`s) started by
/// `launcher`: in-process renderer threads when `None`.
pub fn render_with(
    url: &str,
    viewport_size: Size,
    device_scale_factor: f32,
    test_fonts: bool,
    network: NetworkContextParams,
    launcher: Option<browser::RendererLauncher>,
) -> Result<Frame, String> {
    render_after_input_with(
        url,
        viewport_size,
        device_scale_factor,
        test_fonts,
        &[],
        network,
        launcher,
    )
}

/// Like [`render_after_input`], with custom `network` / `launcher`
/// settings.
pub fn render_after_input_with(
    url: &str,
    viewport_size: Size,
    device_scale_factor: f32,
    test_fonts: bool,
    input: &[InputEvent],
    network: NetworkContextParams,
    launcher: Option<browser::RendererLauncher>,
) -> Result<Frame, String> {
    drive(
        url,
        viewport_size,
        device_scale_factor,
        test_fonts,
        input,
        crate::SCRIPT_ENGINES,
        None,
        REFTEST_WAIT_TIMEOUT,
        network,
        None,
        launcher,
    )
    .map(|(frame, _)| frame)
}

/// Like [`render`], then sends `input` once the page has loaded and drawn,
/// and returns the frame that shows what it did, once the renderer has
/// handled it all (acknowledged every event, after sending what they led
/// to) and run the tasks it left: a frame asked for once the renderer has
/// no task and wants no frame (`RendererMsg::RequestIdleFrame`), or the
/// frame already drawn if none went; if the input started a navigation (a
/// click on a link), one with that page loaded.
pub fn render_after_input(
    url: &str,
    viewport_size: Size,
    device_scale_factor: f32,
    test_fonts: bool,
    input: &[InputEvent],
) -> Result<Frame, String> {
    drive(
        url,
        viewport_size,
        device_scale_factor,
        test_fonts,
        input,
        crate::SCRIPT_ENGINES,
        None,
        REFTEST_WAIT_TIMEOUT,
        NetworkContextParams::default(),
        None,
        None,
    )
    .map(|(frame, _)| frame)
}

/// Navigates a new tab to the test page at `url` and returns what it
/// reported (`testRunner.reportHarnessResults`, through
/// `RendererHostMsg::TestharnessResults`), for an end-to-end test to check.
/// An error if it doesn't come within `deadline`, or the renderer goes.
/// `network` is how the tab's network service reaches the test server.
pub fn run_testharness(
    url: &str,
    deadline: Duration,
    network: NetworkContextParams,
) -> Result<String, String> {
    let (_, results) = drive(
        url,
        Size::new(800, 600),
        1.0,
        true,
        &[],
        crate::SCRIPT_ENGINES,
        Some(deadline),
        REFTEST_WAIT_TIMEOUT,
        network,
        None,
        None,
    )?;
    Ok(results.expect("waited for the results"))
}

/// Like [`run_testharness`], invoking `setup_partition` on the fresh
/// [`StoragePartition`] before the initial navigation starts (used by
/// integration tests to seed browser-owned blob fixtures under `web_tests`).
#[doc(hidden)]
pub fn run_testharness_with_partition(
    url: &str,
    deadline: Duration,
    network: NetworkContextParams,
    launcher: Option<browser::RendererLauncher>,
    setup_partition: impl FnOnce(&StoragePartition),
) -> Result<String, String> {
    run_testharness_in_profile(
        &browser::Profile::in_memory(),
        url,
        deadline,
        network,
        launcher,
        setup_partition,
    )
}

/// Like [`run_testharness_with_partition`], backed by the caller-supplied
/// [`browser::Profile`] so integration tests can reopen disk storage across
/// independent [`StoragePartition`] lifetimes.
#[doc(hidden)]
pub fn run_testharness_in_profile(
    profile: &browser::Profile,
    url: &str,
    deadline: Duration,
    network: NetworkContextParams,
    launcher: Option<browser::RendererLauncher>,
    setup_partition: impl FnOnce(&StoragePartition),
) -> Result<String, String> {
    let (_, results) = drive_with_partition(
        profile,
        url,
        Size::new(800, 600),
        1.0,
        true,
        &[],
        crate::SCRIPT_ENGINES,
        Some(deadline),
        REFTEST_WAIT_TIMEOUT,
        network,
        None,
        launcher,
        setup_partition,
    )?;
    Ok(results.expect("waited for the results"))
}

/// What [`run_testharness`] fails with when no results came by the
/// deadline: a test that timed out.
pub const NO_TESTHARNESS_RESULTS: &str = "no testharness.js results before the deadline";

/// Like [`run_testharness`] (at `viewport_size`), with `input` sent once
/// the page has loaded and drawn, as [`render_after_input`] sends it: for
/// what the renderer does after the input's frames, which that doesn't
/// wait for.
pub fn run_testharness_after_input(
    url: &str,
    viewport_size: Size,
    input: &[InputEvent],
    deadline: Duration,
) -> Result<String, String> {
    let (_, results) = drive(
        url,
        viewport_size,
        1.0,
        true,
        input,
        crate::SCRIPT_ENGINES,
        Some(deadline),
        REFTEST_WAIT_TIMEOUT,
        NetworkContextParams::default(),
        None,
        None,
    )?;
    Ok(results.expect("waited for the results"))
}

/// Whether `web_contents` has a frame whose document is in another renderer
/// than its main frame's (a frame of another site): then a frame the main
/// renderer drew doesn't show the whole page, and the others' are waited
/// for too.
fn frames_in_other_renderers(web_contents: &browser::WebContents) -> bool {
    let tree = web_contents.frame_tree();
    let main = tree.renderer_id(tree.root());
    let mut frames = vec![tree.root()];
    while let Some(frame) = frames.pop() {
        if tree.renderer_id(frame) != main {
            return true;
        }
        frames.extend(tree.children(frame).iter().copied());
    }
    false
}

/// The pipeline, driven until the page has loaded, drawn and handled
/// `input`; or, with `testharness` (a deadline), until it reports its
/// testharness.js results instead (after `input`, sent once it has loaded
/// and drawn). A loaded page gets
/// `reftest_wait_timeout` to remove `reftest-wait`.
#[allow(clippy::too_many_arguments)]
fn drive(
    url: &str,
    viewport_size: Size,
    device_scale_factor: f32,
    test_fonts: bool,
    input: &[InputEvent],
    script_engine: browser::ScriptEngineFactory,
    testharness: Option<Duration>,
    reftest_wait_timeout: Duration,
    network: NetworkContextParams,
    num_raster_threads: Option<usize>,
    launcher: Option<browser::RendererLauncher>,
) -> Result<(Frame, Option<String>), String> {
    let in_memory = browser::Profile::in_memory();
    drive_with_partition(
        &in_memory,
        url,
        viewport_size,
        device_scale_factor,
        test_fonts,
        input,
        script_engine,
        testharness,
        reftest_wait_timeout,
        network,
        num_raster_threads,
        launcher,
        |_| {},
    )
}

#[allow(clippy::too_many_arguments)]
fn drive_with_partition(
    profile: &browser::Profile,
    url: &str,
    viewport_size: Size,
    device_scale_factor: f32,
    test_fonts: bool,
    input: &[InputEvent],
    script_engine: browser::ScriptEngineFactory,
    testharness: Option<Duration>,
    reftest_wait_timeout: Duration,
    network: NetworkContextParams,
    num_raster_threads: Option<usize>,
    launcher: Option<browser::RendererLauncher>,
    setup_partition: impl FnOnce(&StoragePartition),
) -> Result<(Frame, Option<String>), String> {
    let deadline = testharness.map(crate::automation::deadline);
    let mut results = None;
    // Drawn on the process's GPU device, into a texture read back at the
    // end; tiles go straight onto the device (shared images).
    let renderer = WgpuRenderer::offscreen(viewport_size, GpuSharedImages::new())?;
    let (events_tx, events) = unbounded::<Event>();
    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let forward = {
        let events_tx = events_tx.clone();
        std::thread::Builder::new()
            .name("HeadlessViz".into())
            .spawn(move || {
                let _part = memory::part(Part::Viz);
                // What renderer processes send their sinks is checked as
                // Viz's thread checks it, in the order it is sent.
                let mut grants = viz::SinkGrants::default();
                for msg in viz_rx {
                    let msg = match grants.check(msg) {
                        viz::Checked::Take(msg) => msg,
                        viz::Checked::Drop => continue,
                        viz::Checked::Refuse(told) => {
                            tell_the_browser(&events_tx, [told]);
                            continue;
                        }
                    };
                    if events_tx.send(Event::Viz(msg)).is_err() {
                        break;
                    }
                }
            })
            .map_err(|e| format!("failed to start the frame forwarder: {e}"))?
    };
    // Where what Viz tells the browser reaches the tab: after what is
    // queued, as from Viz's own thread.
    let viz_host = events_tx.clone();
    let user_agent = browser::user_agent();
    // The same on every machine.
    let accept_languages = l10n::AcceptLanguages::ENGLISH;
    let network = NetworkContextParams {
        user_agent: user_agent.clone(),
        accept_language: browser::accept_language(accept_languages),
        ..network
    };
    let launcher = launcher.unwrap_or(browser::RendererLauncher::InProcess(script_engine));
    let partition = StoragePartition::new(profile, network)
        .map_err(|e| format!("failed to start the storage and the network service: {e}"))?;
    setup_partition(&partition);
    let mut hosts = RenderProcessHosts::new();
    let mut web_contents = WebContents::new(
        TabId(0),
        &mut hosts,
        RendererFlags {
            test_fonts,
            // Tests that use `reftest-wait` are captured once it goes.
            web_tests: true,
            // Pixels compared: a scroll would show them for a second.
            hide_scrollbars: true,
            autoplay_without_gesture: false,
            // Each frame has the main thread's update: the same every run.
            wait_for_all_pipeline_stages_before_draw: true,
            automation: false,
            user_agent,
            accept_languages,
            // A web test's (content_shell's): the same on every platform.
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads,
            num_style_threads: None,
            num_image_decode_threads: None,
            // The compositor's default: a web test's viewport (800x600) is
            // given the least anyway.
            tile_memory_limit: None,
            // A web test's: no blinking, so each frame comes out the same.
            caret_blink_interval: None,
            parser_budget: Default::default(),
            new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
        },
        launcher,
        viz_tx,
        partition,
        Box::new(move |_tab, event| {
            let _ = events_tx.send(match event {
                ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg,
                } => Event::Host(renderer, local_root, Box::new(msg)),
                ContentsEvent::BadMessage { renderer, reason } => Event::Bad(renderer, reason),
                ContentsEvent::VisualStateReady {
                    request_id,
                    frame_token,
                } => Event::VisualStateReady {
                    request_id,
                    frame_token,
                },
                ContentsEvent::InputEventAck {
                    frame_token,
                    synthetic,
                } => Event::InputEventAck {
                    frame_token,
                    synthetic,
                },
                ContentsEvent::VisualStateFailed { request_id } => {
                    Event::VisualStateFailed { request_id }
                }
                ContentsEvent::IdleFrameReady { frame_token } => {
                    Event::IdleFrameReady { frame_token }
                }
                ContentsEvent::IdleFrameFailed => Event::IdleFrameFailed,
                ContentsEvent::ReadClipboard { token } => Event::ReadClipboard(token),
                ContentsEvent::WriteClipboard { text, origin } => {
                    Event::WriteClipboard { text, origin }
                }
                ContentsEvent::WriteClipboardText {
                    request,
                    origin,
                    text,
                } => Event::WriteClipboardText {
                    request,
                    origin,
                    text,
                },
                ContentsEvent::ReadClipboardText(read) => Event::ReadClipboardText(read),
                ContentsEvent::NavigationStarted(_)
                | ContentsEvent::TestReportDelivered { .. }
                | ContentsEvent::HitTestRegions(_)
                | ContentsEvent::TakeFocus { .. }
                | ContentsEvent::TextInputStateChanged(_)
                | ContentsEvent::FullscreenChanged(_)
                | ContentsEvent::StorageAccessPrompt { .. }
                | ContentsEvent::StorageAccessPromptDismissed
                | ContentsEvent::ClipboardReadDismissed => Event::Other,
                event => Event::Navigation(Box::new(event)),
            });
        }),
    )
    .map_err(|e| format!("failed to start renderer: {e}"))?;

    web_contents.resize(viewport_size, device_scale_factor);
    // As in Chrome's headless mode, the page has the focus.
    web_contents.set_focus(true);
    web_contents.navigate(&mut hosts, url);

    // The tab's sink is registered as the tab is made, before its renderer
    // may send it anything, and comes with what Viz is sent
    // (`RegisterFrameSinkId`), as every sink after it does.
    let mut display = Display::new(renderer, web_contents.frame_sink_id());
    // `BeginFrame`s go out back to back: the next as soon as the renderer
    // has answered the last. Their times are virtual, 60 frames a second,
    // so animations come out the same on every run.
    let mut begin_frames = BeginFrameSource::new();
    // Each renderer's sink's client's end, for the pixels of its shared
    // images: the tab's, and another for each renderer that takes the
    // tab's place (a navigation to another site).
    let mut clients = HashMap::new();
    let mut frame_time = 0.0;
    let mut title = None;
    // The navigation `DidFinishLoad` was for and the token of the frame
    // that shows it loaded, once that came (with `reftest-wait`, the frame
    // that shows it gone).
    let mut loaded = None;
    // `DidFinishLoad` doesn't wait for a frame: once it comes, a frame is
    // asked for (a visual state), which shows the page loaded. Which
    // navigation, which request, and whether `reftest-wait` is still on.
    let mut visual_states = SequenceNumber::<u64>::starting_at(1);
    let mut load_frame_asked: Option<(u64, u64, bool)> = None;
    // While the loaded page waits for `reftest-wait` to go: the
    // `BeginFrame`s sent since (an animation that never removes it would
    // run forever), and when its time runs out (a page that stops asking
    // for frames would wait for nothing).
    let mut reftest_waiting: Option<(u32, Instant)> = None;
    let mut failed_subresources = Vec::new();
    // The newest frame drawn so far.
    let mut drawn_token = None;
    let mut frames_drawn = 0;
    // The first frame read back as it is drawn.
    let mut first_copy = None;
    let started = Instant::now();
    let mut first_drawn_after = None;
    // Once the loaded page is drawn: the input goes out, and then every ack,
    // and the newest frame they name.
    let mut input_sent = input.is_empty();
    let mut acks = 0;
    let mut acked_frame = None;
    // Then a frame asked for once the renderer is idle (for which loaded
    // navigation), and its answer: the frame it names, if one went.
    let mut idle_frame_asked = None;
    let mut idle_frame: Option<Option<u64>> = None;
    // One final multi-root visual state after input settles, so frames of
    // other renderers the input scrolled in or resized converge too.
    let mut post_input_state_asked: Option<u64> = None;
    let mut post_input_synced = false;
    let mut pending_deadline_at: Option<Instant> = None;
    // The output's next refresh, while a video on it has another picture to
    // show: unlike the `BeginFrame`s', a video's times are the clock's.
    let mut video_tick_at: Option<Instant> = None;
    let mut last_event = Instant::now();
    // In-memory clipboard so headless runs never touch the OS clipboard.
    let mut clipboard: Option<String> = None;
    let result = loop {
        if let Some(deadline) = deadline
            && Instant::now() >= deadline
        {
            break Err(NO_TESTHARNESS_RESULTS.into());
        }
        if reftest_waiting.is_some_and(|(_, d)| Instant::now() >= d) {
            break Err(format!(
                "reftest-wait was still on after {} s",
                reftest_wait_timeout.as_secs_f32()
            ));
        }
        // What the page waits for of its renderers past the deadline is
        // logged as their not responding; nothing ends for it.
        let now = Instant::now();
        web_contents.tick_fallback_sink(now);
        if hosts.any_unresponsive()
            || web_contents
                .next_hang_deadline(&hosts)
                .is_some_and(|due| now >= due)
        {
            web_contents.check_responsiveness(&mut hosts, now);
        }
        if let Some(tick_at) = pending_deadline_at {
            let now = Instant::now();
            if now >= tick_at {
                let activated = display.tick_deadlines();
                let root_sink = web_contents.frame_sink_id();
                apply_headless_activated(
                    activated,
                    root_sink,
                    &viz_host,
                    &clients,
                    &mut display,
                    |regions| web_contents.set_hit_test_regions(regions),
                    &mut frames_drawn,
                    &mut first_copy,
                    &mut drawn_token,
                    &mut first_drawn_after,
                    started,
                );
                pending_deadline_at = display
                    .has_pending_surfaces()
                    .then(|| now.checked_add(DEADLINE_TICK_INTERVAL).unwrap_or(now));
            }
        }
        if video_tick_at.is_some_and(|tick_at| Instant::now() >= tick_at) {
            display.tick_videos();
            let root_sink = web_contents.frame_sink_id();
            apply_headless_activated(
                Vec::new(),
                root_sink,
                &viz_host,
                &clients,
                &mut display,
                |regions| web_contents.set_hit_test_regions(regions),
                &mut frames_drawn,
                &mut first_copy,
                &mut drawn_token,
                &mut first_drawn_after,
                started,
            );
        }
        video_tick_at = display
            .next_video_tick()
            .and_then(|wait| Instant::now().checked_add(wait));
        // Loaded and drawn, unless a newer navigation has started since.
        if let (Some((navigation_id, loaded)), Some(drawn)) = (loaded, drawn_token)
            && navigation_id == web_contents.latest_navigation_id()
            && drawn >= loaded
        {
            if !input_sent {
                for event in input {
                    web_contents.forward_input_event(event.clone());
                }
                input_sent = true;
            }
            // A wait for results goes on after the input.
            if deadline.is_none()
                && acks == input.len()
                && web_contents.input_in_flight() == 0
                // A Tab's focus traversal holds no input: the results wait
                // for it to land too.
                && !web_contents.focus_advance_pending()
                && acked_frame.is_none_or(|acked| drawn >= acked)
            {
                if input.is_empty() {
                    break Ok(());
                }
                // What the input led to may go on in tasks after the frame
                // its ack names (a link's `hashchange`): a frame once the
                // renderer has none left.
                if idle_frame_asked != Some(navigation_id) {
                    web_contents.request_idle_frame();
                    idle_frame_asked = Some(navigation_id);
                    idle_frame = None;
                }
                if idle_frame.is_some_and(|frame| frame.is_none_or(|frame| drawn >= frame)) {
                    // A page all in one renderer has nothing more to
                    // converge.
                    if post_input_synced || !frames_in_other_renderers(&web_contents) {
                        break Ok(());
                    }
                    if post_input_state_asked.is_none() {
                        let request_id = visual_states.get_next();
                        web_contents.request_visual_state(request_id);
                        post_input_state_asked = Some(request_id);
                    }
                }
            }
        }
        if begin_frames.wants_begin_frame() {
            begin_frames.issue(frame_time);
            frame_time += 1000.0 / 60.0;
            if let Some((frames, _)) = &mut reftest_waiting {
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "it stops one past MAX_REFTEST_WAIT_FRAMES, below"
                )]
                {
                    *frames += 1;
                }
                if *frames > MAX_REFTEST_WAIT_FRAMES {
                    break Err(format!(
                        "reftest-wait was still on after {MAX_REFTEST_WAIT_FRAMES} frames"
                    ));
                }
            }
        }
        if display.has_pending_surfaces() {
            pending_deadline_at.get_or_insert_with(|| {
                let now = Instant::now();
                now.checked_add(DEADLINE_TICK_INTERVAL).unwrap_or(now)
            });
        } else {
            pending_deadline_at = None;
        }
        let frame_wait = FRAME_TIMEOUT.saturating_sub(last_event.elapsed());
        let hang_deadline = web_contents.next_hang_deadline(&hosts);
        let fallback_deadline = web_contents.next_fallback_deadline();
        let wait = [
            deadline,
            reftest_waiting.map(|(_, d)| d),
            pending_deadline_at,
            video_tick_at,
            hang_deadline,
            fallback_deadline,
        ]
        .into_iter()
        .flatten()
        .fold(frame_wait, |wait, d| {
            wait.min(d.saturating_duration_since(Instant::now()))
        });
        let event = events.recv_timeout(wait);
        if event.is_ok() {
            last_event = Instant::now();
        }
        if let Ok(Event::Viz(VizMsg::FrameSink(sink, msg))) = &event {
            begin_frames.did_receive(*sink, msg);
        }
        match event {
            Ok(Event::Viz(VizMsg::FrameSink(
                _,
                CompositorFrameSinkMsg::SetNeedsBeginFrame(_)
                | CompositorFrameSinkMsg::DidNotProduceFrame
                // There is no GPU process here, so no picture of WebGL's.
                | CompositorFrameSinkMsg::CreateWebGlImage { .. },
            ))) => {}
            Ok(Event::Viz(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SubmitCompositorFrame {
                    local_surface_id,
                    frame,
                },
            ))) => {
                let activated = display.submit_compositor_frame(sink, local_surface_id, frame);
                let root_sink = web_contents.frame_sink_id();
                apply_headless_activated(
                    activated,
                    root_sink,
                    &viz_host,
                    &clients,
                    &mut display,
                    |regions| web_contents.set_hit_test_regions(regions),
                    &mut frames_drawn,
                    &mut first_copy,
                    &mut drawn_token,
                    &mut first_drawn_after,
                    started,
                );
            }
            Ok(Event::Viz(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::CreateSharedImage {
                    mailbox,
                    size,
                    format,
                    pixels,
                },
            ))) => {
                create_shared_image(
                    &mut display,
                    &clients,
                    &viz_host,
                    sink,
                    mailbox,
                    size,
                    format,
                    pixels,
                );
            }
            Ok(Event::Viz(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::CreateDecodedImage {
                    mailbox,
                    picture,
                    color_space,
                },
            ))) => {
                let tell = display.create_decoded_image(sink, mailbox, picture, color_space);
                let process = display.sinks_in_process_of(sink);
                tell_the_browser(
                    &viz_host,
                    tell.tell(process.filter_map(|s| clients.get(&s))),
                );
            }
            Ok(Event::Viz(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::SetVideoFrames { stream, frames },
            ))) => {
                let tell = display.set_video_frames(sink, stream, &frames);
                let process = display.sinks_in_process_of(sink);
                tell_the_browser(
                    &viz_host,
                    tell.tell(process.filter_map(|s| clients.get(&s))),
                );
            }
            Ok(Event::Viz(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::RemoveVideo { stream },
            ))) => display.remove_video(sink, stream),
            Ok(Event::Viz(VizMsg::FrameSink(
                sink,
                CompositorFrameSinkMsg::DestroySharedImage { mailbox },
            ))) => display.destroy_shared_image(sink, mailbox),
            // Headless has one tab, whose surface fills the output: a
            // renderer that takes its place (a navigation to another site)
            // has a sink of its own, which the output shows from then on,
            // while out-of-process subframes register as embedded sinks.
            Ok(Event::Viz(VizMsg::RegisterFrameSinkId(sink, process, client))) => {
                // The root too, for its process: its shared images are
                // counted with its subframes' of the same process.
                display.add_frame_sink(sink, process);
                if sink == web_contents.frame_sink_id() {
                    display.set_root_frame_sink(sink);
                }
                begin_frames.add_client(sink, begin_frames_to(client.clone()));
                clients.insert(sink, client);
            }
            Ok(Event::Viz(VizMsg::InvalidateFrameSinkId(sink))) => {
                begin_frames.remove_client(sink);
                clients.remove(&sink);
                let activated = display.remove_frame_sink(sink);
                let root_sink = web_contents.frame_sink_id();
                apply_headless_activated(
                    activated,
                    root_sink,
                    &viz_host,
                    &clients,
                    &mut display,
                    |regions| web_contents.set_hit_test_regions(regions),
                    &mut frames_drawn,
                    &mut first_copy,
                    &mut drawn_token,
                    &mut first_drawn_after,
                    started,
                );
            }
            Ok(Event::Viz(VizMsg::RegisterFrameSinkHierarchy { parent, child })) => {
                display.register_frame_sink_hierarchy(parent, child);
            }
            Ok(Event::Viz(VizMsg::UnregisterFrameSinkHierarchy { parent, child })) => {
                let activated = display.unregister_frame_sink_hierarchy(parent, child);
                let root_sink = web_contents.frame_sink_id();
                apply_headless_activated(
                    activated,
                    root_sink,
                    &viz_host,
                    &clients,
                    &mut display,
                    |regions| web_contents.set_hit_test_regions(regions),
                    &mut frames_drawn,
                    &mut first_copy,
                    &mut drawn_token,
                    &mut first_drawn_after,
                    started,
                );
            }
            Ok(Event::Viz(VizMsg::Display(_))) => {}
            // Checked as they were taken: a renderer process's message is
            // taken as its sink's, a grant or an ack kept. Nothing here asks for WebGL.
            Ok(Event::Viz(
                VizMsg::FrameSinkFrom(..)
                | VizMsg::RetiredAckFrom(..)
                | VizMsg::Grant(..)
                | VizMsg::GpuRasterClient(..)
                | VizMsg::GpuRasterFrom(..)
                | VizMsg::AnswersWebGl(..),
            )) => {}
            Ok(Event::Navigation(event)) => web_contents.on_navigation_event(&mut hosts, *event),
            Ok(Event::VisualStateReady {
                request_id,
                frame_token,
            }) => {
                if let Some((navigation_id, asked, reftest_wait)) = load_frame_asked
                    && asked == request_id
                {
                    load_frame_asked = None;
                    let Some(token) = frame_token else {
                        break Err("the renderer drew no frame for the loaded page".into());
                    };
                    if !reftest_wait {
                        loaded = Some((navigation_id, token));
                    }
                } else if let Some(asked) = post_input_state_asked
                    && asked == request_id
                {
                    post_input_state_asked = None;
                    post_input_synced = true;
                }
            }
            Ok(Event::InputEventAck {
                frame_token,
                synthetic,
            }) => {
                if !synthetic {
                    // Only compared with the caller-dispatched inputs sent.
                    acks = usize::saturating_add(acks, 1);
                }
                acked_frame = acked_frame.max(frame_token);
            }
            // What waits for the frame would wait for good.
            Ok(Event::VisualStateFailed { request_id })
                if load_frame_asked.is_some_and(|(_, asked, _)| asked == request_id)
                    || post_input_state_asked == Some(request_id) =>
            {
                break Err("the renderer let the request for the page's frame go".into());
            }
            Ok(Event::VisualStateFailed { .. }) => {}
            Ok(Event::IdleFrameReady { frame_token }) => {
                idle_frame = Some(frame_token);
            }
            Ok(Event::IdleFrameFailed) => {
                break Err("the renderer let the request for an idle frame go".into());
            }
            Ok(Event::Bad(renderer, reason)) => {
                hosts.kill_renderer(renderer, reason);
                if web_contents.has_renderer(renderer) {
                    web_contents.received_bad_message_from(&mut hosts, renderer, reason);
                }
            }
            Ok(Event::ReadClipboard(token)) => {
                web_contents.deliver_clipboard_paste(token, clipboard.clone());
            }
            Ok(Event::WriteClipboard { text, origin }) => {
                if let Some(origin) = origin {
                    web_contents.clipboard_source().wrote(&origin, &text, None);
                }
                clipboard = Some(text);
            }
            Ok(Event::WriteClipboardText {
                request,
                origin,
                text,
            }) => {
                web_contents.clipboard_source().wrote(&origin, &text, None);
                clipboard = Some(text);
                web_contents.clipboard_text_written(request, true);
            }
            // Nobody is there to ask.
            Ok(Event::ReadClipboardText(read)) => {
                let own = web_contents
                    .clipboard_source()
                    .read_if_own(&read.origin, None, || clipboard.clone());
                let answer = match own {
                    Some(text) => ClipboardReadAnswer::Text(text),
                    None => ClipboardReadAnswer::Denied,
                };
                web_contents.answer_clipboard_read(read.id, answer);
            }
            Ok(Event::Other) => {}
            Ok(Event::Host(renderer, local_root, msg)) => {
                match hosts.route(renderer, local_root, &msg) {
                    Route::LocalRoot { .. } if web_contents.has_renderer(renderer) => {}
                    Route::Renderer(_) => {
                        hosts.handle_process_message(renderer, &msg);
                        if !web_contents.has_renderer(renderer) {
                            continue;
                        }
                    }
                    // Its going, or its failure of the browser's request:
                    // the tab's whether the renderer hosts its frames or
                    // not (it may have begun a navigation of them).
                    Route::EveryTab => hosts.handle_process_message(renderer, &msg),
                    Route::Bad(_, reason) => {
                        hosts.kill_renderer(renderer, reason);
                        if web_contents.has_renderer(renderer) {
                            web_contents.received_bad_message_from(&mut hosts, renderer, reason);
                        }
                        continue;
                    }
                    _ => continue,
                }
                let is_main = renderer == web_contents.renderer_id()
                    && local_root == Some(web_contents.frame_tree().root_local_token());
                web_contents.on_renderer_message_for_root(&mut hosts, renderer, local_root, &msg);
                match *msg {
                    RendererHostMsg::UpdateTitle(t) if is_main => title = Some(t.into_inner()),
                    RendererHostMsg::DidFinishLoad {
                        navigation_id,
                        failed_subresources: failed,
                        reftest_wait,
                    } if web_contents.is_verified_main_navigation(
                        renderer,
                        local_root,
                        navigation_id,
                    ) =>
                    {
                        failed_subresources = failed.into_iter().map(String::from).collect();
                        if reftest_wait {
                            reftest_waiting =
                                Some((0, crate::automation::deadline(reftest_wait_timeout)));
                        }
                        // The page's `load` waited for its frames, those
                        // of other processes too.
                        let request_id = visual_states.get_next();
                        web_contents.request_visual_state(request_id);
                        load_frame_asked = Some((navigation_id, request_id, reftest_wait));
                    }
                    RendererHostMsg::ReftestWaitEnded {
                        navigation_id,
                        frame_token: Some(token),
                    } if web_contents.is_verified_main_navigation(
                        renderer,
                        local_root,
                        navigation_id,
                    ) =>
                    {
                        reftest_waiting = None;
                        if frames_in_other_renderers(&web_contents) {
                            // Of every local root, as after a load: the
                            // frames of other renderers too.
                            let request_id = visual_states.get_next();
                            web_contents.request_visual_state(request_id);
                            load_frame_asked = Some((navigation_id, request_id, false));
                        } else {
                            loaded = Some((navigation_id, token));
                        }
                    }
                    RendererHostMsg::ReftestWaitEnded {
                        navigation_id,
                        frame_token: None,
                    } if web_contents.is_verified_main_navigation(
                        renderer,
                        local_root,
                        navigation_id,
                    ) =>
                    {
                        break Err("the renderer drew no frame for the loaded page".into());
                    }
                    RendererHostMsg::TestharnessResults {
                        navigation_id,
                        results: reported,
                    } if is_main
                        && deadline.is_some()
                        && navigation_id == web_contents.latest_navigation_id() =>
                    {
                        results = Some(reported);
                        break Ok(());
                    }
                    RendererHostMsg::RendererGone if web_contents.is_crashed() => {
                        break Err("the renderer exited before the page loaded".into());
                    }
                    _ => {}
                }
            }
            // Only the deadline ends a wait for results.
            Err(_) if deadline.is_some() => {}
            // A wait for `reftest-wait` ends at the top of the loop, once
            // its time is up.
            Err(e) if e.is_timeout() && reftest_waiting.is_some() => {}
            // It was woken for something that is due, at the top of the loop: only
            // that nothing came for so long ends it.
            Err(e) if e.is_timeout() && last_event.elapsed() < FRAME_TIMEOUT => {}
            Err(e) => {
                break Err(format!(
                    "the page didn't finish loading and drawing: {e} (loaded: {loaded:?}, drawn: {drawn_token:?})"
                ));
            }
        }
    };
    let url = web_contents.last_committed_url().map(str::to_owned);
    // Its script stopped if it runs on, and waited for with machopo's
    // limit: a test of a page that never returns ends all the same.
    let asked = std::time::Instant::now();
    web_contents.ask_to_shut_down();
    hosts.ask_all_to_shut_down();
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "seconds from now: within any clock's range"
    )]
    let deadline = asked + browser::shutdown::LIMIT;
    let tab_left = web_contents.wait_for_shutdown(&mut hosts, asked, deadline);
    let worker_left = hosts.wait_for_remaining_shutdown(asked, deadline);
    let left = tab_left.or(worker_left);
    // The renderer has gone, so the frame forwarder's channel closes; one
    // left running keeps it open, and the forwarder with it.
    drop(web_contents);
    drop(events);
    if left.is_none() {
        let _ = forward.join();
    }
    result?;

    // The last frame drawn, drawn again and read back; transparent if
    // there was none.
    display.request_copy_of_output(LAST_COPY);
    display.draw_and_swap();
    let mut copied = None;
    for (request, copy) in display.take_copy_results() {
        match request {
            FIRST_COPY => first_copy = copy,
            _ => copied = copy,
        }
    }
    let (size, pixels) = match copied {
        Some(copied) => (copied.size, copied.pixels.into_big_buffer().into()),
        None => (viewport_size, vec![0; transparent_len(viewport_size)]),
    };
    let first_pixels = first_copy
        .map(|copied| copied.pixels.into_big_buffer().into())
        .unwrap_or_default();
    let frame = Frame {
        size,
        pixels,
        title,
        url,
        frames_drawn,
        first_pixels,
        first_drawn_after,
        failed_subresources,
    };
    Ok((frame, results))
}

/// A renderer's `CreateSharedImage`, as Viz takes it: made on the GPU or
/// not, its pixels' buffer handed back, and its client told what comes
/// of one not made.
#[expect(
    clippy::too_many_arguments,
    reason = "the message's, and whom Viz answers"
)]
fn create_shared_image<R: viz::DirectRenderer>(
    display: &mut Display<R>,
    clients: &HashMap<protocol::viz::FrameSinkId, FrameSinkClient>,
    viz_host: &Sender<Event>,
    sink: protocol::viz::FrameSinkId,
    mailbox: protocol::viz::Mailbox,
    size: Size,
    format: protocol::viz::SharedImageFormat,
    pixels: protocol::RegionBuffer,
) {
    let bytes = viz::Pixels::from(&pixels).in_format(format);
    let tell = display.create_shared_image(sink, mailbox, size, bytes);
    display.flush_shared_images();
    // The buffer is the renderer's again.
    drop(pixels);
    if let Some(client) = clients.get(&sink) {
        client.send(CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
            mailbox,
        ));
    }
    let process = display.sinks_in_process_of(sink);
    tell_the_browser(viz_host, tell.tell(process.filter_map(|s| clients.get(&s))));
}

/// The copy of the first frame that shows the page drawn, as it is drawn.
const FIRST_COPY: CopyOutputRequestId = CopyOutputRequestId(1);
/// The copy of the last frame drawn, drawn again.
const LAST_COPY: CopyOutputRequestId = CopyOutputRequestId(2);

/// `client`'s `BeginFrame`s, as the `BeginFrameSource` sends them.
fn begin_frames_to(client: FrameSinkClient) -> viz::BeginFrameClient {
    Box::new(move |args| client.send(CompositorFrameSinkClientMsg::OnBeginFrame(args)))
}

/// What Viz tells the browser (`told`) reaches the tab as the embedder
/// posts it (`browser::viz_host_event`): after what is queued, as from Viz's
/// own thread.
fn tell_the_browser(viz_host: &Sender<Event>, told: impl IntoIterator<Item = VizHostMsg>) {
    for msg in told {
        let event = match browser::viz_host_event(msg) {
            Some((_, ContentsEvent::BadMessage { renderer, reason })) => {
                Event::Bad(renderer, reason)
            }
            Some((_, event)) => Event::Navigation(Box::new(event)),
            None => continue,
        };
        let _ = viz_host.send(event);
    }
}

/// Delivers surface-activation callbacks, draws when `display.needs_draw()`,
/// and advances `drawn_token` strictly when the main root sink activated.
/// A new GPU device the draw took is every client's context lost, as Viz's
/// thread tells them.
#[expect(
    clippy::too_many_arguments,
    reason = "borrows headless loop bookkeeping directly without extra allocation"
)]
fn apply_headless_activated<R: viz::DirectRenderer>(
    told: Vec<VizHostMsg>,
    root_sink: protocol::viz::FrameSinkId,
    viz_host: &Sender<Event>,
    clients: &HashMap<protocol::viz::FrameSinkId, FrameSinkClient>,
    display: &mut Display<R>,
    mut set_hit_test: impl FnMut(Arc<[protocol::viz::AggregatedHitTestRegion]>),
    frames_drawn: &mut usize,
    first_copy: &mut Option<CopyOutputResult>,
    drawn_token: &mut Option<u64>,
    first_drawn_after: &mut Option<Duration>,
    started: Instant,
) {
    // The root's newest frame activated, which a draw now shows.
    let root_activated_token = told.iter().rev().find_map(|msg| match msg {
        VizHostMsg::FrameTokenChanged(sink, token, _) if *sink == root_sink => Some(*token),
        _ => None,
    });
    tell_the_browser(viz_host, told);
    if *frames_drawn == 0 && root_activated_token.is_some() && display.needs_draw() {
        display.request_copy_of_output(FIRST_COPY);
    }
    if display.needs_draw() && display.draw_and_swap() {
        // The only copies asked for while the page loads.
        for (_, copy) in display.take_copy_results() {
            *first_copy = copy;
        }
        for (sink, shown) in display.take_videos_shown() {
            if let Some(client) = clients.get(&sink) {
                client.send(CompositorFrameSinkClientMsg::VideoFramesShown(shown));
            }
        }
        if display.took_new_device() {
            for client in clients.values() {
                client.send(CompositorFrameSinkClientMsg::ContextLost);
            }
        }
        if let Some(regions) = display.hit_test_regions() {
            set_hit_test(Arc::clone(regions));
        }
        if let Some(token) = root_activated_token {
            *drawn_token = Some(token);
            first_drawn_after.get_or_insert_with(|| started.elapsed());
            // A count for tests: wrapping only miscounts.
            *frames_drawn = usize::wrapping_add(*frames_drawn, 1);
        }
    }
}

/// Writes premultiplied RGBA8 as a (straight-alpha) PNG.
pub fn write_png(path: &Path, size: Size, premul: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    encode_png(BufWriter::new(File::create(path)?), size, premul)
}

/// Premultiplied RGBA8 as a (straight-alpha) PNG, into `out`.
pub fn encode_png(
    out: impl std::io::Write,
    size: Size,
    premul: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut straight = premul.to_vec();
    for px in straight.as_chunks_mut::<4>().0 {
        let a = px[3] as u32;
        if a != 0 && a != 255 {
            for c in &mut px[..3] {
                // c <= a for a premultiplied channel, so this is at most 255.
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "c, a <= 255: c * 255 + a / 2 fits a u32, and a > 0"
                )]
                let straight = (*c as u32 * 255 + a / 2) / a;
                *c = saturated_cast(straight);
            }
        }
    }
    let mut encoder = png::Encoder::new(out, size.width, size.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header()?;
    writer.write_image_data(&straight)?;
    writer.finish()?;
    Ok(())
}
/// The bytes of a transparent frame of `size`: one Viz could draw, its
/// texture no bigger than its device takes.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "a viewport Viz drew into a texture: its sides are within the device's limit"
)]
fn transparent_len(size: Size) -> usize {
    size.width as usize * size.height as usize * 4
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;
    use gfx::{Color, RectF};
    use protocol::viz::{
        ChildProcessId, CompositorFrame, CompositorFrameMetadata, CompositorRenderPass,
        CopyOutputResult, DrawQuad, EmbedToken, FrameSinkId, LocalSurfaceId, Mailbox, Material,
        RenderPassId, SharedQuadState, SurfaceId, SurfaceRange,
    };

    /// What the tab heard Viz tell the browser of a sink, or of a
    /// renderer (by its number).
    #[derive(Debug, PartialEq)]
    enum Heard {
        First(FrameSinkId),
        Token(FrameSinkId, u64),
        Bad(u64, browser::BadMessageReason),
    }

    /// What has reached the tab of what Viz told the browser.
    fn heard(events: &crossbeam_channel::Receiver<Event>) -> Vec<Heard> {
        events
            .try_iter()
            .filter_map(|event| match event {
                Event::Navigation(event) => match *event {
                    ContentsEvent::FirstFrame(sink) => Some(Heard::First(sink)),
                    ContentsEvent::FrameTokenChanged(sink, token, _) => {
                        Some(Heard::Token(sink, token))
                    }
                    _ => None,
                },
                Event::Bad(renderer, reason) => Some(Heard::Bad(renderer.number(), reason)),
                _ => None,
            })
            .collect()
    }

    #[derive(Default)]
    struct CopyingRenderer {
        draws: usize,
        /// Whether the draw took a new GPU device.
        new_device: bool,
    }

    impl viz::DirectRenderer for CopyingRenderer {
        fn resize(&mut self, _: Size, _: f32) {}
        fn took_new_device(&mut self) -> bool {
            std::mem::take(&mut self.new_device)
        }
        fn draw_frame(&mut self, _: &viz::AggregatedFrame<'_>) {
            self.draws = self.draws.saturating_add(1);
        }
        fn draw_frame_and_copy(
            &mut self,
            frame: &viz::AggregatedFrame<'_>,
        ) -> Result<CopyOutputResult, viz::CopyFailure> {
            self.draws = self.draws.saturating_add(1);
            Ok(CopyOutputResult::new(
                Size::new(1, 1),
                frame.background_color.premultiplied().to_vec(),
            )
            .unwrap())
        }
        fn create_shared_image(
            &mut self,
            _: Size,
            _: viz::Pixels<'_>,
        ) -> Result<std::sync::Arc<dyn std::any::Any + Send + Sync>, viz::SharedImageFailure>
        {
            Ok(Arc::new(()))
        }
    }

    /// A shared image Viz doesn't make is told of to its client, as Viz
    /// would: one past its process's limit as a bad message, one past
    /// every client's as a context lost; the pixels come back either way.
    #[test]
    fn headless_tells_a_client_of_a_shared_image_not_made() {
        let root = FrameSinkId {
            client_id: 1,
            sink_id: 1,
        };
        let child = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let mut display = Display::new(CopyingRenderer::default(), root);
        display.add_frame_sink(root, ChildProcessId(1));
        display.add_frame_sink(child, ChildProcessId(2));
        display.set_shared_image_limits(protocol::viz::SharedImageLimits {
            bytes_per_client: 100,
            video_bytes_per_client: 0,
            canvas_bytes_per_client: 0,
            images_per_client: 1,
            raster_image_bytes_per_client: 0,
            bytes: 4,
        });
        let told = Arc::new(Mutex::new(Vec::new()));
        let client = |sink: &'static str| {
            let told = told.clone();
            FrameSinkClient::new(move |msg| {
                told.lock().unwrap().push(match msg {
                    CompositorFrameSinkClientMsg::SharedImagePixelsReturned(_) => {
                        (sink, "returned")
                    }
                    CompositorFrameSinkClientMsg::ContextLost => (sink, "context lost"),
                    CompositorFrameSinkClientMsg::OnBeginFrame(_) => (sink, "begin frame"),
                    CompositorFrameSinkClientMsg::VideoFramesShown(_) => (sink, "video shown"),
                });
            })
        };
        let clients = HashMap::from([(root, client("root")), (child, client("child"))]);
        let (viz_host, host) = unbounded();
        let pixel = || protocol::RegionBuffer::from(ipc::local::writer(4).unwrap());
        let one = Size::new(1, 1);
        create_shared_image(
            &mut display,
            &clients,
            &viz_host,
            root,
            Mailbox(1),
            one,
            protocol::viz::SharedImageFormat::Rgba8Premul,
            pixel(),
        );
        create_shared_image(
            &mut display,
            &clients,
            &viz_host,
            root,
            Mailbox(2),
            one,
            protocol::viz::SharedImageFormat::Rgba8Premul,
            pixel(),
        );
        assert_eq!(
            heard(&host),
            [Heard::Bad(
                1,
                browser::BadMessageReason::SharedImagesPastLimit
            )]
        );
        create_shared_image(
            &mut display,
            &clients,
            &viz_host,
            child,
            Mailbox(1),
            one,
            protocol::viz::SharedImageFormat::Rgba8Premul,
            pixel(),
        );
        assert_eq!(heard(&host), []);
        assert_eq!(
            *told.lock().unwrap(),
            [
                ("root", "returned"),
                ("root", "returned"),
                ("child", "returned"),
                ("child", "context lost"),
            ]
        );
    }

    #[test]
    fn apply_headless_activated_tracks_root_activation_and_skips_pending() {
        let root = FrameSinkId {
            client_id: 1,
            sink_id: 1,
        };
        let child = FrameSinkId {
            client_id: 2,
            sink_id: 1,
        };
        let lsid = |seq: u32, tok: u8| LocalSurfaceId {
            parent_sequence_number: seq,
            child_sequence_number: 0,
            embed_token: EmbedToken([tok; 16]),
        };
        let child_v1 = SurfaceId {
            frame_sink_id: child,
            local_surface_id: lsid(1, 0x22),
        };
        let make_frame =
            |token: u64, dep: Option<SurfaceId>, deadline: u32, embed: Option<SurfaceId>| {
                let rect = RectF::new(0.0, 0.0, 4.0, 4.0);
                let quads = embed
                    .map(|sid| {
                        vec![DrawQuad {
                            rect,
                            shared_quad_state: 0,
                            material: Material::Surface {
                                surface_range: SurfaceRange::single(sid),
                                default_background_color: Color::WHITE,
                            },
                        }]
                    })
                    .unwrap_or_default();
                CompositorFrame {
                    metadata: CompositorFrameMetadata {
                        device_scale_factor: 1.0,
                        frame_token: token,
                        root_background_color: Color::rgb(10, 20, 30),
                        activation_dependencies: dep.into_iter().collect(),
                        deadline_in_frames: deadline,
                        ..Default::default()
                    },
                    resource_list: Vec::new(),
                    render_pass_list: vec![CompositorRenderPass {
                        filters: Vec::new(),
                        backdrop_filters: Vec::new(),
                        backdrop_filter_bounds: None,
                        backdrop_mask: None,
                        id: RenderPassId(1),
                        output_rect: rect,
                        damage_rect: rect,
                        shared_quad_state_list: vec![SharedQuadState::default()],
                        quad_list: quads,
                    }],
                    hit_test: None,
                }
            };

        let mut display = Display::new(CopyingRenderer::default(), root);
        display.add_frame_sink(child, ChildProcessId(2));
        display.register_frame_sink_hierarchy(root, child);

        let (viz_host, host) = unbounded();
        let mut told = Vec::new();
        let tokens_of = |told: &[Heard], of| -> Vec<u64> {
            told.iter()
                .filter_map(|heard| match heard {
                    Heard::Token(sink, token) if *sink == of => Some(*token),
                    _ => None,
                })
                .collect()
        };
        let firsts_of = |told: &[Heard], of| {
            told.iter()
                .filter(|heard| **heard == Heard::First(of))
                .count()
        };
        let mut frames_drawn = 0;
        let mut first_copy = None;
        let mut drawn_token = None;
        // What each client heard of its context, as Viz tells it.
        let lost = Arc::new(Mutex::new(Vec::new()));
        let client = |sink: FrameSinkId| {
            let lost = Arc::clone(&lost);
            FrameSinkClient::new(move |msg| {
                if msg == CompositorFrameSinkClientMsg::ContextLost {
                    lost.lock().unwrap().push(sink);
                }
            })
        };
        let clients = HashMap::from([(root, client(root)), (child, client(child))]);
        let mut first_drawn_after = None;
        let started = Instant::now();

        // 1. Root submits pending frame waiting on child_v1: even if display is
        //    marked needs_draw, must NOT advance drawn_token, queue first_copy,
        //    or fire callbacks before root activation.
        let act = display.submit_compositor_frame(
            root,
            lsid(1, 0x11),
            make_frame(10, Some(child_v1), 4, Some(child_v1)),
        );
        display.set_needs_draw();
        let mut premature_copy = None;
        apply_headless_activated(
            act,
            root,
            &viz_host,
            &clients,
            &mut display,
            |_| {},
            &mut frames_drawn,
            &mut premature_copy,
            &mut drawn_token,
            &mut first_drawn_after,
            started,
        );
        told.extend(heard(&host));
        assert_eq!(drawn_token, None);
        assert_eq!(frames_drawn, 0);
        assert!(tokens_of(&told, root).is_empty());
        assert_eq!(firsts_of(&told, root), 0);
        assert!(premature_copy.is_none());

        // 2. Child submits child_v1: cascades root activation, draws once, captures first_copy, advances drawn_token.
        let act =
            display.submit_compositor_frame(child, lsid(1, 0x22), make_frame(20, None, 0, None));
        apply_headless_activated(
            act,
            root,
            &viz_host,
            &clients,
            &mut display,
            |_| {},
            &mut frames_drawn,
            &mut first_copy,
            &mut drawn_token,
            &mut first_drawn_after,
            started,
        );
        assert!(
            premature_copy.is_none(),
            "first_copy must not have been queued before root activated"
        );
        assert_eq!(drawn_token, Some(10));
        assert_eq!(frames_drawn, 1);
        told.extend(heard(&host));
        assert_eq!(tokens_of(&told, root), vec![10]);
        assert_eq!(tokens_of(&told, child), vec![20]);
        assert_eq!(firsts_of(&told, root), 1);
        assert!(first_copy.is_some());

        assert!(lost.lock().unwrap().is_empty());

        // 3. Child submits an independent update (token 21): draws updated
        //    output, does NOT touch root drawn_token. The draw takes a new
        //    GPU device: every client is told.
        display.renderer_mut().new_device = true;
        let act =
            display.submit_compositor_frame(child, lsid(1, 0x22), make_frame(21, None, 0, None));
        apply_headless_activated(
            act,
            root,
            &viz_host,
            &clients,
            &mut display,
            |_| {},
            &mut frames_drawn,
            &mut first_copy,
            &mut drawn_token,
            &mut first_drawn_after,
            started,
        );
        assert_eq!(display.renderer().draws, 2);
        assert_eq!(drawn_token, Some(10));
        assert_eq!(frames_drawn, 1);
        let mut lost_by = lost.lock().unwrap().clone();
        lost_by.sort_by_key(|sink| sink.client_id);
        assert_eq!(lost_by, [root, child]);
        told.extend(heard(&host));
        assert_eq!(tokens_of(&told, child), vec![20, 21]);

        // 4. Root submits pending frame (token 11, deadline 2) on missing child_v2: ticks twice -> activates & updates drawn_token.
        let child_v2 = SurfaceId {
            frame_sink_id: child,
            local_surface_id: lsid(2, 0x22),
        };
        let act = display.submit_compositor_frame(
            root,
            lsid(2, 0x11),
            make_frame(11, Some(child_v2), 2, Some(child_v2)),
        );
        assert!(act.is_empty());
        assert!(display.tick_deadlines().is_empty());
        let expired = display.tick_deadlines();
        apply_headless_activated(
            expired,
            root,
            &viz_host,
            &clients,
            &mut display,
            |_| {},
            &mut frames_drawn,
            &mut first_copy,
            &mut drawn_token,
            &mut first_drawn_after,
            started,
        );
        assert_eq!(drawn_token, Some(11));
        assert_eq!(frames_drawn, 2);
        told.extend(heard(&host));
        assert_eq!(tokens_of(&told, root), vec![10, 11]);
        assert_eq!(firsts_of(&told, root), 1);
    }
}
