//! Navigations end to end: the browser fetches the body, the renderer
//! parses it and reports the document's title back. HTTP goes to a local
//! test server, never off the machine.

use std::collections::{HashMap, HashSet};
use std::ops::{Deref, DerefMut};
use std::sync::{Arc, Weak};
use std::time::Duration;

use base::AtomicSequenceNumber;
use browser::{
    BadMessageReason, ChildProcessTerminationInfo, ContentsEvent, FrameTreeNodeId, GaveUp,
    NetworkContextParams, OpenUrlParams, Profile, RenderProcessHosts, Route as HostRoute,
    StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, unbounded};
use net::test_server::{Route, TestServer, refused_port};
use protocol::renderer::{BeginNavigationKind, RendererHostMsg, WindowOpenDisposition};
use protocol::viz::{
    CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, DisplayMsg, VizHostMsg, VizMsg,
};
use protocol::{LocalFrameToken, TabId};
use viz::BeginFrameSource;

pub(crate) const TIMEOUT: Duration = Duration::from_secs(30);

/// A tab paired with its own [`RenderProcessHosts`] table for tests.
pub(crate) struct TestTab {
    pub(crate) contents: WebContents,
    pub(crate) hosts: RenderProcessHosts,
    /// Where what Viz tells the browser of the tab's sinks reaches the
    /// tab's events, as the embedder posts it to its UI thread
    /// ([`viz_tells_the_browser`]). Weak: the tab's callback owns the
    /// sender, so once the tab has shut down (its callback let go) what Viz
    /// tells of it reaches no one and the channel closes, which tests wait
    /// for to know they have every message.
    pub(crate) viz_host: Weak<Sender<ContentsEvent>>,
}

/// Viz tells the browser `msg`, which reaches the tab's events at `host`
/// as the embedder posts it (`browser::viz_host_event`), while the tab
/// is there.
pub(crate) fn viz_tells_the_browser(host: &Weak<Sender<ContentsEvent>>, msg: VizHostMsg) {
    if let Some(host) = host.upgrade()
        && let Some((_, event)) = browser::viz_host_event(msg)
    {
        let _ = host.send(event);
    }
}

/// Viz's queue as a test that plays Viz has it: what renderer processes
/// send their sinks is checked as Viz checks it (`viz::SinkGrants`), on a
/// thread of its own and in the order it was sent; what is taken comes
/// out of the queue returned, as the sink's (`VizMsg::FrameSink`), and what
/// Viz would tell the browser of a message refused goes to `told`.
pub(crate) fn checked_by_viz(
    sent: Receiver<VizMsg>,
    told: impl Fn(VizHostMsg) + Send + 'static,
) -> Receiver<VizMsg> {
    let (taken_tx, taken) = unbounded();
    std::thread::Builder::new()
        .name("CheckingViz".into())
        .spawn(move || {
            let mut grants = viz::SinkGrants::default();
            for msg in sent {
                match grants.check(msg) {
                    viz::Checked::Take(msg) => {
                        if taken_tx.send(msg).is_err() {
                            break;
                        }
                    }
                    viz::Checked::Drop => {}
                    viz::Checked::Refuse(msg) => told(msg),
                }
            }
        })
        .expect("a thread to check Viz's messages on");
    taken
}

impl Deref for TestTab {
    type Target = WebContents;

    fn deref(&self) -> &Self::Target {
        &self.contents
    }
}

impl DerefMut for TestTab {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.contents
    }
}

#[allow(dead_code)]
impl TestTab {
    pub(crate) fn navigate(&mut self, url: impl Into<String>) {
        self.contents.navigate(&mut self.hosts, url);
    }

    pub(crate) fn on_navigation_redirected(
        &mut self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        redirect: &protocol::network::RedirectInfo,
    ) {
        self.contents
            .on_navigation_redirected(&self.hosts, frame, navigation_id, redirect);
    }

    pub(crate) fn navigate_opened(&mut self, params: &OpenUrlParams) {
        self.contents.navigate_opened(&mut self.hosts, params);
    }

    pub(crate) fn navigate_initial(&mut self, url: impl Into<String>) {
        self.contents.navigate_initial(&mut self.hosts, url);
    }

    pub(crate) fn go_back(&mut self) -> bool {
        self.contents.go_back(&mut self.hosts)
    }

    pub(crate) fn go_forward(&mut self) -> bool {
        self.contents.go_forward(&mut self.hosts)
    }

    pub(crate) fn reload(&mut self) {
        self.contents.reload(&mut self.hosts);
    }

    pub(crate) fn reload_bypassing_cache(&mut self) {
        self.contents.reload_bypassing_cache(&mut self.hosts);
    }

    pub(crate) fn go_to_offset(&mut self, offset: isize) -> bool {
        self.contents.go_to_offset(&mut self.hosts, offset)
    }

    pub(crate) fn on_navigation_event(&mut self, event: ContentsEvent) {
        self.contents.on_navigation_event(&mut self.hosts, event);
    }

    pub(crate) fn on_renderer_message(&mut self, msg: &RendererHostMsg) {
        self.contents.on_renderer_message(&mut self.hosts, msg);
    }

    pub(crate) fn received_bad_message(&mut self, reason: BadMessageReason) {
        self.contents.received_bad_message(&mut self.hosts, reason);
    }

    pub(crate) fn deliver_from_renderer(&mut self, msg: RendererHostMsg) {
        self.contents.deliver_from_renderer(&mut self.hosts, msg);
    }

    pub(crate) fn deliver_renderer_gone(&mut self) {
        self.contents.deliver_renderer_gone(&mut self.hosts);
    }

    pub(crate) fn renderer_pid(&self) -> Option<u32> {
        self.contents.renderer_pid(&self.hosts)
    }

    pub(crate) fn renderer_shared_memory(&self) -> Option<(usize, usize)> {
        self.contents.renderer_shared_memory(&self.hosts)
    }

    pub(crate) fn renderer_exit(&self) -> Option<ChildProcessTerminationInfo> {
        self.contents.renderer_exit(&self.hosts)
    }

    /// Closes the tab, and waits for its renderers to end, as a test that
    /// looks at what is left of them (or opens their profile again) needs.
    pub(crate) fn shutdown(&mut self) {
        self.contents.shutdown(&mut self.hosts).join();
    }

    pub(crate) fn wait_for_shutdown(
        &mut self,
        asked: std::time::Instant,
        deadline: std::time::Instant,
    ) -> Option<GaveUp> {
        self.contents
            .wait_for_shutdown(&mut self.hosts, asked, deadline)
    }
}

/// The test tabs' ids: each its own, as a window's tabs are (a tab's
/// `sessionStorage` is its own).
static TAB_IDS: AtomicSequenceNumber<u32> = AtomicSequenceNumber::<u32>::starting_at(0);

/// A tab's id no other tab of the test run has.
pub(crate) fn next_tab_id() -> TabId {
    TabId(TAB_IDS.get_next())
}

/// A fresh tab, the channel its renderer's messages arrive on, Viz's end
/// of its frame sink, and the `BeginFrameSource` that paces it: for tests
/// that play Viz themselves ([`DrivenViz`]).
fn tab_with_viz() -> (
    TestTab,
    Receiver<ContentsEvent>,
    Receiver<VizMsg>,
    BeginFrameSource,
) {
    tab_with_viz_drawing(true)
}

/// [`tab_with_viz`], whose compositor draws each `BeginFrame` once the
/// main frame it started has committed (`wait`, as headless does), or at
/// once from what it has (as the window does).
fn tab_with_viz_drawing(
    wait: bool,
) -> (
    TestTab,
    Receiver<ContentsEvent>,
    Receiver<VizMsg>,
    BeginFrameSource,
) {
    tab_with_viz_flags(wait, false)
}

/// [`tab_with_viz_drawing`], answering `QueryElement` if `automation`.
fn tab_with_viz_flags(
    wait: bool,
    automation: bool,
) -> (
    TestTab,
    Receiver<ContentsEvent>,
    Receiver<VizMsg>,
    BeginFrameSource,
) {
    tab_with_viz_colors(wait, automation, gfx::SystemColors::DEFAULT, in_memory())
}

/// [`tab`], whose renderer's parser has `parser_budget`.
fn tab_with_parser_budget(
    parser_budget: browser::ParserBudget,
) -> (TestTab, Receiver<ContentsEvent>) {
    let (web_contents, host_rx, _, _) = tab_with_flags(
        false,
        false,
        gfx::SystemColors::DEFAULT,
        parser_budget,
        browser::NEW_CONTENT_RENDERING_DELAY,
        in_memory(),
    );
    (web_contents, host_rx)
}

/// [`tab_with_viz_flags`], whose renderer has `system_colors` as the
/// platform's.
fn tab_with_viz_colors(
    wait: bool,
    automation: bool,
    system_colors: gfx::SystemColors,
    partition: StoragePartition,
) -> (
    TestTab,
    Receiver<ContentsEvent>,
    Receiver<VizMsg>,
    BeginFrameSource,
) {
    tab_with_flags(
        wait,
        automation,
        system_colors,
        Default::default(),
        browser::NEW_CONTENT_RENDERING_DELAY,
        partition,
    )
}

/// A new profile's storage, in memory.
pub(crate) fn in_memory() -> StoragePartition {
    StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            accept_language: browser::accept_language(Default::default()),
            ..Default::default()
        },
    )
    .expect("the storage starts")
}

/// [`tab_with_viz_colors`], whose renderer's parser has `parser_budget`,
/// and which shows a new document that can't be drawn empty after
/// `new_content_rendering_delay`.
fn tab_with_flags(
    wait: bool,
    automation: bool,
    system_colors: gfx::SystemColors,
    parser_budget: browser::ParserBudget,
    new_content_rendering_delay: Duration,
    partition: StoragePartition,
) -> (
    TestTab,
    Receiver<ContentsEvent>,
    Receiver<VizMsg>,
    BeginFrameSource,
) {
    tab_with_launcher(
        in_process(),
        wait,
        automation,
        system_colors,
        parser_budget,
        new_content_rendering_delay,
        partition,
    )
}

/// [`tab_with_flags`], whose renderers `launcher` launches.
#[allow(clippy::too_many_arguments)]
pub(crate) fn tab_with_launcher(
    launcher: browser::RendererLauncher,
    wait: bool,
    automation: bool,
    system_colors: gfx::SystemColors,
    parser_budget: browser::ParserBudget,
    new_content_rendering_delay: Duration,
    partition: StoragePartition,
) -> (
    TestTab,
    Receiver<ContentsEvent>,
    Receiver<VizMsg>,
    BeginFrameSource,
) {
    tab_with_renderer_flags(
        launcher,
        browser::RendererFlags {
            test_fonts: false,
            web_tests: false,
            hide_scrollbars: false,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: wait,
            automation,
            user_agent: browser::user_agent(),
            accept_languages: Default::default(),
            system_colors,
            num_raster_threads: None,
            num_style_threads: None,
            num_image_decode_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget,
            new_content_rendering_delay,
        },
        partition,
    )
}

/// A tab whose renderers `launcher` launches with `flags`.
pub(crate) fn tab_with_renderer_flags(
    launcher: browser::RendererLauncher,
    flags: browser::RendererFlags,
    partition: StoragePartition,
) -> (
    TestTab,
    Receiver<ContentsEvent>,
    Receiver<VizMsg>,
    BeginFrameSource,
) {
    let (viz_tx, viz_sent) = unbounded::<VizMsg>();
    let (host_tx, host_rx) = unbounded();
    let host_tx = Arc::new(host_tx);
    let viz_host = Arc::downgrade(&host_tx);
    // Only a renderer process's messages are Viz's to check: a renderer in
    // the browser's process has its messages taken as they are sent.
    let viz_rx = if matches!(launcher, browser::RendererLauncher::Process { .. }) {
        let viz_host = viz_host.clone();
        checked_by_viz(viz_sent, move |msg| viz_tells_the_browser(&viz_host, msg))
    } else {
        viz_sent
    };
    let mut hosts = RenderProcessHosts::new();
    let contents = WebContents::new(
        TabId(TAB_IDS.get_next()),
        &mut hosts,
        flags,
        launcher,
        viz_tx,
        partition,
        Box::new(move |_tab, msg| {
            let _ = host_tx.send(msg);
        }),
    )
    .expect("renderer starts");
    let mut begin_frames = BeginFrameSource::new();
    let client = contents.frame_sink_client();
    begin_frames.add_client(
        contents.frame_sink_id(),
        Box::new(move |args| client.send(CompositorFrameSinkClientMsg::OnBeginFrame(args))),
    );
    (
        TestTab {
            contents,
            hosts,
            viz_host,
        },
        host_rx,
        viz_rx,
        begin_frames,
    )
}

/// The renderer's message `event` is, or `None` for a navigation's
/// redirect or end, which the tab follows or commits (as the embedder
/// hands it over), and for a message of a renderer the tab ended or
/// replaced, which counts for nothing.
pub(crate) fn renderer_message(
    web_contents: &mut TestTab,
    event: ContentsEvent,
) -> Option<RendererHostMsg> {
    match event {
        ContentsEvent::Renderer {
            renderer,
            local_root,
            msg,
        } => match web_contents.hosts.route(renderer, local_root, &msg) {
            route
            @ (HostRoute::LocalRoot { .. } | HostRoute::Renderer(_) | HostRoute::EveryTab) => {
                // A frame of another site is in a renderer of its own (and
                // a renderer may have more local roots than the main
                // frame's): its messages are the tab's too, handed over
                // here as its own. What the tests wait on is the main
                // frame's.
                let main_root = web_contents.frame_tree().root_local_token();
                let of_main_frame = web_contents.is_current_renderer(renderer)
                    && local_root.is_none_or(|root| root == main_root);
                if !of_main_frame {
                    // Its going, and its failures, every tab hears, as it
                    // may have begun a navigation of the tab's frames.
                    if web_contents.has_renderer(renderer) || route == HostRoute::EveryTab {
                        let TestTab {
                            contents, hosts, ..
                        } = web_contents;
                        contents.on_renderer_message_for_root(hosts, renderer, local_root, &msg);
                    }
                    return None;
                }
                if matches!(msg, RendererHostMsg::VisualStateReady { .. }) {
                    // Internal wave replies are folded by `WebContents` and
                    // emitted as `ContentsEvent::VisualStateReady` once Viz
                    // confirms the frame token.
                    web_contents.on_renderer_message(&msg);
                    return None;
                }
                Some(msg)
            }
            HostRoute::Bad(_, reason) => {
                if web_contents.is_current_renderer(renderer) {
                    web_contents.received_bad_message(reason);
                }
                None
            }
            HostRoute::Retired | HostRoute::Gone => None,
        },
        ContentsEvent::VisualStateReady {
            request_id,
            frame_token,
        } => Some(RendererHostMsg::VisualStateReady {
            request_id,
            frame_token,
        }),
        ContentsEvent::BadMessage { renderer, reason } => {
            if web_contents.is_current_renderer(renderer) {
                web_contents.received_bad_message(reason);
            }
            None
        }
        ContentsEvent::NavigationStarted(_)
        | ContentsEvent::NavigationRefused { .. }
        | ContentsEvent::NavigationAborted { .. }
        | ContentsEvent::CspViolation { .. } => None,
        event => {
            web_contents.on_navigation_event(event);
            None
        }
    }
}

/// The URL `msg` asks to navigate to: a frame of the tab's
/// (`BeginNavigation`), or a new tab (`OpenUrl`).
fn asked_url(msg: &RendererHostMsg) -> Option<&str> {
    match msg {
        RendererHostMsg::BeginNavigation {
            kind: BeginNavigationKind::To { url, .. },
            ..
        }
        | RendererHostMsg::OpenUrl { url, .. } => Some(url),
        _ => None,
    }
}

/// The renderer's next message within `timeout`, the tab following the
/// redirects that come before it.
pub(crate) fn next_message(
    web_contents: &mut TestTab,
    host_rx: &Receiver<ContentsEvent>,
    timeout: Duration,
) -> Result<RendererHostMsg, RecvTimeoutError> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let event =
            host_rx.recv_timeout(deadline.saturating_duration_since(std::time::Instant::now()))?;
        if let Some(msg) = renderer_message(web_contents, event) {
            return Ok(msg);
        }
    }
}

/// A renderer that ends on its own closes its channel, and the browser's
/// IO thread tells the tab it has gone (`RendererGone`), after anything it
/// sent before. Here the renderer's main thread ends as it makes its first
/// document's engine, which panics.
#[test]
fn a_renderer_that_ends_on_its_own_is_reported_gone() {
    let (viz_tx, _viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx) = unbounded();
    let host_tx = Arc::new(host_tx);
    let viz_host = Arc::downgrade(&host_tx);
    let mut hosts = RenderProcessHosts::new();
    let contents = WebContents::new(
        TabId(TAB_IDS.get_next()),
        &mut hosts,
        browser::RendererFlags {
            test_fonts: false,
            web_tests: false,
            hide_scrollbars: false,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: true,
            automation: false,
            user_agent: browser::user_agent(),
            accept_languages: Default::default(),
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads: None,
            num_style_threads: None,
            num_image_decode_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: browser::ParserBudget::default(),
            new_content_rendering_delay: Duration::ZERO,
        },
        browser::RendererLauncher::InProcess(browser::ScriptEngineFactory {
            engine: |_| panic!("the engine of a test whose renderer ends on its own"),
            wasm_engine: None,
            worker_engine: None,
            message_codec: None,
            set_default_locale: None,
        }),
        viz_tx,
        in_memory(),
        Box::new(move |_tab, msg| {
            let _ = host_tx.send(msg);
        }),
    )
    .expect("renderer starts");
    let mut web_contents = TestTab {
        contents,
        hosts,
        viz_host,
    };
    web_contents.navigate("data:text/html,page");
    let gone = loop {
        match next_message(&mut web_contents, &host_rx, Duration::from_secs(20)) {
            Ok(RendererHostMsg::RendererGone) => break true,
            Ok(msg) => web_contents.on_renderer_message(&msg),
            Err(_) => break false,
        }
    };
    assert!(gone, "the tab hears its renderer has gone");
    web_contents.on_renderer_message(&RendererHostMsg::RendererGone);
    assert!(web_contents.is_crashed());
    web_contents.shutdown();
}

/// A fresh tab with a 200x200 viewport, and the channel its renderer's
/// messages arrive on. The viewport matters to input: the renderer only
/// takes a click aimed at a document it has drawn.
fn tab() -> (TestTab, Receiver<ContentsEvent>) {
    tab_for(false)
}

/// [`tab`], answering `QueryElement` if `automation`.
fn tab_for(automation: bool) -> (TestTab, Receiver<ContentsEvent>) {
    tab_for_colors(automation, gfx::SystemColors::DEFAULT)
}

/// [`tab_for`], whose renderer has `system_colors` as the platform's.
fn tab_for_colors(
    automation: bool,
    system_colors: gfx::SystemColors,
) -> (TestTab, Receiver<ContentsEvent>) {
    tab_in_partition(automation, system_colors, in_memory())
}

/// [`tab`], of the profile whose storage `partition` is.
pub(crate) fn tab_in(partition: StoragePartition) -> (TestTab, Receiver<ContentsEvent>) {
    tab_in_partition(false, gfx::SystemColors::DEFAULT, partition)
}

fn tab_in_partition(
    automation: bool,
    system_colors: gfx::SystemColors,
    partition: StoragePartition,
) -> (TestTab, Receiver<ContentsEvent>) {
    tab_launched(in_process(), automation, system_colors, partition)
}

/// The script engines of a renderer the tests start.
pub(crate) const SCRIPT_ENGINES: browser::ScriptEngineFactory = browser::ScriptEngineFactory {
    engine: dom_js::V8Engine::boxed,
    wasm_engine: None,
    worker_engine: Some(dom_js::V8WorkerEngine::boxed),
    message_codec: Some(dom_js::message_codec),
    set_default_locale: Some(dom_js::set_default_locale),
};

/// A renderer as threads of the test's process.
fn in_process() -> browser::RendererLauncher {
    browser::RendererLauncher::InProcess(SCRIPT_ENGINES)
}

/// [`tab_in`], whose renderers `launcher` launches.
pub(crate) fn tab_launched(
    launcher: browser::RendererLauncher,
    automation: bool,
    system_colors: gfx::SystemColors,
    partition: StoragePartition,
) -> (TestTab, Receiver<ContentsEvent>) {
    tab_shown(tab_with_launcher(
        launcher,
        true,
        automation,
        system_colors,
        Default::default(),
        browser::NEW_CONTENT_RENDERING_DELAY,
        partition,
    ))
}

/// A tab with a 200x200 viewport that Viz takes the frames of.
pub(crate) fn tab_shown(
    tab: (
        TestTab,
        Receiver<ContentsEvent>,
        Receiver<VizMsg>,
        BeginFrameSource,
    ),
) -> (TestTab, Receiver<ContentsEvent>) {
    tab_shown_to(tab, |_| {})
}

/// The same, with a Viz that gives `seen` all it is sent of frames and shared images,
/// on its thread.
pub(crate) fn tab_shown_to(
    (mut web_contents, host_rx, viz_rx, mut begin_frames): (
        TestTab,
        Receiver<ContentsEvent>,
        Receiver<VizMsg>,
        BeginFrameSource,
    ),
    mut seen: impl FnMut(CompositorFrameSinkMsg) + Send + 'static,
) -> (TestTab, Receiver<ContentsEvent>) {
    let initial_sink = web_contents.frame_sink_id();
    let initial_client = web_contents.frame_sink_client();
    let viz_host = web_contents.viz_host.clone();
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    // Viz, minus the drawing: frames are dropped, and `BeginFrame`s go to the
    // renderer back to back, as headless sends them.
    std::thread::spawn(move || {
        let mut clients = HashMap::from([(initial_sink, initial_client)]);
        let mut frame_time = 0.0;
        loop {
            if begin_frames.wants_begin_frame() {
                begin_frames.issue(frame_time);
                frame_time += 1000.0 / 60.0;
            }
            match viz_rx.recv() {
                Ok(VizMsg::FrameSink(sink, msg)) => {
                    if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    } = &msg
                        && clients.contains_key(&sink)
                    {
                        viz_tells_the_browser(
                            &viz_host,
                            VizHostMsg::FrameTokenChanged(
                                sink,
                                frame.metadata.frame_token,
                                *local_surface_id,
                            ),
                        );
                    }
                    begin_frames.did_receive(sink, &msg);
                    let made = match &msg {
                        CompositorFrameSinkMsg::CreateSharedImage { mailbox, .. } => Some(*mailbox),
                        _ => None,
                    };
                    seen(msg);
                    // The memory its pixels came in is the client's again.
                    if let (Some(mailbox), Some(client)) = (made, clients.get(&sink)) {
                        client.send(CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
                            mailbox,
                        ));
                    }
                }
                // A renderer launched again after one has gone.
                Ok(VizMsg::InvalidateFrameSinkId(sink)) => {
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                }
                Ok(VizMsg::RegisterFrameSinkId(sink, _, client)) => {
                    clients.insert(sink, client.clone());
                    begin_frames.add_client(
                        sink,
                        Box::new(move |args| {
                            client.send(CompositorFrameSinkClientMsg::OnBeginFrame(args))
                        }),
                    );
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });
    (web_contents, host_rx)
}

/// Viz, played by the test on its own thread: sends a `BeginFrame`
/// whenever the renderer wants one, back to back (unless `held`), and
/// hands the renderer's messages to the tab meanwhile, so a test can see
/// when the renderer stops asking.
pub(crate) struct DrivenViz {
    begin_frames: BeginFrameSource,
    viz_rx: Receiver<VizMsg>,
    frame_time: f64,
    /// `BeginFrame`s sent so far.
    issued: usize,
    /// While set, no `BeginFrame` goes out: nothing new is drawn.
    held: bool,
    /// The tokens of the frames the renderer submitted.
    pub(crate) frames: Vec<u64>,
    /// The resources (rastered tiles) of each frame, by token.
    resources: HashMap<u64, Vec<u64>>,
    /// The shared images the renderer made and hasn't destroyed, by its
    /// numbers for them.
    pub(crate) shared_images: HashSet<u64>,
    /// How many shared images' pixels came in memory shared with the
    /// renderer, and how many in the browser's own (the message's, from
    /// a renderer in a process of its own).
    pub(crate) pixels_shared: usize,
    pub(crate) pixels_own: usize,
    /// While set, the pixels are kept as they came, as a Viz slow to put
    /// them on the GPU would: the renderer draws nothing else where they
    /// are.
    pub(crate) keep_pixels: bool,
    pub(crate) kept_pixels: Vec<protocol::SharedBuffer>,
    /// The navigations whose load finished, whichever wait saw it: a wait
    /// for something else takes the renderer's messages too.
    loaded: HashSet<u64>,
    /// The next visual state `until_drawn` asks for: numbers no test asks
    /// for itself.
    next_visual_state: u64,
}

impl DrivenViz {
    pub(crate) fn new(viz_rx: Receiver<VizMsg>, begin_frames: BeginFrameSource) -> Self {
        Self {
            begin_frames,
            viz_rx,
            frame_time: 0.0,
            issued: 0,
            held: false,
            frames: Vec::new(),
            resources: HashMap::new(),
            shared_images: HashSet::new(),
            pixels_shared: 0,
            pixels_own: 0,
            keep_pixels: false,
            kept_pixels: Vec::new(),
            loaded: HashSet::new(),
            next_visual_state: 1 << 32,
        }
    }

    /// Whether the renderer wants no `BeginFrame` and has answered the
    /// last.
    pub(crate) fn idle(&self) -> bool {
        !self.begin_frames.wants_begin_frame() && !self.begin_frames.is_pending()
    }

    /// Runs Viz until `done` (asked before each step, and with each of the
    /// renderer's messages) says so. Panics after `TIMEOUT`, naming `what`.
    pub(crate) fn run_until(
        &mut self,
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        what: &str,
        mut done: impl FnMut(&Self, Option<&RendererHostMsg>) -> bool,
    ) {
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            if done(self, None) {
                return;
            }
            if !self.held && self.begin_frames.wants_begin_frame() {
                self.begin_frames.issue(self.frame_time);
                self.frame_time += 1000.0 / 60.0;
                self.issued += 1;
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            crossbeam_channel::select! {
                recv(self.viz_rx) -> msg => {
                    match msg {
                        Ok(VizMsg::FrameSink(sink, msg)) => {
                            if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                                local_surface_id,
                                frame,
                            } = &msg {
                                self.frames.push(frame.metadata.frame_token);
                                self.resources.insert(
                                    frame.metadata.frame_token,
                                    frame.resource_list.iter().map(|r| r.id.0).collect(),
                                );
                                web_contents.on_navigation_event(
                                    ContentsEvent::FrameTokenChanged(
                                        sink,
                                        frame.metadata.frame_token,
                                        *local_surface_id,
                                    ),
                                );
                            }
                            self.begin_frames.did_receive(sink, &msg);
                            match msg {
                                // Taken, and its pixels' buffer handed back.
                                CompositorFrameSinkMsg::CreateSharedImage { mailbox, size, pixels, .. } => {
                                    let pixels = protocol::SharedBuffer::from(pixels);
                                    self.shared_images.insert(mailbox.0);
                                    match pixels.as_bytes() {
                                        Some(_) => self.pixels_own += 1,
                                        None => self.pixels_shared += 1,
                                    }
                                    // However they came, all of them are
                                    // there to read.
                                    let mut read = vec![0; pixels.len()];
                                    assert!(pixels.copy_to(0, &mut read));
                                    assert_eq!(size.checked_byte_size(), Some(read.len()));
                                    if self.keep_pixels {
                                        self.kept_pixels.push(pixels);
                                    } else {
                                        drop(pixels);
                                    }
                                    web_contents.frame_sink_client().send(
                                        CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
                                            mailbox,
                                        ),
                                    );
                                }
                                CompositorFrameSinkMsg::DestroySharedImage { mailbox } => {
                                    self.shared_images.remove(&mailbox.0);
                                }
                                _ => {}
                            }
                        }
                        Ok(VizMsg::RegisterFrameSinkId(sink, _, client)) => {
                            self.begin_frames.add_client(
                                sink,
                                Box::new(move |args| {
                                    client.send(CompositorFrameSinkClientMsg::OnBeginFrame(args))
                                }),
                            );
                        }
                        Ok(VizMsg::InvalidateFrameSinkId(sink)) => {
                            self.begin_frames.remove_client(sink);
                        }
                        _ => {}
                    }
                }
                recv(host_rx) -> event => {
                    let Some(msg) = renderer_message(web_contents, event.expect("the renderer is up")) else {
                        continue;
                    };
                    web_contents.on_renderer_message(&msg);
                    if let RendererHostMsg::DidFinishLoad { navigation_id, .. } = &msg {
                        self.loaded.insert(*navigation_id);
                    }
                    if done(self, Some(&msg)) {
                        return;
                    }
                }
                default(left) => panic!("timed out waiting for {what}"),
            }
        }
    }

    /// Sends one `BeginFrame` now if the renderer wants one, held or not,
    /// and returns at once: what the compositor gets after it, it handles
    /// after it.
    fn begin_frame(&mut self) {
        assert!(self.begin_frames.wants_begin_frame());
        self.begin_frames.issue(self.frame_time);
        self.frame_time += 1000.0 / 60.0;
        self.issued += 1;
    }

    /// Stops sending `BeginFrame`s, and runs until the last is answered:
    /// from then on, nothing new is drawn.
    fn hold(&mut self, web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>) {
        self.held = true;
        self.run_until(
            web_contents,
            host_rx,
            "the BeginFrame's answer",
            |viz, _| !viz.begin_frames.is_pending(),
        );
    }

    /// Runs Viz until the latest navigation has loaded (at once if an
    /// earlier wait saw it load) and a frame that shows it has been
    /// submitted: `DidFinishLoad` waits for no frame.
    pub(crate) fn until_loaded(
        &mut self,
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
    ) {
        let latest = web_contents.latest_navigation_id();
        self.run_until(web_contents, host_rx, "the load", |viz, _| {
            viz.loaded.contains(&latest)
        });
        self.until_drawn(web_contents, host_rx);
    }

    /// Runs Viz until a frame that shows what the page has changed so far
    /// has been submitted, here too (its visual state: the renderer's
    /// answer and the frame come by different ways).
    pub(crate) fn until_drawn(
        &mut self,
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
    ) {
        let request_id = self.next_visual_state;
        self.next_visual_state = request_id.checked_add(1).expect("fewer than 2^32 waits");
        web_contents.request_visual_state(request_id);
        let mut shown = None;
        self.run_until(
            web_contents,
            host_rx,
            "a frame that shows the page",
            |viz, msg| {
                if let Some(RendererHostMsg::VisualStateReady {
                    request_id: answered,
                    frame_token,
                }) = msg
                    && *answered == request_id
                {
                    shown = Some(*frame_token);
                }
                match shown {
                    Some(Some(token)) => viz.frames.contains(&token),
                    Some(None) => true,
                    None => false,
                }
            },
        );
    }
}

/// A new document that can't be drawn (a sheet blocks it) leaves the page
/// before shown for the tab's delay at most: then it shows empty (a frame
/// with nothing but its background: no tiles), till the sheet comes and it
/// is drawn (`RenderWidgetHostImpl::ClearDisplayedGraphics`).
#[test]
fn a_new_document_that_cant_be_drawn_shows_empty_after_the_delay() {
    let delay = Duration::from_millis(300);
    let sheet_delay = Duration::from_secs(3);
    let server = server(&[
        (
            "/a",
            Route::ok("text/html", "<!DOCTYPE html><p style='background: green'>a"),
        ),
        (
            "/b",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><link rel=stylesheet href=/slow.css><p>b",
            ),
        ),
        (
            "/slow.css",
            Route::ok("text/css", "p { background: green }").with_delay(sheet_delay),
        ),
    ]);
    let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_flags(
        true,
        false,
        gfx::SystemColors::DEFAULT,
        Default::default(),
        delay,
        in_memory(),
    );
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    let mut viz = DrivenViz::new(viz_rx, begin_frames);
    web_contents.navigate(server.url("/a"));
    viz.until_loaded(&mut web_contents, &host_rx);
    let drawn = |viz: &DrivenViz, at: usize| {
        viz.frames[at..]
            .iter()
            .map(|token| !viz.resources[token].is_empty())
            .collect::<Vec<bool>>()
    };
    assert!(drawn(&viz, 0).contains(&true), "`/a` is drawn");
    let before = viz.frames.len();
    let navigated = std::time::Instant::now();
    web_contents.navigate(server.url("/b"));
    viz.run_until(&mut web_contents, &host_rx, "an empty frame", |viz, _| {
        viz.frames.len() > before
    });
    let shown = navigated.elapsed();
    assert_eq!(drawn(&viz, before), [false], "an empty frame first");
    assert!(
        shown >= delay && shown < sheet_delay,
        "after the delay, before the sheet: {shown:?}"
    );
    viz.until_loaded(&mut web_contents, &host_rx);
    assert_eq!(drawn(&viz, before).last(), Some(&true), "then `/b`, drawn");
    web_contents.shutdown();
}

/// A document drawn once stays shown when a sheet blocks it after: its
/// delay ended as it was drawn.
#[test]
fn a_drawn_document_blocked_by_a_sheet_after_isnt_shown_empty() {
    let delay = Duration::from_millis(500);
    let page = "<!DOCTYPE html><p style='background: green'>a<script>\
         onload = () => setTimeout(() => { \
           const link = document.createElement('link'); \
           link.rel = 'stylesheet'; link.href = '/slow.css'; \
           document.head.append(link); \
           setTimeout(() => document.title = 'added', 0); \
         }, 50);</script>";
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        (
            "/slow.css",
            Route::ok("text/css", "p { color: green }").with_delay(Duration::from_secs(2)),
        ),
    ]);
    let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_flags(
        true,
        false,
        gfx::SystemColors::DEFAULT,
        Default::default(),
        delay,
        in_memory(),
    );
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    let mut viz = DrivenViz::new(viz_rx, begin_frames);
    web_contents.navigate(server.url("/"));
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the sheet added",
        |_, msg| matches!(msg, Some(RendererHostMsg::UpdateTitle(title)) if title == "added"),
    );
    // Past the delay, while the sheet blocks it.
    let until = std::time::Instant::now() + delay * 2;
    viz.run_until(&mut web_contents, &host_rx, "the delay", |_, _| {
        std::time::Instant::now() >= until
    });
    assert!(
        viz.frames
            .iter()
            .all(|token| !viz.resources[token].is_empty()),
        "no empty frame"
    );
    web_contents.shutdown();
}

/// A renderer launched again has a frame sink of its own: Viz forgets the
/// old one and hears of the new one before anything from the new renderer,
/// which comes only on the new sink. What the old renderer still sends (it
/// isn't waited for) is on a sink Viz has forgotten, so it can't stand for
/// the new one's answers.
#[test]
fn a_renderer_launched_again_has_a_frame_sink_of_its_own() {
    let (mut web_contents, _host_rx, viz_rx, _begin_frames) = tab_with_viz();
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    let old = web_contents.frame_sink_id();
    let old_process = web_contents.frame_sink_process();
    // Gone as far as the tab knows, though its threads still run.
    web_contents.on_renderer_message(&RendererHostMsg::RendererGone);
    web_contents.navigate("about:blank");
    let new = web_contents.frame_sink_id();
    assert_ne!(new, old);
    let (mut invalidated, mut registered) = (false, false);
    let deadline = std::time::Instant::now() + TIMEOUT;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match viz_rx
            .recv_timeout(left)
            .expect("the new renderer asks Viz")
        {
            VizMsg::InvalidateFrameSinkId(sink) => {
                assert_eq!(sink, old);
                assert!(!registered, "the old sink goes first");
                invalidated = true;
            }
            // The old one, registered as the tab was made.
            VizMsg::RegisterFrameSinkId(sink, ..) if sink == old && !invalidated => {}
            VizMsg::RegisterFrameSinkId(sink, process, _) => {
                assert_eq!(sink, new);
                // Its images are counted as the new renderer's.
                assert_eq!(process, web_contents.frame_sink_process());
                assert_ne!(process, old_process);
                assert!(invalidated);
                registered = true;
            }
            VizMsg::FrameSink(sink, _) if sink == new => {
                assert!(registered, "Viz hears of the sink first");
                break;
            }
            VizMsg::FrameSink(sink, _) => assert_eq!(sink, old),
            _ => {}
        }
    }
    web_contents.shutdown();
}

/// A renderer given a viewport before it has a document asks for a frame.
/// The main frame for it has nothing to update, and must still end, or
/// the compositor never answers that `BeginFrame` and nothing is drawn
/// again. The other tests navigate first, so their first main frame has a
/// document.
#[test]
fn a_begin_frame_before_any_document_is_answered() {
    let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
    let mut viz = DrivenViz::new(viz_rx, begin_frames);
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the BeginFrame's answer",
        // Checked before each BeginFrame goes out: the first is answered.
        |viz, _| viz.issued >= 1 && !viz.begin_frames.is_pending(),
    );

    // A document after it still loads and is drawn.
    web_contents.navigate("about:blank");
    let latest = web_contents.latest_navigation_id();
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the load",
        |_, msg| matches!(msg, Some(RendererHostMsg::DidFinishLoad { navigation_id, .. }) if *navigation_id == latest),
    );
    web_contents.request_visual_state(1);
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the loaded page's frame",
        |_, msg| match msg {
            Some(RendererHostMsg::VisualStateReady {
                request_id: 1,
                frame_token,
            }) => {
                assert!(frame_token.is_some(), "the loaded page is drawn");
                true
            }
            _ => false,
        },
    );
    web_contents.shutdown();
}

/// A document's load is told as it ends, whatever is drawn (as Chromium's
/// `DidFinishLoad`, which no frame waits for): a tab whose renderer is
/// given no `BeginFrame` draws nothing (as one hidden before its next frame
/// is drawn), and hears it all the same.
#[test]
fn a_load_is_told_with_no_frame_drawn() {
    // Viz never sends a `BeginFrame`: the renderer's frames wait forever.
    let (mut web_contents, host_rx, _viz_rx, _begin_frames) = tab_with_viz();
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    web_contents.navigate("about:blank");
    let latest = web_contents.latest_navigation_id();
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT)
            .expect("the load is told with no frame drawn");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if navigation_id == latest)
        {
            break;
        }
    }
    web_contents.shutdown();
}

/// A renderer answers a visual state whoever asks, with no flag of
/// automation's or web tests' (as Chromium's `VisualStateRequest`), naming
/// the frame that shows the page: the test harness's, an automation's
/// capture, a test's wait all ask for one.
#[test]
fn a_renderer_answers_a_visual_state_with_its_frame() {
    let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
    let mut viz = DrivenViz::new(viz_rx, begin_frames);
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    web_contents.navigate("about:blank");
    let latest = web_contents.latest_navigation_id();
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the load",
        |_, msg| matches!(msg, Some(RendererHostMsg::DidFinishLoad { navigation_id, .. }) if *navigation_id == latest),
    );
    web_contents.request_visual_state(7);
    let mut answered = None;
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the visual state",
        |viz, msg| {
            if let Some(RendererHostMsg::VisualStateReady {
                request_id: 7,
                frame_token,
            }) = msg
            {
                answered = Some(frame_token.expect("it names the frame drawn"));
            }
            answered.is_some_and(|token| viz.frames.contains(&token))
        },
    );
    web_contents.shutdown();
}

/// The browser hears a renderer has gone once the channel from it closes,
/// so `RendererGone` comes once and last: nothing the renderer's threads
/// sent, the compositor's swap promises included, can follow it.
#[test]
fn the_renderer_going_is_the_last_message() {
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate("about:blank");
    let latest = web_contents.latest_navigation_id();
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        web_contents.on_renderer_message(&msg);
        if matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if navigation_id == latest)
        {
            break;
        }
    }
    web_contents.shutdown();
    // Shut down, the IO thread has gone too, and the channel to the test
    // with it: everything that is left is here. `shutdown()` already
    // removed the host from `hosts`, so read the raw events from `host_rx`.
    // (Bounded: a channel that stays open fails the test rather than hanging it.)
    let mut rest = Vec::new();
    loop {
        match host_rx.recv_timeout(TIMEOUT) {
            Ok(ContentsEvent::Renderer { msg, .. }) => rest.push(msg),
            Ok(_) => {}
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => panic!("the channel stays open: {rest:?}"),
        }
    }
    let gone = rest
        .iter()
        .filter(|m| matches!(m, RendererHostMsg::RendererGone))
        .count();
    assert_eq!(gone, 1, "{rest:?}");
    assert!(
        matches!(rest.last(), Some(RendererHostMsg::RendererGone)),
        "{rest:?}"
    );
}

/// A document's timers and animation frames go with it. The old one's
/// `requestAnimationFrame` loop would otherwise keep the renderer asking for
/// frames (and running script for a page no one sees) forever; the new
/// page looks the same either way.
#[test]
fn a_new_document_stops_the_old_ones_animation_frames() {
    let server = server(&[
        (
            "/animated",
            Route::ok(
                "text/html",
                "<script>function f() { requestAnimationFrame(f) } requestAnimationFrame(f)</script>",
            ),
        ),
        ("/still", Route::ok("text/html", "<p>still</p>")),
    ]);
    let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
    let mut viz = DrivenViz::new(viz_rx, begin_frames);
    web_contents.resize(gfx::Size::new(200, 200), 1.0);

    web_contents.navigate(server.url("/animated"));
    viz.until_loaded(&mut web_contents, &host_rx);
    let loaded = viz.issued;
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the animation's frames",
        |viz, _| viz.issued >= loaded + 10,
    );

    web_contents.navigate(server.url("/still"));
    viz.until_loaded(&mut web_contents, &host_rx);
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the renderer to stop asking for frames",
        |viz, _| viz.idle(),
    );
    web_contents.shutdown();
}

/// Waits for the next commit and the title that follows it.
pub(crate) fn next_commit(
    web_contents: &mut TestTab,
    host_rx: &Receiver<ContentsEvent>,
) -> (u64, String, String) {
    let mut committed = None;
    loop {
        let msg = next_message(web_contents, host_rx, TIMEOUT).expect("renderer answers");
        web_contents.on_renderer_message(&msg);
        match msg {
            RendererHostMsg::DidCommitNavigation {
                navigation_id, url, ..
            } => committed = Some((navigation_id, url)),
            RendererHostMsg::UpdateTitle(title) => {
                let (id, url) = committed.expect("commit before title");
                return (id, String::from(url), title.into_inner());
            }
            _ => {}
        }
    }
}

/// Navigates a fresh tab to `url` and returns the committed URL and the
/// title the renderer reported.
fn navigate(url: &str) -> (String, String) {
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate(url);
    let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
    web_contents.shutdown();
    (committed, title)
}

pub(crate) fn server(routes: &[(&str, Route)]) -> TestServer {
    TestServer::start(
        routes
            .iter()
            .map(|(path, route)| (path.to_string(), route.clone()))
            .collect::<HashMap<_, _>>(),
    )
    .expect("test server starts")
}

#[test]
fn file_url_is_fetched_by_the_browser_and_parsed_by_the_renderer() {
    let temp = base::ScopedTempDir::new("navigation").unwrap();
    let path = temp.path().join("page one.html");
    std::fs::write(
        &path,
        "<!DOCTYPE html><title>  Hello \n world </title><p>body",
    )
    .unwrap();
    let url = browser::loader::file_url(&path).unwrap();

    let (committed, title) = navigate(&url);
    assert_eq!(committed, url);
    assert_eq!(title, "Hello world");
}

#[test]
fn http_with_redirect_and_charset() {
    let server = server(&[
        ("/old", Route::redirect(302, "/new")),
        // "日本" in Shift_JIS, declared only in the header.
        (
            "/new",
            Route::ok(
                "text/html; charset=shift_jis",
                &b"<title>\x93\xfa\x96\x7b</title>"[..],
            ),
        ),
    ]);
    let (committed, title) = navigate(&server.url("/old"));
    assert_eq!(committed, server.url("/new"));
    assert_eq!(title, "日本");
}

/// The next redirect a navigation of the tab reaches, held: the tab isn't
/// told of it. The renderer's messages before it go to the tab.
fn held_redirect(
    web_contents: &mut TestTab,
    host_rx: &Receiver<ContentsEvent>,
) -> (u64, protocol::network::RedirectInfo) {
    loop {
        match host_rx.recv_timeout(TIMEOUT).expect("the redirect comes") {
            ContentsEvent::NavigationRedirected {
                navigation_id,
                redirect,
                ..
            } => return (navigation_id, redirect),
            event => {
                if let Some(msg) = renderer_message(web_contents, event) {
                    web_contents.on_renderer_message(&msg);
                }
            }
        }
    }
}

/// The next response a navigation of the tab has, held: the tab isn't
/// told of it (nor of what of its body comes after).
fn held_response(web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>) -> ContentsEvent {
    loop {
        match host_rx.recv_timeout(TIMEOUT).expect("the response comes") {
            event @ ContentsEvent::NavigationResponseStarted { .. } => return event,
            event => {
                if let Some(msg) = renderer_message(web_contents, event) {
                    web_contents.on_renderer_message(&msg);
                }
            }
        }
    }
}

/// A navigation commits on the UI thread once it has its response; one
/// that another replaced commits nothing, however late its response comes.
#[test]
fn a_replaced_navigations_response_commits_nothing() {
    let server = server(&[
        ("/a", Route::ok("text/html", "<title>a</title>")),
        ("/b", Route::ok("text/html", "<title>b</title>")),
    ]);
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate(server.url("/a"));
    let a = held_response(&mut web_contents, &host_rx);
    web_contents.navigate(server.url("/b"));
    web_contents.on_navigation_event(a);
    let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
    assert_eq!(
        (committed.as_str(), title.as_str()),
        (server.url("/b").as_str(), "b")
    );
    web_contents.shutdown();
}

/// A navigation waits at a redirect until the tab, on the UI thread, lets
/// it go on; one that another navigation replaced goes no further, and
/// letting it go on lets nothing else go.
#[test]
fn a_navigation_waits_at_a_redirect_for_the_tab() {
    let server = server(&[
        ("/old", Route::redirect(302, "/new")),
        ("/new", Route::ok("text/html", "<title>new</title>")),
        ("/other", Route::redirect(302, "/last")),
        ("/last", Route::ok("text/html", "<title>last</title>")),
    ]);
    let requested = |path: &str| server.requests().iter().any(|r| r.target == path);
    let (mut web_contents, host_rx) = tab();

    web_contents.navigate(server.url("/old"));
    let (old, old_redirect) = held_redirect(&mut web_contents, &host_rx);
    assert_eq!(old, web_contents.latest_navigation_id());
    assert_eq!(old_redirect.new_url, server.url("/new"));
    assert_eq!(old_redirect.response.status, 302);

    web_contents.navigate(server.url("/other"));
    let (other, other_redirect) = held_redirect(&mut web_contents, &host_rx);
    assert_ne!(other, old);
    // The replaced navigation's redirect: neither it nor the latest goes on.
    let main = web_contents.frame_tree().root();
    web_contents.on_navigation_redirected(main, old, &old_redirect);
    std::thread::sleep(Duration::from_millis(300));
    assert!(!requested("/new"), "the replaced navigation went on");
    assert!(
        !requested("/last"),
        "the latest went on before its redirect was"
    );

    web_contents.on_navigation_redirected(main, other, &other_redirect);
    let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
    assert_eq!(
        (committed.as_str(), title.as_str()),
        (server.url("/last").as_str(), "last")
    );
    assert!(!requested("/new"));
    web_contents.shutdown();
}

/// The tab's title follows `document.title`: the
/// renderer sends the main frame's when it may have changed and differs
/// from the last it sent, as parsed, set by script, set again to the same
/// (not sent; in the same task, and in one of its own), changed by a timer
/// (twice in one task: sent once), longer
/// than a tab takes (cut to `MAX_TITLE_CHARS`), and gone; a child frame's,
/// parsed or set, never.
#[test]
fn the_tab_title_follows_document_title() {
    let page = r#"<!DOCTYPE html>
<title>  First  </title>
<iframe srcdoc="<title>child</title><script>document.title = 'child set'</script>"></iframe>
<script>
document.title = 'Second';
document.title = 'Second';
onload = () => {
  // The same title, in a task of its own: not sent again.
  setTimeout(() => document.title = 'Second', 50);
  setTimeout(() => {
    document.querySelector('title').textContent = 'not sent';
    document.title = 'Third';
    setTimeout(() => {
      document.title = 'x'.repeat(5000);
      setTimeout(() => document.querySelector('title').remove());
    });
  }, 100);
};
</script>"#;
    let server = server(&[("/", Route::ok("text/html", page))]);
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate(server.url("/"));
    let mut titles = Vec::new();
    let mut long = None;
    while titles.last().is_none_or(|title: &String| !title.is_empty()) {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        web_contents.on_renderer_message(&msg);
        if let RendererHostMsg::UpdateTitle(title) = msg {
            if title.len() > 100 {
                long = Some(web_contents.title().to_owned());
            }
            titles.push(if title.len() > 100 {
                format!("{} x", title.len())
            } else {
                title.into_inner()
            });
        }
    }
    // Nothing more comes.
    let late: Vec<_> = std::iter::from_fn(|| {
        next_message(&mut web_contents, &host_rx, Duration::from_millis(300)).ok()
    })
    .filter_map(|msg| match msg {
        RendererHostMsg::UpdateTitle(title) => Some(title),
        _ => None,
    })
    .collect();
    assert_eq!(titles, ["First", "Second", "Third", "4096 x", ""]);
    assert!(late.is_empty(), "{late:?}");
    assert_eq!(
        long.map(|title| title.chars().count()),
        Some(browser::MAX_TITLE_CHARS)
    );
    web_contents.shutdown();
}

/// A `srcdoc` document, which commits in a task of its own, commits with
/// nothing else to wake the renderer, though script set it late in the
/// loop's turn (a message's listener, which runs after the turn's queued
/// commits): no `BeginFrame` (no one plays Viz), no timer, and the page's
/// parser waits for a script whose response never comes, so no
/// `DOMContentLoaded` and no network-quiet timer either. The child's
/// script sets the page's title, which the browser hears.
#[test]
fn a_srcdoc_document_commits_with_nothing_else_to_wake_the_renderer() {
    let page = r#"<!DOCTYPE html>
<iframe></iframe>
<script>
onmessage = () => {
  document.querySelector('iframe').srcdoc =
      "<script>parent.document.title = 'from the srcdoc'<\/script>";
};
postMessage('go', '*');
</script>
<script src="/held.js"></script>"#;
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        (
            "/held.js",
            Route::ok("text/javascript", "").with_delay(Duration::from_secs(600)),
        ),
    ]);
    let (mut web_contents, host_rx, _viz_rx, _begin_frames) = tab_with_viz();
    web_contents.navigate(server.url("/"));
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        let msg = next_message(&mut web_contents, &host_rx, left)
            .expect("the srcdoc document's script sets the title");
        web_contents.on_renderer_message(&msg);
        if matches!(&msg, RendererHostMsg::UpdateTitle(title) if title == "from the srcdoc") {
            break;
        }
    }
    web_contents.shutdown();
}

/// A title the `load` handler sets reaches the browser before DevTools
/// hears the `load`: a client that asks for the title then (WebDriver's,
/// after a navigation) has it.
#[test]
fn the_title_goes_before_devtools_hears_the_load() {
    let page = "<!DOCTYPE html><body onload=\"document.title = 'One'\">";
    let server = server(&[("/", Route::ok("text/html", page))]);
    let (mut web_contents, host_rx) = tab();
    web_contents.devtools_attach("s");
    for command in [
        r#"{"id":1,"method":"Page.enable"}"#,
        r#"{"id":2,"method":"Page.setLifecycleEventsEnabled","params":{"enabled":true}}"#,
    ] {
        web_contents
            .devtools_message("s", command.into(), false)
            .expect("the command is sent");
    }
    web_contents.navigate(server.url("/"));
    let mut titles = Vec::new();
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        web_contents.on_renderer_message(&msg);
        match msg {
            RendererHostMsg::UpdateTitle(title) => titles.push(title),
            RendererHostMsg::DevToolsMessage { message, .. }
                if message.contains("\"Page.lifecycleEvent\"")
                    && message.contains("\"name\":\"load\"") =>
            {
                break;
            }
            _ => {}
        }
    }
    assert_eq!(titles.last().map(|t| t.as_str()), Some("One"), "{titles:?}");
    web_contents.shutdown();
}

/// The platform's system colors the browser gives its renderer are what
/// a page's style and its canvas's colors compute to.
#[test]
fn the_renderer_has_the_browsers_system_colors() {
    let page = r#"<!DOCTYPE html>
<p style="color: ButtonText; background-color: field">text</p>
<canvas></canvas>
<script>
onload = () => {
  const style = getComputedStyle(document.querySelector('p'));
  const ctx = document.querySelector('canvas').getContext('2d');
  ctx.fillStyle = 'GrayText';
  document.title = [style.color, style.backgroundColor, ctx.fillStyle].join(' / ');
};
</script>"#;
    let server = server(&[("/", Route::ok("text/html", page))]);
    let colors = gfx::SystemColors {
        button_text: gfx::Color::rgb(1, 2, 3),
        field: gfx::Color::rgb(4, 5, 6),
        gray_text: gfx::Color::rgb(7, 8, 9),
        ..gfx::SystemColors::DEFAULT
    };
    let (mut web_contents, host_rx) = tab_for_colors(false, colors);
    web_contents.navigate(server.url("/"));
    let title = loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        web_contents.on_renderer_message(&msg);
        // The new document's empty one first.
        if let RendererHostMsg::UpdateTitle(title) = msg
            && !title.is_empty()
        {
            break title;
        }
    };
    assert_eq!(title, "rgb(1, 2, 3) / rgb(4, 5, 6) / #070809");
    web_contents.shutdown();
}

/// `about:gpulost` has Viz lose the GPU device, and navigates nowhere
/// (Chromium's debug URLs).
#[test]
fn the_gpu_lost_url_loses_the_gpu_and_navigates_nowhere() {
    let (mut web_contents, _host_rx, viz_rx, _begin_frames) = tab_with_viz();
    web_contents.navigate("about:gpulost");
    assert_eq!(web_contents.latest_navigation_id(), 0);
    assert_eq!(web_contents.visible_url(), None);
    let sent: Vec<VizMsg> = viz_rx.try_iter().collect();
    let lost = sent
        .iter()
        .filter(|msg| matches!(msg, VizMsg::Display(DisplayMsg::LoseContext)))
        .count();
    assert_eq!(lost, 1, "{sent:?}");
    web_contents.shutdown();
}

/// `about:gpucrash` crashes the GPU process, and navigates nowhere; with
/// Viz in the browser's threads there is none to crash, and Viz is told
/// nothing (the browser's own threads are not to be ended).
#[test]
fn the_gpu_crash_url_crashes_only_a_gpu_process_and_navigates_nowhere() {
    let (mut web_contents, _host_rx, viz_rx, _begin_frames) = tab_with_viz();
    viz_rx.try_iter().for_each(drop);
    web_contents.navigate("about:gpucrash");
    assert_eq!(web_contents.latest_navigation_id(), 0);
    assert_eq!(web_contents.visible_url(), None);
    let sent: Vec<VizMsg> = viz_rx.try_iter().collect();
    assert!(sent.is_empty(), "{sent:?}");
    web_contents.shutdown();
}

/// `about:gpuhang` hangs the GPU process, for its watchdog to end it, and
/// navigates nowhere; with Viz in the browser's threads nothing would end
/// it, and Viz is told nothing.
#[test]
fn the_gpu_hang_url_hangs_only_a_gpu_process_and_navigates_nowhere() {
    let (mut web_contents, _host_rx, viz_rx, _begin_frames) = tab_with_viz();
    viz_rx.try_iter().for_each(drop);
    web_contents.navigate("about:gpuhang");
    assert_eq!(web_contents.latest_navigation_id(), 0);
    assert_eq!(web_contents.visible_url(), None);
    let sent: Vec<VizMsg> = viz_rx.try_iter().collect();
    assert!(sent.is_empty(), "{sent:?}");
    web_contents.shutdown();
}

/// When Viz takes a new GPU device, it tells each client by the end it
/// was registered with: the tab's end tells its local root's compositor,
/// which lets go of every shared image it made.
#[test]
fn losing_the_gpu_drops_the_renderers_shared_images() {
    let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, false);
    web_contents.resize(gfx::Size::new(200, 200), 1.0);
    web_contents.navigate("data:text/html,<p>tiles");
    let mut viz = DrivenViz::new(viz_rx, begin_frames);
    viz.until_loaded(&mut web_contents, &host_rx);
    viz.run_until(&mut web_contents, &host_rx, "tiles on the GPU", |viz, _| {
        !viz.shared_images.is_empty()
    });
    let before = viz.shared_images.clone();
    web_contents
        .frame_sink_client()
        .send(CompositorFrameSinkClientMsg::ContextLost);
    // Those it had are destroyed (and the tiles made again, as new ones).
    viz.run_until(
        &mut web_contents,
        &host_rx,
        "the shared images of the lost GPU to go",
        |viz, _| before.is_disjoint(&viz.shared_images),
    );
    web_contents.shutdown();
}

/// A link to a new tab isn't navigated to here: the embedder opens it,
/// once it passes the same checks (no other schemes, no local file from a
/// page that isn't one).
#[test]
fn a_link_to_a_new_tab_is_handed_to_the_embedder() {
    let (mut web_contents, _host_rx, _viz_rx, _begin_frames) = tab_with_viz();
    let main = web_contents.frame_tree().root_local_token();
    let open = |web_contents: &mut TestTab, url: &str, disposition| {
        web_contents.on_renderer_message(&RendererHostMsg::OpenUrl {
            initiator: main,
            url: protocol::BoundedUrl::try_new(url).unwrap(),
            disposition,
            new_window: true,
            has_user_activation: false,
            noreferrer: false,
            referrer_policy: Default::default(),
        });
    };
    open(
        &mut web_contents,
        "https://a.test/",
        WindowOpenDisposition::NewBackgroundTab,
    );
    open(
        &mut web_contents,
        "https://b.test/",
        WindowOpenDisposition::NewForegroundTab,
    );
    open(
        &mut web_contents,
        "mailto:a@b.test",
        WindowOpenDisposition::NewForegroundTab,
    );
    open(
        &mut web_contents,
        "file:///etc/hosts",
        WindowOpenDisposition::NewForegroundTab,
    );
    assert_eq!(web_contents.latest_navigation_id(), 0, "not here");
    let opened: Vec<(String, WindowOpenDisposition)> = web_contents
        .take_opened()
        .into_iter()
        .map(|params: OpenUrlParams| (params.url, params.disposition))
        .collect();
    assert_eq!(
        opened,
        [
            (
                "https://a.test/".into(),
                WindowOpenDisposition::NewBackgroundTab
            ),
            (
                "https://b.test/".into(),
                WindowOpenDisposition::NewForegroundTab
            ),
        ]
    );
    assert_eq!(web_contents.take_opened(), []);
}

/// The main frame's navigation `url` as the page asks for it
/// (`BeginNavigation`, the main frame asking).
fn page_navigates(web_contents: &mut TestTab, url: &str) {
    let main = web_contents.frame_tree().root_local_token();
    web_contents.on_renderer_message(&RendererHostMsg::BeginNavigation {
        frame: protocol::FrameToken::Local(main),
        initiator: main,
        id: 1,
        kind: BeginNavigationKind::To {
            url: protocol::BoundedUrl::try_new(url).unwrap(),
            replace: false,
            post_data: None,
            form_submission: false,
        },
        devtools_initiator: None,
        history_in_new_child_frame: false,
        load_flags: Default::default(),
        has_user_activation: false,
        referrer_policy: Default::default(),
    });
}

/// A page may not navigate to a `data:` URL, here or in a new tab
/// (Chromium's `DataUrlNavigationThrottle`); the user may.
#[test]
fn a_page_may_not_navigate_to_a_data_url() {
    let (mut web_contents, _host_rx, _viz_rx, _begin_frames) = tab_with_viz();
    page_navigates(&mut web_contents, "data:text/html,x");
    web_contents.on_renderer_message(&RendererHostMsg::OpenUrl {
        initiator: web_contents.frame_tree().root_local_token(),
        url: protocol::BoundedUrl::try_new("data:text/html,x").unwrap(),
        disposition: WindowOpenDisposition::NewForegroundTab,
        new_window: true,
        has_user_activation: false,
        noreferrer: false,
        referrer_policy: Default::default(),
    });
    assert_eq!(web_contents.latest_navigation_id(), 0);
    assert_eq!(web_contents.take_opened(), []);
    web_contents.navigate("data:text/html,x");
    assert_eq!(web_contents.latest_navigation_id(), 1);
    web_contents.shutdown();
}

/// Invalid `PostData` (disallowed MIME, CR/LF injection, or non-HTTP(S) URL)
/// kills the offending renderer with `BadMessageReason::InvalidPostData` on
/// both `BeginNavigation` and `CreateNewWindow`.
#[test]
fn invalid_post_data_kills_renderer() {
    let cases = [
        ("https://a.test/post", "application/json"),
        ("https://a.test/post", "text/plain\r\nX-Evil: 1"),
        ("javascript:alert(1)", "text/plain"),
        ("data:text/html,hi", "application/x-www-form-urlencoded"),
    ];
    for (url, ct) in cases {
        let (mut web_contents, _host_rx, _viz_rx, _begin_frames) = tab_with_viz();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.on_renderer_message(&RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Local(main),
            initiator: main,
            id: 1,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(url).unwrap(),
                replace: false,
                post_data: Some(protocol::network::PostData::inline(
                    ct.to_owned(),
                    protocol::BigBuffer::copy_from_slice(b"k=v"),
                )),
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: true,
            referrer_policy: Default::default(),
        });
        assert!(web_contents.is_crashed(), "BeginNavigation {url} {ct}");
        assert_eq!(web_contents.latest_navigation_id(), 0, "{url} {ct}");
        web_contents.shutdown();
    }

    for (url, ct) in [
        ("", "text/plain"),
        ("https://a.test/pop", "application/octet-stream"),
    ] {
        let (mut web_contents, _host_rx, _viz_rx, _begin_frames) = tab_with_viz();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.on_renderer_message(&RendererHostMsg::CreateNewWindow {
            request_id: 9,
            opener: main,
            url: protocol::BoundedUrl::try_new(url).unwrap(),
            name: protocol::BoundedFrameName::new(),
            user_gesture: true,
            noopener: true,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: Some(protocol::network::PostData::inline(
                ct.to_owned(),
                protocol::BigBuffer::copy_from_slice(b"k=v"),
            )),
            form_submission: false,
        });
        assert!(web_contents.is_crashed(), "CreateNewWindow {url} {ct}");
        assert!(web_contents.take_new_windows().is_empty(), "{url} {ct}");
        web_contents.shutdown();
    }

    // Valid `CreateNewWindow` with `post_data` preserves it through `open_url_params()`.
    let (mut web_contents, _host_rx, _viz_rx, _begin_frames) = tab_with_viz();
    web_contents.set_opens_windows(true);
    let main = web_contents.frame_tree().root_local_token();
    let pd = protocol::network::PostData::inline(
        "text/plain".to_owned(),
        protocol::BigBuffer::copy_from_slice(b"hello=world\r\n"),
    );
    web_contents.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 10,
        opener: main,
        url: protocol::BoundedUrl::try_new("https://a.test/pop").unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: true,
        noopener: true,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: Some(pd.clone()),
        form_submission: false,
    });
    assert!(!web_contents.is_crashed());
    let opened = web_contents.take_new_windows();
    assert_eq!(opened.len(), 1);
    assert_eq!(opened[0].url, "https://a.test/pop");
    let _params = opened[0].open_url_params();
    web_contents.shutdown();
}

/// Of `about:` URLs a page may navigate its main frame to `about:blank`
/// alone: not to the browser's own pages, nor to its debug URLs (so that
/// no page can crash the GPU: Chromium's are only for the user's own
/// navigations), nor to `about:srcdoc`, a child frame's.
#[test]
fn a_page_may_navigate_to_about_blank_alone() {
    let (mut web_contents, _host_rx, viz_rx, _begin_frames) = tab_with_viz();
    for url in [
        "about:gpucrash",
        "about:gpuhang",
        "about:gpulost",
        "about:crash",
        "about:demo",
        "about:memory",
        "about:srcdoc",
        "about:BLANK",
    ] {
        page_navigates(&mut web_contents, url);
        assert_eq!(web_contents.latest_navigation_id(), 0, "{url}");
        assert!(!web_contents.is_crashed(), "{url}");
    }
    let sent: Vec<VizMsg> = viz_rx.try_iter().collect();
    assert!(
        !sent
            .iter()
            .any(|msg| matches!(msg, VizMsg::Display(DisplayMsg::LoseContext))),
        "{sent:?}"
    );
    page_navigates(&mut web_contents, "about:blank#top");
    assert_eq!(web_contents.latest_navigation_id(), 1);
    web_contents.shutdown();
}

#[test]
fn built_in_pages() {
    assert_eq!(navigate("about:demo").1, "machopo demo");
    assert_eq!(navigate("about:memory").1, "about:memory");
    assert_eq!(navigate("about:blank").1, "");
}

/// It is made once the processes have answered, and a navigation that comes
/// before takes its place.
#[test]
fn about_memory_gives_way_to_the_next_navigation() {
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate("about:memory");
    web_contents.navigate("about:demo");
    let (id, _, title) = next_commit(&mut web_contents, &host_rx);
    assert_eq!((id, title.as_str()), (2, "machopo demo"));
    web_contents.navigate("about:memory");
    web_contents.navigate("about:memory");
    let (id, _, title) = next_commit(&mut web_contents, &host_rx);
    assert_eq!((id, title.as_str()), (4, "about:memory"));
    assert_eq!(web_contents.visible_url(), Some("about:memory"));
    web_contents.shutdown();
}

#[test]
fn failed_loads_commit_an_error_page() {
    assert_eq!(
        navigate("file:///definitely/not/here.html").1,
        "This file can't be opened"
    );
    let refused = refused_port();
    assert_eq!(
        navigate(&format!("http://127.0.0.1:{}/", refused.port())).1,
        "127.0.0.1"
    );
    assert_eq!(navigate("gopher://example.com/").1, "example.com");
}

#[test]
fn the_last_navigation_wins() {
    let (mut web_contents, host_rx) = tab();
    // The first goes to the network, the second commits at once; the
    // first's commit then arrives last and must be dropped.
    let server = server(&[("/slow", Route::ok("text/html", "<title>first</title>"))]);
    web_contents.navigate(server.url("/slow"));
    web_contents.navigate("about:demo");
    let (id, _, title) = next_commit(&mut web_contents, &host_rx);
    assert_eq!((id, title.as_str()), (2, "machopo demo"));
    // Nothing else commits.
    let late = next_message(&mut web_contents, &host_rx, Duration::from_secs(2));
    assert!(
        !matches!(late, Ok(RendererHostMsg::DidCommitNavigation { .. })),
        "{late:?}"
    );
    web_contents.shutdown();
}

mod links {
    //! Links the renderer follows, and the history they make: input goes
    //! to the renderer, which hit tests the page it laid out; and when the
    //! browser hears the input was handled.

    use protocol::input::{InputEvent, Modifiers, MouseButton, ScrollDelta};
    use protocol::renderer::CursorType;

    use super::*;

    /// Links as 50px-high blocks, one under another.
    fn page(links: &[&str]) -> String {
        let links: String = links
            .iter()
            .map(|href| format!("<a href='{href}'></a>"))
            .collect();
        format!(
            "<!DOCTYPE html><style>html, body {{ margin: 0 }} a {{ display: block; height: 50px }}</style>{links}<div id=x></div>"
        )
    }

    /// Hands every message to `web_contents` and returns the first that
    /// `wanted` picks.
    fn wait_for<T>(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        mut wanted: impl FnMut(&RendererHostMsg) -> Option<T>,
    ) -> T {
        loop {
            let msg = next_message(web_contents, host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let Some(found) = wanted(&msg) {
                return found;
            }
        }
    }

    /// End-to-end HTTP `POST` form submission: `reload()` and `go_back()`
    /// replay `POST` with `Content-Type`, body, and `Origin`; a `302` redirect
    /// to `GET` clears stored `post_data` so `reload()` sends `GET`; a `307`
    /// redirect preserves `POST` across `reload()`.
    #[test]
    fn post_data_replay_and_redirect_clear() {
        let form = |action: &str, name: &str, val: &str| {
            format!(
                "<!doctype html><form id=f method=post enctype=\"text/plain\" action=\"{action}\">\
                 <input name=\"{name}\" value=\"{val}\"></form>\
                 <script>addEventListener('load', () => setTimeout(() => f.submit(), 0));</script>"
            )
        };
        let srv = server(&[
            ("/f-echo", Route::ok("text/html", form("/echo", "k", "v"))),
            ("/echo", Route::ok("text/html", "<title>echo</title>")),
            ("/other", Route::ok("text/html", "<title>other</title>")),
            (
                "/f-302",
                Route::ok("text/html", form("/redir302", "r", "1")),
            ),
            ("/redir302", Route::redirect(302, "/land")),
            ("/land", Route::ok("text/html", "<title>land</title>")),
            (
                "/f-307",
                Route::ok("text/html", form("/redir307", "r", "2")),
            ),
            ("/redir307", Route::redirect(307, "/kept")),
            ("/kept", Route::ok("text/html", "<title>kept</title>")),
        ]);
        let origin = url::Url::parse(&srv.url("/"))
            .expect("server url")
            .origin()
            .ascii_serialization();
        let (mut web_contents, host_rx) = tab();
        let wait_title = |wc: &mut TestTab, expected: &str| {
            wait_for(wc, &host_rx, |msg| match msg {
                RendererHostMsg::UpdateTitle(t) if t == expected => Some(()),
                _ => None,
            });
        };
        let wait_latest_load = |wc: &mut TestTab| {
            let latest = wc.latest_navigation_id();
            wait_for(wc, &host_rx, |msg| match msg {
                RendererHostMsg::DidFinishLoad { navigation_id, .. }
                    if *navigation_id == latest =>
                {
                    Some(())
                }
                _ => None,
            });
        };

        // 1. Direct POST, reload replay, and back-forward replay.
        web_contents.navigate(srv.url("/f-echo"));
        wait_title(&mut web_contents, "echo");
        web_contents.reload();
        wait_latest_load(&mut web_contents);
        web_contents.navigate(srv.url("/other"));
        wait_title(&mut web_contents, "other");
        assert!(web_contents.go_back());
        wait_latest_load(&mut web_contents);

        let echo_reqs: Vec<_> = srv
            .requests()
            .into_iter()
            .filter(|r| r.target == "/echo")
            .collect();
        assert_eq!(echo_reqs.len(), 3, "{echo_reqs:?}");
        for req in &echo_reqs {
            assert_eq!(req.method, "POST");
            assert_eq!(req.header("content-type"), Some("text/plain"));
            assert_eq!(req.header("origin"), Some(origin.as_str()));
            assert_eq!(req.body, b"k=v\r\n");
        }

        // 2. POST -> 302 -> GET clears saved post_data before reload.
        web_contents.navigate(srv.url("/f-302"));
        wait_title(&mut web_contents, "land");
        web_contents.reload();
        wait_latest_load(&mut web_contents);

        let land_reqs: Vec<_> = srv
            .requests()
            .into_iter()
            .filter(|r| r.target == "/land")
            .collect();
        assert_eq!(land_reqs.len(), 2, "{land_reqs:?}");
        for req in &land_reqs {
            assert_eq!(req.method, "GET");
            assert_eq!(req.header("content-type"), None);
            assert_eq!(req.header("origin"), None);
            assert!(req.body.is_empty());
        }

        // 3. POST -> 307 -> POST preserves saved post_data across reload.
        web_contents.navigate(srv.url("/f-307"));
        wait_title(&mut web_contents, "kept");
        web_contents.reload();
        wait_latest_load(&mut web_contents);

        let kept_reqs: Vec<_> = srv
            .requests()
            .into_iter()
            .filter(|r| r.target == "/kept")
            .collect();
        assert_eq!(kept_reqs.len(), 2, "{kept_reqs:?}");
        for req in &kept_reqs {
            assert_eq!(req.method, "POST");
            assert_eq!(req.header("content-type"), Some("text/plain"));
            assert_eq!(req.header("origin"), Some(origin.as_str()));
            assert_eq!(req.body, b"r=2\r\n");
        }

        web_contents.shutdown();
    }

    /// `about:crash` ends the renderer, and nothing more comes from it; the
    /// tab stays, and its next navigation launches another renderer, with
    /// the history it had and a frame sink of its own.
    #[test]
    fn the_next_navigation_after_a_crash_launches_a_renderer() {
        let server = server(&[("/", Route::ok("text/html", page(&["/a"])))]);
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &server.url("/"));
        let before = web_contents.surface_id();
        web_contents.navigate("about:crash");
        assert!(web_contents.is_crashed());
        assert_eq!(web_contents.visible_url(), Some(server.url("/").as_str()));
        // Not even `RendererGone`: the tab knows.
        while let Ok(msg) = next_message(&mut web_contents, &host_rx, Duration::from_millis(300)) {
            assert!(!matches!(msg, RendererHostMsg::RendererGone), "{msg:?}");
        }
        web_contents.reload();
        assert!(!web_contents.is_crashed());
        wait_until_loaded(&mut web_contents, &host_rx);
        assert_eq!(history(&web_contents), (vec![server.url("/")], Some(0)));
        assert_ne!(
            web_contents.surface_id().frame_sink_id,
            before.frame_sink_id
        );
        // A renderer that goes on its own: the same.
        web_contents.on_renderer_message(&RendererHostMsg::RendererGone);
        assert!(web_contents.is_crashed());
        load(&mut web_contents, &host_rx, &server.url("/a"));
        assert!(!web_contents.is_crashed());
        web_contents.shutdown();
    }

    /// Navigates and waits until the page is drawn, so input can hit it.
    fn load(web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>, url: &str) {
        web_contents.navigate(url);
        wait_until_loaded(web_contents, host_rx);
    }

    /// Waits until the latest navigation has loaded and a frame that shows
    /// it has gone to Viz: `DidFinishLoad` waits for no frame, and a
    /// person's input aimed at the document before, still on the screen, is
    /// dropped. The frame is a visual state's, which the compositor drew
    /// before the renderer answers.
    fn wait_until_loaded(web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>) {
        static STATES: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();
        let latest = web_contents.latest_navigation_id();
        wait_for(web_contents, host_rx, |msg| match msg {
            RendererHostMsg::DidFinishLoad { navigation_id, .. } if *navigation_id == latest => {
                Some(())
            }
            _ => None,
        });
        let id = STATES.get_next();
        web_contents.request_visual_state(id);
        wait_for(web_contents, host_rx, |msg| match msg {
            RendererHostMsg::VisualStateReady { request_id, .. } if *request_id == id => Some(()),
            _ => None,
        });
    }

    fn press(web_contents: &mut TestTab, x: f32, y: f32, button: MouseButton) {
        web_contents.forward_input_event(InputEvent::mouse_down(x, y, button, Modifiers::NONE));
    }

    fn release(web_contents: &mut TestTab, x: f32, y: f32, button: MouseButton) {
        web_contents.forward_input_event(InputEvent::mouse_up(x, y, button, Modifiers::NONE));
    }

    fn click(web_contents: &mut TestTab, x: f32, y: f32) {
        press(web_contents, x, y, MouseButton::Left);
        release(web_contents, x, y, MouseButton::Left);
    }

    fn committed(msg: &RendererHostMsg) -> Option<String> {
        match msg {
            RendererHostMsg::DidCommitNavigation { url, .. } => Some(url.as_str().to_owned()),
            _ => None,
        }
    }

    fn opened(msg: &RendererHostMsg) -> Option<String> {
        asked_url(msg).map(str::to_owned)
    }

    fn history(web_contents: &WebContents) -> (Vec<String>, Option<usize>) {
        let controller = web_contents.controller();
        (
            controller.entries().map(|e| e.url().to_owned()).collect(),
            controller.current_index(),
        )
    }

    /// HTTP `204 No Content` and `205 Reset Content` abort navigation without
    /// committing: browser- and renderer-initiated main-frame navigations keep
    /// the current document, restore `visible_url()`, leave session history
    /// unchanged, and still persist `Set-Cookie`; same-process `<iframe src>`
    /// 204/205 unblocks parent `window.onload` without firing `iframe.onload`.
    #[test]
    fn http_204_and_205_main_frame_and_same_process_iframe_do_not_commit() {
        let server = server(&[
            (
                "/page",
                Route::ok(
                    "text/html",
                    "<!doctype html><title>initial</title>\
                     <a id=a204 href=/204 style='display:block;width:200px;height:40px'>204</a>\
                     <a id=a205 href=/205 style='display:block;width:200px;height:40px'>205</a>\
                     <script>window.__alive = 'yes';</script>",
                ),
            ),
            (
                "/204",
                Route::new(204, b"").with_header("Set-Cookie", "seen204=1; Path=/"),
            ),
            ("/205", Route::new(205, b"")),
            (
                "/after",
                Route::ok("text/html", "<!doctype html><title>after</title>"),
            ),
            (
                "/iframe-host",
                Route::ok(
                    "text/html",
                    "<!doctype html><script>\
                       window.__iframeLoads = 0;\
                       window.addEventListener('load', () => {\
                         document.title = 'loaded:' + window.__iframeLoads;\
                       });\
                     </script>\
                     <iframe src='/204' onload='window.__iframeLoads++'></iframe>\
                     <iframe src='/205' onload='window.__iframeLoads++'></iframe>",
                ),
            ),
        ]);

        let wait_aborted = |web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>| -> u64 {
            let deadline = std::time::Instant::now() + TIMEOUT;
            loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let event = host_rx
                    .recv_timeout(remaining)
                    .expect("expected NavigationAborted before timeout");
                match event {
                    ContentsEvent::NavigationAborted { navigation_id, .. } => {
                        return navigation_id;
                    }
                    other => {
                        if let Some(msg) = renderer_message(web_contents, other) {
                            assert!(
                                !matches!(msg, RendererHostMsg::DidCommitNavigation { .. }),
                                "204/205 must not commit a new document: {msg:?}"
                            );
                            web_contents.on_renderer_message(&msg);
                        }
                    }
                }
            }
        };

        let (mut web_contents, host_rx) = tab();
        let page_url = server.url("/page");
        load(&mut web_contents, &host_rx, &page_url);
        assert_eq!(web_contents.last_committed_url(), Some(page_url.as_str()));
        assert_eq!(web_contents.visible_url(), Some(page_url.as_str()));

        // 1. Browser-initiated 204 and 205 preserve document, restore `visible_url()`,
        //    and leave history untouched.
        for path in ["/204", "/205"] {
            let target = server.url(path);
            web_contents.navigate(&target);
            assert_eq!(
                web_contents.visible_url(),
                Some(target.as_str()),
                "visible_url shows pending navigation before response"
            );
            let aborted_id = wait_aborted(&mut web_contents, &host_rx);
            assert_eq!(aborted_id, web_contents.latest_navigation_id());
            assert_eq!(web_contents.last_committed_url(), Some(page_url.as_str()));
            assert_eq!(
                web_contents.visible_url(),
                Some(page_url.as_str()),
                "visible_url must revert to committed document after {path}"
            );
            assert_eq!(history(&web_contents), (vec![page_url.clone()], Some(0)));
        }

        // 2. Renderer-initiated main-frame navigation via link clicks to `/204` and `/205`.
        click(&mut web_contents, 10.0, 10.0);
        wait_aborted(&mut web_contents, &host_rx);
        assert_eq!(web_contents.last_committed_url(), Some(page_url.as_str()));
        assert_eq!(web_contents.visible_url(), Some(page_url.as_str()));
        assert_eq!(history(&web_contents), (vec![page_url.clone()], Some(0)));

        click(&mut web_contents, 10.0, 50.0);
        wait_aborted(&mut web_contents, &host_rx);
        assert_eq!(web_contents.last_committed_url(), Some(page_url.as_str()));
        assert_eq!(web_contents.visible_url(), Some(page_url.as_str()));
        assert_eq!(history(&web_contents), (vec![page_url.clone()], Some(0)));

        // 3. Subsequent normal navigation still succeeds and carries `Set-Cookie`
        //    persisted from the 204 response.
        let after_url = server.url("/after");
        load(&mut web_contents, &host_rx, &after_url);
        let after_req = server
            .requests()
            .into_iter()
            .find(|r| r.target == "/after")
            .expect("/after requested");
        assert_eq!(after_req.header("cookie"), Some("seen204=1"));

        // 4. Same-process `<iframe src="/204">` and `<iframe src="/205">` unblock
        //    parent `window.onload` without firing `iframe.onload`.
        web_contents.navigate(server.url("/iframe-host"));
        let mut saw_title = false;
        let mut saw_load = false;
        wait_for(&mut web_contents, &host_rx, |msg| {
            match msg {
                RendererHostMsg::UpdateTitle(t) if t == "loaded:0" => saw_title = true,
                RendererHostMsg::DidFinishLoad { .. } => saw_load = true,
                _ => {}
            }
            (saw_title && saw_load).then_some(())
        });

        web_contents.shutdown();
    }

    #[test]
    fn a_link_navigates_and_history_goes_back_and_forward() {
        let server = server(&[
            ("/", Route::ok("text/html", page(&["two"]))),
            ("/two", Route::ok("text/html", page(&[]))),
        ]);
        let (one, two) = (server.url("/"), server.url("/two"));
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &one);
        click(&mut web_contents, 10.0, 10.0);
        // The renderer asks; the browser navigates.
        assert_eq!(wait_for(&mut web_contents, &host_rx, opened), two);
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), two);
        assert_eq!(
            history(&web_contents),
            (vec![one.clone(), two.clone()], Some(1))
        );
        let controller = web_contents.controller();
        assert!(controller.can_go_back() && !controller.can_go_forward());

        assert!(web_contents.go_back());
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), one);
        assert_eq!(
            history(&web_contents),
            (vec![one.clone(), two.clone()], Some(0))
        );
        assert!(!web_contents.go_back());
        assert!(web_contents.go_forward());
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), two);
        web_contents.reload();
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), two);
        assert_eq!(history(&web_contents), (vec![one, two], Some(1)));
        // Back and forward each loaded the page again from the HTTP cache
        // (stale as it is: Chromium's `LOAD_SKIP_CACHE_VALIDATION`), the
        // reload from the server.
        let loads = |path: &str| {
            server
                .requests()
                .iter()
                .filter(|r| r.target == path)
                .count()
        };
        assert_eq!((loads("/"), loads("/two")), (1, 2));
        web_contents.shutdown();
    }

    /// A click is the primary button going down and up; it goes to the
    /// nearest element around both, and follows a link only if that is in
    /// one. The middle button's is a link's too, to a tab behind.
    #[test]
    fn a_click_is_the_primary_button_down_and_up_on_one_link() {
        let server = server(&[("/", Route::ok("text/html", page(&["/a", "/b"])))]);
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &server.url("/"));
        // Down on `/b`, up on `/a`: the click goes to `<body>`.
        press(&mut web_contents, 10.0, 60.0, MouseButton::Left);
        release(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        // The primary one going down and the middle one coming up: none.
        press(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        release(&mut web_contents, 10.0, 10.0, MouseButton::Middle);
        // Below the links: nothing to follow.
        click(&mut web_contents, 10.0, 150.0);
        // The middle button on `/a`: a tab behind.
        press(&mut web_contents, 10.0, 10.0, MouseButton::Middle);
        release(&mut web_contents, 10.0, 10.0, MouseButton::Middle);
        // So the first link the renderer opens is `/a` behind, then `/b`
        // here, now clicked.
        click(&mut web_contents, 10.0, 60.0);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            server.url("/a")
        );
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            server.url("/b")
        );
        assert_eq!(
            web_contents
                .take_opened()
                .into_iter()
                .map(|params| (params.url, params.disposition))
                .collect::<Vec<_>>(),
            [(server.url("/a"), WindowOpenDisposition::NewBackgroundTab)]
        );
        web_contents.shutdown();
    }

    /// The click is an event: a listener or a handler canceling it keeps
    /// the link from being followed.
    #[test]
    fn script_can_cancel_a_click_on_a_link() {
        let html = "<!DOCTYPE html><style>html, body { margin: 0 } a { display: block; height: 50px }</style>\
             <a href='/a' onclick='return false'></a>\
             <a href='/b' id=b></a>\
             <a href='/c'></a>\
             <script>document.getElementById('b').addEventListener('click', (e) => e.preventDefault())</script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &server.url("/"));
        click(&mut web_contents, 10.0, 10.0);
        click(&mut web_contents, 10.0, 60.0);
        click(&mut web_contents, 10.0, 110.0);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            server.url("/c")
        );
        web_contents.shutdown();
    }

    /// Script follows a link by sending it a `click` (only a `MouseEvent`
    /// does); the page sees `DOMContentLoaded` after its deferred script,
    /// then `load`, at the document.
    #[test]
    fn script_follows_links_and_sees_the_load_events() {
        let html = "<!DOCTYPE html><a id=out></a>\
             <script>\
               const log = [];\
               document.addEventListener('DOMContentLoaded', (e) =>\
                 log.push(`dcl:${e.target === document}:${e.isTrusted}:${e.bubbles}`));\
               addEventListener('load', (e) => {\
                 log.push(`load:${e.target === document}:${e.isTrusted}`);\
                 const out = document.getElementById('out');\
                 out.setAttribute('href', '/done?' + log.join(','));\
                 out.dispatchEvent(new Event('click'));\
                 out.dispatchEvent(new MouseEvent('click'));\
               });\
             </script>\
             <script defer src='/defer.js'></script>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/defer.js",
                Route::ok("text/javascript", "log.push('defer')"),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            server.url("/done?defer,dcl:true:true:true,load:true:true")
        );
        web_contents.shutdown();
    }

    /// HTML's document readiness: loading while it parses, interactive
    /// once parsed and before its deferred scripts run, complete just
    /// before `load`; `readystatechange` (trusted, not bubbling) at each
    /// change. A document made otherwise (an iframe's initial
    /// `about:blank`, `createHTMLDocument`'s) is complete.
    #[test]
    fn the_document_readiness_moves_on_as_it_loads() {
        let html = "<!DOCTYPE html><a id=out></a><iframe></iframe>\
             <script>\
               const log = [document.readyState,\
                 document.querySelector('iframe').contentDocument.readyState,\
                 document.implementation.createHTMLDocument('').readyState];\
               document.addEventListener('readystatechange', (e) =>\
                 log.push(`rsc:${document.readyState}:${e.isTrusted}:${e.bubbles}`));\
               document.addEventListener('DOMContentLoaded', () => log.push('dcl'));\
               addEventListener('load', () => {\
                 log.push(`load:${document.readyState}`);\
                 const out = document.getElementById('out');\
                 out.setAttribute('href', '/done?' + log.join(','));\
                 out.dispatchEvent(new MouseEvent('click'));\
               });\
             </script>\
             <script defer src='/defer.js'></script>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/defer.js",
                Route::ok(
                    "text/javascript",
                    "log.push(`defer:${document.readyState}`)",
                ),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            server.url(
                "/done?loading,complete,complete,rsc:interactive:true:false,\
                 defer:interactive,dcl,rsc:complete:true:false,load:complete"
            )
        );
        web_contents.shutdown();
    }

    /// A tab's documents have its visibility. Hidden before it commits
    /// anything, its first document starts hidden (a document no frame
    /// shows always is). Each change fires `visibilitychange` (trusted,
    /// bubbling, not cancelable) at every document, the main frame's
    /// first, all of them in the new state already; being told the state
    /// it has fires nothing. (The page's title says what it started with:
    /// following a link would navigate away.)
    #[test]
    fn documents_have_the_tabs_visibility() {
        let html = "<!DOCTYPE html><a id=out></a><iframe></iframe>\
             <script>\
               const child = document.querySelector('iframe').contentDocument;\
               document.title = [document.visibilityState, document.hidden,\
                 child.visibilityState, child.hidden,\
                 document.implementation.createHTMLDocument('').visibilityState].join();\
               const log = [];\
               const record = (name) => (e) => log.push(\
                 `${name}:${document.visibilityState}:${child.visibilityState}:\
${e.isTrusted}:${e.bubbles}:${e.cancelable}`);\
               document.addEventListener('visibilitychange', record('main'));\
               child.addEventListener('visibilitychange', record('child'));\
               child.addEventListener('visibilitychange', () => {\
                 if (log.length < 4) return;\
                 const out = document.getElementById('out');\
                 out.setAttribute('href', '/done?' + log.join(','));\
                 out.dispatchEvent(new MouseEvent('click'));\
               });\
             </script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.was_hidden();
        web_contents.navigate(server.url("/"));
        let title = |msg: &RendererHostMsg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        };
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, title),
            "hidden,true,hidden,true,hidden"
        );
        web_contents.was_hidden();
        web_contents.was_shown();
        web_contents.was_shown();
        web_contents.was_hidden();
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            server.url(
                "/done?main:visible:visible:true:true:false,child:visible:visible:true:true:false,\
                 main:hidden:hidden:true:true:false,child:hidden:hidden:true:true:false"
            )
        );
        web_contents.shutdown();
    }

    /// `<img>` and `Image()` as Chrome 152 has them (the page,
    /// `resources/img-elements.html`, ran there, and each line is what it
    /// logged): `complete` and the natural size as it loads, one in the
    /// memory cache available at once (its `load` still in a task), broken,
    /// missing, empty, removed and unparsable `src`s, `width` and `height`
    /// rendered or not, `decode()` (and one whose `src` is replaced while
    /// it loads, or set to the same again: it still resolves, as the image
    /// it waits for is the same), two updates in one task (one event), a
    /// `src` replaced
    /// while it loads, the same `src` again, the reflected members and
    /// `Image`.
    #[test]
    fn img_elements() {
        let png = |name: &str| {
            std::fs::read(
                std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                    .join("../../tests/reftests/images/resources")
                    .join(name),
            )
            .unwrap()
        };
        let server = server(&[
            (
                "/p.html",
                Route::ok("text/html", include_str!("../resources/img-elements.html")),
            ),
            ("/a.png", Route::ok("image/png", png("green-40x30.png"))),
            ("/b.png", Route::ok("image/png", png("green-20x40.png"))),
            ("/bad.png", Route::ok("image/png", "not an image")),
            (
                "/slow.png",
                Route::ok("image/png", png("green-40x30.png"))
                    .with_delay(Duration::from_millis(300)),
            ),
            (
                "/slow2.png",
                Route::ok("image/png", png("green-40x30.png"))
                    .with_delay(Duration::from_millis(300)),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.resize(gfx::Size::new(400, 300), 1.0);
        web_contents.navigate(server.url("/p.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if title.starts_with("new Image=") => {
                Some(title.clone())
            }
            _ => None,
        });
        let expected = [
            r#"new Image=[[true,0,0,0,0,"",""],"<img>"]"#,
            r#"new Image(5,7)=[[true,0,0,5,7,"",""],"<img width=\"5\" height=\"7\">"]"#,
            r#"after src sync=[false,0,0,0,0,"","/a.png"]"#,
            r#"after tick=[false,0,0,0,0,"","/a.png"]"#,
            r#"after load=[[true,40,30,40,30,"/a.png","/a.png"],["load"]]"#,
            r#"cached sync=[true,40,30,40,30,"/a.png","/a.png"]"#,
            r#"cached tick=[[true,40,30,40,30,"/a.png","/a.png"],["load"]]"#,
            r#"bad=[[true,0,0,0,0,"/bad.png","/bad.png"],["error"]]"#,
            r#"missing=[[true,0,0,0,0,"/missing.png","/missing.png"],["error"]]"#,
            r#"empty sync=[true,0,0,0,0,"","/p.html"]"#,
            r#"empty=[[true,0,0,0,0,"","/p.html"],["error"]]"#,
            r#"removed sync=[true,0,0,0,0,"",""]"#,
            r#"removed=[[true,0,0,0,0,"",""],[]]"#,
            r#"invalid=[[true,0,0,0,0,"http://[","http://["],["error"]]"#,
            r#"width attr unrendered=[true,20,40,33,40,"/b.png","/b.png"]"#,
            r#"rendered=[true,20,40,33,66,"/b.png","/b.png"]"#,
            r#"rendered styled=[true,20,40,50,100,"/b.png","/b.png"]"#,
            r#"display none=[true,20,40,33,40,"/b.png","/b.png"]"#,
            r#"bad dims=[true,20,40,20,40,"/b.png","/b.png"]"#,
            r#"set width="12""#,
            r#"decode=["decoded true"]"#,
            r#"decode bad=["EncodingError:The source image cannot be decoded."]"#,
            r#"decode no src=["EncodingError:The source image cannot be decoded."]"#,
            r#"decode changed=["EncodingError:The source image cannot be decoded."]"#,
            r#"empty twice=["error"]"#,
            r#"bad twice=["error"]"#,
            r#"decode loading then src=["EncodingError"]"#,
            r#"decode loading then same src=[["ok true"],["load"]]"#,
            r#"change during load=[["load b.png"],[true,20,40,20,40,"/b.png","/b.png"]]"#,
            r#"same src again=["load"]"#,
            r#"refl=["","anonymous","lazy","sync",false,"","","","","auto","","","",0,0,"",""]"#,
            r#"props="align alt border complete constructor crossOrigin currentSrc decode decoding fetchPriority height hspace isMap loading longDesc lowsrc name naturalHeight naturalWidth referrerPolicy sizes src srcset useMap vspace width""#,
            r#"Image=["Image",0,true,"function"]"#,
        ];
        let lines: Vec<&str> = title.split(" | ").collect();
        for (line, expected) in lines.iter().zip(expected) {
            assert_eq!(*line, expected);
        }
        assert_eq!(lines.len(), expected.len(), "{title}");
        web_contents.shutdown();
    }

    /// The page with `srcset`s and `<picture>`s
    /// (`resources/srcset.html`) on a test server, each candidate an image
    /// of its own (40×30).
    fn srcset_server() -> TestServer {
        let png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/reftests/images/resources/green-40x30.png"),
        )
        .unwrap();
        let mut routes = vec![(
            "/srcset.html".to_owned(),
            Route::ok("text/html", include_str!("../resources/srcset.html")),
        )];
        for name in [
            "x1", "x2", "x3", "s", "w200", "w400", "w800", "w1600", "wide", "narrow", "fallback",
            "avif", "png", "p100", "p300", "p600", "big", "small",
        ] {
            routes.push((format!("/{name}.png"), Route::ok("image/png", png.clone())));
        }
        TestServer::start(routes.into_iter().collect()).expect("test server starts")
    }

    /// The page's title once it starts with `prefix`, as lines.
    fn title_lines(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        prefix: &str,
    ) -> Vec<String> {
        let title = wait_for(web_contents, host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if title.starts_with(prefix) => {
                Some(title[prefix.len()..].to_owned())
            }
            _ => None,
        });
        title.split(" | ").map(str::to_owned).collect()
    }

    /// What `<img srcset>` and `<picture>` select, and their natural and
    /// laid-out sizes (the density-corrected ones), as Chrome 152 does at
    /// 800×457 at 1x, then at 500×457 once resized (it selects again),
    /// then once a `<source>`'s `media` stops matching. Each line matches what
    /// Chrome logged there, including `<picture>` selecting `type="image/avif"`.
    ///
    /// Once resized, `c4`, `c5` and `c8` keep the denser candidate already
    /// loaded (`w800.png`, `p300.png`) instead of fetching the one their
    /// new size asks for, as Blink's selection does. Chrome did so in about
    /// half of the runs; in the others it fetched `w200.png` and
    /// `p100.png`.
    #[test]
    fn srcset_and_picture() {
        let server = srcset_server();
        let (mut web_contents, host_rx) = tab();
        web_contents.resize(gfx::Size::new(800, 457), 1.0);
        web_contents.navigate(server.url("/srcset.html"));
        let expected = [
            r#"[800,457,1]"#,
            r#"c1=["x1.png",40,30,40,30,true]"#,
            r#"c2=["s.png",40,30,40,30,true]"#,
            r#"c3=["w800.png",40,30,40,30,true]"#,
            r#"c4=["w400.png",40,30,40,30,true]"#,
            r#"c5=["w200.png",30,22,30,23,true]"#,
            r#"c6=["wide.png",40,30,40,30,true]"#,
            r#"c7=["avif.png",40,30,40,30,true]"#,
            r#"c8=["p300.png",40,30,40,30,true]"#,
            r#"c9=["s.png",40,30,40,30,true]"#,
            r#"c10=["",0,0,0,0,true]"#,
            r#"c11=["big.png",20,15,20,15,true]"#,
            r#"c12=["fallback.png",40,30,40,30,true]"#,
        ];
        assert_eq!(title_lines(&mut web_contents, &host_rx, "1 "), expected);
        web_contents.resize(gfx::Size::new(500, 457), 1.0);
        let expected = [
            r#"[500,457,1]"#,
            r#"c1=["x1.png",40,30,40,30,true]"#,
            r#"c2=["s.png",40,30,40,30,true]"#,
            r#"c3=["w800.png",25,18,25,19,true]"#,
            r#"c4=["w800.png",5,3,5,4,true]"#,
            r#"c5=["w800.png",7,5,8,6,true]"#,
            r#"c6=["narrow.png",40,30,40,30,true]"#,
            r#"c7=["avif.png",40,30,40,30,true]"#,
            r#"c8=["p300.png",13,10,13,10,true]"#,
            r#"c9=["s.png",40,30,40,30,true]"#,
            r#"c10=["",0,0,0,0,true]"#,
            r#"c11=["big.png",20,15,20,15,true]"#,
            r#"c12=["fallback.png",40,30,40,30,true]"#,
        ];
        assert_eq!(title_lines(&mut web_contents, &host_rx, "2 "), expected);
        assert_eq!(
            title_lines(&mut web_contents, &host_rx, "3 "),
            [r#"c6 after media=["fallback.png",40,30,40,30,true]"#]
        );
        web_contents.shutdown();
    }

    /// The same page at 2x, as Chrome 152 at 800×457 at 2x. Chrome's `c4`
    /// took `w1600.png` in some runs: its preload scanner had fetched it
    /// for `c3` before `c4` selected, and the denser candidate already
    /// loaded wins. machopo has no preload scanner; nothing has loaded when
    /// the page's images select, as in Chrome's other runs.
    #[test]
    fn srcset_and_picture_at_2x() {
        let server = srcset_server();
        let (mut web_contents, host_rx) = tab();
        web_contents.resize(gfx::Size::new(1600, 914), 2.0);
        web_contents.navigate(server.url("/srcset.html"));
        let expected = [
            r#"[800,457,2]"#,
            r#"c1=["x2.png",20,15,20,15,true]"#,
            r#"c2=["x2.png",20,15,20,15,true]"#,
            r#"c3=["w1600.png",20,15,20,15,true]"#,
            r#"c4=["w800.png",20,15,20,15,true]"#,
            r#"c5=["w400.png",15,11,15,11,true]"#,
            r#"c6=["wide.png",40,30,40,30,true]"#,
            r#"c7=["avif.png",40,30,40,30,true]"#,
            r#"c8=["p600.png",20,15,20,15,true]"#,
            r#"c9=["s.png",40,30,40,30,true]"#,
            r#"c10=["",0,0,0,0,true]"#,
            r#"c11=["big.png",20,15,20,15,true]"#,
            r#"c12=["x2.png",20,15,20,15,true]"#,
        ];
        assert_eq!(title_lines(&mut web_contents, &host_rx, "1 "), expected);
        web_contents.shutdown();
    }

    /// `requestIdleCallback` as Chrome 152 has it (the page,
    /// `resources/idle.html`, ran there, and the line is what it logged):
    /// with nothing to draw, long idle periods (at most 50 ms left), a
    /// callback requested in one running in a later one; while frames are
    /// drawn, at most a frame's time left; a timeout that runs it while
    /// tasks keep the loop busy, `didTimeout` and nothing left; the order
    /// requested, but for a cancelled one; `IdleDeadline` itself.
    #[test]
    fn idle_callbacks() {
        let server = TestServer::start(
            [(
                "/idle.html".to_owned(),
                Route::ok("text/html", include_str!("../resources/idle.html")),
            )]
            .into_iter()
            .collect(),
        )
        .expect("test server starts");
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/idle.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        });
        assert_eq!(
            title,
            "handle number | chain true false true | chain true false true | \
             chain true false true | animated true | animated true | timeout true true 0 true | \
             order abd | proto constructor didTimeout timeRemaining | new TypeError length 1 0 | \
             toString [object IdleDeadline]"
        );
        web_contents.shutdown();
    }

    /// Images on a canvas, drawn by the renderer and read back
    /// (`resources/canvas-images.html`): an `<img>` whole, scaled and in
    /// part, as a pattern repeated across only, and through another
    /// canvas; one of another origin (another port) drawn, after which the
    /// canvas's pixels, its `toDataURL` and its `toBlob` are a
    /// `SecurityError`.
    #[test]
    fn canvas_images() {
        let png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/reftests/images/resources/green-40x30.png"),
        )
        .unwrap();
        let other = server(&[("/green.png", Route::ok("image/png", png.clone()))]);
        let page = server(&[
            (
                "/canvas-images.html",
                Route::ok("text/html", include_str!("../resources/canvas-images.html")),
            ),
            ("/green.png", Route::ok("image/png", png)),
        ]);
        let (mut web_contents, host_rx) = tab();
        let url = format!(
            "{}?other={}",
            page.url("/canvas-images.html"),
            other.url("/green.png")
        );
        web_contents.navigate(url);
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        });
        assert_eq!(
            title,
            "whole 0,0,0,0 0,128,0,255 0,128,0,255 0,0,0,0 | \
             scaled 0,128,0,255 0,0,0,0 | part 0,128,0,255 0,0,0,0 | \
             pattern 0,128,0,255 0,0,0,0 | canvas 0,128,0,255 | \
             other SecurityError SecurityError SecurityError"
        );
        web_contents.shutdown();
    }

    /// A canvas's bitmap as an image file (`resources/canvas-export.html`):
    /// `toDataURL`'s PNG and WebP back through an `<img>` as the pixels they
    /// were, a JPEG's quality only as a number (a lower one smaller), and no
    /// pixels as `data:,`; `toBlob`'s the same files in a later task, of the
    /// bitmap when it was called, typed as encoded, and null for no pixels.
    #[test]
    fn canvas_export() {
        let server = TestServer::start(
            [(
                "/canvas-export.html".to_owned(),
                Route::ok("text/html", include_str!("../resources/canvas-export.html")),
            )]
            .into_iter()
            .collect(),
        )
        .expect("test server starts");
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/canvas-export.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        });
        assert_eq!(
            title,
            "data:image/png;base64, | jpeg data:image/jpeg;base64, true true true | \
             webp data:image/webp;base64, | empty data:, | blob false image/png true | \
             image/jpeg true | image/webp true null | back 255,0,0,255 0,0,255,128 | \
             webp-back 0,255,0,255 0,255,0,255"
        );
        web_contents.shutdown();
    }

    /// A canvas's 2D context drawn by the renderer and read back
    /// (`resources/canvas.html`): `getImageData` draws what was recorded
    /// first; fills over fills, premultiplied and back; `clearRect` whatever
    /// `globalAlpha` is; `save` and `restore` of the state, the transforms;
    /// a stroked rect's outline; an opaque canvas's black; a new width
    /// clearing the bitmap and the state; transparent pixels out of the
    /// bitmap and a negative size; `data` the same array, keeping what a
    /// script writes; linear and conic gradients; a canvas read back twice
    /// drawn on the main thread after, with what it had; text filled and
    /// stroked where it is placed, squeezed into `maxWidth`, and measured
    /// where it is drawn.
    #[test]
    fn canvas_2d() {
        let server = TestServer::start(
            [(
                "/canvas.html".to_owned(),
                Route::ok("text/html", include_str!("../resources/canvas.html")),
            )]
            .into_iter()
            .collect(),
        )
        .expect("test server starts");
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/canvas.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        });
        assert_eq!(
            title,
            "fill 255,0,0,255 127,0,128,255 0,0,0,0 | \
             alpha 0,255,0,128 0,255,0,255 0,0,0,0 0,255,0,128 | \
             transform 0,0,0,255 0,0,0,255 0,0,0,0 | \
             stroke 0,0,255,255 0,0,255,255 0,0,0,0 | \
             opaque 0,0,0,255 255,255,255,255 0,0,0,255 | \
             reset 0,0,0,255 0,0,0,0 #000000 | \
             bounds 3x1 0,0,0,0,0,0,0,255,0,0,0,255 | \
             same true 7 true | new 24 srgb | zero IndexSizeError | \
             triangle 0,0,0,255 0,0,0,0 | evenodd 0,0,0,255 0,0,0,0 | \
             circle 0,0,0,255 0,0,0,255 0,0,0,0 | \
             clip 0,0,0,0 0,0,0,255 0,0,0,0 0,0,0,255 | \
             dash 0,0,0,255 0,0,0,0 0,0,0,255 | round 0,0,0,0 0,0,0,255 | \
             caps 0,0,0,0 0,0,0,255 | \
             linear 254,0,1,255 127,0,128,255 2,0,253,255 | conic true true | \
             source-in 0,0,0,0 0,0,255,255 | xor 0,0,0,255 0,0,0,0 0,0,0,255 | \
             copy 0,0,0,0 0,255,0,255 | opaque-out 0,0,0,255 255,255,255,255 | \
             shadow 0,0,0,255 0,0,0,0 0,255,0,255 0,0,0,0 | blurred true | \
             path2d 0,0,0,255 0,0,0,0 true false true | clip2d 0,0,0,255 0,0,0,0 | \
             put 255,0,0,255 0,0,255,255 0,255,0,128 255,0,0,255 | \
             taken 255,0,0,255 255,0,0,255 255,0,0,255 0,0,255,255 0,255,0,255 255,0,0,255 | \
             text true true | squeezed true true | right true true | nan 200 -1 | stroked true | \
             measured true true true true true true"
        );
        web_contents.shutdown();
    }

    /// `Blob`, bodies of bytes and blob URLs (Fetch's extracted/serialized
    /// MIME type for a body's `blob()`, otherwise as Chrome 152 has them):
    /// reading a blob settles in a task, after the microtasks queued before; `fetch()` of a blob URL gives the blob, its type and
    /// length, a range of it, not to a `POST`, and not once revoked, but a
    /// `fetch()`, a script or an iframe asked for before the revoke still
    /// gets it (an `<img>` resolves its URL later, after the revoke), and a
    /// script asked for in a later task doesn't; a
    /// child frame's blob URLs go with its document, and another document
    /// of the origin may revoke one; the page navigates to a blob URL it
    /// revoked at once, which is of its origin.
    #[test]
    fn blobs() {
        let server = TestServer::start(
            [(
                "/blob.html".to_owned(),
                Route::ok("text/html", include_str!("../resources/blob.html")),
            )]
            .into_iter()
            .collect(),
        )
        .expect("test server starts");
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/blob.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title)
                if title.contains("navigated") || title.starts_with("error") =>
            {
                Some(title.clone())
            }
            _ => None,
        });
        assert_eq!(
            title,
            "text \"h\u{e9}!\" micro,text | arrayBuffer ArrayBuffer 187,191,104 | bytes Uint8Array 7 true | \
             response blob 2 text/html;charset=UTF-8 true | \
             response bytes 97,98 239,187,191,104,195,169,33 | blob of no type \"\" | \
             request blob a/b 2,1 | \
             fetch 200 \"OK\" text/plain;charset=utf-8 5 basic true hello | \
             range 206 bytes 1-3/5 ell | fragment hello | post TypeError | no type \"\" | \
             revoked after hello | revoked before TypeError | other origin true | img 0x0 | \
             script 42 | script revoked before error | iframe child true | discarded x TypeError | \
             revoked by another TypeError | navigated true blob:"
        );
        // Revoked since: going there again is a network error.
        let url = web_contents
            .last_committed_url()
            .expect("the blob URL")
            .to_owned();
        web_contents.navigate(url);
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) => Some(title.clone()),
            _ => None,
        });
        assert_eq!(title, "This file can't be opened");
        web_contents.shutdown();
    }

    /// `<img loading=lazy>` as Chrome 152 has it (the page,
    /// `resources/lazy.html`, ran there at 800×513, and each line is what
    /// it logged): one in the viewport loads once laid out, after the
    /// window's `load` (it doesn't delay it); one far below waits
    /// (`complete` false, no `currentSrc`), and loads once scrolled near,
    /// as does one in an iframe below the viewport (the top-level viewport
    /// counts), and one beside it within 625px (not one further); `loading`
    /// set to eager loads it now, and only then; `sizes="auto"` is the
    /// laid-out width of a lazy one (its content box; laid out at another
    /// width, it selects again), and `100vw` (the whole `sizes`) of an
    /// eager one, laid out or not. What was fetched is what Chrome fetched: not the one with
    /// `display: none`, nor a lazy `new Image()` out of the document.
    #[test]
    fn lazy_images() {
        let png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/reftests/images/resources/green-40x30.png"),
        )
        .unwrap();
        let mut routes = vec![
            (
                "/lazy.html".to_owned(),
                Route::ok("text/html", include_str!("../resources/lazy.html")),
            ),
            (
                "/lazy-child.html".to_owned(),
                Route::ok("text/html", include_str!("../resources/lazy-child.html")),
            ),
            (
                "/slow-a.png".to_owned(),
                Route::ok("image/png", png.clone()).with_delay(Duration::from_millis(500)),
            ),
        ];
        for name in [
            "none",
            "e50",
            "e51",
            "far",
            "far2",
            "w50",
            "w51",
            "disconnected",
            "in-frame",
            "side",
            "side2",
            "p50",
            "p51",
            "f50",
            "f51",
        ] {
            routes.push((format!("/{name}.png"), Route::ok("image/png", png.clone())));
        }
        let server = TestServer::start(routes.into_iter().collect()).expect("test server starts");
        let (mut web_contents, host_rx) = tab();
        web_contents.resize(gfx::Size::new(800, 457), 1.0);
        web_contents.navigate(server.url("/lazy.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        });
        let lines: Vec<&str> = title.split(" | ").collect();
        assert_eq!(
            lines,
            [
                r#"far sync [false,"",0]"#,
                r#"window load, a [false,"",0]"#,
                "a load",
                r#"far [false,"",0] child [false,"",0] autopad [true,"p50.png",8]"#,
                r#"far2 after eager [true,"far2.png",40]"#,
                r#"autoeager [true,"e51.png",627] autoeager2 [true,"f51.png",627]"#,
                r#"after scroll far [true,"far.png",40] auto [true,"w50.png",8] child [true,"in-frame.png",40]"#,
                r#"auto at 100px [true,"w51.png",78] far2 loads 1 side [true,"side.png",40] side2 [false,"",0]"#,
            ]
        );
        let mut fetched: Vec<String> = server.requests().into_iter().map(|r| r.target).collect();
        fetched.sort();
        assert_eq!(
            fetched,
            [
                "/e51.png",
                "/f51.png",
                "/far.png",
                "/far2.png",
                "/in-frame.png",
                "/lazy-child.html",
                "/lazy.html",
                "/p50.png",
                "/side.png",
                "/slow-a.png",
                "/w50.png",
                "/w51.png",
            ]
        );
        web_contents.shutdown();
    }

    /// A child frame's `<picture>` selects for its iframe's size from the
    /// start, before the frame is laid out for a frame of its own: the
    /// narrow image, which a 0 by 0 viewport would select, is never
    /// fetched. Chrome 152 fetched only the wide one too.
    #[test]
    fn a_child_frames_images_select_for_its_iframes_size() {
        let main = r#"<!doctype html><body style="margin:0"><iframe src="child.html" style="width:300px;height:100px;border:0"></iframe><script>
addEventListener('load', () => {
  const i = frames[0].document.getElementById('i');
  document.title = i.currentSrc.split('/').pop() + ' ' + frames[0].innerWidth;
});
</script>"#;
        let child = r#"<!doctype html><picture><source media="(min-width: 200px)" srcset="wide.png"><img id=i src="narrow.png"></picture>"#;
        let png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/reftests/images/resources/green-40x30.png"),
        )
        .unwrap();
        let server = TestServer::start(
            [
                ("/main.html".to_owned(), Route::ok("text/html", main)),
                ("/child.html".to_owned(), Route::ok("text/html", child)),
                ("/wide.png".to_owned(), Route::ok("image/png", png.clone())),
                ("/narrow.png".to_owned(), Route::ok("image/png", png)),
            ]
            .into_iter()
            .collect(),
        )
        .expect("test server starts");
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/main.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        });
        assert_eq!(title, "wide.png 300");
        let paths: Vec<String> = server.requests().into_iter().map(|r| r.target).collect();
        assert!(!paths.iter().any(|path| path == "/narrow.png"), "{paths:?}");
        web_contents.shutdown();
    }

    /// A new iframe's initial `about:blank`, filled by its `onload` as the
    /// iframe is inserted (before the render thread has the frame), resolves
    /// URLs against its parent's base URL as of the iframe's creation, a
    /// `<base>` changed after it (in the same script, before the render
    /// thread has the frame, and later) notwithstanding: what Chrome 152
    /// gave.
    #[test]
    fn a_new_iframes_about_blank_has_its_parents_base_url() {
        let page = r#"<!doctype html><base href="/dir/"><body><script>
const iframe = document.createElement('iframe');
iframe.onload = () => {
  const doc = iframe.contentDocument;
  doc.body.innerHTML = '<a href="next.html"></a>';
  document.querySelector('base').setAttribute('href', '/other/');
  const later = doc.createElement('a');
  later.href = 'b.html';
  const out = [doc.querySelector('a').href, later.href];
  setTimeout(() => {
    const last = doc.createElement('a');
    last.href = 'c.html';
    out.push(last.href);
    document.title = out.join(' ');
  }, 100);
};
document.body.appendChild(iframe);
document.querySelector('base').setAttribute('href', '/later/');
</script>"#;
        let server = TestServer::start(
            [("/page.html".to_owned(), Route::ok("text/html", page))]
                .into_iter()
                .collect(),
        )
        .expect("test server starts");
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/page.html"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(title) if !title.is_empty() => Some(title.clone()),
            _ => None,
        });
        let dir = server.url("/dir/");
        assert_eq!(title, format!("{dir}next.html {dir}b.html {dir}c.html"));
        web_contents.shutdown();
    }

    /// An `<img>`'s request delays its document's `load` until the
    /// image's own `load` has fired, in the document or not (`new
    /// Image()`), as in Chrome 152: the window's comes last.
    #[test]
    fn img_loads_delay_the_window_load() {
        let png = std::fs::read(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../tests/reftests/images/resources/green-40x30.png"),
        )
        .unwrap();
        let html = "<!DOCTYPE html><a id=out></a><script>\
               const log = [];\
               const off = new Image(); off.onload = () => log.push('off-tree');\
               off.onerror = () => log.push('off-tree error');\
               off.src = '/slow1.png';\
               addEventListener('load', () => {\
                 log.push('window');\
                 const out = document.getElementById('out');\
                 out.setAttribute('href', '/done?' + log.join(','));\
                 out.dispatchEvent(new MouseEvent('click'));\
               });\
             </script>\
             <img src='/slow2.png' onload=\"log.push('in-document')\"\
               onerror=\"log.push('in-document error')\">";
        let slow = Route::ok("image/png", png).with_delay(Duration::from_millis(300));
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/slow1.png", slow.clone()),
            ("/slow2.png", slow),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let done = wait_for(&mut web_contents, &host_rx, opened);
        assert!(
            done == server.url("/done?off-tree,in-document,window")
                || done == server.url("/done?in-document,off-tree,window"),
            "{done}"
        );
        web_contents.shutdown();
    }

    /// `navigator.webdriver` is WebDriver's webdriver-active flag: true in
    /// a renderer automation controls, in a child frame too; false
    /// otherwise.
    #[test]
    fn navigator_webdriver_is_whether_automation_controls_the_browser() {
        let html = "<!DOCTYPE html><a id=out></a><iframe></iframe>\
             <script>\
               const child = document.querySelector('iframe').contentWindow.navigator;\
               const out = document.getElementById('out');\
               out.setAttribute('href', `/done?${navigator.webdriver},${child.webdriver}`);\
               out.dispatchEvent(new MouseEvent('click'));\
             </script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        for automation in [false, true] {
            let (mut web_contents, host_rx) = tab_for(automation);
            web_contents.navigate(server.url("/"));
            assert_eq!(
                wait_for(&mut web_contents, &host_rx, opened),
                server.url(&format!("/done?{automation},{automation}"))
            );
            web_contents.shutdown();
        }
    }

    /// `load` waits for the document's images: with the image's response
    /// 300 ms late, the page sees `load` at least that long after its
    /// script ran (the image is asked for before it runs). The page
    /// measures, so the browser's startup doesn't count.
    #[test]
    fn load_waits_for_images() {
        let html = "<!DOCTYPE html><a id=out></a><img src='/slow.png'>\
             <script>\
               const start = Date.now();\
               addEventListener('load', () => {\
                 const out = document.getElementById('out');\
                 out.setAttribute('href', '/loaded?' + (Date.now() - start >= 250));\
                 out.dispatchEvent(new MouseEvent('click'));\
               });\
             </script>";
        let png = std::fs::read(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../tests/reftests/images/resources/green-40x30.png"
        ))
        .expect("the test image");
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/slow.png",
                Route::ok("image/png", png).with_delay(Duration::from_millis(300)),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            server.url("/loaded?true"),
            "load came before the image"
        );
        web_contents.shutdown();
    }

    /// Links script follows from a timer or an animation frame callback
    /// are followed too (each runs outside any message).
    #[test]
    fn links_followed_from_timers_and_animation_frames() {
        for schedule in ["setTimeout", "requestAnimationFrame"] {
            let html = format!(
                "<!DOCTYPE html><a href='/later' id=a></a><script>\
                   {schedule}(() => document.getElementById('a').dispatchEvent(new MouseEvent('click')));\
                 </script>"
            );
            let server = server(&[("/", Route::ok("text/html", html))]);
            let (mut web_contents, host_rx) = tab();
            web_contents.navigate(server.url("/"));
            assert_eq!(
                wait_for(&mut web_contents, &host_rx, opened),
                server.url("/later"),
                "{schedule}"
            );
            web_contents.shutdown();
        }
    }

    #[test]
    fn a_link_to_a_fragment_stays_in_the_document() {
        let server = server(&[("/", Route::ok("text/html", page(&["#x", "/#y"])))]);
        let (mut web_contents, host_rx) = tab();
        let url = server.url("/");
        load(&mut web_contents, &host_rx, &url);
        click(&mut web_contents, 10.0, 10.0);
        click(&mut web_contents, 10.0, 60.0);
        let same_document = |msg: &RendererHostMsg| match msg {
            RendererHostMsg::DidCommitSameDocumentNavigation { url, .. } => Some(url.clone()),
            RendererHostMsg::DidCommitNavigation { url, .. } => panic!("loaded {url}"),
            _ => None,
        };
        // `#x`, then `/#y`: the same document with another fragment.
        let x = wait_for(&mut web_contents, &host_rx, same_document);
        let y = wait_for(&mut web_contents, &host_rx, same_document);
        assert_eq!(
            (x.as_str(), y.as_str()),
            (&*format!("{url}#x"), &*format!("{url}#y"))
        );
        assert_eq!(
            history(&web_contents),
            (vec![url, String::from(x), y.as_str().to_owned()], Some(2))
        );
        assert_eq!(web_contents.last_committed_url(), Some(y.as_str()));
        assert_eq!(server.requests().len(), 1);
        web_contents.shutdown();
    }

    #[test]
    fn a_web_page_opens_neither_local_files_nor_unknown_schemes() {
        let server = server(&[(
            "/",
            Route::ok(
                "text/html",
                page(&["file:///etc/hosts", "mailto:a@b.test", "javascript:void(0)"]),
            ),
        )]);
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &server.url("/"));
        let before = web_contents.latest_navigation_id();
        // There is no script to run: the renderer doesn't even ask.
        click(&mut web_contents, 10.0, 110.0);
        click(&mut web_contents, 10.0, 10.0);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            "file:///etc/hosts"
        );
        click(&mut web_contents, 10.0, 60.0);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, opened),
            "mailto:a@b.test"
        );
        // The browser started no navigation for either.
        assert_eq!(web_contents.latest_navigation_id(), before);
        web_contents.shutdown();
    }

    #[test]
    fn a_local_file_may_open_another() {
        let temp = base::ScopedTempDir::new("links").unwrap();
        let dir = temp.path();
        std::fs::write(dir.join("one.html"), page(&["two.html"])).unwrap();
        std::fs::write(dir.join("two.html"), "<title>two</title>").unwrap();
        let url = |name: &str| browser::loader::file_url(&dir.join(name)).unwrap();
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &url("one.html"));
        click(&mut web_contents, 10.0, 10.0);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, committed),
            url("two.html")
        );
        web_contents.shutdown();
    }

    /// A local file's child frame may open another, its parent asking (the
    /// error page of one that isn't there opens none); the renderer reads
    /// local files while it shows one, and no longer once its main frame
    /// shows a web page.
    #[test]
    fn a_local_files_child_frame_opens_local_files() {
        let temp = base::ScopedTempDir::new("child-files").unwrap();
        let dir = temp.path();
        let url = |name: &str| browser::loader::file_url(&dir.join(name)).unwrap();
        std::fs::write(dir.join("s.css"), "div { color: green }").unwrap();
        std::fs::write(
            dir.join("one.html"),
            "<!DOCTYPE html><iframe src=two.html></iframe><iframe src=missing.html></iframe>",
        )
        .unwrap();
        std::fs::write(
            dir.join("two.html"),
            "<!DOCTYPE html><link rel=stylesheet href=s.css>",
        )
        .unwrap();
        let web_page = format!(
            "<!DOCTYPE html><link rel=stylesheet href='{}'>",
            url("s.css")
        );
        let server = server(&[("/", Route::ok("text/html", web_page))]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        let failed = |web_contents: &mut TestTab| {
            let latest = web_contents.latest_navigation_id();
            wait_for(web_contents, &host_rx, |msg| match msg {
                RendererHostMsg::DidFinishLoad {
                    navigation_id,
                    failed_subresources,
                    ..
                } if *navigation_id == latest => Some(failed_subresources.clone()),
                _ => None,
            })
        };
        web_contents.navigate(url("one.html"));
        let mut children = HashMap::new();
        while children.len() < 2 {
            let (child, committed) =
                wait_for(&mut web_contents, &host_rx, |msg| child_commit(main, msg));
            children.insert(committed, child);
        }
        let opens = |name: &str| {
            let node = web_contents
                .frame_tree()
                .node_of_local(children[&url(name)])
                .unwrap();
            web_contents.frame_tree().may_open_local_files(node)
        };
        assert!(opens("two.html"));
        assert!(!opens("missing.html"), "an error page");
        assert!(failed(&mut web_contents).is_empty());
        web_contents.navigate(server.url("/"));
        assert_eq!(
            failed(&mut web_contents)
                .into_iter()
                .map(String::from)
                .collect::<Vec<_>>(),
            [url("s.css")]
        );
        web_contents.shutdown();
    }

    #[test]
    fn a_new_document_resets_the_cursor() {
        let server = server(&[
            ("/", Route::ok("text/html", page(&["/next"]))),
            ("/next", Route::ok("text/html", page(&["/a"]))),
        ]);
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &server.url("/"));
        let cursor = |msg: &RendererHostMsg| match msg {
            RendererHostMsg::SetCursor(cursor) => Some(*cursor),
            _ => None,
        };
        web_contents.forward_input_event(InputEvent::mouse_move(10.0, 10.0));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, cursor),
            CursorType::Hand
        );
        // The hand came from the old document's link: the arrow is back
        // with the new one, until the pointer moves.
        click(&mut web_contents, 10.0, 10.0);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, cursor),
            CursorType::Pointer
        );
        web_contents.shutdown();
    }

    /// The cursor is what `cursor` asks for, of the element under the
    /// pointer (the keyword after its images); `auto` is the I-beam over
    /// text that can be selected, the arrow beside it; the UA stylesheet's
    /// as Chrome's: a link's hand, a text field's I-beam, a button's arrow.
    #[test]
    fn the_cursor_is_what_css_asks_for() {
        let html = "<!DOCTYPE html><style>html, body { margin: 0 } \
              div, a, input, button { display: block; width: 400px; height: 20px; margin: 0; \
                padding: 0 } \
              input, button { width: 100px; border: 0 }</style>\
            <div style='cursor: crosshair'></div>\
            <div>text</div>\
            <div style='user-select: none'>text</div>\
            <a href=/a style='cursor: move'>link</a>\
            <div style='cursor: url(a.png) 1 2, -webkit-zoom-in'></div>\
            <input><button>button</button>\
            <div style='cursor: none'></div>\
            <a href=/b>link</a>\
            <a href=/c style='cursor: auto'>link</a>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        // Size viewport to hold the 400x200 test stack without overflowing into
        // the bottom horizontal overlay scrollbar hot zone at y=190.
        web_contents.resize(gfx::Size::new(400, 220), 1.0);
        load(&mut web_contents, &host_rx, &server.url("/"));
        let cursor = |msg: &RendererHostMsg| match msg {
            RendererHostMsg::SetCursor(cursor) => Some(*cursor),
            _ => None,
        };
        for (x, y, expected) in [
            (5.0, 10.0, CursorType::Cross),
            (5.0, 30.0, CursorType::IBeam),
            // Beside the text.
            (300.0, 30.0, CursorType::Pointer),
            (5.0, 30.0, CursorType::IBeam),
            (5.0, 50.0, CursorType::Pointer),
            (5.0, 70.0, CursorType::Move),
            (5.0, 90.0, CursorType::ZoomIn),
            (5.0, 110.0, CursorType::IBeam),
            // Over the button's text.
            (50.0, 130.0, CursorType::Pointer),
            (5.0, 150.0, CursorType::None),
            (5.0, 170.0, CursorType::Hand),
            (5.0, 150.0, CursorType::None),
            // `auto` over a link's text: the hand, not the I-beam.
            (5.0, 190.0, CursorType::Hand),
        ] {
            web_contents.forward_input_event(InputEvent::mouse_move(x, y));
            assert_eq!(
                wait_for(&mut web_contents, &host_rx, cursor),
                expected,
                "at {x}, {y}"
            );
        }
        web_contents.shutdown();
    }

    #[test]
    fn the_cursor_is_a_hand_over_links() {
        let server = server(&[("/", Route::ok("text/html", page(&["/a"])))]);
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &server.url("/"));
        let cursor = |msg: &RendererHostMsg| match msg {
            RendererHostMsg::SetCursor(cursor) => Some(*cursor),
            _ => None,
        };
        web_contents.forward_input_event(InputEvent::mouse_move(10.0, 10.0));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, cursor),
            CursorType::Hand
        );
        // Still over it: no message. Then off it.
        web_contents.forward_input_event(InputEvent::mouse_move(20.0, 20.0));
        web_contents.forward_input_event(InputEvent::mouse_move(10.0, 100.0));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, cursor),
            CursorType::Pointer
        );
        web_contents.shutdown();
    }
    /// The acks of the input that arrives until `count` have come, and
    /// everything else that came with them.
    fn until_acks(
        viz: &mut DrivenViz,
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        count: usize,
    ) -> (Vec<Option<u64>>, Vec<RendererHostMsg>) {
        let (mut acks, mut others) = (Vec::new(), Vec::new());
        viz.run_until(web_contents, host_rx, "the acks", |_, msg| {
            match msg {
                Some(RendererHostMsg::InputEventAck { frame_token, .. }) => acks.push(*frame_token),
                Some(other) => others.push(other.clone()),
                None => {}
            }
            acks.len() == count
        });
        (acks, others)
    }

    /// An ack waiting for a frame goes with the empty one a new document
    /// that can't be drawn shows after the delay (Chromium releases the
    /// input then too), not with the frame after its sheet comes: the
    /// click changed the page and navigated, and the new document's sheet
    /// is slow.
    #[test]
    fn an_ack_goes_with_the_empty_frame_after_the_delay() {
        let page = "<!DOCTYPE html><style>body { margin: 0 }</style>\
             <div style='height: 100px'></div><script>\
             onclick = () => { document.body.style.background = 'green'; \
             location.href = '/b'; };</script>";
        let server = server(&[
            ("/", Route::ok("text/html", page)),
            (
                "/b",
                Route::ok(
                    "text/html",
                    "<!DOCTYPE html><link rel=stylesheet href=/slow.css>b",
                ),
            ),
            (
                "/slow.css",
                Route::ok("text/css", "body { color: green }").with_delay(Duration::from_secs(3)),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_flags(
            true,
            false,
            gfx::SystemColors::DEFAULT,
            Default::default(),
            Duration::from_millis(300),
            in_memory(),
        );
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        // No frame till `/b` commits: the click's ack waits for one.
        viz.hold(&mut web_contents, &host_rx);
        let clicked = std::time::Instant::now();
        click(&mut web_contents, 10.0, 10.0);
        let b = server.url("/b");
        let mut acks = 0;
        viz.run_until(&mut web_contents, &host_rx, "`/b`'s commit", |_, msg| {
            if let Some(RendererHostMsg::InputEventAck { .. }) = msg {
                acks += 1;
            }
            matches!(msg, Some(RendererHostMsg::DidCommitNavigation { url, .. }) if *url == b)
        });
        viz.held = false;
        while acks < 2 {
            let (more, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 1);
            acks += more.len();
        }
        assert!(
            clicked.elapsed() < Duration::from_secs(2),
            "the ack waited for the sheet: {:?}",
            clicked.elapsed()
        );
        web_contents.shutdown();
    }

    /// Input is aimed at the document the user sees, the one in the last
    /// frame drawn. With no viewport nothing is, so a click on a link laid
    /// out underneath does nothing and is acknowledged at once; a mouse move
    /// still sets the cursor. Once a frame is drawn, the same click follows
    /// the link.
    #[test]
    fn a_click_needs_a_drawn_document() {
        let server = server(&[("/", Route::ok("text/html", page(&["/next"])))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        assert!(viz.frames.is_empty(), "with no viewport, nothing is drawn");

        web_contents.forward_input_event(InputEvent::mouse_move(10.0, 10.0));
        click(&mut web_contents, 10.0, 10.0);
        assert_eq!(web_contents.input_in_flight(), 3);
        let (acks, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 3);
        assert_eq!(acks, [None, None, None]);
        assert_eq!(web_contents.input_in_flight(), 0);
        assert!(
            others
                .iter()
                .any(|m| matches!(m, RendererHostMsg::SetCursor(CursorType::Hand))),
            "{others:?}"
        );
        assert!(!others.iter().any(|m| asked_url(m).is_some()), "{others:?}");

        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        viz.run_until(&mut web_contents, &host_rx, "a frame", |viz, _| {
            !viz.frames.is_empty()
        });
        click(&mut web_contents, 10.0, 10.0);
        let next = server.url("/next");
        viz.run_until(&mut web_contents, &host_rx, "the link", |_, msg| {
            msg.and_then(asked_url) == Some(next.as_str())
        });
        web_contents.shutdown();
    }

    /// Automation's input isn't dropped for a document not drawn yet
    /// (chromedriver starts Chrome with `--allow-pre-commit-input`): its
    /// input is meant for the document it found loaded. With Viz holding
    /// the frames back, the new document loads undrawn, and a click on it
    /// follows its link; a person's would go nowhere (above).
    #[test]
    fn automations_click_reaches_a_document_not_drawn_yet() {
        let server = server(&[
            (
                "/one",
                Route::ok("text/html", "<div style='height: 1000px'></div>"),
            ),
            ("/two", Route::ok("text/html", page(&["/b"]))),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/one"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/two"));
        let two = web_contents.latest_navigation_id();
        let drawn = viz.frames.len();
        viz.run_until(&mut web_contents, &host_rx, "the load", |_, msg| {
            matches!(msg, Some(RendererHostMsg::DidFinishLoad { navigation_id, .. }) if *navigation_id == two)
        });
        assert_eq!(viz.frames.len(), drawn, "nothing of it is drawn");
        click(&mut web_contents, 10.0, 10.0);
        let b = server.url("/b");
        viz.run_until(&mut web_contents, &host_rx, "the link", |_, msg| {
            msg.and_then(asked_url) == Some(b.as_str())
        });
        web_contents.shutdown();
    }

    /// So does automation's wheel: the compositor, whose layers are still
    /// the document's before, hands it to the main thread, which gives it
    /// to the new document; not canceled, it scrolls it.
    #[test]
    fn automations_wheel_reaches_a_document_not_drawn_yet() {
        let tall = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <div style='height: 3000px'></div><script>\
            addEventListener('wheel', () => setTimeout(() => \
              document.title = 'scrolled ' + Math.round(scrollY)));</script>";
        let server = server(&[
            (
                "/one",
                Route::ok("text/html", "<div style='height: 1000px'></div>"),
            ),
            ("/two", Route::ok("text/html", tall)),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/one"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/two"));
        let two = web_contents.latest_navigation_id();
        let drawn = viz.frames.len();
        viz.run_until(&mut web_contents, &host_rx, "the load", |_, msg| {
            matches!(msg, Some(RendererHostMsg::DidFinishLoad { navigation_id, .. }) if *navigation_id == two)
        });
        assert_eq!(viz.frames.len(), drawn, "nothing of it is drawn");
        wheel(&mut web_contents, 10.0, 10.0, 100.0);
        viz.run_until(&mut web_contents, &host_rx, "the wheel", |_, msg| {
            matches!(msg, Some(RendererHostMsg::UpdateTitle(title)) if title == "scrolled 100")
        });
        web_contents.shutdown();
    }

    /// A person's wheel over a child frame whose new document isn't drawn
    /// yet, though the page's is: the compositor, whose layers have the
    /// document before there, hands it to the main thread, which gives it
    /// to the new one (with the layers, the short document before would
    /// have had no listener, and the page around it would have scrolled).
    #[test]
    fn a_wheel_reaches_a_child_frames_document_not_drawn_yet() {
        let top = "<!DOCTYPE html><style>html, body { margin: 0 } \
              iframe { display: block; border: 0; width: 150px; height: 100px } \
              a { display: block; height: 50px }</style>\
            <iframe name=f src=/short></iframe><a href=/tall target=f></a>\
            <div style='height: 3000px'></div>";
        let tall = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <div style='height: 3000px'></div><script>\
            addEventListener('wheel', () => setTimeout(() => \
              parent.document.title = 'scrolled ' + Math.round(scrollY)));</script>";
        let server = server(&[
            ("/", Route::ok("text/html", top)),
            ("/short", Route::ok("text/html", "<!DOCTYPE html>short")),
            ("/tall", Route::ok("text/html", tall)),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, false);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        let drawn = viz.frames.len();
        click(&mut web_contents, 10.0, 120.0);
        let tall_url = server.url("/tall");
        viz.run_until(
            &mut web_contents,
            &host_rx,
            "the child's commit",
            |_, msg| msg.and_then(committed).as_deref() == Some(tall_url.as_str()),
        );
        assert_eq!(viz.frames.len(), drawn, "nothing of it is drawn");
        wheel(&mut web_contents, 10.0, 10.0, 100.0);
        viz.run_until(&mut web_contents, &host_rx, "the child's wheel", |_, msg| {
            matches!(msg, Some(RendererHostMsg::UpdateTitle(title)) if title == "scrolled 100")
        });
        web_contents.shutdown();
    }

    /// An ack waiting for a frame waits through render-blocking: the click
    /// writes the page anew with a stylesheet that comes 300 ms later, the
    /// main frames until then are aborted, and the ack goes with the commit
    /// after it loads.
    #[test]
    fn an_ack_waits_through_render_blocking() {
        let html = "<!DOCTYPE html><div style='height: 100px'></div>\
             <script>\
               document.addEventListener('click', () => {\
                 document.write('<link rel=stylesheet href=/slow.css><div>new</div>');\
                 document.close();\
               });\
             </script>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/slow.css",
                Route::ok("text/css", "div { background: green }")
                    .with_delay(Duration::from_millis(300)),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        let clicked = std::time::Instant::now();
        click(&mut web_contents, 10.0, 10.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let [Some(_), Some(token)] = acks[..] else {
            panic!("the button going down's and the click's acks name frames: {acks:?}");
        };
        // The stylesheet's response is sent 300 ms after it was asked for,
        // which the click did.
        assert!(
            clicked.elapsed() >= Duration::from_millis(300),
            "the ack came before the stylesheet: {:?}",
            clicked.elapsed()
        );
        viz.run_until(&mut web_contents, &host_rx, "the frame acked", |viz, _| {
            viz.frames.contains(&token)
        });
        web_contents.shutdown();
    }

    /// An input's ack waits for the frame that shows what it did, if it
    /// asked for one, and comes at once otherwise. While Viz holds the
    /// frames back, a new document is committed but not drawn: a click is
    /// still aimed at the old one, and goes nowhere.
    #[test]
    fn an_ack_waits_for_the_frame_its_input_asked_for() {
        let server = server(&[
            ("/one", Route::ok("text/html", page(&["/a"]))),
            (
                "/two",
                Route::ok("text/html", "<div style='height: 1000px'></div>"),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/one"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/two"));
        let two = web_contents.latest_navigation_id();
        viz.run_until(&mut web_contents, &host_rx, "the commit", |_, msg| {
            matches!(msg, Some(RendererHostMsg::DidCommitNavigation { navigation_id, .. }) if *navigation_id == two)
        });
        click(&mut web_contents, 10.0, 10.0);
        let (acks, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        assert_eq!(acks, [None, None], "the old document is gone");
        assert!(!others.iter().any(|m| asked_url(m).is_some()), "{others:?}");

        viz.held = false;
        viz.until_loaded(&mut web_contents, &host_rx);
        // A click runs script, which may change anything: its ack waits;
        // so does the button going down's (`mousedown`, and the focus).
        click(&mut web_contents, 10.0, 10.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let [Some(_), Some(token)] = acks[..] else {
            panic!("the button going down and the click ask for frames: {acks:?}");
        };
        viz.run_until(&mut web_contents, &host_rx, "the frame acked", |viz, _| {
            viz.frames.contains(&token)
        });

        // Held again: the scroll's ack waits for its frame to be drawn; the
        // mouse move's after it waits only for the main frame that
        // dispatches it (rAF-aligned input), so it comes first, and asks
        // for no frame.
        viz.hold(&mut web_contents, &host_rx);
        web_contents.forward_input_event(InputEvent::wheel(
            10.0,
            10.0,
            ScrollDelta::Pixels { x: 0.0, y: 100.0 },
        ));
        web_contents.forward_input_event(InputEvent::mouse_move(10.0, 10.0));
        viz.held = false;
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let [None, Some(token)] = acks[..] else {
            panic!("the move's ack comes first, then the scroll's, naming a frame: {acks:?}");
        };
        viz.run_until(&mut web_contents, &host_rx, "the frame acked", |viz, _| {
            viz.frames.contains(&token)
        });
        web_contents.shutdown();
    }

    /// The page before stays shown while a new document of another origin
    /// can't be drawn only if the user acted on it (Chromium's
    /// `allow_main_frame_paint_holding`): if not, the new document shows
    /// at once, empty. Each document starts not acted on. (Documents of the
    /// same site, here other ports: the same renderer, which the browser
    /// tells.)
    #[test]
    fn a_page_of_another_origin_shows_at_once_unless_the_user_acted_on_the_one_before() {
        let blocked = "<!DOCTYPE html><link rel=stylesheet href=/slow.css><p>b";
        let sheet_delay = Duration::from_secs(2);
        let routes = [
            (
                "/a",
                Route::ok("text/html", "<!DOCTYPE html><p style='background: green'>a"),
            ),
            ("/b", Route::ok("text/html", blocked)),
            (
                "/slow.css",
                Route::ok("text/css", "p { background: blue }").with_delay(sheet_delay),
            ),
        ];
        let (a, b) = (server(&routes), server(&routes));
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_flags(
            true,
            false,
            gfx::SystemColors::DEFAULT,
            Default::default(),
            // Longer than the sheet takes: the page before shows till the
            // sheet comes, unless the browser says it isn't to.
            Duration::from_secs(30),
            in_memory(),
        );
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        let renderer = web_contents.renderer_id();
        let act = |web_contents: &mut TestTab, viz: &mut DrivenViz| {
            click(web_contents, 10.0, 10.0);
            viz.run_until(web_contents, &host_rx, "the activation", |_, msg| {
                matches!(msg, Some(RendererHostMsg::UpdateUserActivationState { .. }))
            });
        };
        // To `url`, a document the sheet blocks: whether an empty frame
        // showed before the sheet came, the document then drawn.
        let to = |web_contents: &mut TestTab, viz: &mut DrivenViz, url: String| {
            // What the page before draws (for a click) is drawn first.
            viz.run_until(web_contents, &host_rx, "the page drawn", |viz, _| {
                viz.idle()
            });
            let before = viz.frames.len();
            let navigated = std::time::Instant::now();
            web_contents.navigate(url);
            // One of the page before's may come first, on its way as the
            // navigation started.
            let empty = |viz: &DrivenViz| {
                viz.frames[before..]
                    .iter()
                    .any(|token| viz.resources[token].is_empty())
            };
            let mut empty_before_the_sheet = false;
            viz.run_until(web_contents, &host_rx, "the sheet", |viz, _| {
                if empty(viz) && navigated.elapsed() < sheet_delay {
                    empty_before_the_sheet = true;
                }
                navigated.elapsed() >= sheet_delay
                    && viz.frames[before..]
                        .last()
                        .is_some_and(|token| !viz.resources[token].is_empty())
            });
            empty_before_the_sheet
        };
        // From the tab's first, empty document: held (nothing to keep up).
        assert!(
            !to(&mut web_contents, &mut viz, b.url("/b")),
            "the first document"
        );
        web_contents.navigate(a.url("/a"));
        viz.until_loaded(&mut web_contents, &host_rx);
        assert!(
            to(&mut web_contents, &mut viz, b.url("/b")),
            "not acted on: at once"
        );
        act(&mut web_contents, &mut viz);
        assert!(
            !to(&mut web_contents, &mut viz, a.url("/b")),
            "acted on: held"
        );
        // The document it led to wasn't acted on itself.
        assert!(
            to(&mut web_contents, &mut viz, b.url("/b")),
            "the next: at once"
        );
        act(&mut web_contents, &mut viz);
        assert!(
            !to(&mut web_contents, &mut viz, a.url("/b")),
            "acted on again"
        );
        assert_eq!(web_contents.renderer_id(), renderer, "the same site");
        web_contents.shutdown();
    }

    /// Input the renderer before was handed, waiting for a frame it will
    /// never draw, isn't waited for once a renderer of another site takes
    /// the tab's place: the new one has none in flight.
    #[test]
    fn input_the_renderer_before_had_isnt_in_flight() {
        let html = "<!DOCTYPE html><script>\
             document.addEventListener('click', () => { document.body.style.background = 'green'; });\
             </script>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/x", Route::ok("text/html", "<!DOCTYPE html>x")),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        viz.hold(&mut web_contents, &host_rx);
        let before = web_contents.renderer_id();
        click(&mut web_contents, 10.0, 10.0);
        assert_eq!(web_contents.input_in_flight(), 2, "both wait for a frame");
        web_contents.navigate(server.url_for_host("localhost", "/x"));
        // Committed (the Viz here doesn't draw for a new renderer's sink).
        viz.run_until(&mut web_contents, &host_rx, "the commit", |_, msg| {
            matches!(msg, Some(RendererHostMsg::DidCommitNavigation { .. }))
        });
        assert_ne!(web_contents.renderer_id(), before);
        assert_eq!(web_contents.input_in_flight(), 0);
        web_contents.shutdown();
    }

    /// A hidden tab draws no frame for an ack to wait for. Hiding it sends
    /// the acks waiting for one: a click's, which the main thread holds
    /// until a main frame, and a wheel's, which the compositor scrolled and
    /// holds until it draws. Input it handles while hidden is acked at once.
    /// No frame is drawn for any of them.
    #[test]
    fn hiding_a_tab_acks_the_input_waiting_for_a_frame() {
        let html = "<!DOCTYPE html><div style='height: 1000px'></div><script>\
             document.addEventListener('click', () => { document.body.style.background = 'green'; });\
             </script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        let drawn = viz.frames.len();
        click(&mut web_contents, 10.0, 10.0);
        wheel(&mut web_contents, 10.0, 10.0, 100.0);
        assert_eq!(web_contents.input_in_flight(), 3, "all wait for a frame");

        web_contents.was_hidden();
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 3);
        assert_eq!(acks, [None, None, None]);
        assert_eq!(web_contents.input_in_flight(), 0);

        click(&mut web_contents, 10.0, 10.0);
        wheel(&mut web_contents, 10.0, 10.0, 100.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 3);
        assert_eq!(acks, [None, None, None], "hidden");
        assert_eq!(viz.frames.len(), drawn, "nothing was drawn");
        web_contents.shutdown();
    }

    /// A hidden tab draws no frame for the pointer's move to wait for: it
    /// is handled at once (the cursor over a link).
    #[test]
    fn a_hidden_tab_handles_a_move_at_once() {
        let server = server(&[("/", Route::ok("text/html", page(&["/next"])))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        web_contents.was_hidden();
        web_contents.forward_input_event(InputEvent::mouse_move(10.0, 10.0));
        let cursor = |msg: &RendererHostMsg| match msg {
            RendererHostMsg::SetCursor(cursor) => Some(*cursor),
            _ => None,
        };
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, cursor),
            CursorType::Hand
        );
        web_contents.shutdown();
    }

    /// A wheel the compositor scrolled goes on to the listeners of the
    /// document it was drawn with: one committed since but not drawn yet
    /// (Viz holds the frames back) doesn't get it, but the next one, once
    /// it is drawn.
    #[test]
    fn a_wheel_goes_to_the_listeners_of_the_document_drawn() {
        let counting = |name: &str| {
            format!(
                "<!DOCTYPE html><div style='height: 1000px'></div><script>\
                 document.title = '{name}'; let n = 0;\
                 document.addEventListener('wheel', () => {{ document.title = String(++n); }});\
                 </script>"
            )
        };
        let server = server(&[
            ("/one", Route::ok("text/html", counting("one"))),
            ("/two", Route::ok("text/html", counting("two"))),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/one"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/two"));
        viz.run_until(
            &mut web_contents,
            &host_rx,
            "two's script",
            |_, msg| matches!(msg, Some(RendererHostMsg::UpdateTitle(title)) if title == "two"),
        );
        // Scrolled in one, the one drawn: two's listener doesn't get it.
        wheel(&mut web_contents, 10.0, 10.0, 50.0);
        viz.held = false;
        viz.until_loaded(&mut web_contents, &host_rx);
        wheel(&mut web_contents, 10.0, 10.0, 50.0);
        let mut titles = Vec::new();
        viz.run_until(&mut web_contents, &host_rx, "a count", |_, msg| {
            if let Some(RendererHostMsg::UpdateTitle(title)) = msg {
                titles.push(title.clone());
            }
            titles.iter().any(|title| title.parse::<u32>().is_ok())
        });
        assert_eq!(titles.last().map(|t| t.as_str()), Some("1"), "{titles:?}");
        web_contents.shutdown();
    }

    /// A wheel: `dy` CSS px down at (`x`, `y`).
    fn wheel(web_contents: &mut TestTab, x: f32, y: f32, dy: f32) {
        web_contents.forward_input_event(InputEvent::wheel(
            x,
            y,
            ScrollDelta::Pixels { x: 0.0, y: dy },
        ));
    }

    /// Links, 50px high, at the document's `ys`.
    fn links_at(links: &[(&str, f32)]) -> String {
        let mut html = String::from(
            "<!DOCTYPE html><style>html, body { margin: 0 } a { display: block; height: 50px }</style>",
        );
        let mut at = 0.0;
        for (href, y) in links {
            html += &format!(
                "<div style='height: {}px'></div><a href='{href}'></a>",
                y - at
            );
            at = y + 50.0;
        }
        html + "<div style='height: 1000px'></div>"
    }

    /// While Viz holds the frames back, the compositor scrolls (and draws
    /// nothing): a click then is forwarded with what it scrolled, so the
    /// main thread hits what the user would see once it is drawn.
    #[test]
    fn a_click_after_a_compositor_scroll_lands_where_the_page_scrolled_to() {
        let server = server(&[(
            "/",
            Route::ok("text/html", links_at(&[("/top", 0.0), ("/far", 500.0)])),
        )]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        wheel(&mut web_contents, 150.0, 100.0, 450.0);
        // At 60 down the viewport: the document's 510, the far link.
        click(&mut web_contents, 10.0, 60.0);
        let far = server.url("/far");
        let mut acks = Vec::new();
        viz.run_until(&mut web_contents, &host_rx, "the far link", |_, msg| {
            if let Some(RendererHostMsg::InputEventAck { frame_token, .. }) = msg {
                acks.push(*frame_token);
            }
            msg.and_then(asked_url) == Some(far.as_str())
        });
        assert_eq!(acks, [], "they all wait for a frame");
        assert_eq!(web_contents.input_in_flight(), 3, "in flight until drawn");
        // The wheel's, the button's and the click's come with the frame
        // that shows them.
        viz.held = false;
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 3);
        assert!(acks.iter().all(Option::is_some), "{acks:?}");
        assert_eq!(web_contents.input_in_flight(), 0);
        web_contents.shutdown();
    }

    /// A wheel over a scroll container scrolls the container, elsewhere the
    /// viewport; the compositor scrolls both, as the container is a layer.
    /// The container starts below the viewport: the compositor brings it
    /// into view, and finds it where it is drawn. The main thread hit tests
    /// a click where the compositor scrolled the container to, though it
    /// had no main frame to update in.
    #[test]
    fn a_container_takes_the_wheels_over_it() {
        let html = "<!DOCTYPE html><style>html, body { margin: 0 } a { display: block; height: 50px }</style>\
             <div style='height: 600px'></div>\
             <div style='width: 100px; height: 100px; overflow: auto'>\
               <div style='height: 250px'></div><a href='/inner'></a><div style='height: 100px'></div>\
             </div>\
             <div style='height: 1000px'></div>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        // Beside where the container will be: the viewport, to 600.
        wheel(&mut web_contents, 150.0, 50.0, 600.0);
        until_acks(&mut viz, &mut web_contents, &host_rx, 1);
        // Over the container, now at the top: its link comes up to 50.
        wheel(&mut web_contents, 50.0, 50.0, 200.0);
        until_acks(&mut viz, &mut web_contents, &host_rx, 1);
        click(&mut web_contents, 10.0, 60.0);
        let (_, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let opened: Vec<_> = others
            .iter()
            .filter_map(|m| asked_url(m).map(str::to_owned))
            .collect();
        assert_eq!(opened, [server.url("/inner")]);
        web_contents.shutdown();
    }

    /// The old page scrolled while the new one was committed but not drawn
    /// yet: the new one starts at its top all the same.
    #[test]
    fn a_new_page_starts_at_the_top_whatever_the_old_one_scrolled() {
        let server = server(&[
            ("/one", Route::ok("text/html", links_at(&[]))),
            (
                "/two",
                Route::ok("text/html", links_at(&[("/top", 0.0), ("/far", 300.0)])),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/one"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/two"));
        let two = web_contents.latest_navigation_id();
        viz.run_until(&mut web_contents, &host_rx, "the commit", |_, msg| {
            matches!(msg, Some(RendererHostMsg::DidCommitNavigation { navigation_id, .. }) if *navigation_id == two)
        });
        // Still the first page on screen: the compositor scrolls it.
        wheel(&mut web_contents, 150.0, 100.0, 300.0);
        viz.held = false;
        viz.until_loaded(&mut web_contents, &host_rx);
        click(&mut web_contents, 10.0, 10.0);
        let top = server.url("/top");
        viz.run_until(&mut web_contents, &host_rx, "the top link", |_, msg| {
            msg.and_then(asked_url) == Some(top.as_str())
        });
        web_contents.shutdown();
    }

    /// Scrolling the old page can still reach the main thread after the
    /// new one is laid out: taken along by input forwarded once the new
    /// page's first main frame is on its way, which the main thread handles
    /// after that main frame. It is the old page's, so the new one doesn't
    /// move. The new page's first animation frame keeps the main thread
    /// busy, so the input is queued behind that main frame, and its commit
    /// comes after the input reached the compositor.
    #[test]
    fn scrolling_handed_over_for_the_old_page_doesnt_move_the_new_one() {
        let busy = "<script>requestAnimationFrame(() => { const end = Date.now() + 300; while (Date.now() < end) {} })</script>";
        let server = server(&[
            ("/one", Route::ok("text/html", links_at(&[]))),
            (
                "/two",
                Route::ok(
                    "text/html",
                    links_at(&[("/top", 0.0), ("/far", 300.0)]) + busy,
                ),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/one"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/two"));
        let two = web_contents.latest_navigation_id();
        viz.run_until(&mut web_contents, &host_rx, "the commit", |_, msg| {
            matches!(msg, Some(RendererHostMsg::DidCommitNavigation { navigation_id, .. }) if *navigation_id == two)
        });
        // The new page's first main frame goes out, once it asks for one
        // (the compositor gets the BeginFrame before the input below)...
        viz.run_until(
            &mut web_contents,
            &host_rx,
            "a main frame wanted",
            |viz, _| viz.begin_frames.wants_begin_frame(),
        );
        viz.begin_frame();
        // ...then the old page, still on screen, scrolls, and a move takes
        // that along.
        wheel(&mut web_contents, 150.0, 100.0, 300.0);
        web_contents.forward_input_event(InputEvent::mouse_move(0.0, 0.0));
        viz.held = false;
        viz.until_loaded(&mut web_contents, &host_rx);
        click(&mut web_contents, 10.0, 10.0);
        let top = server.url("/top");
        viz.run_until(&mut web_contents, &host_rx, "the top link", |_, msg| {
            msg.and_then(asked_url) == Some(top.as_str())
        });
        web_contents.shutdown();
    }

    /// A click on the old page, still on screen, can reach the main thread
    /// after the new one is laid out (as the scroll above): it was aimed at
    /// the old page's document, so it doesn't follow the link the new page
    /// has under the pointer. Once the new page is drawn, the same click
    /// does.
    #[test]
    fn a_click_on_the_old_page_doesnt_reach_the_new_one() {
        let busy = "<script>requestAnimationFrame(() => { const end = Date.now() + 300; while (Date.now() < end) {} })</script>";
        let server = server(&[
            ("/one", Route::ok("text/html", links_at(&[]))),
            (
                "/two",
                Route::ok("text/html", links_at(&[("/top", 0.0)]) + busy),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/one"));
        viz.until_loaded(&mut web_contents, &host_rx);

        viz.hold(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/two"));
        let two = web_contents.latest_navigation_id();
        viz.run_until(&mut web_contents, &host_rx, "the commit", |_, msg| {
            matches!(msg, Some(RendererHostMsg::DidCommitNavigation { navigation_id, .. }) if *navigation_id == two)
        });
        viz.run_until(
            &mut web_contents,
            &host_rx,
            "a main frame wanted",
            |viz, _| viz.begin_frames.wants_begin_frame(),
        );
        viz.begin_frame();
        // The old page, still on screen, is clicked where the new one has
        // its link.
        click(&mut web_contents, 10.0, 10.0);
        viz.held = false;
        let (_, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        assert!(!others.iter().any(|m| asked_url(m).is_some()), "{others:?}");
        viz.until_loaded(&mut web_contents, &host_rx);
        click(&mut web_contents, 10.0, 10.0);
        let top = server.url("/top");
        viz.run_until(&mut web_contents, &host_rx, "the top link", |_, msg| {
            msg.and_then(asked_url) == Some(top.as_str())
        });
        web_contents.shutdown();
    }

    /// The compositor acks what it scrolled with the next frame, which is
    /// drawn even while rendering is blocked (the main frame is aborted):
    /// ahead of a click whose ack waits for the stylesheet.
    #[test]
    fn a_compositor_scroll_is_acked_while_rendering_is_blocked() {
        let html = "<!DOCTYPE html><div style='height: 1000px'></div>\
             <script>\
               document.addEventListener('click', () => {\
                 document.write('<link rel=stylesheet href=/slow.css><div>new</div>');\
                 document.close();\
               });\
             </script>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/slow.css",
                Route::ok("text/css", "div { background: green }")
                    .with_delay(Duration::from_millis(300)),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        // The button going down first, its frame drawn.
        press(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        until_acks(&mut viz, &mut web_contents, &host_rx, 1);
        release(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        wheel(&mut web_contents, 10.0, 10.0, 100.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let [Some(scrolled), Some(clicked)] = acks[..] else {
            panic!("the wheel, then the click: {acks:?}");
        };
        assert!(scrolled < clicked, "{acks:?}");
        web_contents.shutdown();
    }

    /// End to end: while the page's script keeps the main thread
    /// busy, the compositor scrolls and draws, and acks the wheel, all ahead
    /// of the busy click's ack; once the script is done, a click lands where
    /// the page scrolled to. The tab draws as the window does, not waiting
    /// for the main thread. Only the order of messages is checked, not
    /// time.
    #[test]
    fn scrolling_goes_on_while_script_keeps_the_main_thread_busy() {
        let html = "<!DOCTYPE html><style>html, body { margin: 0 } a, #busy { display: block; height: 50px }</style>\
             <div id=busy></div><div style='height: 450px'></div><a href='/far'></a><div style='height: 1000px'></div>\
             <script>\
               document.getElementById('busy').addEventListener('click', () => {\
                 const end = Date.now() + 500;\
                 while (Date.now() < end) {}\
               });\
             </script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_drawing(false);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        // The button going down first, its frame drawn; then the wheel,
        // then the click, which waited for the script.
        press(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        until_acks(&mut viz, &mut web_contents, &host_rx, 1);
        release(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        wheel(&mut web_contents, 150.0, 100.0, 450.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let [Some(scrolled), Some(clicked)] = acks[..] else {
            panic!("the wheel's ack, then the click's, name frames: {acks:?}");
        };
        assert!(scrolled < clicked, "{acks:?}");
        assert!(viz.frames.contains(&scrolled));

        // 60 down the viewport is the document's 510: the link.
        click(&mut web_contents, 10.0, 60.0);
        let (_, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        assert!(
            others
                .iter()
                .any(|m| asked_url(m) == Some(server.url("/far").as_str())),
            "{others:?}"
        );
        web_contents.shutdown();
    }

    /// A scroll container that is a layer scrolls by its offset in the
    /// compositor: the compositor scrolls it (a wheel over it) and nothing
    /// is painted or rastered again. One that is scaled isn't a layer, and
    /// is rastered again where it scrolled to.
    /// While script keeps the main thread busy, a container
    /// that is a layer scrolls too, and what then comes into view is where
    /// the main thread hit tests once the script is done. A container that
    /// something painted after it covers is the main thread's to scroll:
    /// its wheel waits for the script.
    #[test]
    fn a_container_layer_scrolls_while_script_keeps_the_main_thread_busy() {
        let html = "<!DOCTYPE html><style>html, body { margin: 0 } a, #busy { display: block; height: 50px }</style>\
             <div id=busy></div>\
             <div style='width: 100px; height: 100px; overflow: auto'>\
               <div style='height: 250px'></div><a href='/inner'></a><div style='height: 100px'></div>\
             </div>\
             <div style='width: 100px; height: 100px; overflow: auto'><div style='height: 300px'></div></div>\
             <div style='width: 20px; height: 20px; margin-top: -10px'></div>\
             <div style='height: 1000px'></div>\
             <script>\
               document.getElementById('busy').addEventListener('click', () => {\
                 const end = Date.now() + 500;\
                 while (Date.now() < end) {}\
               });\
             </script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_drawing(false);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(200, 300), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        // The button going down first, its frame drawn.
        press(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        until_acks(&mut viz, &mut web_contents, &host_rx, 1);
        release(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        // The first container (50 to 150): its link comes up to 100.
        wheel(&mut web_contents, 50.0, 100.0, 200.0);
        // The covered one (150 to 250).
        wheel(&mut web_contents, 50.0, 200.0, 50.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 3);
        // The first wheel, then the click, which waited for the script,
        // then the covered container's wheel, which waited behind it.
        let [Some(scrolled), Some(clicked), Some(covered)] = acks[..] else {
            panic!("the wheel's, the click's and the covered wheel's acks: {acks:?}");
        };
        assert!(scrolled < clicked && clicked <= covered, "{acks:?}");
        assert!(viz.frames.contains(&scrolled));

        click(&mut web_contents, 10.0, 120.0);
        let (_, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        assert!(
            others
                .iter()
                .any(|m| asked_url(m) == Some(server.url("/inner").as_str())),
            "{others:?}"
        );
        web_contents.shutdown();
    }

    /// A container turned a quarter is a layer too: while script keeps the
    /// main thread busy, a wheel over it scrolls it in its own direction
    /// (its content goes across the screen), and what then comes into view
    /// is where the main thread hit tests once the script is done.
    #[test]
    fn a_turned_container_layer_scrolls_while_script_keeps_the_main_thread_busy() {
        // Its box, 200x100 at (50, 100), turned about its middle (150,
        // 150): 100 across from 100, 200 down from 50.
        let html = "<!DOCTYPE html><style>html, body { margin: 0 } a, #busy { display: block; height: 50px }</style>\
             <div id=busy></div>\
             <div style='position: absolute; left: 50px; top: 100px; width: 200px; height: 100px; overflow: auto; transform: rotate(90deg)'>\
               <div style='height: 250px'></div><a href='/inner'></a><div style='height: 100px'></div>\
             </div>\
             <div style='height: 1000px'></div>\
             <script>\
               document.getElementById('busy').addEventListener('click', () => {\
                 const end = Date.now() + 500;\
                 while (Date.now() < end) {}\
               });\
             </script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_drawing(false);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(300, 300), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        press(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        until_acks(&mut viz, &mut web_contents, &host_rx, 1);
        release(&mut web_contents, 10.0, 10.0, MouseButton::Left);
        // Over its middle: its link comes up to its box's lower half, on
        // the screen its left one.
        wheel(&mut web_contents, 150.0, 150.0, 200.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let [Some(scrolled), Some(clicked)] = acks[..] else {
            panic!("the wheel's and the click's acks: {acks:?}");
        };
        assert!(
            scrolled < clicked,
            "the wheel didn't wait for the script: {acks:?}"
        );
        assert!(viz.frames.contains(&scrolled));

        // The link: its box's (100, 75), on the screen (125, 150).
        click(&mut web_contents, 125.0, 150.0);
        let (_, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        assert!(
            others
                .iter()
                .any(|m| asked_url(m) == Some(server.url("/inner").as_str())),
            "{others:?}"
        );
        web_contents.shutdown();
    }

    /// A container under an opacity (over its background's layer and its
    /// content's: a render surface) or a filter (one too, which Viz draws
    /// the filter on), in two rounded clips, turned with rounded corners
    /// (drawn in a render surface of its clip's space), or under a
    /// `clip-path` of a polygon (a mask layer in a render surface) is a
    /// layer: while script keeps the main thread busy, a wheel over it
    /// scrolls it; under the opacity, the filter and the `clip-path`, what
    /// then comes into view is where the main thread hit tests once the
    /// script is done.
    #[test]
    fn a_container_layer_in_a_render_surface_scrolls_while_script_keeps_the_main_thread_busy() {
        let container = "<div style='height: 250px'></div><a href='/inner'></a><div style='height: 100px'></div>";
        let box_ = "position: absolute; left: 50px; top: 100px; width: 200px; height: 100px; overflow: auto";
        for (case, html) in [
            (
                "faded",
                format!(
                    "<div style='{box_}; opacity: 0.5; background-color: yellow'>{container}</div>"
                ),
            ),
            (
                "filtered",
                format!(
                    "<div style='{box_}; filter: blur(1px) drop-shadow(red 4px 4px 2px); background-color: yellow'>{container}</div>"
                ),
            ),
            (
                "clipped",
                format!(
                    "<div style='{box_}; clip-path: polygon(0 0, 100% 0, 100% 100%, 50% 100%, 0 50%); background-color: yellow'>{container}</div>"
                ),
            ),
            (
                "rounded",
                format!(
                    "<div style='{box_}; overflow: hidden; border-radius: 20px'>\
                       <div style='height: 100px; overflow: auto; border-radius: 10px'>{container}</div>\
                     </div>"
                ),
            ),
            (
                "turned",
                format!(
                    "<div style='{box_}; border-radius: 10px; transform: rotate(30deg)'>{container}</div>"
                ),
            ),
        ] {
            let html = format!(
                "<!DOCTYPE html><style>html, body {{ margin: 0 }} a, #busy {{ display: block; height: 50px }}</style>\
                 <div id=busy></div>{html}<div style='height: 1000px'></div>\
                 <script>\
                   document.getElementById('busy').addEventListener('click', () => {{\
                     const end = Date.now() + 500;\
                     while (Date.now() < end) {{}}\
                   }});\
                 </script>"
            );
            let server = server(&[("/", Route::ok("text/html", html))]);
            let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_drawing(false);
            let mut viz = DrivenViz::new(viz_rx, begin_frames);
            web_contents.resize(gfx::Size::new(300, 300), 1.0);
            web_contents.navigate(server.url("/"));
            viz.until_loaded(&mut web_contents, &host_rx);

            press(&mut web_contents, 10.0, 10.0, MouseButton::Left);
            until_acks(&mut viz, &mut web_contents, &host_rx, 1);
            release(&mut web_contents, 10.0, 10.0, MouseButton::Left);
            wheel(&mut web_contents, 150.0, 150.0, 200.0);
            let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
            let [Some(scrolled), Some(clicked)] = acks[..] else {
                panic!("{case}: the wheel's and the click's acks: {acks:?}");
            };
            assert!(
                scrolled < clicked,
                "{case}: the wheel didn't wait for the script: {acks:?}"
            );
            assert!(viz.frames.contains(&scrolled), "{case}");

            if ["faded", "filtered", "clipped"].contains(&case) {
                // The link, 250 down, scrolled 200: 50 into the box at 100.
                click(&mut web_contents, 150.0, 175.0);
                let (_, others) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
                assert!(
                    others
                        .iter()
                        .any(|m| asked_url(m) == Some(server.url("/inner").as_str())),
                    "{case}: {others:?}"
                );
            }
            web_contents.shutdown();
        }
    }

    /// Script that runs every frame but changes no DOM needs no style,
    /// layout or paint: nothing is committed or drawn. One that changes a
    /// box's width each frame is drawn each frame, as a check (an attribute
    /// no selector reads changes nothing to draw, as in Chrome).
    #[test]
    fn script_that_changes_nothing_draws_nothing() {
        let page = |change: &str| {
            format!(
                "<!DOCTYPE html><div id=box style='height: 10px; background: green'></div><script>\
                   let n = 0;\
                   function tick() {{ n++; {change} requestAnimationFrame(tick); }}\
                   requestAnimationFrame(tick);\
                 </script>"
            )
        };
        let server = server(&[
            ("/still", Route::ok("text/html", page(""))),
            (
                "/moving",
                Route::ok(
                    "text/html",
                    page("document.getElementById('box').style.width = (10 + n % 50) + 'px';"),
                ),
            ),
        ]);
        // About one each, give or take the frames under way.
        for (path, frames) in [("/still", 0..=0), ("/moving", 8..=12)] {
            let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
            let mut viz = DrivenViz::new(viz_rx, begin_frames);
            web_contents.resize(gfx::Size::new(200, 200), 1.0);
            web_contents.navigate(server.url(path));
            viz.until_loaded(&mut web_contents, &host_rx);
            let (issued, drawn) = (viz.issued, viz.frames.len());
            viz.run_until(&mut web_contents, &host_rx, "ten frames", |viz, _| {
                viz.issued >= issued + 10 && !viz.begin_frames.is_pending()
            });
            let new = viz.frames.len() - drawn;
            assert!(frames.contains(&new), "{path}: {new} frames drawn");
            web_contents.shutdown();
        }
    }

    /// Raster invalidation: script changes one small box, and the frame
    /// that shows it rasters only the tile under it, of the four the 400px
    /// viewport shows (256px tiles).
    #[test]
    fn a_change_rasters_only_the_tile_it_is_in() {
        let html = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
             <div id=box style='margin: 10px; width: 10px; height: 10px; background-color: green'></div>\
             <div style='height: 1000px; background-color: blue'></div>\
             <script>\
               const box = document.getElementById('box');\
               box.addEventListener('click', () => box.setAttribute('style', 'margin: 10px; width: 10px; height: 10px; background-color: red'));\
             </script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.resize(gfx::Size::new(400, 400), 1.0);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        let seen: HashSet<u64> = viz.resources.values().flatten().copied().collect();

        click(&mut web_contents, 15.0, 15.0);
        let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 2);
        let Some(token) = acks[1] else {
            panic!("the click changed the page: {acks:?}");
        };
        viz.run_until(&mut web_contents, &host_rx, "the frame", |viz, _| {
            viz.resources.contains_key(&token)
        });
        let shown = &viz.resources[&token];
        // Of the four tiles in view, the two at the bottom are all blue,
        // drawn without pixels.
        assert_eq!(shown.len(), 2, "the two tiles in view with pixels");
        assert_eq!(
            shown.iter().filter(|id| !seen.contains(id)).count(),
            1,
            "only the one the box is in rastered again"
        );
        web_contents.shutdown();
    }

    #[test]
    fn scrolling_a_container_layer_rasters_nothing_again() {
        let page = |style: &str| {
            format!(
                "<!DOCTYPE html><style>html, body {{ margin: 0 }}</style>\
                 <div style='width: 100px; height: 100px; overflow: auto; transform-origin: 0 0; {style}'>\
                   <div style='height: 150px; background-color: green'></div>\
                   <div style='height: 150px; background-color: blue'></div>\
                 </div>"
            )
        };
        // Scaled, it is a layer too, rastered at its scale; under an
        // opacity or a filter too, the filter's drawn by Viz on its render
        // surface.
        let server = server(&[
            ("/layer", Route::ok("text/html", page(""))),
            (
                "/scaled",
                Route::ok("text/html", page("transform: scale(1.5)")),
            ),
            ("/faded", Route::ok("text/html", page("opacity: 0.9"))),
            (
                "/filtered",
                Route::ok("text/html", page("filter: blur(2px)")),
            ),
        ]);
        for (path, rasters_again) in [
            ("/layer", false),
            ("/scaled", false),
            ("/faded", false),
            ("/filtered", false),
        ] {
            let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz();
            let mut viz = DrivenViz::new(viz_rx, begin_frames);
            // Tall enough that all of the container's content, scrolled or
            // not, is drawn (not only rastered) from the first frame.
            web_contents.resize(gfx::Size::new(200, 400), 1.0);
            web_contents.navigate(server.url(path));
            viz.until_loaded(&mut web_contents, &host_rx);
            let seen: HashSet<u64> = viz.resources.values().flatten().copied().collect();

            wheel(&mut web_contents, 50.0, 50.0, 100.0);
            let (acks, _) = until_acks(&mut viz, &mut web_contents, &host_rx, 1);
            let [Some(token)] = acks[..] else {
                panic!("the container scrolled: {acks:?}");
            };
            viz.run_until(&mut web_contents, &host_rx, "the frame", |viz, _| {
                viz.resources.contains_key(&token)
            });
            let new = viz.resources[&token].iter().any(|id| !seen.contains(id));
            assert_eq!(new, rasters_again, "{path}");
            web_contents.shutdown();
        }
    }

    /// The query of a report (`msg` asking to navigate to `/report?…`).
    fn reported(msg: &RendererHostMsg) -> Option<String> {
        let url = asked_url(msg)?;
        Some(url.split_once("/report?")?.1.to_owned())
    }

    /// What the page reported: the query of the next navigation it asked
    /// for to `/report?…` (script's titles don't reach the browser, its
    /// navigations do). The messages before go to `web_contents`.
    fn report(web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>) -> String {
        wait_for(web_contents, host_rx, reported)
    }

    /// A page that defines `report(text)`, reports `hashchange`
    /// (`hashchange-<old fragment>-<new fragment>-<location.hash>`), and
    /// runs `script` once it is completely loaded (after its `load`).
    fn after_load(script: &str) -> String {
        format!(
            "<!DOCTYPE html><script>\
               window.report = text => location.href = '/report?' + text;\
               addEventListener('hashchange', e => report(\
                 `hashchange-${{e.oldURL.split('#')[1]}}-${{e.newURL.split('#')[1]}}-${{location.hash.slice(1)}}`));\
               onload = () => setTimeout(() => {{ {script} }});\
             </script>"
        )
    }

    /// The next navigation to a fragment the browser hears of: the URL, and
    /// whether it replaces the current entry.
    fn same_document(msg: &RendererHostMsg) -> Option<(String, bool)> {
        match msg {
            RendererHostMsg::DidCommitSameDocumentNavigation { url, replace, .. } => {
                Some((url.as_str().to_owned(), *replace))
            }
            _ => None,
        }
    }

    /// The requests for `/`: a navigation to a fragment loads nothing.
    fn loads_of_the_page(server: &TestServer) -> usize {
        server.requests().iter().filter(|r| r.target == "/").count()
    }

    /// `location.hash`: the document's URL changes at once, the browser
    /// hears of a new entry, and `hashchange` comes in a task of its own,
    /// after the script that set it; nothing is loaded.
    #[test]
    fn location_hash_navigates_to_a_fragment() {
        let html = after_load("location.hash = 'a'; report(`set-${document.URL.split('#')[1]}`);");
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        let url = server.url("/");
        web_contents.navigate(&url);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, same_document),
            (format!("{url}#a"), false)
        );
        assert_eq!(
            history(&web_contents),
            (vec![url.clone(), format!("{url}#a")], Some(1))
        );
        assert_eq!(report(&mut web_contents, &host_rx), "set-a");
        assert_eq!(
            report(&mut web_contents, &host_rx),
            "hashchange-undefined-a-a"
        );
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// A link to a fragment fires `hashchange` too, and the document's URL
    /// follows it.
    #[test]
    fn a_link_to_a_fragment_fires_hashchange() {
        let html = format!(
            "{}<a href='#b' style='display: block; height: 50px'>b</a>",
            after_load("")
        );
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        let url = server.url("/");
        load(&mut web_contents, &host_rx, &url);
        click(&mut web_contents, 10.0, 10.0);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, same_document),
            (format!("{url}#b"), false)
        );
        assert_eq!(
            report(&mut web_contents, &host_rx),
            "hashchange-undefined-b-b"
        );
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// `location.replace` with a fragment replaces the current entry.
    #[test]
    fn location_replace_with_a_fragment_replaces_the_entry() {
        let server = server(&[(
            "/",
            Route::ok("text/html", after_load("location.replace('#c');")),
        )]);
        let (mut web_contents, host_rx) = tab();
        let url = server.url("/");
        web_contents.navigate(&url);
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, same_document),
            (format!("{url}#c"), true)
        );
        assert_eq!(history(&web_contents), (vec![format!("{url}#c")], Some(0)));
        assert_eq!(
            report(&mut web_contents, &host_rx),
            "hashchange-undefined-c-c"
        );
        web_contents.shutdown();
    }

    /// `location` to another document goes through the browser: `href` adds
    /// an entry, `replace` takes the current one's place, and so does any
    /// navigation before the document is completely loaded; of two in one
    /// task, only the second commits. (Whether the first was asked of the
    /// server isn't checked: the renderer tells the browser of both in
    /// turn, and the browser drops the first's request as the second
    /// comes, which may be after it was sent.)
    #[test]
    fn location_navigates_to_other_documents_through_the_browser() {
        let server = server(&[
            (
                "/",
                Route::ok("text/html", after_load("location.href = '/b';")),
            ),
            (
                "/b",
                Route::ok("text/html", after_load("location.replace('/c');")),
            ),
            // While it loads: replaces.
            (
                "/c",
                Route::ok("text/html", "<script>location.href = '/d';</script>"),
            ),
            (
                "/d",
                Route::ok(
                    "text/html",
                    after_load("location.href = '/e'; location.assign('/f');"),
                ),
            ),
            ("/f", Route::ok("text/html", "f")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let url = |path: &str| server.url(path);
        web_contents.navigate(url("/"));
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), url("/"));
        for path in ["/b", "/c", "/d", "/f"] {
            assert_eq!(wait_for(&mut web_contents, &host_rx, committed), url(path));
        }
        assert_eq!(
            history(&web_contents),
            (vec![url("/"), url("/d"), url("/f")], Some(2))
        );
        web_contents.shutdown();
    }

    /// `location.reload()`: the browser loads the current entry again.
    #[test]
    fn location_reload_loads_the_entry_again() {
        let server = server(&[(
            "/",
            Route::ok("text/html", after_load("location.reload();")),
        )]);
        let (mut web_contents, host_rx) = tab();
        let url = server.url("/");
        web_contents.navigate(&url);
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), url);
        wait_for(&mut web_contents, &host_rx, |msg| {
            matches!(
                msg,
                RendererHostMsg::BeginNavigation {
                    kind: BeginNavigationKind::Reload,
                    ..
                }
            )
            .then_some(())
        });
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), url);
        assert_eq!(history(&web_contents), (vec![url], Some(0)));
        web_contents.shutdown();
    }

    /// A `javascript:` URL given to `location` runs in the document.
    #[test]
    fn location_runs_a_javascript_url() {
        let server = server(&[(
            "/",
            Route::ok(
                "text/html",
                after_load("location.href = \"javascript:report('ran')\";"),
            ),
        )]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "ran");
        web_contents.shutdown();
    }

    /// The browser hears of each child frame as the renderer makes it, by
    /// its token and its parent's (the main frame's for an iframe of the
    /// page), and of its going, once, the frames in it with it: its iframe
    /// removed, or the page navigated from. Its frame tree follows.
    #[test]
    fn the_browser_hears_of_child_frames_coming_and_going() {
        let html = format!(
            "{}<iframe srcdoc=\"<iframe></iframe>\"></iframe><iframe id=g></iframe>",
            after_load("document.getElementById('g').remove(); report('removed');")
        );
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        let root = web_contents.frame_tree().root();
        web_contents.navigate(server.url("/"));
        let (mut made, mut gone) = (Vec::new(), Vec::new());
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, |msg| match msg {
                RendererHostMsg::DidCreateChildFrame { parent, frame, .. } => {
                    made.push((*parent, *frame));
                    None
                }
                RendererHostMsg::DidDetachFrame { frame } => {
                    gone.push(*frame);
                    None
                }
                _ => reported(msg),
            }),
            "removed"
        );
        // The iframe with `srcdoc`, the other, and the one in the first's
        // document as it was parsed.
        let [
            (first_parent, first),
            (other_parent, other),
            (inner_parent, inner),
        ] = made[..]
        else {
            panic!("{made:?}");
        };
        assert_eq!(
            (first_parent, other_parent, inner_parent),
            (main, main, first)
        );
        assert!(
            first != other && first != inner && other != inner,
            "{made:?}"
        );
        assert_eq!(
            gone,
            [protocol::FrameToken::Local(other)],
            "the removed iframe's frame"
        );
        let tree = web_contents.frame_tree();
        let first_node = tree.node_of_local(first).unwrap();
        let inner_node = tree.node_of_local(inner).unwrap();
        assert_eq!(tree.root(), root);
        assert_eq!(tree.children(root), [first_node]);
        assert_eq!(tree.children(first_node), [inner_node]);
        assert_eq!(tree.len(), 3);
        // The report navigates the page: its frame goes, the one in it with
        // it.
        let detached = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidDetachFrame { frame } => Some(*frame),
            RendererHostMsg::DidCreateChildFrame { frame, .. } => panic!("{frame:?} made"),
            _ => None,
        });
        assert_eq!(detached, protocol::FrameToken::Local(first));
        assert_eq!(web_contents.frame_tree().len(), 1, "the main frame alone");
        let more = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidDetachFrame { frame } => Some(Some(*frame)),
            RendererHostMsg::DidFinishLoad { .. } => Some(None),
            _ => None,
        });
        assert_eq!(more, None, "no frame but the page's is told gone");
        web_contents.shutdown();
    }

    /// A navigation the page asks for tells the browser which frame asked:
    /// a child frame's link to `_top` navigates the main frame, the child
    /// frame asking; the main frame's own `location`, the main frame.
    #[test]
    fn a_navigation_tells_the_browser_who_asked() {
        let child = "<a id=up href=/next target=_top></a>\
                     <script>onload = () => document.getElementById('up').click()</script>";
        let html = format!("<!DOCTYPE html><iframe srcdoc=\"{child}\"></iframe>");
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/next",
                Route::ok("text/html", after_load("location.href = '/last';")),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let mut made = None;
        let asked = |web_contents: &mut TestTab, made: &mut Option<LocalFrameToken>| {
            wait_for(web_contents, &host_rx, |msg| match msg {
                RendererHostMsg::DidCreateChildFrame { frame, .. } => {
                    *made = Some(*frame);
                    None
                }
                // The child frame's `srcdoc`'s.
                RendererHostMsg::BeginNavigation {
                    kind: BeginNavigationKind::To { url, .. },
                    ..
                } if url == "about:srcdoc" => None,
                RendererHostMsg::BeginNavigation {
                    frame,
                    initiator,
                    kind: BeginNavigationKind::To { url, .. },
                    ..
                } => Some((*frame, *initiator, url.clone())),
                _ => None,
            })
        };
        let (frame, initiator, url) = asked(&mut web_contents, &mut made);
        assert_eq!(url, server.url("/next"));
        assert_eq!(frame, protocol::FrameToken::Local(main));
        assert_eq!(Some(initiator), made, "the child frame asked");
        let (frame, initiator, url) = asked(&mut web_contents, &mut made);
        assert_eq!(url, server.url("/last"));
        assert_eq!(
            (frame, initiator),
            (protocol::FrameToken::Local(main), main)
        );
        web_contents.shutdown();
    }

    /// Waits for `wanted`, handing every event on as the embedder does;
    /// with it, the navigations that started meanwhile, as the embedder
    /// hears of them.
    fn wait_with_starts<T>(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        mut wanted: impl FnMut(&RendererHostMsg) -> Option<T>,
    ) -> (T, Vec<browser::NavigationStarted>) {
        let mut started = Vec::new();
        loop {
            let event = host_rx.recv_timeout(TIMEOUT).expect("events come");
            if let ContentsEvent::NavigationStarted(navigation) = &event {
                started.push(navigation.clone());
            }
            if let Some(msg) = renderer_message(web_contents, event) {
                web_contents.on_renderer_message(&msg);
                if let Some(found) = wanted(&msg) {
                    return (found, started);
                }
            }
        }
    }

    /// The child frame `msg` tells the browser it committed, and the URL.
    fn child_commit(
        main: LocalFrameToken,
        msg: &RendererHostMsg,
    ) -> Option<(LocalFrameToken, String)> {
        match msg {
            RendererHostMsg::DidCommitNavigation { frame, url, .. } if *frame != main => {
                Some((*frame, url.as_str().to_owned()))
            }
            _ => None,
        }
    }

    /// A child frame's document is the browser's to load, as its iframe's
    /// `src` asks (`BeginNavigation` of it, its parent asking): its
    /// navigation starts (for DevTools), it commits in the child frame, and
    /// the frame tree has its URL. Its parent's `load` waits for it.
    #[test]
    fn a_child_frames_document_is_the_browsers_to_load() {
        let html = format!(
            "{}<iframe src=/child></iframe>",
            after_load("report(document.querySelector('iframe').contentDocument.title)")
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/child", Route::ok("text/html", "<title>child</title>")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let mut asked = None;
        let ((child, url), started) = wait_with_starts(&mut web_contents, &host_rx, |msg| {
            if let RendererHostMsg::BeginNavigation {
                frame, initiator, ..
            } = msg
                && *frame != protocol::FrameToken::Local(main)
            {
                asked = Some((*frame, *initiator));
            }
            child_commit(main, msg)
        });
        assert_eq!(url, server.url("/child"));
        assert_eq!(
            asked,
            Some((protocol::FrameToken::Local(child), main)),
            "its parent asked"
        );
        let child_node = web_contents.frame_tree().node_of_local(child).unwrap();
        let child_devtools = web_contents
            .frame_tree()
            .devtools_token(child_node)
            .unwrap();
        assert_eq!(
            web_contents.frame_tree().url(child_node),
            Some(url.as_str())
        );
        let navigation = started
            .iter()
            .find(|navigation| navigation.frame == child_devtools)
            .expect("its navigation started");
        assert!(!navigation.main_frame && navigation.loads, "{navigation:?}");
        assert_eq!(navigation.url, url);
        // Not the tab's: its URL and history are its main frame's.
        assert_eq!(web_contents.visible_url(), Some(server.url("/").as_str()));
        assert_eq!(history(&web_contents), (vec![server.url("/")], Some(0)));
        assert_eq!(report(&mut web_contents, &host_rx), "child");
        web_contents.shutdown();
    }

    /// What a page may not navigate a child frame to goes nowhere, and its
    /// parent's `load` doesn't wait for it (`NavigationDropped`): a web
    /// page's child frame opens no local file, nor what the processes use
    /// memory for. A `data:` URL it may have.
    #[test]
    fn a_child_frames_navigation_the_browser_refuses_goes_nowhere() {
        // Nothing else runs once the browser has refused it: what ends the
        // wait is the renderer hearing of it.
        let refused = "<!DOCTYPE html><script>onload = () => location.href = '/report?loaded'</script>\
                       <iframe src=file:///etc/hosts></iframe><iframe src=about:memory></iframe>";
        let data = "<!DOCTYPE html><iframe src='data:text/html,<title>d</title>'></iframe>";
        let server = server(&[
            ("/", Route::ok("text/html", refused)),
            ("/data", Route::ok("text/html", data)),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let (report, started) = wait_with_starts(&mut web_contents, &host_rx, |msg| {
            assert!(child_commit(main, msg).is_none(), "{msg:?}");
            reported(msg)
        });
        assert_eq!(report, "loaded");
        assert!(
            started
                .iter()
                .all(|navigation| !navigation.url.starts_with("file:")
                    && navigation.url != "about:memory"),
            "{started:?}"
        );
        web_contents.navigate(server.url("/data"));
        let (_, url) = wait_for(&mut web_contents, &host_rx, |msg| child_commit(main, msg));
        assert_eq!(url, "data:text/html,<title>d</title>");
        web_contents.shutdown();
    }

    /// A child frame's navigation the browser lets go of unanswered (here,
    /// one it takes to be of another tab's frame, whose embedder never
    /// begins it) is told it failed: its parent's `load` no longer waits
    /// for it, and the child commits nothing.
    #[test]
    fn a_child_frames_navigation_let_go_of_unanswered_goes_nowhere() {
        let html = "<!DOCTYPE html><script>onload = () => location.href = '/report?loaded'</script>\
                    <iframe src=/child></iframe>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/child", Route::ok("text/html", "<title>c</title>")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let mut let_go = false;
        let report = loop {
            let event = host_rx.recv_timeout(TIMEOUT).expect("events come");
            let Some(mut msg) = renderer_message(&mut web_contents, event) else {
                continue;
            };
            assert!(child_commit(main, &msg).is_none(), "{msg:?}");
            let child = asked_url(&msg).is_some_and(|url| url.ends_with("/child"));
            if let RendererHostMsg::BeginNavigation {
                frame, initiator, ..
            } = &mut msg
                && *frame != protocol::FrameToken::Local(main)
                && child
            {
                // No frame of this tab's: the embedder's to find.
                *initiator = LocalFrameToken([0x77; 16]);
                web_contents.on_renderer_message(&msg);
                let elsewhere = web_contents.contents.take_initiated_elsewhere();
                assert_eq!(elsewhere.len(), 1);
                drop(elsewhere);
                let_go = true;
                continue;
            }
            web_contents.on_renderer_message(&msg);
            if let Some(report) = reported(&msg) {
                break report;
            }
        };
        assert!(let_go);
        assert_eq!(report, "loaded");
        web_contents.shutdown();
    }

    /// A child frame's failed navigation commits the error page, of no
    /// origin: its parent, of the origin that failed, can't read it. The
    /// browser hears of the URL that failed.
    #[test]
    fn a_child_frames_failed_navigation_commits_an_error_page_of_no_origin() {
        let html = format!(
            "{}<iframe src=/loop></iframe>",
            after_load("report(`${document.querySelector('iframe').contentDocument === null}`)")
        );
        // Redirected for good: `ERR_TOO_MANY_REDIRECTS`, of the parent's
        // origin.
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/loop", Route::redirect(302, "/loop")),
        ]);
        let failed = server.url("/loop");
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let (child, url) = wait_for(&mut web_contents, &host_rx, |msg| child_commit(main, msg));
        let child_node = web_contents.frame_tree().node_of_local(child).unwrap();
        assert_eq!(url, failed);
        assert_eq!(
            web_contents.frame_tree().url(child_node),
            Some(failed.as_str())
        );
        assert!(!web_contents.frame_tree().may_open_local_files(child_node));
        assert_eq!(report(&mut web_contents, &host_rx), "true");
        web_contents.shutdown();
    }

    /// A page that puts an iframe at `src` (a path, at `localhost` of the
    /// same port if `cross`: another origin) and reports, once loaded,
    /// whether the iframe fired `load`.
    fn framing(src: &str, cross: bool) -> String {
        let src = if cross {
            format!("`http://localhost:${{location.port}}{src}`")
        } else {
            format!("'{src}'")
        };
        format!(
            "{}<script>\
               const frame = document.createElement('iframe');\
               frame.onload = () => {{ window.framed = true; }};\
               frame.src = {src};\
               document.documentElement.append(frame);\
             </script>",
            after_load("report(`${window.framed}`)")
        )
    }

    /// The origin of the document of `frame`'s first child frame, once the
    /// page reported.
    fn child_origin(web_contents: &WebContents, frame: FrameTreeNodeId) -> url::Origin {
        let child = web_contents.frame_tree().children(frame)[0];
        web_contents
            .frame_tree()
            .origin(child)
            .cloned()
            .expect("a child frame")
    }

    /// A child frame whose response its ancestors may not show
    /// (`X-Frame-Options`, CSP's `frame-ancestors`) commits an error page,
    /// of no origin, its iframe's `load` fired all the same, as Chrome
    /// does; one they may, its document. A 204 and the main frame aren't
    /// checked.
    #[test]
    fn a_frame_its_response_refuses_commits_an_error_page() {
        let csp = "Content-Security-Policy";
        let xfo = "X-Frame-Options";
        for (header, value, cross, refused) in [
            (xfo, "DENY", true, true),
            (xfo, "DENY", false, true),
            (xfo, "SAMEORIGIN", true, true),
            (xfo, "SAMEORIGIN", false, false),
            (csp, "frame-ancestors 'none'", false, true),
            (csp, "frame-ancestors 'self'", true, true),
            (csp, "frame-ancestors 'self'", false, false),
            (csp, "frame-ancestors *", true, false),
            ("X-Other", "DENY", true, false),
        ] {
            let server = server(&[
                ("/", Route::ok("text/html", framing("/child", cross))),
                (
                    "/child",
                    Route::ok("text/html", "child").with_header(header, value),
                ),
            ]);
            let (mut web_contents, host_rx) = tab();
            let main = web_contents.frame_tree().root();
            web_contents.navigate(server.url("/"));
            assert_eq!(
                report(&mut web_contents, &host_rx),
                "true",
                "{header}: {value}"
            );
            let origin = child_origin(&web_contents, main);
            assert_eq!(!origin.is_tuple(), refused, "{header}: {value}, {cross}");
            web_contents.shutdown();
        }
        // A 204 isn't checked and doesn't commit (it shows nothing, Chromium's
        // throttle lets it be): parent `load` still finishes without firing
        // `iframe.onload`, and the child stays on its initial `about:blank`
        // (tuple origin, not an opaque error page).
        let empty = server(&[
            ("/", Route::ok("text/html", framing("/child", true))),
            ("/child", Route::new(204, "").with_header(xfo, "DENY")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root();
        web_contents.navigate(empty.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "undefined");
        assert!(child_origin(&web_contents, main).is_tuple(), "a 204");
        web_contents.shutdown();
        let server = server(&[("/", Route::ok("text/html", "top").with_header(xfo, "DENY"))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        wait_until_loaded(&mut web_contents, &host_rx);
        let main = web_contents.frame_tree().root();
        assert!(web_contents.frame_tree().origin(main).unwrap().is_tuple());
        web_contents.shutdown();
    }

    /// `SAMEORIGIN` and `frame-ancestors` look at every ancestor, the top's
    /// too: a frame of the response's origin in a frame of its origin in a
    /// page of another is refused. A redirect's hop isn't checked, its
    /// final response is.
    #[test]
    fn every_ancestor_counts_and_only_the_final_response() {
        for (header, value) in [
            ("X-Frame-Options", "SAMEORIGIN"),
            ("Content-Security-Policy", "frame-ancestors 'self'"),
        ] {
            let inner = "<!DOCTYPE html><iframe src=/child></iframe>";
            let server = server(&[
                ("/", Route::ok("text/html", framing("/inner", true))),
                ("/inner", Route::ok("text/html", inner)),
                (
                    "/child",
                    Route::ok("text/html", "child").with_header(header, value),
                ),
            ]);
            let (mut web_contents, host_rx) = tab();
            let main = web_contents.frame_tree().root();
            web_contents.navigate(server.url("/"));
            assert_eq!(report(&mut web_contents, &host_rx), "true");
            let inner = web_contents.frame_tree().children(main)[0];
            assert!(web_contents.frame_tree().origin(inner).unwrap().is_tuple());
            assert!(
                !child_origin(&web_contents, inner).is_tuple(),
                "{header}: {value}"
            );
            web_contents.shutdown();
        }
        let server = server(&[
            ("/", Route::ok("text/html", framing("/hop", true))),
            (
                "/hop",
                Route::redirect(302, "/child").with_header("X-Frame-Options", "DENY"),
            ),
            ("/child", Route::ok("text/html", "child")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root();
        web_contents.navigate(server.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "true");
        assert!(
            child_origin(&web_contents, main).is_tuple(),
            "the hop's isn't checked"
        );
        web_contents.shutdown();
    }

    /// A sandboxed iframe's document commits of an opaque origin in the
    /// browser's frame tree, without `allow-same-origin`, its requests of
    /// no cookies (the origin's, set by the page); with it, of its URL's
    /// origin and the cookie. An iframe in a sandboxed frame is sandboxed
    /// by its parent's flags too, whatever its own.
    #[test]
    fn a_sandboxed_frames_document_is_of_an_opaque_origin() {
        for (sandbox, nested, opaque) in [
            ("sandbox", false, true),
            ("sandbox=allow-scripts", false, true),
            ("sandbox=allow-same-origin", false, false),
            ("", false, false),
            ("sandbox=allow-same-origin", true, false),
            ("sandbox", true, true),
        ] {
            let child = if nested {
                "<!DOCTYPE html><iframe src=/grandchild></iframe>"
            } else {
                "<!DOCTYPE html><img src=/image.png>"
            };
            let html = format!(
                "{}<iframe {sandbox} src=/child></iframe>",
                after_load("report('loaded')")
            );
            let server = server(&[
                (
                    "/",
                    Route::ok("text/html", html).with_header("Set-Cookie", "a=b"),
                ),
                ("/child", Route::ok("text/html", child)),
                (
                    "/grandchild",
                    Route::ok("text/html", "<!DOCTYPE html><img src=/image.png>"),
                ),
                ("/image.png", Route::ok("image/png", "png")),
            ]);
            let (mut web_contents, host_rx) = tab();
            let main = web_contents.frame_tree().root();
            web_contents.navigate(server.url("/"));
            assert_eq!(report(&mut web_contents, &host_rx), "loaded", "{sandbox}");
            let mut frame = web_contents.frame_tree().children(main)[0];
            if nested {
                frame = web_contents.frame_tree().children(frame)[0];
            }
            let origin = web_contents.frame_tree().origin(frame).cloned().unwrap();
            assert_eq!(!origin.is_tuple(), opaque, "{sandbox} {nested}");
            let image = server
                .requests()
                .into_iter()
                .find(|request| request.target == "/image.png")
                .expect("the image asked for");
            let cookie = image.headers.iter().any(|(name, _)| name == "cookie");
            assert_eq!(cookie, !opaque, "{sandbox} {nested}");
            web_contents.shutdown();
        }
    }

    /// A sandboxed iframe's `javascript:` URL's document, the renderer's
    /// own, is sandboxed as the one it replaces: one of its parent's
    /// origin (`allow-same-origin`) has scripting disabled still, a
    /// handler its parent sets on it never run. (A `javascript:` URL of a
    /// frame of another origin than its initiator's goes nowhere.)
    #[test]
    fn a_sandboxed_frames_javascript_document_stays_sandboxed() {
        for (sandbox, ran) in [("sandbox=allow-same-origin", "undefined"), ("", "true")] {
            let html = format!(
                "{}<iframe {sandbox} src=\"javascript:''\"></iframe>",
                after_load(
                    "const document_ = document.querySelector('iframe').contentDocument;\
                     const element = (document_.documentElement || document_).appendChild(document_.createElement('p'));\
                     element.setAttribute('onclick', 'parent.ran = true');\
                     element.dispatchEvent(new Event('click'));\
                     report(`${document_.URL}-${window.ran}`);"
                )
            );
            let server = server(&[("/", Route::ok("text/html", html))]);
            let (mut web_contents, host_rx) = tab();
            web_contents.navigate(server.url("/"));
            assert_eq!(
                report(&mut web_contents, &host_rx),
                format!("javascript:%27%27-{ran}"),
                "{sandbox}"
            );
            web_contents.shutdown();
        }
    }

    /// An autofocus candidate of a document sandboxed without
    /// `allow-scripts` isn't one (the sandboxed automatic features flag),
    /// of its parent's origin though (`allow-same-origin`); one of a
    /// document not sandboxed takes the focus. The animation frame after
    /// the parent's `load` tells which: the rendering update flushes the
    /// candidates before it runs the callbacks.
    #[test]
    fn a_sandboxed_document_doesnt_autofocus() {
        for (sandbox, focused) in [("sandbox=allow-same-origin", "BODY"), ("", "INPUT")] {
            let html = format!(
                "{}<iframe {sandbox} src=/child></iframe>",
                after_load(
                    "requestAnimationFrame(() => report(\
                       document.querySelector('iframe').contentDocument.activeElement.tagName));"
                )
            );
            let server = server(&[
                ("/", Route::ok("text/html", html)),
                (
                    "/child",
                    Route::ok("text/html", "<!DOCTYPE html><input autofocus>"),
                ),
            ]);
            let (mut web_contents, host_rx) = tab();
            web_contents.navigate(server.url("/"));
            assert_eq!(report(&mut web_contents, &host_rx), focused, "{sandbox}");
            web_contents.shutdown();
        }
    }

    /// A `javascript:` URL of a document sandboxed without
    /// `allow-scripts` doesn't run (scripting is disabled), one of a
    /// document not sandboxed does. Its `hashchange`, queued after it on
    /// the document's window, tells which, once it had its turn.
    #[test]
    fn a_sandboxed_documents_javascript_url_doesnt_run() {
        for (sandbox, ran) in [("sandbox=allow-same-origin", "undefined"), ("", "true")] {
            let html = format!(
                "{}<iframe {sandbox} src=/child></iframe>",
                after_load(
                    "const child = document.querySelector('iframe').contentWindow;\
                     child.addEventListener('hashchange', () => report(`${window.ran}`));\
                     child.location.href = 'javascript:parent.ran = true; void 0';\
                     child.location.hash = 'x';"
                )
            );
            let server = server(&[
                ("/", Route::ok("text/html", html)),
                ("/child", Route::ok("text/html", "<!DOCTYPE html>child")),
            ]);
            let (mut web_contents, host_rx) = tab();
            web_contents.navigate(server.url("/"));
            assert_eq!(report(&mut web_contents, &host_rx), ran, "{sandbox}");
            web_contents.shutdown();
        }
    }

    /// The `sandbox` attribute changed counts from the frame's next
    /// navigation (HTML; Chromium's pending frame policy): the document it
    /// shows keeps its origin, the next one is of an opaque origin.
    #[test]
    fn a_changed_sandbox_counts_from_the_next_navigation() {
        let html = format!(
            "{}<iframe src=/child></iframe>",
            after_load(
                "const frame = document.querySelector('iframe');\
                 const before = frame.contentDocument !== null;\
                 frame.sandbox = '';\
                 const still = frame.contentDocument !== null;\
                 frame.onload = () => report(`${before}-${still}-${frame.contentDocument === null}`);\
                 frame.src = '/next';"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/child", Route::ok("text/html", "<!DOCTYPE html>child")),
            ("/next", Route::ok("text/html", "<!DOCTYPE html>next")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root();
        web_contents.navigate(server.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "true-true-true");
        let child = web_contents.frame_tree().children(main)[0];
        assert_eq!(
            web_contents.frame_tree().url(child),
            Some(server.url("/next").as_str())
        );
        assert!(!web_contents.frame_tree().origin(child).unwrap().is_tuple());
        web_contents.shutdown();
    }

    /// A page with an iframe sandboxed by `tokens` at `/child`, loaded:
    /// the tab, its events and the frame's local token.
    fn with_sandboxed_frame(
        server: &TestServer,
        tokens: &str,
    ) -> (TestTab, Receiver<ContentsEvent>, LocalFrameToken) {
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root();
        web_contents.navigate(server.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "loaded", "{tokens}");
        let node = web_contents.frame_tree().children(main)[0];
        let frame = web_contents.frame_tree().local_token(node).unwrap();
        (web_contents, host_rx, frame)
    }

    /// The routes of a page whose iframe `tokens` sandbox, and of `/new`, a
    /// new tab's.
    fn sandboxing_server(tokens: &str) -> TestServer {
        let html = format!(
            "{}<iframe sandbox='{tokens}' src=/child></iframe>",
            after_load("report('loaded')")
        );
        server(&[
            ("/", Route::ok("text/html", html)),
            ("/child", Route::ok("text/html", "<!DOCTYPE html>child")),
            ("/new", Route::ok("text/html", "<!DOCTYPE html>new")),
        ])
    }

    /// A new window a sandboxed frame opens (a target no frame has) is
    /// sandboxed by its flags, of an opaque origin then, unless they let
    /// it escape (`allow-popups-to-escape-sandbox`); the user's keys' new
    /// tab is of no sandbox. One a frame sandboxed without `allow-popups`
    /// opens, its renderer refuses first: the browser ends one that asks
    /// (Chromium's `RFH_CREATE_NEW_WINDOW_FROM_SANDBOXED_FRAME`).
    #[test]
    fn a_sandboxed_frames_new_window_is_sandboxed_by_its_flags() {
        for (tokens, new_window, opaque) in [
            ("allow-popups", true, Some(true)),
            (
                "allow-popups allow-popups-to-escape-sandbox",
                true,
                Some(false),
            ),
            ("allow-scripts", false, Some(false)),
            ("allow-scripts", true, None),
        ] {
            let server = sandboxing_server(tokens);
            let (mut opener, _opener_rx, frame) = with_sandboxed_frame(&server, tokens);
            opener.on_renderer_message(&RendererHostMsg::OpenUrl {
                initiator: frame,
                url: protocol::BoundedUrl::try_new(server.url("/new")).unwrap(),
                disposition: WindowOpenDisposition::NewForegroundTab,
                new_window,
                has_user_activation: false,
                noreferrer: false,
                referrer_policy: Default::default(),
            });
            let Some(opaque) = opaque else {
                assert!(opener.is_crashed(), "{tokens}");
                assert_eq!(opener.take_opened(), [], "{tokens}");
                opener.shutdown();
                continue;
            };
            assert!(!opener.is_crashed(), "{tokens}");
            let [opened] = <[_; 1]>::try_from(opener.take_opened()).expect("one new tab");
            let (mut tab, tab_rx) = tab();
            let main = tab.frame_tree().root();
            tab.navigate_opened(&opened);
            wait_for(&mut tab, &tab_rx, |msg| {
                matches!(msg, RendererHostMsg::DidCommitNavigation { .. }).then_some(())
            });
            assert_eq!(
                tab.frame_tree().url(main),
                Some(server.url("/new").as_str())
            );
            let origin = tab.frame_tree().origin(main).cloned().unwrap();
            assert_eq!(!origin.is_tuple(), opaque, "{tokens} {new_window}");
            let flags = if opaque {
                protocol::sandbox::parse(tokens).flags
            } else {
                protocol::sandbox::SandboxFlags::NONE
            };
            assert_eq!(tab.frame_tree().sandbox(main), flags, "{tokens}");
            tab.shutdown();
            opener.shutdown();
        }
    }

    /// An `about:blank` a sandboxed frame navigates the top-level frame to
    /// (`allow-top-navigation`) is sandboxed by the frame's flags, as it is
    /// of its origin (a local scheme's document inherits its initiator's
    /// policies); one the top-level frame's document asks for, of none.
    #[test]
    fn an_about_blank_is_sandboxed_by_its_initiators_flags() {
        let tokens = "allow-scripts allow-same-origin allow-top-navigation";
        for (sandbox, from_child) in [(tokens, true), ("", false)] {
            let page = if from_child {
                format!("<!DOCTYPE html><iframe sandbox='{sandbox}' src=/child></iframe>")
            } else {
                "<!DOCTYPE html><script>location.href = 'about:blank';</script>".to_owned()
            };
            let server = server(&[
                ("/", Route::ok("text/html", page)),
                (
                    "/child",
                    Route::ok(
                        "text/html",
                        "<!DOCTYPE html><script>top.location.href = 'about:blank';</script>",
                    ),
                ),
            ]);
            let (mut web_contents, host_rx) = tab();
            let root = web_contents.frame_tree().root();
            let main = web_contents.frame_tree().root_local_token();
            web_contents.navigate(server.url("/"));
            wait_for(&mut web_contents, &host_rx, |msg| {
                matches!(
                    msg,
                    RendererHostMsg::DidCommitNavigation { frame, url, .. }
                        if *frame == main && url == "about:blank"
                )
                .then_some(())
            });
            let flags = protocol::sandbox::parse(tokens).flags;
            let expected = if from_child {
                flags
            } else {
                protocol::sandbox::SandboxFlags::NONE
            };
            assert_eq!(
                web_contents.frame_tree().url(root),
                Some("about:blank"),
                "{from_child}"
            );
            assert_eq!(
                web_contents.frame_tree().sandbox(root),
                expected,
                "{from_child}"
            );
            web_contents.shutdown();
        }
    }

    /// A frame sandboxed without `allow-top-navigation` traverses its
    /// history only where it and the frames below it change (Chromium's
    /// `DoesSandboxNavigationStayWithinSubtree`): its `go(-2)`, which would
    /// change the top-level frame's entry too, does nothing; its `back()`
    /// after, its own entry alone, goes. With it, `go(-2)` goes.
    #[test]
    fn a_sandboxed_frame_traverses_its_own_entries_alone() {
        for (tokens, expected, index) in [
            ("allow-scripts allow-same-origin", "child--#t", 1),
            (
                "allow-scripts allow-same-origin allow-top-navigation",
                "child--",
                0,
            ),
        ] {
            let html = format!(
                "{}<iframe sandbox='{tokens}' src=/child></iframe>",
                logging(
                    "const child = frames[0];
                     child.onpopstate = () => note(`child-${child.location.hash}-${location.hash}`);
                     history.pushState(null, '', '#t');
                     child.history.pushState(null, '', '#c');
                     child.history.go(-2);
                     child.history.back();",
                )
            );
            let server = server(&[
                ("/", Route::ok("text/html", html)),
                ("/child", Route::ok("text/html", "<!DOCTYPE html>child")),
            ]);
            let (mut web_contents, host_rx) = tab();
            web_contents.navigate(server.url("/"));
            if index == 0 {
                // Both frames go back to the first entry, their events in
                // any order (the browser hears of each commit before the
                // events it fires); the `back()` after, past it, goes
                // nowhere.
                logged(&mut web_contents, &host_rx);
                while history(&web_contents).1 != Some(0) {
                    logged(&mut web_contents, &host_rx);
                }
            } else {
                assert_eq!(logged(&mut web_contents, &host_rx), expected, "{tokens}");
            }
            assert_eq!(history(&web_contents).1, Some(index), "{tokens}");
            web_contents.shutdown();
        }
    }

    /// A child frame's `location.reload()` is the browser's to load, from
    /// the URL it has for the frame: its document loaded again, a reload.
    #[test]
    fn a_child_frames_reload_goes_through_the_browser() {
        let child = "<script>onload = () => {\
                       if (performance.getEntriesByType('navigation')[0].type == 'reload')\
                         parent.report('reloaded');\
                     }</script>";
        let html = format!(
            "{}<iframe src=/child></iframe>",
            after_load("document.querySelector('iframe').contentWindow.location.reload()")
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/child", Route::ok("text/html", child)),
        ]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let mut reloads = 0;
        let report = wait_for(&mut web_contents, &host_rx, |msg| {
            if let RendererHostMsg::BeginNavigation {
                frame,
                kind: BeginNavigationKind::Reload,
                ..
            } = msg
                && *frame != protocol::FrameToken::Local(main)
            {
                reloads += 1;
            }
            reported(msg)
        });
        assert_eq!(report, "reloaded");
        assert_eq!(reloads, 1);
        let loads = server
            .requests()
            .iter()
            .filter(|r| r.target == "/child")
            .count();
        assert_eq!(loads, 2);
        web_contents.shutdown();
    }

    /// A child frame's `srcdoc` is the browser's to commit: the renderer
    /// tells it the attribute as it navigates the frame by it
    /// (`DidChangeSrcDoc`), and asks for `about:srcdoc`, its parent
    /// asking; the document is of its parent's origin. Changed, the new
    /// one commits; taken away, the frame goes to `about:blank`, the
    /// browser told it is empty.
    #[test]
    fn a_child_frames_srcdoc_is_the_browsers_to_commit() {
        let html = format!(
            "{}<iframe srcdoc='<title>one</title>'></iframe>",
            after_load(
                "const f = document.querySelector('iframe');\
                 const titles = [f.contentDocument.title];\
                 f.onload = () => {\
                   titles.push(f.contentDocument.title || f.contentDocument.URL);\
                   if (titles.length == 2) f.removeAttribute('srcdoc');\
                   else report(titles.join(','));\
                 };\
                 f.srcdoc = '<title>two</title>';"
            )
        );
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        let root = web_contents.frame_tree().root();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let mut told = Vec::new();
        // Its first `srcdoc`, its parent's origin.
        let (child, url) = wait_for(&mut web_contents, &host_rx, |msg| {
            if let RendererHostMsg::DidChangeSrcDoc { srcdoc, .. } = msg {
                told.push(std::str::from_utf8(srcdoc.as_ref()).unwrap().to_owned());
            }
            child_commit(main, msg)
        });
        assert_eq!(url, "about:srcdoc");
        let tree = web_contents.frame_tree();
        let child_node = tree.node_of_local(child).unwrap();
        assert_eq!(tree.origin(child_node), tree.origin(root), "its parent's");
        assert!(tree.origin(root).is_some_and(url::Origin::is_tuple));
        let mut committed = vec![(child, url)];
        let report = wait_for(&mut web_contents, &host_rx, |msg| {
            match msg {
                RendererHostMsg::DidChangeSrcDoc { srcdoc, .. } => {
                    told.push(std::str::from_utf8(srcdoc.as_ref()).unwrap().to_owned());
                }
                RendererHostMsg::DidCommitNavigation { frame, url, .. } if *frame != main => {
                    committed.push((*frame, url.as_str().to_owned()));
                }
                _ => {}
            }
            reported(msg)
        });
        assert_eq!(report, "one,two,about:blank");
        assert_eq!(told, ["<title>one</title>", "<title>two</title>", ""]);
        let urls: Vec<&str> = committed.iter().map(|(_, url)| url.as_str()).collect();
        assert_eq!(urls, ["about:srcdoc", "about:srcdoc", "about:blank"]);
        let tree = web_contents.frame_tree();
        assert_eq!(tree.srcdoc(child_node), Some(""));
        assert_eq!(tree.url(child_node), Some("about:blank"));
        assert_eq!(
            tree.origin(child_node),
            tree.origin(root),
            "its parent's, who asked"
        );
        web_contents.shutdown();
    }

    /// A child frame's `about:srcdoc` is its parent's content: a frame of
    /// another origin may not have it commit (Chromium's
    /// `CheckAboutSrcDoc`), which commits the error page instead, of no
    /// origin. Its parent's origin may.
    #[test]
    fn a_frame_of_another_origin_may_not_navigate_to_about_srcdoc() {
        // The `data:` frame is of an opaque origin: it may navigate its
        // sibling, but not to its `srcdoc`.
        let html = "<!DOCTYPE html><iframe srcdoc='<title>s</title>'></iframe>\
                    <iframe src=\"data:text/html,<script>onload = () => parent.frames[0].location.href = 'about:srcdoc'</script>\"></iframe>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        let root = web_contents.frame_tree().root();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let mut commits: HashMap<LocalFrameToken, usize> = HashMap::new();
        let srcdoc = wait_for(&mut web_contents, &host_rx, |msg| {
            let (frame, url) = child_commit(main, msg)?;
            let count = commits.entry(frame).or_default();
            *count += 1;
            (url == "about:srcdoc" && *count == 2).then_some(frame)
        });
        let tree = web_contents.frame_tree();
        let srcdoc_node = tree.node_of_local(srcdoc).unwrap();
        assert_ne!(
            tree.origin(srcdoc_node),
            tree.origin(root),
            "the error page's"
        );
        assert!(
            tree.origin(srcdoc_node)
                .is_some_and(|origin| !origin.is_tuple())
        );
        web_contents.shutdown();
    }

    /// The main frame's `about:blank` the page navigated it to has the
    /// page's origin (HTML's initiator origin), as the browser knows it.
    #[test]
    fn a_pages_about_blank_has_its_origin() {
        let server = server(&[(
            "/",
            Route::ok("text/html", after_load("location.href = 'about:blank'")),
        )]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root();
        web_contents.navigate(server.url("/"));
        wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCommitNavigation { url, .. } if url == "about:blank" => Some(()),
            _ => None,
        });
        let page = url::Url::parse(&server.url("/")).unwrap().origin();
        assert_eq!(web_contents.frame_tree().origin(main), Some(&page));
        web_contents.shutdown();
    }

    /// A child frame's navigation within its document is the browser's to
    /// know: its node has the URL, which its reload loads (its document's
    /// `pushState` and fragment too).
    #[test]
    fn a_child_frames_reload_loads_the_url_it_has_within_its_document() {
        // Once reloaded, it reports where it is: `/child` again, if the
        // browser didn't have the URL.
        let child = "<script>onload = () => {\
                       if (location.pathname == '/pushed') return parent.report(location.hash);\
                       if (parent.loaded) return parent.report('reloaded at ' + location.pathname);\
                       parent.loaded = true;\
                       history.pushState(null, '', '/pushed#p'); location.reload();\
                     }</script>";
        let html = format!("{}<iframe src=/child></iframe>", after_load(""));
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/child", Route::ok("text/html", child)),
            ("/pushed", Route::ok("text/html", child)),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "#p");
        web_contents.shutdown();
    }

    /// The renderer tells the browser of the empty document a child
    /// frame's `javascript:` `src` commits (as of a commit the browser
    /// didn't send): the frame's URL, of no origin.
    #[test]
    fn a_child_frames_javascript_src_is_told() {
        let server = server(&[(
            "/",
            Route::ok(
                "text/html",
                "<!DOCTYPE html><iframe src=\"javascript:'x'\"></iframe>",
            ),
        )]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        let (child, url) = wait_for(&mut web_contents, &host_rx, |msg| child_commit(main, msg));
        assert_eq!(url, "javascript:'x'");
        let tree = web_contents.frame_tree();
        let child_node = tree.node_of_local(child).unwrap();
        assert_eq!(tree.url(child_node), Some("javascript:'x'"));
        assert!(
            tree.origin(child_node)
                .is_some_and(|origin| !origin.is_tuple())
        );
        web_contents.shutdown();
    }

    /// The renderer tells the browser each child frame's name as it is
    /// made (its iframe's `name` then) and whether script made it, which
    /// its unique name comes of: a parser's iframe's its name, a nameless
    /// one's its path, script's a random one.
    #[test]
    fn a_child_frame_is_told_with_its_name() {
        let html = "<!DOCTYPE html><iframe name=a></iframe><iframe></iframe>\
                    <script>document.body.append(document.createElement('iframe'));\
                    document.querySelector('iframe').name = 'renamed';</script>";
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let mut made = Vec::new();
        wait_for(&mut web_contents, &host_rx, |msg| {
            if let RendererHostMsg::DidCreateChildFrame {
                frame,
                name,
                created_by_script,
                ..
            } = msg
            {
                made.push((*frame, name.clone(), *created_by_script));
            }
            (made.len() == 3).then_some(())
        });
        let told: Vec<(&str, bool)> = made
            .iter()
            .map(|(_, name, script)| (name.as_str(), *script))
            .collect();
        assert_eq!(told, [("a", false), ("", false), ("", true)]);
        let tree = web_contents.frame_tree();
        let names: Vec<&str> = made
            .iter()
            .map(|(frame, ..)| {
                let node = tree.node_of_local(*frame).unwrap();
                tree.unique_name(node).unwrap()
            })
            .collect();
        assert_eq!(names[..2], ["a", "<!--framePath //<!--frame1-->-->"]);
        assert!(names[2].starts_with("<!--dynamicFrame"), "{}", names[2]);
        web_contents.shutdown();
    }

    /// Script that opens its document (`document.open()`) stops the
    /// navigation its page asked for, on its way: the browser hears of
    /// the document opened in the task after the one that asked. The URL
    /// a document opened by another's script took is the frame's and the
    /// session history's current entry's; `about:blank` names no origin.
    /// A navigation of the browser's own (the user's) goes on.
    #[test]
    fn opening_a_document_stops_the_navigation_its_page_asked_for() {
        let html = "<!DOCTYPE html><script>\
            onload = () => setTimeout(() => {\
              location.href = '/slow';\
              setTimeout(() => { document.open(); document.write('written'); document.close(); });\
            });</script>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/slow",
                Route::ok("text/html", "slow").with_delay(Duration::from_millis(500)),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        wait_for(&mut web_contents, &host_rx, |msg| {
            asked_url(msg)
                .filter(|url| url.ends_with("/slow"))
                .map(|_| ())
        });
        let asked = web_contents.latest_navigation_id();
        assert!(web_contents.is_navigating(asked));
        let root = web_contents.frame_tree().root();
        let main = web_contents.frame_tree().root_local_token();
        let url = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidOpenDocumentInputStream { frame, url } if *frame == main => {
                Some(url.clone())
            }
            _ => None,
        });
        assert_eq!(url, None, "its own script opened it");
        assert!(!web_contents.is_navigating(asked));
        assert_eq!(web_contents.last_committed_url(), Some(&*server.url("/")));

        for url in [server.url("/other?q"), "about:blank".to_owned()] {
            web_contents.on_renderer_message(&RendererHostMsg::DidOpenDocumentInputStream {
                frame: main,
                url: Some(protocol::BoundedUrl::try_new(&url).unwrap()),
            });
            assert_eq!(web_contents.frame_tree().url(root), Some(&*url));
            assert_eq!(web_contents.last_committed_url(), Some(&*url));
            let entries: Vec<_> = web_contents
                .controller()
                .entries()
                .map(|entry| entry.url().to_owned())
                .collect();
            assert_eq!(entries, [url]);
        }

        web_contents.navigate(server.url("/slow"));
        let users = web_contents.latest_navigation_id();
        web_contents.on_renderer_message(&RendererHostMsg::DidOpenDocumentInputStream {
            frame: main,
            url: None,
        });
        assert!(web_contents.is_navigating(users));
        web_contents.shutdown();
    }

    /// The renderer hears of the child frame's navigation a document
    /// opened stopped (`NavigationDropped`): its parent's `load` no longer
    /// waits for it, and what was written stays.
    #[test]
    fn a_child_document_opened_no_longer_holds_its_parents_load() {
        let html = format!(
            "{}<iframe src=/slow></iframe><script>\
               var d = document.querySelector('iframe').contentDocument;\
               d.open(); d.write('<title>written</title>'); d.close();</script>",
            after_load("report(document.querySelector('iframe').contentDocument.title)")
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/slow",
                Route::ok("text/html", "<title>slow</title>")
                    .with_delay(Duration::from_millis(300)),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "written");
        web_contents.shutdown();
    }

    /// The browser drops a child frame's navigation another of its own
    /// replaced (`NavigationDropped`): the frame waits for the later
    /// still, and its parent's `load` with it.
    #[test]
    fn a_replaced_child_navigation_dropped_leaves_the_later() {
        let html = format!(
            "{}<iframe src=/slow></iframe><script>document.querySelector('iframe').src = '/b'</script>",
            after_load("report(document.querySelector('iframe').contentDocument.title)")
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/slow",
                Route::ok("text/html", "<title>slow</title>")
                    .with_delay(Duration::from_millis(300)),
            ),
            (
                "/b",
                Route::ok("text/html", "<title>b</title>").with_delay(Duration::from_millis(100)),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(report(&mut web_contents, &host_rx), "b");
        web_contents.shutdown();
    }

    /// A child frame that asked for another navigation since takes only
    /// the later one's commit: one the browser sent before it heard of the
    /// later is dropped, whatever comes of it.
    #[test]
    fn a_child_frame_commits_its_latest_navigation_alone() {
        // `/b` asked for while `/a` loads (which the page's `load` waits for).
        let html = "<!DOCTYPE html><iframe src=/a></iframe>\
                    <script>setTimeout(() => document.querySelector('iframe').src = '/b', 50)</script>";
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/a",
                Route::ok("text/html", "<title>a</title>").with_delay(Duration::from_millis(300)),
            ),
            ("/b", Route::ok("text/html", "<title>b</title>")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let root = web_contents.frame_tree().root();
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(server.url("/"));
        // The renderer's ask for `/b` and `/a`'s end, held; and the end of
        // the cancellation window of `/b`'s, which comes after it.
        let mut a = None;
        let mut b = None;
        let mut b_window = None;
        while a.is_none() || b.is_none() {
            let event = host_rx.recv_timeout(TIMEOUT).expect("events come");
            match event {
                ContentsEvent::NavigationCompleted { frame, .. } if frame != root => {
                    a = Some(event)
                }
                ContentsEvent::Renderer {
                    msg: ref msg @ RendererHostMsg::BeginNavigation { frame, .. },
                    ..
                } if frame != protocol::FrameToken::Local(main)
                    && b.is_none()
                    && !matches!(
                        msg,
                        RendererHostMsg::BeginNavigation { kind: BeginNavigationKind::To { url, .. }, .. }
                            if url.ends_with("/a")
                    ) =>
                {
                    b = Some(msg.clone())
                }
                ContentsEvent::Renderer {
                    msg: ref msg @ RendererHostMsg::NavigationCancellationWindowEnded { .. },
                    ..
                } if b.is_some() && b_window.is_none() => b_window = Some(msg.clone()),
                event => {
                    if let Some(msg) = renderer_message(&mut web_contents, event) {
                        assert!(child_commit(main, &msg).is_none(), "{msg:?}");
                        web_contents.on_renderer_message(&msg);
                    }
                }
            }
        }
        // `/a` commits as the browser knows of no other; then `/b` is asked.
        assert!(renderer_message(&mut web_contents, a.unwrap()).is_none());
        web_contents.on_renderer_message(&b.unwrap());
        if let Some(window) = b_window {
            web_contents.on_renderer_message(&window);
        }
        let (_, url) = wait_for(&mut web_contents, &host_rx, |msg| child_commit(main, msg));
        assert_eq!(url, server.url("/b"));
        web_contents.shutdown();
    }

    /// What the frame tree can't take is a bad message: the renderer is
    /// ended, as `about:crash` ends it, its tab crashed, the tree the main
    /// frame alone; the next navigation launches another renderer, whose
    /// frames are told again.
    #[test]
    fn a_bad_message_ends_the_renderer() {
        let server = server(&[(
            "/",
            Route::ok("text/html", "<!DOCTYPE html><iframe></iframe>".to_owned()),
        )]);
        let (mut web_contents, host_rx) = tab();
        let root = web_contents.frame_tree().root();
        let initial_devtools = web_contents.devtools_frame_token();
        let made = |web_contents: &mut TestTab| {
            wait_for(web_contents, &host_rx, |msg| match msg {
                RendererHostMsg::DidCreateChildFrame { frame, .. } => Some(*frame),
                _ => None,
            })
        };
        web_contents.navigate(server.url("/"));
        let mut child = made(&mut web_contents);
        wait_until_loaded(&mut web_contents, &host_rx);
        // A parent not there, a token in use, a frame not there gone, the
        // main frame gone, a navigation of or by a frame not there, a new
        // tab or a traversal by one: each to the renderer of the time.
        let bads: [fn(LocalFrameToken, LocalFrameToken) -> RendererHostMsg; 22] = [
            |_, _| RendererHostMsg::DidCreateChildFrame {
                parent: LocalFrameToken([0xEE; 16]),
                frame: LocalFrameToken([0xEF; 16]),
                name: protocol::BoundedFrameName::new(),
                created_by_script: false,
                sandbox: protocol::sandbox::SandboxFlags::NONE,
                container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
            },
            |main, child| RendererHostMsg::DidCreateChildFrame {
                parent: main,
                frame: child,
                name: protocol::BoundedFrameName::new(),
                created_by_script: false,
                sandbox: protocol::sandbox::SandboxFlags::NONE,
                container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
            },
            |_, _| RendererHostMsg::DidDetachFrame {
                frame: protocol::FrameToken::Local(LocalFrameToken([0xEE; 16])),
            },
            |main, _| RendererHostMsg::DidDetachFrame {
                frame: protocol::FrameToken::Local(main),
            },
            // A navigation of a frame not there (an unknown initiator may live
            // in another tab of the same renderer; `BrowserView` checks that).
            |main, _| RendererHostMsg::BeginNavigation {
                frame: protocol::FrameToken::Local(LocalFrameToken([0xEE; 16])),
                initiator: main,
                id: 1,
                kind: BeginNavigationKind::Reload,
                devtools_initiator: None,
                history_in_new_child_frame: false,
                load_flags: Default::default(),
                has_user_activation: false,
                referrer_policy: Default::default(),
            },
            // A new window asked by a frame not there, or a name change on one.
            |_, _| RendererHostMsg::CreateNewWindow {
                request_id: 1,
                opener: LocalFrameToken([0xEE; 16]),
                url: protocol::BoundedUrl::try_new("https://a.test/").unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: true,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
            |_, _| RendererHostMsg::DidChangeName {
                frame: LocalFrameToken([0xEE; 16]),
                name: protocol::bounded_frame_name("x"),
            },
            // A new tab asked by a frame not there.
            |_, _| RendererHostMsg::OpenUrl {
                initiator: LocalFrameToken([0xEE; 16]),
                url: protocol::BoundedUrl::try_new("https://a.test/").unwrap(),
                disposition: WindowOpenDisposition::NewForegroundTab,
                new_window: true,
                has_user_activation: false,
                noreferrer: false,
                referrer_policy: Default::default(),
            },
            // A commit in a frame not there.
            |_, _| RendererHostMsg::DidCommitNavigation {
                frame: LocalFrameToken([0xEE; 16]),
                navigation_id: 1,
                url: protocol::BoundedUrl::try_new("https://a.test/").unwrap(),
            },
            // The `srcdoc` of a frame not there, or of the main frame.
            |_, _| RendererHostMsg::DidChangeSrcDoc {
                frame: protocol::FrameToken::Local(LocalFrameToken([0xEE; 16])),
                srcdoc: protocol::BoundedSrcdoc::new(),
            },
            |main, _| RendererHostMsg::DidChangeSrcDoc {
                frame: protocol::FrameToken::Local(main),
                srcdoc: protocol::BoundedSrcdoc::new(),
            },
            // The sandbox flags of a frame not there, or of the main frame
            // (whose are no iframe's).
            |_, _| RendererHostMsg::DidChangeFramePolicy {
                frame: protocol::FrameToken::Local(LocalFrameToken([0xEE; 16])),
                sandbox: protocol::sandbox::SandboxFlags::ALL,
                container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
            },
            |main, _| RendererHostMsg::DidChangeFramePolicy {
                frame: protocol::FrameToken::Local(main),
                sandbox: protocol::sandbox::SandboxFlags::ALL,
                container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
            },
            // A navigation within a document of a frame not there, or to a
            // URL of another origin.
            |_, _| RendererHostMsg::DidCommitSameDocumentNavigation {
                frame: LocalFrameToken([0xEE; 16]),
                url: protocol::BoundedUrl::try_new("about:blank#x").unwrap(),
                replace: false,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                resolved_blobs_token: None,
                navigation_id: None,
            },
            |main, _| RendererHostMsg::DidCommitSameDocumentNavigation {
                frame: main,
                url: protocol::BoundedUrl::try_new("https://elsewhere.test/").unwrap(),
                replace: false,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                resolved_blobs_token: None,
                navigation_id: None,
            },
            // A document opened by script in a frame not there, or one
            // that takes a URL of another origin.
            |_, _| RendererHostMsg::DidOpenDocumentInputStream {
                frame: LocalFrameToken([0xEE; 16]),
                url: None,
            },
            |main, _| RendererHostMsg::DidOpenDocumentInputStream {
                frame: main,
                url: Some(protocol::BoundedUrl::try_new("https://elsewhere.test/").unwrap()),
            },
            // A traversal of a frame not there's history.
            |_, _| RendererHostMsg::GoToEntryAtOffset {
                frame: LocalFrameToken([0xEE; 16]),
                offset: -1,
                has_user_activation: false,
            },
            // A scroll restoration mode of a frame not there.
            |_, _| RendererHostMsg::UpdateState {
                frame: LocalFrameToken([0xEE; 16]),
                manual_scroll_restoration: true,
                scroll_offset: None,
            },
            // A commit of a navigation the browser didn't send, the
            // renderer's own of the main frame, one at another URL than
            // sent (the browser's navigation ids are far from this one).
            |main, _| RendererHostMsg::DidCommitNavigation {
                frame: main,
                navigation_id: 1 << 40,
                url: protocol::BoundedUrl::try_new("https://a.test/").unwrap(),
            },
            |main, _| RendererHostMsg::DidCommitNavigation {
                frame: main,
                navigation_id: protocol::renderer::RENDERER_COMMIT,
                url: protocol::BoundedUrl::try_new("javascript:1").unwrap(),
            },
            |_, child| RendererHostMsg::DidCommitNavigation {
                frame: child,
                navigation_id: protocol::renderer::RENDERER_COMMIT,
                url: protocol::BoundedUrl::try_new("https://a.test/").unwrap(),
            },
        ];
        for bad in bads {
            let main = web_contents.frame_tree().root_local_token();
            let bad = bad(main, child);
            assert!(!web_contents.is_crashed());
            let child_node = web_contents.frame_tree().node_of_local(child).unwrap();
            assert_eq!(web_contents.frame_tree().children(root), [child_node]);
            web_contents.on_renderer_message(&bad);
            assert!(web_contents.is_crashed(), "{bad:?}");
            assert_eq!(web_contents.frame_tree().len(), 1, "{bad:?}");
            web_contents.reload();
            assert!(!web_contents.is_crashed());
            assert_ne!(
                web_contents.frame_tree().root_local_token(),
                main,
                "each relaunch allocates a fresh LocalFrameToken"
            );
            assert_eq!(
                web_contents.devtools_frame_token(),
                initial_devtools,
                "DevToolsFrameToken stays stable across relaunches"
            );
            let child_again = made(&mut web_contents);
            assert_ne!(child_again, child, "a new renderer's own");
            let child_again_node = web_contents
                .frame_tree()
                .node_of_local(child_again)
                .unwrap();
            assert_eq!(web_contents.frame_tree().children(root), [child_again_node]);
            wait_until_loaded(&mut web_contents, &host_rx);
            child = child_again;
        }
        web_contents.shutdown();
    }

    /// A message of a renderer the tab ended counts for nothing, handed on
    /// however late: while the tab has no other, and after the next
    /// navigation launched another, whose messages count.
    #[test]
    fn an_ended_renderers_late_messages_count_for_nothing() {
        let server = server(&[(
            "/",
            Route::ok("text/html", "<!DOCTYPE html><iframe></iframe>".to_owned()),
        )]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        // Its child frame's coming, not handed on yet.
        let (old, old_local_root, late) = loop {
            match host_rx.recv_timeout(TIMEOUT).expect("the renderer tells") {
                ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg: msg @ RendererHostMsg::DidCreateChildFrame { .. },
                } => break (renderer, local_root, msg),
                event => {
                    if let Some(msg) = renderer_message(&mut web_contents, event) {
                        web_contents.on_renderer_message(&msg);
                    }
                }
            }
        };
        assert!(web_contents.is_current_renderer(old));
        web_contents.navigate("about:crash");
        assert!(!web_contents.is_current_renderer(old), "ended");
        let event = |msg: &RendererHostMsg| ContentsEvent::Renderer {
            renderer: old,
            local_root: old_local_root,
            msg: msg.clone(),
        };
        assert!(renderer_message(&mut web_contents, event(&late)).is_none());
        web_contents.reload();
        assert!(!web_contents.is_current_renderer(old), "replaced");
        assert!(renderer_message(&mut web_contents, event(&late)).is_none());
        // The new renderer's count: its child frame is the tree's.
        let new = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCreateChildFrame { frame, .. } => Some(*frame),
            _ => None,
        });
        let main = web_contents.frame_tree().root();
        let new_node = web_contents.frame_tree().node_of_local(new).unwrap();
        assert_eq!(web_contents.frame_tree().children(main), [new_node]);
        web_contents.shutdown();
    }

    /// A renderer gone takes its frames with it, whatever ended it
    /// (`about:crash`, or on its own): the tree is the main frame alone,
    /// until the next renderer tells of its own.
    #[test]
    fn a_renderer_gone_takes_its_frames() {
        let server = server(&[(
            "/",
            Route::ok("text/html", "<!DOCTYPE html><iframe></iframe>".to_owned()),
        )]);
        let (mut web_contents, host_rx) = tab();
        let main = web_contents.frame_tree().root();
        let made = |web_contents: &mut TestTab| {
            wait_for(web_contents, &host_rx, |msg| match msg {
                RendererHostMsg::DidCreateChildFrame { frame, .. } => Some(*frame),
                _ => None,
            })
        };
        web_contents.navigate(server.url("/"));
        let child = made(&mut web_contents);
        wait_until_loaded(&mut web_contents, &host_rx);
        let child_node = web_contents.frame_tree().node_of_local(child).unwrap();
        assert_eq!(web_contents.frame_tree().children(main), [child_node]);
        web_contents.navigate("about:crash");
        assert_eq!(web_contents.frame_tree().len(), 1);
        web_contents.reload();
        let child = made(&mut web_contents);
        wait_until_loaded(&mut web_contents, &host_rx);
        let child_node = web_contents.frame_tree().node_of_local(child).unwrap();
        assert_eq!(web_contents.frame_tree().children(main), [child_node]);
        web_contents.on_renderer_message(&RendererHostMsg::RendererGone);
        assert_eq!(web_contents.frame_tree().len(), 1);
        web_contents.shutdown();
    }

    /// A child frame's navigation to a fragment happens in it (its own
    /// `hashchange`), the browser told its URL; its navigation to another
    /// document is the browser's to load (`BeginNavigation` of the child
    /// frame, asked by it). The fragment's is an entry of the session
    /// history, the child frame's.
    #[test]
    fn a_child_frame_s_location() {
        let child = "<script>\
              addEventListener('hashchange', () => parent.report(`child-${location.hash.slice(1)}`));\
              onload = () => setTimeout(() => { location.href = '/elsewhere'; location.hash = 'x'; });\
            </script>";
        let html = format!("{}<iframe srcdoc=\"{child}\"></iframe>", after_load(""));
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        let url = server.url("/");
        let main = web_contents.frame_tree().root_local_token();
        web_contents.navigate(&url);
        let mut asked = Vec::new();
        let mut within = Vec::new();
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, |msg| {
                // The main frame's report.
                if let Some(report) = reported(msg) {
                    return Some(report);
                }
                match msg {
                    RendererHostMsg::DidCommitSameDocumentNavigation { frame, url, .. } => {
                        assert_ne!(*frame, main, "{url}");
                        within.push(url.clone());
                        None
                    }
                    // Its `srcdoc`'s, its parent asking.
                    RendererHostMsg::BeginNavigation {
                        initiator,
                        kind: BeginNavigationKind::To { url, .. },
                        ..
                    } if url == "about:srcdoc" => {
                        assert_eq!(*initiator, main);
                        None
                    }
                    RendererHostMsg::BeginNavigation {
                        frame,
                        initiator,
                        kind: BeginNavigationKind::To { url, .. },
                        ..
                    } => {
                        assert_ne!(*frame, protocol::FrameToken::Local(main), "{url}");
                        assert_eq!(protocol::FrameToken::Local(*initiator), *frame, "{url}");
                        asked.push(url.clone());
                        None
                    }
                    _ => None,
                }
            }),
            "child-x"
        );
        assert_eq!(asked, [server.url("/elsewhere")]);
        assert_eq!(within, ["about:srcdoc#x"]);
        // `/elsewhere` may have committed since, an entry after.
        let root = web_contents.frame_tree().root();
        let child = web_contents.frame_tree().children(root)[0];
        let name = web_contents
            .frame_tree()
            .unique_name(child)
            .expect("there")
            .to_owned();
        let controller = web_contents.controller();
        assert!(controller.entries().all(|entry| entry.url() == url));
        let fragments: Vec<Option<&str>> = controller
            .entries()
            .take(2)
            .map(|entry| entry.frame(&name).map(|item| item.url.as_str()))
            .collect();
        assert_eq!(fragments, [Some("about:srcdoc"), Some("about:srcdoc#x")]);
        web_contents.shutdown();
    }

    /// What the page logged: the next `machoporeport:` URL it navigated to.
    /// The browser opens no such scheme, so reporting doesn't navigate
    /// (`report`'s `/report?` does, which would race with traversals).
    fn logged(web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>) -> String {
        wait_for(web_contents, host_rx, |msg| {
            asked_url(msg)
                .and_then(|url| url.strip_prefix("machoporeport:"))
                .map(str::to_owned)
        })
    }

    /// A page that defines `report(text)` (to `logged`), runs `script` once
    /// it is completely loaded, and logs `popstate` (`popstate-<state's n
    /// or null>-<path><fragment>-<whether its state is history.state>`)
    /// and `hashchange` (`hashchange-<old fragment>-<new fragment>`): each
    /// event reports the whole log, `_` between entries (each report
    /// reaches the browser, a task's too: `logged_until` waits for the
    /// last).
    fn logging(script: &str) -> String {
        format!(
            "<!DOCTYPE html><script>\
               window.report = text => location.href = 'machoporeport:' + text;\
               const log = [];\
               window.note = text => {{ log.push(text); report(log.join('_')); }};\
               addEventListener('popstate', e => note(\
                 `popstate-${{e.state === null ? 'null' : e.state.n}}-${{location.pathname}}${{location.hash.slice(1)}}-${{e.state === history.state}}`));\
               addEventListener('hashchange', e => note(\
                 `hashchange-${{e.oldURL.split('#')[1]}}-${{e.newURL.split('#')[1]}}`));\
               onload = () => setTimeout(() => {{ {script} }});\
             </script>"
        )
    }

    /// `pushState` adds entries of the same document; back and forward
    /// between them load nothing: the URL and `history.state` change and
    /// `popstate` fires, its state `history.state` itself. `length` counts
    /// them at once.
    #[test]
    fn push_state_entries_are_traversed_within_the_document() {
        let html = logging(
            "history.pushState({n: 1}, '', '/p');
             history.pushState({n: 2}, '', '/q');
             report(`len-${history.length}`);",
        );
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        let url = |path: &str| server.url(path);
        web_contents.navigate(url("/"));
        assert_eq!(logged(&mut web_contents, &host_rx), "len-3");
        assert_eq!(
            history(&web_contents),
            (vec![url("/"), url("/p"), url("/q")], Some(2))
        );
        assert!(web_contents.go_back());
        assert_eq!(logged(&mut web_contents, &host_rx), "popstate-1-/p-true");
        assert_eq!(history(&web_contents).1, Some(1));
        assert!(web_contents.go_back());
        assert_eq!(
            logged(&mut web_contents, &host_rx),
            "popstate-1-/p-true_popstate-null-/-true"
        );
        assert!(web_contents.go_forward());
        assert_eq!(
            logged(&mut web_contents, &host_rx),
            "popstate-1-/p-true_popstate-null-/-true_popstate-1-/p-true"
        );
        assert_eq!(
            history(&web_contents),
            (vec![url("/"), url("/p"), url("/q")], Some(1))
        );
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// Waits until the page has logged `expected` (`logged`'s, which
    /// grows with each event).
    fn logged_until(web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>, expected: &str) {
        loop {
            let log = logged(web_contents, host_rx);
            if log == expected {
                return;
            }
            assert!(expected.starts_with(&log), "logged {log}, not {expected}");
        }
    }

    /// A navigation to a fragment fires `popstate` at once (no state),
    /// `hashchange` in a task of its own; back between fragments too.
    #[test]
    fn navigations_between_fragments_fire_popstate_then_hashchange() {
        let html = logging("location.hash = 'a'; location.hash = 'b';");
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let set = concat!(
            "popstate-null-/a-true_popstate-null-/b-true_",
            "hashchange-undefined-a_hashchange-a-b"
        );
        logged_until(&mut web_contents, &host_rx, set);
        assert!(web_contents.go_back());
        logged_until(
            &mut web_contents,
            &host_rx,
            &format!("{set}_popstate-null-/a-true_hashchange-b-a"),
        );
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// A link to a fragment fires `popstate` too, before `hashchange`.
    #[test]
    fn a_link_to_a_fragment_fires_popstate() {
        let html = format!(
            "{}<a href='#b' style='display: block; height: 50px'>b</a>",
            logging("")
        );
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        load(&mut web_contents, &host_rx, &server.url("/"));
        click(&mut web_contents, 10.0, 10.0);
        logged_until(
            &mut web_contents,
            &host_rx,
            "popstate-null-/b-true_hashchange-undefined-b",
        );
        web_contents.shutdown();
    }

    /// The state outlives its document: a reload, and back from another
    /// document, load the entry again with its state.
    #[test]
    fn the_state_comes_back_with_the_entry() {
        let html = logging(
            "if (history.state) report(`state-${history.state.n}`);
             else { history.replaceState({n: 7}, ''); report('replaced'); }",
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/other", Route::ok("text/html", "other")),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(logged(&mut web_contents, &host_rx), "replaced");
        web_contents.reload();
        assert_eq!(logged(&mut web_contents, &host_rx), "state-7");
        web_contents.navigate(server.url("/other"));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, committed),
            server.url("/other")
        );
        assert!(web_contents.go_back());
        assert_eq!(logged(&mut web_contents, &host_rx), "state-7");
        // The reload from the server, back from the HTTP cache.
        assert_eq!(loads_of_the_page(&server), 2);
        web_contents.shutdown();
    }

    /// `history.back()` from script, a child frame's too (the tab's
    /// session history, the child frame's own `pushState` in it), after a
    /// `pushState` in the same task: back to the entry before it (and its
    /// fragment, so `hashchange` too).
    #[test]
    fn script_goes_back_through_the_browser() {
        let html = format!(
            "{}<iframe src='/child'></iframe>",
            logging(
                "frames[0].history.pushState(null, '', '#child');
                 history.pushState({n: 1}, '', '#one');
                 history.pushState({n: 2}, '', '#two');
                 note(`len-${frames[0].history.length}`);
                 frames[0].history.back();",
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/child", Route::ok("text/html", "child")),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(logged(&mut web_contents, &host_rx), "len-4");
        logged_until(
            &mut web_contents,
            &host_rx,
            "len-4_popstate-1-/one-true_hashchange-two-one",
        );
        assert_eq!(history(&web_contents).1, Some(2));
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// A traversal within a document the renderer no longer shows (the
    /// browser hadn't heard of the new one's commit yet): the renderer
    /// says so, and the browser loads the entry instead.
    #[test]
    fn a_traversal_within_a_document_gone_loads_the_entry() {
        let server = server(&[
            (
                "/",
                Route::ok(
                    "text/html",
                    logging("location.hash = 'x'; report('pushed');"),
                ),
            ),
            ("/other", Route::ok("text/html", "other")),
        ]);
        let (mut web_contents, host_rx) = tab();
        let url = |path: &str| server.url(path);
        web_contents.navigate(url("/"));
        // The fragment's `popstate` reports first, in the same task.
        while logged(&mut web_contents, &host_rx) != "pushed" {}
        // `/other` commits in the renderer; the browser hears of it only
        // after it asked for the traversal.
        web_contents.navigate(url("/other"));
        let mut held = Vec::new();
        loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
            let committed = matches!(&msg, RendererHostMsg::DidCommitNavigation { .. });
            held.push(msg);
            if committed {
                break;
            }
        }
        assert!(web_contents.go_back());
        for msg in &held {
            web_contents.on_renderer_message(msg);
        }
        wait_for(&mut web_contents, &host_rx, |msg| {
            matches!(msg, RendererHostMsg::SameDocumentNavigationFailed { .. }).then_some(())
        });
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), url("/"));
        assert_eq!(
            history(&web_contents),
            (
                vec![url("/"), format!("{}#x", url("/")), url("/other")],
                Some(0)
            )
        );
        // Loaded again from the HTTP cache.
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// The renderer learns the session history's length once its commit
    /// is in (`SetHistoryOffsetAndLength`): here the navigation started
    /// before the browser heard of the old document's `pushState`, so what
    /// it said at the start is one entry short.
    #[test]
    fn the_length_is_set_again_after_the_commit() {
        let server = server(&[
            (
                "/",
                Route::ok(
                    "text/html",
                    "<script>onload = () => setTimeout(() => {\
                       location.hash = 'x'; location.href = 'machoporeport:pushed';\
                     });</script>",
                ),
            ),
            (
                "/b",
                Route::ok(
                    "text/html",
                    "<script>\
                       const timer = setInterval(() => {\
                         if (history.length === 3) {\
                           clearInterval(timer); location.href = 'machoporeport:len-3';\
                         }\
                       }, 5);\
                     </script>",
                ),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        let url = |path: &str| server.url(path);
        web_contents.navigate(url("/"));
        assert_eq!(wait_for(&mut web_contents, &host_rx, committed), url("/"));
        let mut held = Vec::new();
        loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
            let pushed = asked_url(&msg) == Some("machoporeport:pushed");
            held.push(msg);
            if pushed {
                break;
            }
        }
        web_contents.navigate(url("/b"));
        for msg in &held {
            web_contents.on_renderer_message(msg);
        }
        assert_eq!(logged(&mut web_contents, &host_rx), "len-3");
        assert_eq!(
            history(&web_contents),
            (
                vec![url("/"), format!("{}#x", url("/")), url("/b")],
                Some(2)
            )
        );
        web_contents.shutdown();
    }

    /// The scroll restoration mode is the entry's: a new entry takes the
    /// current one's, and a traversal brings each back. A child frame's is
    /// its own.
    #[test]
    fn scroll_restoration_is_the_entry_s() {
        let html = format!(
            "{}<iframe srcdoc='child'></iframe>",
            logging(
                "history.scrollRestoration = 'manual';
                 history.pushState({n: 1}, '', '/one');
                 const copied = history.scrollRestoration;
                 history.scrollRestoration = 'auto';
                 frames[0].history.scrollRestoration = 'manual';
                 addEventListener('popstate', () => note(`mode-${history.scrollRestoration}`));
                 report(`copied-${copied}`);",
            )
        );
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(logged(&mut web_contents, &host_rx), "copied-manual");
        assert!(web_contents.go_back());
        logged_until(
            &mut web_contents,
            &host_rx,
            "popstate-null-/-true_mode-manual",
        );
        let origin = url::Url::parse(&server.url("/")).expect("url").origin();
        let controller = web_contents.controller();
        let manual = |index| {
            controller
                .entry(index)
                .is_some_and(|entry| entry.root().manual_scroll_restoration_for(&origin))
        };
        assert!(manual(0) && !manual(1));
        web_contents.shutdown();
    }

    /// A child frame's documents are in the session history: its first in
    /// the current entry, a later one a new entry (`history.length` the
    /// tab's in every frame), a replacement and a reload in its place, a
    /// reload with its item's scroll restoration mode, which is the
    /// frame's own. In the initial entry, each takes the place of the one
    /// before.
    #[test]
    fn a_child_frames_documents_are_in_the_history() {
        a_child_frames_documents_are_in_the_history_from(false);
        a_child_frames_documents_are_in_the_history_from(true);
    }

    /// An iframe's `src` to a fragment of its document: the iframe fires
    /// `load` a while after if the document is of another origin than its
    /// parent's (once for navigations in a row, as in Chromium:
    /// crbug.com/1248444), none if of its own.
    #[test]
    fn a_cross_origin_frames_fragment_navigation_fires_its_iframes_load() {
        let other = server(&[("/c", Route::ok("text/html", "c"))]);
        let html = |src: &str| {
            format!(
                "{}<iframe src={src}></iframe>",
                logging(&format!(
                    "const f = document.querySelector('iframe'); let loads = 0;
                     const start = performance.now();
                     f.onload = () => {{ loads++; note(`load-${{performance.now() - start < 600}}`); }};
                     f.src = '{src}#x'; f.src = '{src}#y';
                     setTimeout(() => note(`early-${{loads}}`), 50);
                     setTimeout(() => note(`late-${{loads}}`), 1000);"
                ))
            )
        };
        let cross = other.url("/c");
        let page = server(&[
            ("/cross", Route::ok("text/html", html(&cross))),
            ("/same", Route::ok("text/html", html("/c"))),
            ("/c", Route::ok("text/html", "c")),
        ]);
        // Not at once (a task due before it runs first), but on time with
        // nothing else to run.
        for (path, expected) in [
            ("/cross", "early-0_load-true_late-1"),
            ("/same", "early-0_late-0"),
        ] {
            let (mut web_contents, host_rx) = tab();
            web_contents.navigate(page.url(path));
            logged_until(&mut web_contents, &host_rx, expected);
            web_contents.shutdown();
        }
        // Its document still loading: its own `load` alone.
        let slow = server(&[
            (
                "/c",
                Route::ok(
                    "text/html",
                    "<script>parent.postMessage('parsed', '*')</script><img src=/img>",
                ),
            ),
            (
                "/img",
                Route::ok("image/png", "x").with_delay(Duration::from_millis(400)),
            ),
        ]);
        let src = slow.url("/c");
        let loading = server(&[(
            "/",
            Route::ok(
                "text/html",
                format!(
                    "{}<iframe src={src}></iframe><script>
                       const f = document.querySelector('iframe'); let loads = 0;
                       f.onload = () => loads++;
                       onmessage = () => {{
                         f.src = '{src}#x';
                         setTimeout(() => note(`loading-${{loads}}`), 1000);
                       }};
                     </script>",
                    logging("")
                ),
            ),
        )]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(loading.url("/"));
        assert_eq!(logged(&mut web_contents, &host_rx), "loading-1");
        web_contents.shutdown();
    }

    /// A child frame's script: `onload` tells its parent `<path>-<the
    /// navigation's type>`, `popstate` `pop-<its fragment>`; on a load not
    /// back or forward, `after` runs.
    fn child_logging(path: &str, after: &str) -> String {
        format!(
            "<script>\
               const type = performance.getEntriesByType('navigation')[0].type;\
               addEventListener('popstate', () => parent.note(`pop-${{location.hash}}`));\
               onload = () => {{\
                 parent.note(`${{frameElement.name}}-{path}-${{type}}`);\
                 if (type != 'back_forward') {{ {after} }}\
               }};\
             </script>"
        )
    }

    /// Back and forward move the frames at another item than the entry's:
    /// a child frame within its document (its `popstate`, none of the main
    /// frame's), or its document loaded again, a back-forward load; the
    /// main frame stays.
    #[test]
    fn back_and_forward_move_a_child_frame() {
        let html = format!(
            "{}<iframe src=/a name=kid></iframe>",
            logging("frames.kid.location.href = '/b';")
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/a", Route::ok("text/html", child_logging("a", ""))),
            (
                "/b",
                Route::ok(
                    "text/html",
                    child_logging(
                        "b",
                        "history.pushState(null, '', '#p'); parent.note('pushed');",
                    ),
                ),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let mut log = "kid-a-navigate_kid-b-navigate_pushed".to_owned();
        logged_until(&mut web_contents, &host_rx, &log);
        assert_eq!(history(&web_contents).1, Some(2));
        for (back, then, index) in [
            (true, "pop-", 1),
            (true, "kid-a-back_forward", 0),
            (false, "kid-b-back_forward", 1),
        ] {
            assert!(if back {
                web_contents.go_back()
            } else {
                web_contents.go_forward()
            });
            log = format!("{log}_{then}");
            logged_until(&mut web_contents, &host_rx, &log);
            assert_eq!(history(&web_contents).1, Some(index), "{then}");
        }
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// Back to an entry that differs only in a child frame gone: nothing
    /// loads, the entry is the current one, and the renderer knows its
    /// place (`history.forward()` is in range, and goes there too).
    #[test]
    fn back_over_a_frame_gone_moves_the_entry_alone() {
        let html = format!(
            "{}<iframe src=/a name=kid></iframe>",
            logging(
                "onfocus = () => { history.forward(); note('forward'); };
                 const kid = document.querySelector('iframe');
                 kid.onload = () => setTimeout(() => { kid.remove(); note('removed'); });
                 frames.kid.location.href = '/b';"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/a", Route::ok("text/html", child_logging("a", ""))),
            ("/b", Route::ok("text/html", child_logging("b", ""))),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let log = "kid-a-navigate_kid-b-navigate_removed";
        logged_until(&mut web_contents, &host_rx, log);
        assert_eq!(history(&web_contents).1, Some(1));
        assert!(web_contents.go_back());
        assert_eq!(history(&web_contents).1, Some(0));
        web_contents.set_focus(true);
        logged_until(&mut web_contents, &host_rx, &format!("{log}_forward"));
        assert_eq!(history(&web_contents).1, Some(1));
        assert_eq!(loads_of_the_page(&server), 1);
        web_contents.shutdown();
    }

    /// A document back or forward loaded is the one its items were of:
    /// traversals within it after. Back then forward before the back
    /// commits: forward is to the current entry, so the frames stop loading
    /// and nothing else happens (as in Chromium).
    #[test]
    fn back_and_forward_keep_a_documents_items_and_stop_at_the_current_entry() {
        let html = format!(
            "{}<iframe src=/a name=kid></iframe>",
            logging(
                "onfocus = () => note(`focus-${frames.length}`);
                 frames.kid.location.search = '?1';"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/a",
                Route::ok(
                    "text/html",
                    child_logging(
                        "a",
                        "if (location.search == '?1') setTimeout(() => { location.hash = '#2'; parent.note('hashed'); });",
                    ),
                )
                .with_delay(Duration::from_millis(100)),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        logged_until(
            &mut web_contents,
            &host_rx,
            "kid-a-navigate_kid-a-navigate_pop-#2_hashed",
        );
        // Entries: `/a`, `/a?1`, `/a?1#2`. Back twice: within `/a?1`, then
        // `/a` loads. Forward: `/a?1` loads; forward again, its `#2` is
        // within it, the document it loaded being the one its items were of.
        let mut log = "kid-a-navigate_kid-a-navigate_pop-#2_hashed".to_owned();
        for (step, then, index) in [
            (-1, "pop-", 1),
            (-1, "kid-a-back_forward", 0),
            (1, "kid-a-back_forward", 1),
            (1, "pop-#2", 2),
        ] {
            assert!(web_contents.go_to_offset(step));
            log = format!("{log}_{then}");
            logged_until(&mut web_contents, &host_rx, &log);
            assert_eq!(history(&web_contents).1, Some(index), "{log}");
        }
        // Back two and forward two at once: the second is to the current
        // entry, so the first's load stops and nothing else happens.
        assert!(web_contents.go_to_offset(-2));
        assert!(web_contents.go_to_offset(2));
        assert!(web_contents.controller().can_go_back(), "nothing pending");
        web_contents.set_focus(true);
        logged_until(&mut web_contents, &host_rx, &format!("{log}_focus-1"));
        assert_eq!(history(&web_contents).1, Some(2));
        web_contents.shutdown();
    }

    /// Back to an entry whose main frame's document loads again: its child
    /// frames made before its `load` are what the entry has for them, a
    /// back-forward load; one whose `src` is set after has its `src`.
    #[test]
    fn back_restores_the_child_frames_of_the_entry() {
        let html = format!(
            "{}<iframe src=/a name=kid></iframe><iframe name=late></iframe>",
            logging(
                "const back = performance.getEntriesByType('navigation')[0].type == 'back_forward';
                 note(`top-${back}`);
                 document.querySelector('[name=late]').src = back ? '/a' : '/b';
                 if (!back) frames.kid.location.href = '/b';"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/a", Route::ok("text/html", child_logging("a", ""))),
            ("/b", Route::ok("text/html", child_logging("b", ""))),
            ("/other", Route::ok("text/html", "other")),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        // The two child frames' `/b` load in either order.
        let mut log = logged(&mut web_contents, &host_rx);
        while log.split('_').count() < 4 {
            log = logged(&mut web_contents, &host_rx);
        }
        let mut notes: Vec<&str> = log.split('_').collect();
        notes.sort_unstable();
        assert_eq!(
            notes,
            [
                "kid-a-navigate",
                "kid-b-navigate",
                "late-b-navigate",
                "top-false"
            ]
        );
        web_contents.navigate(server.url("/other"));
        assert_eq!(
            wait_for(&mut web_contents, &host_rx, committed),
            server.url("/other")
        );
        assert!(web_contents.go_back());
        logged_until(
            &mut web_contents,
            &host_rx,
            "kid-b-back_forward_top-true_late-a-navigate",
        );
        assert_eq!(history(&web_contents).1, Some(1));
        web_contents.shutdown();
    }

    /// A child frame's `pushState` is a new entry, every frame's
    /// `history.length` counting it, its `replaceState` its item in it; on
    /// its initial `about:blank` one takes the entry's place, its frame's
    /// place in it.
    #[test]
    fn a_child_frames_push_state_is_in_the_history() {
        let html = format!(
            "{}<iframe src=/a></iframe><iframe></iframe>",
            logging(
                "frames[0].history.pushState({n: 1}, '', '/a2');
                 frames[1].history.pushState({n: 2}, '');
                 frames[0].history.replaceState({n: 3}, '', '/a3');
                 report(`len-${history.length}-${frames[0].history.length}-${frames[1].history.length}`);"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/a", Route::ok("text/html", "a")),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(logged(&mut web_contents, &host_rx), "len-2-2-2");
        let main = web_contents.frame_tree().root();
        let tree = web_contents.frame_tree();
        let names: Vec<String> = tree
            .children(main)
            .iter()
            .map(|child| tree.unique_name(*child).expect("there").to_owned())
            .collect();
        let controller = web_contents.controller();
        let urls: Vec<(Option<&str>, Option<&str>)> = controller
            .entries()
            .map(|entry| {
                (
                    entry.frame(&names[0]).map(|item| item.url.as_str()),
                    entry.frame(&names[1]).map(|item| item.url.as_str()),
                )
            })
            .collect();
        let (a, a3) = (server.url("/a"), server.url("/a3"));
        assert_eq!(
            urls,
            [
                (Some(a.as_str()), None),
                (Some(a3.as_str()), Some("about:blank"))
            ]
        );
        let origin = url::Url::parse(&server.url("/")).expect("url").origin();
        let entry = controller.entry(1).expect("there");
        let states: Vec<bool> = [&names[0], &names[1]]
            .iter()
            .map(|name| {
                entry
                    .frame(name)
                    .is_some_and(|item| item.state_for(&origin).is_some())
            })
            .collect();
        assert_eq!(states, [true, true]);
        assert_ne!(
            entry
                .frame(&names[0])
                .and_then(|item| item.state_for(&origin).cloned()),
            controller
                .entry(0)
                .and_then(|entry| entry.frame(&names[0]))
                .and_then(|item| item.state_for(&origin).cloned())
        );
        web_contents.shutdown();
    }

    /// A child frame's new entry after one the main frame's `pushState`
    /// made after the browser sent its commit (the renderer busy with
    /// script as it came): every frame's `history.length` counts both once
    /// the browser has the commit (`SetHistoryOffsetAndLength`; the
    /// commit's own was as the browser sent it).
    #[test]
    fn a_child_frames_new_entry_counts_the_entries_made_meanwhile() {
        let html = format!(
            "{}<iframe src=/a></iframe>",
            logging(
                "onfocus = () => note(`len-${history.length}-${frames[0].history.length}`);
                 frames[0].location.href = '/slow';
                 setTimeout(() => {
                   const end = performance.now() + 1000;
                   while (performance.now() < end) {}
                   history.pushState(null, '', '/p');
                 });"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/a", Route::ok("text/html", "a")),
            (
                "/slow",
                Route::ok(
                    "text/html",
                    "<script>onload = () => parent.note('loaded')</script>",
                )
                .with_delay(Duration::from_millis(100)),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        logged_until(&mut web_contents, &host_rx, "loaded");
        assert_eq!(web_contents.controller().entry_count(), 3);
        // After the browser's answer to the commit, which went first.
        web_contents.set_focus(true);
        logged_until(&mut web_contents, &host_rx, "loaded_len-3-3");
        web_contents.shutdown();
    }

    /// The renderer's messages, handed to `web_contents` until `hold`
    /// picks one, which comes back with those after it until `last` picks
    /// one (that one too), none of them handed over: the browser hears of
    /// them later than the renderer sent them.
    fn hold_from(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        mut hold: impl FnMut(&RendererHostMsg) -> bool,
        mut last: impl FnMut(&RendererHostMsg) -> bool,
    ) -> Vec<RendererHostMsg> {
        loop {
            let msg = next_message(web_contents, host_rx, TIMEOUT).expect("renderer answers");
            if hold(&msg) {
                let mut held = vec![msg];
                while !last(held.last().expect("one at least")) {
                    held.push(
                        next_message(web_contents, host_rx, TIMEOUT).expect("renderer answers"),
                    );
                }
                return held;
            }
            web_contents.on_renderer_message(&msg);
        }
    }

    /// Whether `msg` is the commit of a document at `url`.
    fn commits(msg: &RendererHostMsg, url: &str) -> bool {
        matches!(msg, RendererHostMsg::DidCommitNavigation { url: at, .. } if at == url)
    }

    /// Whether `msg` is the renderer's navigation within a document to
    /// `url` (`pushState`'s).
    fn moves_within_to(msg: &RendererHostMsg, url: &str) -> bool {
        matches!(
            msg,
            RendererHostMsg::DidCommitSameDocumentNavigation { url: at, .. } if at == url
        )
    }

    /// Whether `msg` is the page's report of `text` (`logged`'s).
    fn reports(msg: &RendererHostMsg, text: &str) -> bool {
        asked_url(msg).and_then(|url| url.strip_prefix("machoporeport:")) == Some(text)
    }

    /// What the page reported first among `msgs`.
    fn first_report(msgs: &[RendererHostMsg]) -> Option<&str> {
        msgs.iter()
            .find_map(|msg| asked_url(msg)?.strip_prefix("machoporeport:"))
    }

    /// A child frame's document calls `pushState` as it commits, its
    /// script in the commit's task; the browser hears of the commit only
    /// after the renderer counted the push, and the place it answers the
    /// commit with comes after it: the renderer counts the push on top of
    /// it rather than going back to the length before: `length` with the
    /// push.
    fn push_state_as_a_child_frame_commits(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        length: usize,
    ) {
        let html = format!(
            "{}<iframe src=/a></iframe>",
            logging(
                "onfocus = () => note(`len-${history.length}-${frames[0].history.length}`);
                 note('ready');"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/a",
                Route::ok(
                    "text/html",
                    "<script>history.pushState(null, '', '/a2');\
                     onload = () => parent.note('loaded');</script>",
                ),
            ),
        ]);
        web_contents.navigate(server.url("/"));
        let (a, a2) = (server.url("/a"), server.url("/a2"));
        let held = hold_from(
            web_contents,
            host_rx,
            |msg| commits(msg, &a),
            |msg| moves_within_to(msg, &a2),
        );
        for msg in &held {
            web_contents.on_renderer_message(msg);
        }
        logged_until(web_contents, host_rx, "loaded_ready");
        assert_eq!(web_contents.controller().entry_count(), length);
        web_contents.set_focus(true);
        logged_until(
            web_contents,
            host_rx,
            &format!("loaded_ready_len-{length}-{length}"),
        );
    }

    #[test]
    fn a_push_state_as_a_child_frame_commits_outlasts_the_commit_s_place() {
        let (mut web_contents, host_rx) = tab();
        push_state_as_a_child_frame_commits(&mut web_contents, &host_rx, 2);
        web_contents.shutdown();
    }

    /// A new renderer's new entries are counted from none: the browser's
    /// count of the one before's doesn't stand for them.
    #[test]
    fn a_new_renderer_s_new_entries_are_counted_from_none() {
        let html = logging("history.pushState(null, '', '/p'); report('pushed');");
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        assert_eq!(logged(&mut web_contents, &host_rx), "pushed");
        web_contents.navigate("about:crash");
        assert!(web_contents.is_crashed());
        // The two entries before, the new page's and its child frame's
        // push.
        push_state_as_a_child_frame_commits(&mut web_contents, &host_rx, 4);
        web_contents.shutdown();
    }

    /// A place the browser sends (`SetHistoryOffsetAndLength`) that comes
    /// right after a task whose script called `pushState`, before the
    /// renderer has told the browser of it: the push goes to the browser
    /// first, and counts on top of the place.
    #[test]
    fn a_push_state_in_the_task_before_a_place_outlasts_it() {
        let html = format!(
            "{}<iframe src=/a></iframe>",
            logging(
                "onfocus = () => {
                   const end = performance.now() + 200;
                   while (performance.now() < end) {}
                   history.pushState(null, '', '/p');
                 };
                 onblur = () => note(`len-${history.length}`);
                 note('ready');"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/a", Route::ok("text/html", "a")),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let a = server.url("/a");
        let held = hold_from(
            &mut web_contents,
            &host_rx,
            |msg| commits(msg, &a),
            |msg| reports(msg, "ready"),
        );
        // The commit's place goes as the renderer runs the script that
        // pushes, and is there as that task ends.
        web_contents.set_focus(true);
        for msg in &held {
            web_contents.on_renderer_message(msg);
        }
        web_contents.set_focus(false);
        logged_until(&mut web_contents, &host_rx, "ready_len-2");
        assert_eq!(web_contents.controller().entry_count(), 2);
        web_contents.shutdown();
    }

    /// A commit the browser sends before it hears of the old document's
    /// `pushState`: the new document counts the push from the start. What
    /// the browser heard of before doesn't count as the renderer's new
    /// entries: a `replaceState`, a traversal.
    #[test]
    fn a_commit_counts_the_new_entries_the_browser_has_not_heard_of() {
        let html = logging(
            "history.replaceState(null, '');
             history.pushState(null, '', '/p');
             history.back();
             onfocus = () => history.pushState(null, '', '/q');",
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/b",
                Route::ok(
                    "text/html",
                    "<script>location.href = 'machoporeport:len-' + history.length</script>",
                ),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        logged_until(&mut web_contents, &host_rx, "popstate-null-/-true");
        web_contents.set_focus(true);
        let q = server.url("/q");
        // The push is in, and the commit made before the browser hears of
        // it: nothing after the push reaches the browser.
        let mut held = hold_from(
            &mut web_contents,
            &host_rx,
            |msg| moves_within_to(msg, &q),
            |_| true,
        );
        web_contents.navigate(server.url("/b"));
        while first_report(&held).is_none() {
            held.push(
                next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers"),
            );
        }
        // `/`, `/q` (`/p` gone as it came after `/`), `/b`.
        assert_eq!(first_report(&held), Some("len-3"));
        web_contents.shutdown();
    }

    /// A child frame's commit the browser sends before it hears of the
    /// main frame's `pushState`, a later task's (the browser commits none
    /// of a task's navigations before the task is over, so one of the same
    /// task's is heard first): the child frame's document counts the push
    /// from the start.
    #[test]
    fn a_child_frames_commit_counts_the_new_entries_the_browser_has_not_heard_of() {
        let html = format!(
            "{}<iframe src=/a></iframe>",
            logging(
                "frames[0].location.href = '/b'; setTimeout(() => history.pushState(null, '', '/p'));"
            )
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            ("/a", Route::ok("text/html", "a")),
            (
                "/b",
                Route::ok(
                    "text/html",
                    "<script>location.href = 'machoporeport:len-' + history.length</script>",
                ),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let p = server.url("/p");
        // The child frame's navigation starts; the push after it doesn't
        // reach the browser, nor anything after it.
        let mut held = hold_from(
            &mut web_contents,
            &host_rx,
            |msg| moves_within_to(msg, &p),
            |_| true,
        );
        while first_report(&held).is_none() {
            held.push(
                next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers"),
            );
        }
        assert_eq!(first_report(&held), Some("len-3"));
        web_contents.shutdown();
    }

    /// A traversal within the document the browser starts before it hears
    /// of a `pushState`: the renderer takes the traversal's place, and the
    /// browser tells it where things are once the traversal is in, the push
    /// before it.
    #[test]
    fn a_traversal_is_followed_by_the_place_after_it() {
        let html = logging(
            "history.pushState(null, '', '/p');
             onfocus = () => history.pushState(null, '', '/q');
             onblur = () => note(`len-${history.length}`);
             note('ready');",
        );
        let server = server(&[("/", Route::ok("text/html", html))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        logged_until(&mut web_contents, &host_rx, "ready");
        web_contents.set_focus(true);
        let q = server.url("/q");
        let held = hold_from(
            &mut web_contents,
            &host_rx,
            |msg| moves_within_to(msg, &q),
            |_| true,
        );
        assert!(web_contents.go_back());
        for msg in &held {
            web_contents.on_renderer_message(msg);
        }
        logged_until(&mut web_contents, &host_rx, "ready_popstate-null-/-true");
        web_contents.set_focus(false);
        logged_until(
            &mut web_contents,
            &host_rx,
            "ready_popstate-null-/-true_len-3",
        );
        web_contents.shutdown();
    }

    fn a_child_frames_documents_are_in_the_history_from(initial: bool) {
        let html = format!(
            "{}<iframe src=/a></iframe>",
            logging("frames[0].location.href = '/b';")
        );
        let server = server(&[
            ("/", Route::ok("text/html", html)),
            (
                "/a",
                Route::ok(
                    "text/html",
                    "<script>onload = () => parent.note('a-' + history.length)</script>",
                ),
            ),
            (
                "/b",
                Route::ok(
                    "text/html",
                    "<script>onload = () => { parent.note('b-' + history.length); location.replace('/c'); }</script>",
                ),
            ),
            (
                "/c",
                Route::ok(
                    "text/html",
                    "<script>onload = () => {\
                       if (performance.getEntriesByType('navigation')[0].type == 'reload') {\
                         parent.note(`reload-${history.scrollRestoration}-${history.length}`);\
                       } else {\
                         history.scrollRestoration = 'manual';\
                         parent.note(`c-${history.length}-${parent.history.length}`);\
                         location.reload();\
                       }\
                     }</script>",
                ),
            ),
        ]);
        let (mut web_contents, host_rx) = tab();
        if initial {
            web_contents.navigate_initial(server.url("/"));
            logged_until(&mut web_contents, &host_rx, "a-1_b-1_c-1-1_reload-manual-1");
            assert_eq!(web_contents.controller().entry_count(), 1);
            return web_contents.shutdown();
        }
        web_contents.navigate(server.url("/"));
        logged_until(&mut web_contents, &host_rx, "a-1_b-2_c-2-2_reload-manual-2");
        let main = web_contents.frame_tree().root();
        let tree = web_contents.frame_tree();
        let child = tree.children(main)[0];
        let name = tree.unique_name(child).expect("there").to_owned();
        let controller = web_contents.controller();
        let urls: Vec<(&str, Option<&str>)> = controller
            .entries()
            .map(|entry| {
                (
                    entry.url(),
                    entry.frame(&name).map(|item| item.url.as_str()),
                )
            })
            .collect();
        let (top, a, c) = (server.url("/"), server.url("/a"), server.url("/c"));
        assert_eq!(
            urls,
            [
                (top.as_str(), Some(a.as_str())),
                (top.as_str(), Some(c.as_str()))
            ]
        );
        assert_eq!(controller.current_index(), Some(1));
        let origin = url::Url::parse(&server.url("/")).expect("url").origin();
        let entry = controller.entry(1).expect("there");
        let child_item = entry.frame(&name).expect("there");
        assert!(
            child_item.manual_scroll_restoration_for(&origin)
                && !entry.root().manual_scroll_restoration_for(&origin)
        );
        web_contents.shutdown();
    }

    /// Reloading into an error page (fresh opaque origin) or reloading an
    /// iframe after removing `allow-same-origin` from its `sandbox` must not
    /// restore the previous origin's `history.state` or `scrollRestoration`.
    #[test]
    fn error_page_and_newly_sandboxed_iframe_clear_history_state() {
        let mut fail_after_first = Route::ok(
            "text/html",
            logging(
                "history.scrollRestoration = 'manual';
                 history.replaceState({ secret: 'top' }, '', '/err');
                 report('initial');",
            ),
        )
        .with_header("Cache-Control", "no-store");
        let mut unanswered = Route::ok("text/html", "");
        unanswered.unanswered = net::test_server::Unanswered::Always;
        fail_after_first = fail_after_first.then(unanswered);

        let iframe_page = r#"<!DOCTYPE html><script>
            if (location.search === '?set') {
                history.scrollRestoration = 'manual';
                history.replaceState({ secret: 'child' }, '');
                parent.postMessage('child-set', '*');
            } else {
                parent.postMessage(
                    `child-after:${history.state === null}:${history.scrollRestoration}`,
                    '*'
                );
            }
        </script>"#;
        let iframe_reloaded = r#"<!DOCTYPE html><script>
            parent.postMessage(
                `child-reloaded:${history.state === null}:${history.scrollRestoration}`,
                '*'
            );
        </script>"#;
        let parent_page = r#"<!DOCTYPE html><body>
        <iframe id="f" sandbox="allow-scripts allow-same-origin" src="/child?set"></iframe>
        <script>
            addEventListener('message', (e) => {
                if (e.data === 'child-set') {
                    const f = document.getElementById('f');
                    f.setAttribute('sandbox', 'allow-scripts');
                    f.contentWindow.location.reload();
                } else {
                    location.href = 'machoporeport:' + e.data;
                }
            });
        </script></body>"#;

        let server = server(&[
            ("/err", fail_after_first),
            ("/parent", Route::ok("text/html", parent_page)),
            (
                "/child",
                Route::ok("text/html", iframe_page)
                    .with_header("Cache-Control", "no-store")
                    .then(
                        Route::ok("text/html", iframe_reloaded)
                            .with_header("Cache-Control", "no-store"),
                    ),
            ),
        ]);
        let origin = url::Url::parse(&server.url("/")).expect("url").origin();

        // 1. Error page reload clears saved state and records an opaque origin.
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/err"));
        assert_eq!(logged(&mut web_contents, &host_rx), "initial");
        assert!(
            web_contents
                .controller()
                .entry(0)
                .expect("entry 0")
                .root()
                .state_for(&origin)
                .is_some()
        );
        web_contents.reload();
        wait_for(&mut web_contents, &host_rx, |msg| {
            matches!(msg, RendererHostMsg::DidCommitNavigation { .. }).then_some(())
        });
        let entry0 = web_contents.controller().entry(0).expect("entry 0").root();
        assert!(
            entry0.origin().is_some_and(|o| !o.is_tuple()),
            "error page reload must record an opaque origin"
        );
        assert_eq!(entry0.state_for(&origin), None);
        assert!(!entry0.manual_scroll_restoration_for(&origin));
        web_contents.shutdown();

        // 2. Sandboxed iframe losing `allow-same-origin` before reload must not
        // receive the prior tuple origin's `history.state` or `scrollRestoration`.
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/parent"));
        assert_eq!(
            logged(&mut web_contents, &host_rx),
            "child-reloaded:true:auto"
        );
        web_contents.shutdown();
    }
}

mod query_element {
    //! An automated check's element query (WebDriver's `Probe`), of a
    //! browser window: which element a selector picks, its text, and where
    //! it is in the viewport; and its scroll into view.

    use base::AtomicSequenceNumber;
    use gfx::RectF;
    use protocol::input::{InputEvent, MouseButton};
    use protocol::renderer::CursorType;
    use protocol::webdriver::{Locator, WebDriverCommand, WebDriverError, WebDriverValue};

    use super::*;

    /// What a probe found.
    #[derive(Debug, Clone, PartialEq)]
    struct QueriedElement {
        /// `None` if it has no box.
        rect: Option<RectF>,
        text: String,
    }

    static REQUESTS: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::new();

    /// WebDriver's `command` in `frame`, and its answer.
    fn webdriver(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        frame: Option<&str>,
        command: WebDriverCommand,
    ) -> Result<WebDriverValue, WebDriverError> {
        let id = REQUESTS.get_next();
        web_contents.webdriver(id, frame, command)?;
        loop {
            let msg = next_message(web_contents, host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let Some((_, result)) = web_contents
                .take_webdriver_replies()
                .into_iter()
                .find(|(of, _)| *of == id)
            {
                return result;
            }
        }
    }

    /// The id of the child frame of the first iframe matching each of
    /// `frames` in turn (none for the page's own); `Err` if one isn't there.
    fn frame_id(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        frames: &[&str],
    ) -> Result<Option<String>, ()> {
        let mut frame: Option<String> = None;
        for iframe in frames {
            let found = webdriver(
                web_contents,
                host_rx,
                frame.as_deref(),
                WebDriverCommand::FindElements {
                    using: Locator::Css,
                    value: (*iframe).to_owned(),
                    from: None,
                },
            );
            let Ok(WebDriverValue::Array(found)) = found else {
                return Err(());
            };
            let Some(WebDriverValue::Element(element)) = found.first() else {
                return Err(());
            };
            let switched = webdriver(
                web_contents,
                host_rx,
                frame.as_deref(),
                WebDriverCommand::SwitchToFrame {
                    index: None,
                    element: Some(element.clone()),
                },
            );
            let Ok(WebDriverValue::Frame(id)) = switched else {
                return Err(());
            };
            frame = Some(id);
        }
        Ok(frame)
    }

    /// Asks for `selector`'s element of the page to be scrolled into view;
    /// a visual state after it shows it.
    fn scroll_to(web_contents: &mut TestTab, selector: &str) {
        let command = WebDriverCommand::ScrollIntoViewIfNeeded {
            selector: selector.to_owned(),
        };
        web_contents
            .webdriver(REQUESTS.get_next(), None, command)
            .expect("sent");
    }

    fn wait_until_loaded(web_contents: &mut TestTab, host_rx: &Receiver<ContentsEvent>) {
        let latest = web_contents.latest_navigation_id();
        loop {
            let msg = next_message(web_contents, host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let RendererHostMsg::WebDriverReply { .. }
            | RendererHostMsg::VisualStateReady { .. } = msg
            {
                panic!("an answer to an automation request: {msg:?}");
            }
            if matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if navigation_id == latest)
            {
                return;
            }
        }
    }

    fn query(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        query_id: u64,
        selector: &str,
    ) -> Option<QueriedElement> {
        query_in(web_contents, host_rx, query_id, &[], selector)
    }

    /// [`query`] in the child frame of the first iframe matching each of
    /// `frames` in turn.
    fn query_in(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        query_id: u64,
        frames: &[&str],
        selector: &str,
    ) -> Option<QueriedElement> {
        let _ = query_id;
        let frame = frame_id(web_contents, host_rx, frames).ok()?;
        let command = WebDriverCommand::Probe {
            selector: selector.to_owned(),
        };
        let found = webdriver(web_contents, host_rx, frame.as_deref(), command).ok()?;
        let WebDriverValue::Object(properties) = found else {
            return None;
        };
        let get = |key: &str| {
            properties.iter().find_map(|(name, value)| match value {
                WebDriverValue::Number(n) if name == key => Some(*n as f32),
                _ => None,
            })
        };
        let text = properties.iter().find_map(|(name, value)| match value {
            WebDriverValue::String(text) if name == "text" => Some(text.clone()),
            _ => None,
        });
        Some(QueriedElement {
            rect: (|| {
                Some(RectF::new(
                    get("x")?,
                    get("y")?,
                    get("width")?,
                    get("height")?,
                ))
            })(),
            text: text.unwrap_or_default(),
        })
    }

    const PAGE: &str = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
        <div id=a style='margin-top: 20px; height: 30px'>One <!-- not text --><b>two</b></div>\
        <p class=x style='margin: 0; height: 20px'>three</p><div id=empty></div>\
        <div id=far style='margin-top: 1000px; height: 10px'>far</div>\
        <div style='height: 1000px'></div>";

    #[test]
    fn the_first_match_its_text_and_box() {
        let server = server(&[("/", Route::ok("text/html", PAGE))]);
        let (mut web_contents, host_rx) = tab_for(true);
        web_contents.navigate(server.url("/"));
        wait_until_loaded(&mut web_contents, &host_rx);
        let a = query(&mut web_contents, &host_rx, 1, "#a").expect("found");
        assert_eq!(a.text, "One two");
        assert_eq!(a.rect, Some(RectF::new(0.0, 20.0, 200.0, 30.0)));
        // The first of several.
        let first = query(&mut web_contents, &host_rx, 6, "div").expect("found");
        assert_eq!(first, a);
        let p = query(&mut web_contents, &host_rx, 2, "div ~ .x").expect("found");
        assert_eq!(p.text, "three");
        assert_eq!(p.rect.map(|r| r.y), Some(50.0));
        // An element with no text and no height still has a box.
        let empty = query(&mut web_contents, &host_rx, 3, "#empty").expect("found");
        assert_eq!(empty.text, "");
        assert!(empty.rect.is_some());
        assert_eq!(query(&mut web_contents, &host_rx, 4, "#none"), None);
        assert_eq!(query(&mut web_contents, &host_rx, 5, "[["), None);
        web_contents.shutdown();
    }

    /// The box is where the viewport shows it: scrolled to a fragment, the
    /// element is at the top.
    #[test]
    fn the_box_is_in_the_viewport() {
        let server = server(&[("/", Route::ok("text/html", PAGE))]);
        let (mut web_contents, host_rx) = tab_for(true);
        web_contents.navigate(server.url("/") + "#far");
        wait_until_loaded(&mut web_contents, &host_rx);
        let far = query(&mut web_contents, &host_rx, 1, "#far").expect("found");
        assert_eq!(far.rect, Some(RectF::new(0.0, 0.0, 200.0, 10.0)));
        let a = query(&mut web_contents, &host_rx, 2, "#a").expect("found");
        assert_eq!(a.rect.map(|r| r.y), Some(20.0 - 1070.0));
        web_contents.shutdown();
    }

    /// In a child frame: laid out in its iframe's
    /// content box, its box in the viewport of the document shown, moved
    /// by the iframe's border and padding, through nested frames. An
    /// iframe without a box still has its document, laid out at 0×0: its
    /// elements have no box in the viewport. The iframe resized lays its
    /// document out again, and so does a change to its document alone.
    #[test]
    fn in_child_frames() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <button id=narrow style='display: block; width: 50px; height: 10px; border: 0' \
              onclick=\"document.getElementById('a').contentDocument.getElementById('half').style.width = '10px'\">\
            </button>\
            <iframe id=a style='width: 50%; height: 100px; border: 5px solid; padding: 3px' \
              srcdoc=\"<style>body { margin: 0 }</style>\
                <div id=half style='width: 50%; height: 20px'>half</div>\
                <iframe id=inner style='display: block; margin-left: 7px; border: 0' \
                  srcdoc='<p id=deep style=margin:0>deep</p>'></iframe>\"></iframe>\
            <iframe id=hidden style='display: none' srcdoc='<p id=there>still there</p>'></iframe>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        let half = query_in(&mut web_contents, &host_rx, 1, &["#a"], "#half").expect("found");
        assert_eq!(half.text, "half");
        // The iframe is 100 wide (half the viewport), its content box at
        // (8, 18).
        assert_eq!(half.rect, Some(RectF::new(8.0, 18.0, 50.0, 20.0)));
        let deep =
            query_in(&mut web_contents, &host_rx, 2, &["#a", "#inner"], "#deep").expect("found");
        assert_eq!(deep.text, "deep");
        // The inner iframe is 300 wide (the default object size), below
        // `#half`; its document's body has its default 8px margin.
        assert_eq!(
            deep.rect.map(|r| (r.x, r.y, r.width)),
            Some((15.0 + 8.0, 38.0 + 8.0, 300.0 - 16.0))
        );
        // Selectors pick in the child frame's document only.
        assert_eq!(
            query_in(&mut web_contents, &host_rx, 3, &["#a"], "#a"),
            None
        );
        assert_eq!(
            query_in(&mut web_contents, &host_rx, 4, &["#none"], "p"),
            None
        );
        assert_eq!(
            query_in(&mut web_contents, &host_rx, 5, &["div"], "p"),
            None
        );

        let there =
            query_in(&mut web_contents, &host_rx, 6, &["#hidden"], "#there").expect("found");
        assert_eq!(there.text, "still there");
        assert_eq!(there.rect, None);

        let frames = viz.frames.len();
        web_contents.resize(gfx::Size::new(400, 200), 1.0);
        viz.run_until(&mut web_contents, &host_rx, "the resize drawn", |viz, _| {
            viz.frames.len() > frames && viz.idle()
        });
        let half = query_in(&mut web_contents, &host_rx, 7, &["#a"], "#half").expect("found");
        assert_eq!(half.rect, Some(RectF::new(8.0, 18.0, 100.0, 20.0)));

        // The button changes only the child frame's document: the frame
        // looks at its own document's style.
        for event in [
            InputEvent::mouse_down(
                10.0,
                5.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
            InputEvent::mouse_up(
                10.0,
                5.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
        ] {
            web_contents.forward_input_event(event);
        }
        let mut acks = 0;
        viz.run_until(&mut web_contents, &host_rx, "the click's acks", |_, msg| {
            if let Some(RendererHostMsg::InputEventAck { .. }) = msg {
                acks += 1;
            }
            acks == 2
        });
        web_contents.request_visual_state(8);
        viz.run_until(&mut web_contents, &host_rx, "the visual state", |_, msg| {
            matches!(
                msg,
                Some(RendererHostMsg::VisualStateReady { request_id: 8, .. })
            )
        });
        let half = query_in(&mut web_contents, &host_rx, 9, &["#a"], "#half").expect("found");
        assert_eq!(half.rect.map(|r| r.width), Some(10.0));
        web_contents.shutdown();
    }

    /// What is under a pointer that doesn't move changes (a script sets
    /// another `cursor`, a scroll moves another element under it): the
    /// cursor follows once the frame is pre-painted, with no move (Blink's
    /// `EventHandler::ScheduleCursorUpdate`).
    #[test]
    fn the_cursor_follows_what_comes_under_a_still_pointer() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 } \
              div { height: 150px }</style>\
            <div id=a style='cursor: crosshair' \
              onmousemove=\"this.style.cursor = 'wait'\"></div>\
            <div style='cursor: help'></div><div style='height: 400px'></div>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        let mut until = |web_contents: &mut TestTab, cursor: CursorType| {
            viz.run_until(
                web_contents,
                &host_rx,
                "the cursor",
                |_, msg| matches!(msg, Some(RendererHostMsg::SetCursor(c)) if *c == cursor),
            );
        };
        web_contents.forward_input_event(InputEvent::mouse_move(10.0, 100.0));
        until(&mut web_contents, CursorType::Cross);
        // `mousemove` set another.
        until(&mut web_contents, CursorType::Wait);
        // The second block scrolls under the pointer.
        web_contents.forward_input_event(InputEvent::wheel(
            10.0,
            100.0,
            protocol::input::ScrollDelta::Pixels { x: 0.0, y: 100.0 },
        ));
        until(&mut web_contents, CursorType::Help);
        web_contents.shutdown();
    }

    /// The user's click on a link to a new window in a sandboxed frame:
    /// without `allow-popups` it opens none (nor is its renderer ended for
    /// asking), the middle button's new tab it does, of no sandbox; with
    /// it, a new window, for its flags.
    #[test]
    fn a_click_in_a_sandboxed_frame_opens_a_window_as_its_flags_say() {
        for (tokens, button, opened) in [
            ("allow-scripts", MouseButton::Left, None),
            ("allow-scripts", MouseButton::Middle, Some(false)),
            ("allow-popups", MouseButton::Left, Some(true)),
        ] {
            let page = format!(
                "<!DOCTYPE html><style>html, body {{ margin: 0 }}</style>\
                 <iframe sandbox='{tokens}' src=/child style='display: block; border: 0'></iframe>"
            );
            let child = "<!DOCTYPE html><style>body { margin: 0 } a { display: block; height: 20px }</style>\
                <a href=/new target=_blank>new</a>";
            let server = server(&[
                ("/", Route::ok("text/html", page)),
                ("/child", Route::ok("text/html", child)),
            ]);
            let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
            web_contents.set_opens_windows(true);
            web_contents.resize(gfx::Size::new(200, 200), 1.0);
            let mut viz = DrivenViz::new(viz_rx, begin_frames);
            web_contents.navigate(server.url("/"));
            viz.until_loaded(&mut web_contents, &host_rx);
            for event in [
                InputEvent::mouse_down(10.0, 10.0, button, protocol::input::Modifiers::NONE),
                InputEvent::mouse_up(10.0, 10.0, button, protocol::input::Modifiers::NONE),
            ] {
                web_contents.forward_input_event(event);
            }
            let mut asked = Vec::new();
            let mut created = 0usize;
            let mut acks = 0;
            while acks < 2 {
                viz.run_until(&mut web_contents, &host_rx, "the click's acks", |_, msg| {
                    match msg {
                        Some(RendererHostMsg::OpenUrl { new_window, .. }) => {
                            asked.push(*new_window);
                        }
                        Some(RendererHostMsg::CreateNewWindow { .. }) => {
                            asked.push(true);
                            return true;
                        }
                        Some(RendererHostMsg::InputEventAck { .. }) => acks += 1,
                        _ => {}
                    }
                    acks == 2
                });
                for params in web_contents.take_new_windows() {
                    created += 1;
                    web_contents.window_ignored(&params).unwrap();
                }
            }
            // The click's task is over by the visual state it then gives.
            web_contents.request_visual_state(1);
            let mut ready = false;
            while !ready {
                viz.run_until(&mut web_contents, &host_rx, "the visual state", |_, msg| {
                    match msg {
                        Some(RendererHostMsg::OpenUrl { new_window, .. }) => {
                            asked.push(*new_window);
                        }
                        Some(RendererHostMsg::CreateNewWindow { .. }) => {
                            asked.push(true);
                            return true;
                        }
                        Some(RendererHostMsg::VisualStateReady { request_id: 1, .. }) => {
                            ready = true;
                        }
                        _ => {}
                    }
                    ready
                });
                for params in web_contents.take_new_windows() {
                    created += 1;
                    web_contents.window_ignored(&params).unwrap();
                }
            }
            assert_eq!(asked, Vec::from_iter(opened), "{tokens} {button:?}");
            assert!(!web_contents.is_crashed(), "{tokens}");
            assert_eq!(
                web_contents.take_opened().len() + created,
                asked.len(),
                "{tokens}"
            );
            web_contents.shutdown();
        }
    }

    /// Input into a child frame: a click goes to the
    /// element hit in the child frame's document, its `clientX` and
    /// `clientY` in the child frame's viewport; a link there to a fragment
    /// of its document scrolls the child frame (the middle button opens it
    /// in a tab instead), one to another document navigates the child
    /// frame, not the tab; the cursor is a hand over its links.
    #[test]
    fn clicks_go_into_child_frames() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <iframe id=a src=/child style='display: block; border: 0; margin-left: 20px; \
              width: 150px; height: 100px'></iframe>";
        let child = "<!DOCTYPE html><style>body { margin: 0 } a { display: block; height: 20px }</style>\
            <div id=c style='height: 30px' \
              onclick=\"this.textContent = event.clientX + ',' + event.clientY\"></div>\
            <a id=away href=/elsewhere>away</a><a id=to href=#t>to</a>\
            <div style='height: 300px'></div><div id=t style='height: 10px'>t</div>\
            <a id=away-too href=/elsewhere>away</a><div style='height: 300px'></div>";
        let server = server(&[
            ("/", Route::ok("text/html", page)),
            ("/child", Route::ok("text/html", child)),
            (
                "/elsewhere",
                Route::ok("text/html", "<!DOCTYPE html><p id=e>elsewhere</p>"),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        // Over `#away`, a link in the child frame, then over `#c`.
        for (y, cursor) in [(40.0, CursorType::Hand), (12.0, CursorType::Pointer)] {
            web_contents.forward_input_event(InputEvent::mouse_move(30.0, y));
            viz.run_until(
                &mut web_contents,
                &host_rx,
                "the cursor",
                |_, msg| matches!(msg, Some(RendererHostMsg::SetCursor(c)) if *c == cursor),
            );
        }

        let navigation = web_contents.latest_navigation_id();
        let mut opened = Vec::new();
        let mut click = |web_contents: &mut TestTab, x: f32, y: f32, button, id: u64| {
            for event in [
                InputEvent::mouse_down(x, y, button, protocol::input::Modifiers::NONE),
                InputEvent::mouse_up(x, y, button, protocol::input::Modifiers::NONE),
            ] {
                web_contents.forward_input_event(event);
            }
            let mut acks = 0;
            viz.run_until(web_contents, &host_rx, "the click's acks", |_, msg| {
                match msg {
                    Some(RendererHostMsg::InputEventAck { .. }) => acks += 1,
                    Some(RendererHostMsg::OpenUrl { url, .. }) => opened.push(url.clone()),
                    _ => {}
                }
                acks == 2
            });
            web_contents.request_visual_state(id);
            viz.run_until(web_contents, &host_rx, "the visual state", |_, msg| {
                matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id, .. }) if *request_id == id)
            });
        };
        // `#c` is at (0, 0) in the child frame, whose viewport is at (20, 0).
        click(&mut web_contents, 30.0, 12.0, MouseButton::Left, 1);
        // The link to a fragment with the middle button: a new tab for it,
        // the child frame not scrolled.
        click(&mut web_contents, 30.0, 60.0, MouseButton::Middle, 2);
        let t = query_in(&mut web_contents, &host_rx, 7, &["#a"], "#t").expect("found");
        assert_eq!(
            t.rect.map(|r| r.y),
            Some(370.0),
            "not scrolled for a new tab"
        );
        // With the primary one: the child frame scrolls to `#t`.
        click(&mut web_contents, 30.0, 60.0, MouseButton::Left, 3);
        let c = query_in(&mut web_contents, &host_rx, 4, &["#a"], "#c").expect("found");
        assert_eq!(c.text, "10,12");
        let t = query_in(&mut web_contents, &host_rx, 5, &["#a"], "#t").expect("found");
        assert_eq!(
            t.rect.map(|r| r.y),
            Some(0.0),
            "the child frame scrolled to #t"
        );
        // A link to another document, just below `#t`: the child frame
        // navigates there (the browser loads it), the tab doesn't.
        click(&mut web_contents, 30.0, 20.0, MouseButton::Left, 6);
        drop(click);
        assert_eq!(opened, [server.url("/child#t")], "only the new tab's");
        let deadline = std::time::Instant::now() + TIMEOUT;
        let mut query = 8;
        while query_in(&mut web_contents, &host_rx, query, &["#a"], "#e").is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the child frame never got to /elsewhere"
            );
            query += 1;
        }
        assert_eq!(web_contents.latest_navigation_id(), navigation);
        web_contents.shutdown();
    }

    /// A wheel: `dy` CSS px down at (`x`, `y`), then a visual state
    /// (`request_id`) once it is drawn, so queries see where it scrolled.
    fn wheel_drawn(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        viz: &mut DrivenViz,
        (x, y, dy): (f32, f32, f32),
        request_id: u64,
    ) {
        web_contents.forward_input_event(InputEvent::wheel(
            x,
            y,
            protocol::input::ScrollDelta::Pixels { x: 0.0, y: dy },
        ));
        viz.run_until(web_contents, host_rx, "the wheel's ack", |_, msg| {
            matches!(msg, Some(RendererHostMsg::InputEventAck { .. }))
        });
        web_contents.request_visual_state(request_id);
        viz.run_until(web_contents, host_rx, "the visual state", |_, msg| {
            matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id: id, .. }) if *id == request_id)
        });
    }

    /// Wheels into child frames: a child frame's
    /// viewport scrolls, then passes what it can't take to the frame
    /// around it; a container in it scrolls first. A scaled iframe's
    /// child frame isn't a layer: the main thread scrolls it.
    /// `scrolling="no"` keeps the user from scrolling the child frame: the
    /// page scrolls instead.
    #[test]
    fn wheels_scroll_child_frames() {
        // 310 high: 210 to scroll in a 100px iframe; `#s` from 60 to 110,
        // with 150 to scroll.
        let child = "<style>body { margin: 0 }</style><div id=top style='height: 10px'></div>\
            <div style='height: 50px'></div>\
            <div style='height: 50px; overflow: auto'><div style='height: 200px'></div></div>\
            <div style='height: 200px'></div>";
        let page = format!(
            "<!DOCTYPE html><style>html, body {{ margin: 0 }} \
               iframe {{ display: block; border: 0; width: 100px; height: 100px }}</style>\
             <iframe id=a srcdoc=\"{child}\"></iframe>\
             <iframe id=b srcdoc=\"{child}\" style='transform: scale(0.5)'></iframe>\
             <iframe id=c srcdoc=\"{child}\" scrolling=no></iframe>\
             <iframe id=d srcdoc=\"<style>html {{ overflow: hidden }}</style>{child}\"></iframe>\
             <div style='height: 1000px'></div>"
        );
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 400), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        let mut next = 0;
        let mut y = |web_contents: &mut TestTab, frames: &[&str], selector: &str| {
            next += 1;
            query_in(web_contents, &host_rx, 100 + next, frames, selector)
                .and_then(|e| e.rect)
                .map(|r| r.y)
        };

        // `#a`'s viewport, as a layer.
        wheel_drawn(&mut web_contents, &host_rx, &mut viz, (50.0, 50.0, 60.0), 1);
        assert_eq!(y(&mut web_contents, &["#a"], "#top"), Some(-60.0));
        assert_eq!(y(&mut web_contents, &[], "#a"), Some(0.0));
        // Over its container, now at 0 to 50 in the viewport.
        wheel_drawn(&mut web_contents, &host_rx, &mut viz, (50.0, 30.0, 20.0), 2);
        assert_eq!(
            y(&mut web_contents, &["#a"], "#top"),
            Some(-60.0),
            "the container took it"
        );
        // Below it: to the viewport's end (150 more), then 50 for the page.
        wheel_drawn(
            &mut web_contents,
            &host_rx,
            &mut viz,
            (50.0, 80.0, 200.0),
            3,
        );
        assert_eq!(y(&mut web_contents, &[], "#a"), Some(-50.0));
        assert_eq!(y(&mut web_contents, &["#a"], "#top"), Some(-50.0 - 210.0));

        // `#b`, at 50 to 150 now, shown at half its size around its center.
        let before = y(&mut web_contents, &["#b"], "#top").expect("a box");
        wheel_drawn(
            &mut web_contents,
            &host_rx,
            &mut viz,
            (50.0, 100.0, 30.0),
            4,
        );
        assert_eq!(y(&mut web_contents, &["#b"], "#top"), Some(before - 15.0));
        assert_eq!(
            y(&mut web_contents, &[], "#b"),
            Some(75.0),
            "the page didn't move (shown from 50 + 25)"
        );

        // `#c`, at 150 to 250: the page scrolls.
        wheel_drawn(
            &mut web_contents,
            &host_rx,
            &mut viz,
            (50.0, 200.0, 10.0),
            5,
        );
        assert_eq!(y(&mut web_contents, &[], "#c"), Some(140.0));
        assert_eq!(y(&mut web_contents, &["#c"], "#top"), Some(140.0));

        // `#d`, at 240 to 340, `overflow: hidden`, above its `#s`: the page
        // scrolls.
        wheel_drawn(
            &mut web_contents,
            &host_rx,
            &mut viz,
            (50.0, 270.0, 10.0),
            6,
        );
        assert_eq!(y(&mut web_contents, &[], "#d"), Some(230.0));
        assert_eq!(y(&mut web_contents, &["#d"], "#top"), Some(230.0));
        web_contents.shutdown();
    }

    /// A child frame's child frame, scrolled by the compositor: its offset
    /// gets to its frame, two down.
    #[test]
    fn wheels_scroll_nested_child_frames() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <iframe id=a style='display: block; border: 0; width: 150px; height: 150px' \
              srcdoc=\"<style>body { margin: 0 }</style>\
                <iframe id=in style='display: block; border: 0; width: 100px; height: 100px' \
                  srcdoc='<style>body { margin: 0 }</style><div id=top style=height:10px></div>\
                    <div style=height:500px></div>'></iframe>\"></iframe>\
            <div style='height: 1000px'></div>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        wheel_drawn(&mut web_contents, &host_rx, &mut viz, (50.0, 50.0, 40.0), 1);
        let top = query_in(&mut web_contents, &host_rx, 2, &["#a", "#in"], "#top").expect("found");
        assert_eq!(top.rect.map(|r| r.y), Some(-40.0));
        web_contents.shutdown();
    }

    /// `ScrollIntoViewIfNeeded` in a child frame: the
    /// element is scrolled into view in its frame, and the iframe in the
    /// page, from the inside out; one shown already moves nothing; one the
    /// child frame hides, in an iframe the page shows, scrolls only the
    /// child frame.
    #[test]
    fn an_element_in_a_child_frame_is_scrolled_into_view() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 } \
              iframe { display: block; border: 0; width: 100px; height: 100px }</style>\
            <iframe id=near srcdoc=\"<style>body { margin: 0 }</style>\
              <div id=t style='margin-top: 150px; height: 10px'></div>\
              <div style='height: 300px'></div>\"></iframe>\
            <div style='height: 400px'></div>\
            <iframe id=far srcdoc=\"<style>body { margin: 0 }</style>\
              <div id=shown style='height: 10px'></div>\
              <div id=t style='margin-top: 300px; height: 10px'></div>\
              <div style='height: 300px'></div>\"></iframe>\
            <div style='height: 1000px'></div>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        let mut scroll = |web_contents: &mut TestTab, frame: &str, selector: &str, id| {
            let frame = frame_id(web_contents, &host_rx, &[frame]).expect("the frame");
            let command = WebDriverCommand::ScrollIntoViewIfNeeded {
                selector: selector.to_owned(),
            };
            web_contents
                .webdriver(REQUESTS.get_next(), frame.as_deref(), command)
                .expect("sent");
            web_contents.request_visual_state(id);
            viz.run_until(web_contents, &host_rx, "the visual state", |_, msg| {
                matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id, .. }) if *request_id == id)
            });
        };
        let y = |web_contents: &mut TestTab, id, frame: &[&str], selector| {
            query_in(web_contents, &host_rx, id, frame, selector)
                .and_then(|e| e.rect)
                .map(|r| r.y)
        };

        // In `#near`, at 150 in the window (which shows 200) but below its
        // child frame's viewport (100).
        scroll(&mut web_contents, "#near", "#t", 1);
        assert_eq!(y(&mut web_contents, 2, &["#near"], "#t"), Some(0.0));
        assert_eq!(
            y(&mut web_contents, 3, &[], "#near"),
            Some(0.0),
            "the page didn't move"
        );
        // In `#far`, below the page's viewport: both scroll.
        scroll(&mut web_contents, "#far", "#t", 4);
        assert_eq!(y(&mut web_contents, 5, &["#far"], "#t"), Some(0.0));
        assert_eq!(y(&mut web_contents, 6, &[], "#far"), Some(0.0));
        // Shown already: nothing moves.
        scroll(&mut web_contents, "#far", "#t", 7);
        assert_eq!(y(&mut web_contents, 8, &[], "#far"), Some(0.0));
        assert_eq!(y(&mut web_contents, 9, &["#far"], "#shown"), Some(-310.0));
        web_contents.shutdown();
    }

    /// The compositor scrolling a container that is a layer: pre-paint is
    /// done again for hit testing, without a main frame, through the child
    /// frames as the last paint went.
    #[test]
    fn child_frames_stay_where_they_are_after_a_compositor_scroll() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <div style='width: 100px; height: 100px; overflow: auto'>\
              <div style='height: 300px'></div></div>\
            <iframe id=a style='display: block; border: 0' \
              srcdoc='<p id=c style=margin:0>c</p>'></iframe>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        let c = query_in(&mut web_contents, &host_rx, 1, &["#a"], "#c").expect("found");
        assert_eq!(c.rect.map(|r| (r.x, r.y)), Some((8.0, 108.0)));

        web_contents.forward_input_event(InputEvent::wheel(
            50.0,
            50.0,
            protocol::input::ScrollDelta::Pixels { x: 0.0, y: 50.0 },
        ));
        viz.run_until(&mut web_contents, &host_rx, "the wheel's ack", |_, msg| {
            matches!(msg, Some(RendererHostMsg::InputEventAck { .. }))
        });
        let c = query_in(&mut web_contents, &host_rx, 2, &["#a"], "#c").expect("found");
        assert_eq!(c.rect.map(|r| (r.x, r.y)), Some((8.0, 108.0)));
        web_contents.shutdown();
    }

    /// A child frame whose stylesheets are loading isn't laid out, so
    /// isn't shown unstyled, while the page is: its elements have no box
    /// until the stylesheet has come. One that was laid out before is
    /// painted as it was meanwhile, not blank.
    #[test]
    fn a_child_frame_waits_for_its_stylesheets() {
        let server = server(&[
            (
                "/",
                Route::ok(
                    "text/html",
                    "<!DOCTYPE html>\
                     <button style='display: block; width: 50px; height: 10px; border: 0' \
                       onclick=\"const d = document.getElementById('a').contentDocument; \
                         const l = d.createElement('link'); l.setAttribute('rel', 'stylesheet'); \
                         l.setAttribute('href', '/slower.css'); d.body.appendChild(l)\"></button>\
                     <iframe id=a src=/child></iframe>",
                ),
            ),
            (
                "/slower.css",
                Route::ok("text/css", "#c { height: 41px }").with_delay(Duration::from_secs(1)),
            ),
            (
                "/child",
                Route::ok(
                    "text/html",
                    "<!DOCTYPE html><link rel=stylesheet href=/slow.css><div id=c>c</div>",
                ),
            ),
            (
                "/slow.css",
                Route::ok("text/css", "#c { height: 37px }").with_delay(Duration::from_secs(1)),
            ),
        ]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        let deadline = std::time::Instant::now() + TIMEOUT;
        let mut id = 0;
        while query_in(&mut web_contents, &host_rx, id, &["#a"], "#c").is_none() {
            assert!(
                std::time::Instant::now() < deadline,
                "the child is never parsed"
            );
            id += 1;
        }
        web_contents.request_visual_state(id + 1);
        viz.run_until(&mut web_contents, &host_rx, "the visual state", |_, msg| {
            matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id, .. }) if *request_id == id + 1)
        });
        let c = query_in(&mut web_contents, &host_rx, id + 2, &["#a"], "#c").expect("found");
        assert_eq!(c.rect, None, "laid out before its stylesheet came");
        viz.until_loaded(&mut web_contents, &host_rx);
        let c = query_in(&mut web_contents, &host_rx, id + 3, &["#a"], "#c").expect("found");
        assert_eq!(c.rect.map(|r| r.height), Some(37.0));

        // Another stylesheet, added by script (the button is inside the
        // body's margin).
        for event in [
            InputEvent::mouse_down(
                20.0,
                12.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
            InputEvent::mouse_up(
                20.0,
                12.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
        ] {
            web_contents.forward_input_event(event);
        }
        let mut acks = 0;
        viz.run_until(&mut web_contents, &host_rx, "the click's acks", |_, msg| {
            if let Some(RendererHostMsg::InputEventAck { .. }) = msg {
                acks += 1;
            }
            acks == 2
        });
        let mut id = id + 4;
        web_contents.request_visual_state(id);
        viz.run_until(&mut web_contents, &host_rx, "the visual state", |_, msg| {
            matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id, .. }) if *request_id == id)
        });
        let c = query_in(&mut web_contents, &host_rx, id + 1, &["#a"], "#c").expect("found");
        assert_eq!(
            c.rect.map(|r| r.height),
            Some(37.0),
            "painted as last laid out while the stylesheet loads"
        );
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            id += 2;
            web_contents.request_visual_state(id);
            viz.run_until(&mut web_contents, &host_rx, "the visual state", |_, msg| {
                matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id, .. }) if *request_id == id)
            });
            let c = query_in(&mut web_contents, &host_rx, id + 1, &["#a"], "#c").expect("found");
            if c.rect.map(|r| r.height) == Some(41.0) {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the stylesheet never came"
            );
        }
        web_contents.shutdown();
    }

    /// `ScrollIntoViewIfNeeded`: an element whose center is out of the
    /// viewport is scrolled to as a fragment is, its top at the top, and
    /// the visual state asked for after it comes with the frame that shows
    /// that. One in view, or none, moves nothing.
    #[test]
    fn an_element_out_of_view_is_scrolled_into_it() {
        let server = server(&[("/", Route::ok("text/html", PAGE))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        let ready = |id: u64| move |_: &DrivenViz, msg: Option<&RendererHostMsg>| matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id, .. }) if *request_id == id);

        scroll_to(&mut web_contents, "#a");
        scroll_to(&mut web_contents, "#none");
        web_contents.request_visual_state(1);
        viz.run_until(&mut web_contents, &host_rx, "the visual state", ready(1));
        let a = query(&mut web_contents, &host_rx, 2, "#a").expect("found");
        assert_eq!(a.rect.map(|r| r.y), Some(20.0), "in view already");

        let frames = viz.frames.len();
        scroll_to(&mut web_contents, "#far");
        web_contents.request_visual_state(3);
        viz.run_until(&mut web_contents, &host_rx, "the visual state", ready(3));
        assert!(viz.frames.len() > frames, "a frame shows the scroll");
        let far = query(&mut web_contents, &host_rx, 4, "#far").expect("found");
        assert_eq!(far.rect, Some(RectF::new(0.0, 0.0, 200.0, 10.0)));
        web_contents.shutdown();
    }

    /// Out of view only sideways, or only in its scroll container (whose
    /// box is in view): scrolled to all the same, and the box asked for
    /// next is where it is now.
    #[test]
    fn an_element_out_of_view_sideways_or_in_its_container_is_scrolled_to() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <div id=box style='height: 100px; overflow: auto'>\
              <div style='height: 300px'></div><div id=inner style='height: 10px'></div>\
              <div style='height: 300px'></div></div>\
            <div style='width: 1000px; height: 10px'>\
              <div id=right style='margin-left: 600px; width: 10px; height: 10px'></div></div>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        let ready = |id: u64| move |_: &DrivenViz, msg: Option<&RendererHostMsg>| matches!(msg, Some(RendererHostMsg::VisualStateReady { request_id, .. }) if *request_id == id);

        let inner = query(&mut web_contents, &host_rx, 1, "#inner").expect("found");
        assert_eq!(inner.rect.map(|r| r.y), Some(300.0));
        scroll_to(&mut web_contents, "#inner");
        web_contents.request_visual_state(2);
        viz.run_until(&mut web_contents, &host_rx, "the visual state", ready(2));
        let inner = query(&mut web_contents, &host_rx, 3, "#inner").expect("found");
        assert_eq!(inner.rect.map(|r| r.y), Some(0.0), "the container scrolled");

        let right = query(&mut web_contents, &host_rx, 4, "#right").expect("found");
        assert_eq!(right.rect.map(|r| (r.x, r.y)), Some((600.0, 100.0)));
        scroll_to(&mut web_contents, "#right");
        web_contents.request_visual_state(5);
        viz.run_until(&mut web_contents, &host_rx, "the visual state", ready(5));
        let right = query(&mut web_contents, &host_rx, 6, "#right").expect("found");
        let x = right.rect.map(|r| r.x).expect("a box");
        assert!((0.0..200.0).contains(&x), "scrolled sideways: {x}");
        web_contents.shutdown();
    }

    /// Without `RendererFlags::automation` nothing scrolls: a click where
    /// the element would have come to goes to what was there.
    #[test]
    fn nothing_scrolls_without_automation() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 }</style>\
            <div style='height: 1000px'></div>\
            <a id=far href='/far' style='display: block; height: 50px'>far</a>\
            <div style='height: 1000px'></div>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, false);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);

        scroll_to(&mut web_contents, "#far");
        // A resize goes to the main thread after the request, and its main
        // frame would scroll too: once that is drawn, so would the scroll.
        let frames = viz.frames.len();
        web_contents.resize(gfx::Size::new(200, 210), 1.0);
        viz.run_until(&mut web_contents, &host_rx, "the resize drawn", |viz, _| {
            viz.frames.len() > frames && viz.idle()
        });
        for event in [
            InputEvent::mouse_down(
                10.0,
                25.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
            InputEvent::mouse_up(
                10.0,
                25.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
        ] {
            web_contents.forward_input_event(event);
        }
        let mut followed = false;
        let mut acks = 0;
        viz.run_until(&mut web_contents, &host_rx, "the click's acks", |_, msg| {
            match msg {
                Some(RendererHostMsg::InputEventAck { .. }) => acks += 1,
                Some(msg) if asked_url(msg).is_some() => followed = true,
                _ => {}
            }
            acks == 2
        });
        assert!(!followed, "the link was scrolled under the click");
        web_contents.shutdown();
    }

    /// Without `RendererFlags::automation` no page hears of it: no answer
    /// comes before what the renderer does next. (A visual state is
    /// answered whoever asks: it changes nothing of the page's.)
    #[test]
    fn it_is_ignored_without_automation() {
        let server = server(&[("/", Route::ok("text/html", PAGE))]);
        let (mut web_contents, host_rx) = tab_for(false);
        web_contents.navigate(server.url("/"));
        wait_until_loaded(&mut web_contents, &host_rx);
        let probe = WebDriverCommand::Probe {
            selector: "#a".into(),
        };
        web_contents.webdriver(1, None, probe).expect("sent");
        scroll_to(&mut web_contents, "#far");
        web_contents.navigate(server.url("/"));
        wait_until_loaded(&mut web_contents, &host_rx);
        web_contents.shutdown();
    }

    /// `RequestVisualState` is answered once a frame drawn after it has gone
    /// to Viz, and not while Viz sends no `BeginFrame`: after a change, so
    /// the frame shows it; with nothing new to draw too, as the last
    /// commit's frame may not have gone to Viz yet.
    #[test]
    fn the_visual_state_waits_for_the_frame_a_change_asked_for() {
        let page = "<!DOCTYPE html><style>html, body { margin: 0 }             p { margin: 0; height: 50px }</style>            <p id=b onclick='this.textContent = `changed`'>before</p>";
        let server = server(&[("/", Route::ok("text/html", page))]);
        let (mut web_contents, host_rx, viz_rx, begin_frames) = tab_with_viz_flags(true, true);
        web_contents.resize(gfx::Size::new(200, 200), 1.0);
        let mut viz = DrivenViz::new(viz_rx, begin_frames);
        web_contents.navigate(server.url("/"));
        viz.until_loaded(&mut web_contents, &host_rx);
        viz.hold(&mut web_contents, &host_rx);

        let ready = |msg: &RendererHostMsg, id: u64| matches!(msg, RendererHostMsg::VisualStateReady { request_id, .. } if *request_id == id);
        // Nothing new to draw: still a frame first.
        web_contents.request_visual_state(1);
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while let Ok(msg) = next_message(
            &mut web_contents,
            &host_rx,
            deadline.saturating_duration_since(std::time::Instant::now()),
        ) {
            assert!(!ready(&msg, 1), "answered before a frame was drawn");
        }
        let frames = viz.frames.len();
        viz.held = false;
        viz.run_until(&mut web_contents, &host_rx, "the visual state", |_, msg| {
            msg.is_some_and(|msg| ready(msg, 1))
        });
        assert!(
            viz.frames.len() > frames,
            "a frame went to Viz before the answer"
        );
        viz.hold(&mut web_contents, &host_rx);

        // A change: the renderer wants a frame, which no BeginFrame lets it
        // draw.
        for event in [
            InputEvent::mouse_down(
                10.0,
                10.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
            InputEvent::mouse_up(
                10.0,
                10.0,
                MouseButton::Left,
                protocol::input::Modifiers::NONE,
            ),
        ] {
            web_contents.forward_input_event(event);
        }
        let mut id = 10;
        loop {
            id += 1;
            if query(&mut web_contents, &host_rx, id, "#b").map(|b| b.text)
                == Some("changed".into())
            {
                break;
            }
        }
        web_contents.request_visual_state(2);
        let deadline = std::time::Instant::now() + Duration::from_millis(500);
        while let Ok(msg) = next_message(
            &mut web_contents,
            &host_rx,
            deadline.saturating_duration_since(std::time::Instant::now()),
        ) {
            assert!(!ready(&msg, 2), "answered before a frame was drawn");
        }
        let frames = viz.frames.len();
        viz.held = false;
        viz.run_until(&mut web_contents, &host_rx, "the visual state", |_, msg| {
            msg.is_some_and(|msg| ready(msg, 2))
        });
        assert!(
            viz.frames.len() > frames,
            "a frame went to Viz before the answer"
        );
        web_contents.shutdown();
    }
}

mod body {
    //! A navigation commits once it has its response's head and the start
    //! of its body, and the rest comes to the renderer through the body's
    //! pipe; the renderer hears how the load ended from the browser.

    use super::*;

    /// A comment `length` bytes long, then `tail`.
    fn page_ending(length: usize, tail: &str) -> String {
        format!("<!DOCTYPE html><!--{}-->{tail}", "x".repeat(length))
    }

    /// The first title a fresh tab's document has once it has navigated
    /// to `url` (its parsed one, or one its script set).
    fn title_of(url: &str) -> String {
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(url);
        let title = loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(title) = msg
                && !title.is_empty()
            {
                break title;
            }
        };
        web_contents.shutdown();
        title.into_inner()
    }

    #[test]
    fn the_rest_of_a_body_comes_through_its_pipe() {
        let server = server(&[(
            "/",
            Route::ok("text/html", page_ending(4000, "<title>end</title>"))
                .with_pause_in_body(2000, Duration::from_millis(300)),
        )]);
        assert_eq!(title_of(&server.url("/")), "end");
    }

    #[test]
    fn a_body_bigger_than_its_pipe_comes_whole() {
        let server = server(&[(
            "/",
            Route::ok("text/html", page_ending(3 << 20, "<title>end</title>")),
        )]);
        assert_eq!(title_of(&server.url("/")), "end");
    }

    #[test]
    fn a_short_body_commits_whole() {
        let server = server(&[(
            "/",
            Route::ok("text/html", "<title>short</title>")
                .with_pause_in_body(10, Duration::from_millis(300)),
        )]);
        assert_eq!(title_of(&server.url("/")), "short");
    }

    /// A page that times its scripts, the second after a pause of
    /// `PAUSE_MS` in its body, and `DOMContentLoaded`: whether each of the
    /// two came at least half as long after the first script ran (the
    /// rest for a renderer slow to get to the first).
    const TIMED: (&str, &str) = (
        "<script>window.first = performance.now(); \
         addEventListener('DOMContentLoaded', () => window.loaded = performance.now());</script>",
        "<script>window.second = performance.now();</script>\
         <script>onload = () => document.title = [second - first >= 500, \
         loaded - first >= 500].join();</script>",
    );
    const PAUSE_MS: u64 = 1000;

    /// A page `TIMED`, its body paused before its second script.
    fn timed_page() -> Route {
        let (before, after) = TIMED;
        let start = page_ending(2000, before);
        let at = start.len();
        Route::ok("text/html", format!("{start}{after}"))
            .with_pause_in_body(at, Duration::from_millis(PAUSE_MS))
    }

    /// What came of a body is parsed before the rest comes: its first
    /// script runs then, `DOMContentLoaded` waits for the end.
    #[test]
    fn a_body_is_parsed_as_it_comes() {
        let server = server(&[("/warm", warm()), ("/", timed_page())]);
        assert_eq!(title_once_warm(&server, "/"), "true,true");
    }

    /// A page to navigate to first, titled `warm`.
    fn warm() -> Route {
        Route::ok("text/html", "<title>warm</title>")
    }

    /// The first title of `path` of `server` in a tab whose renderer has
    /// started first (`/warm`, its first document): a commit to one
    /// starting waits for it, which a pause in the body may not outlast.
    fn title_once_warm(server: &TestServer, path: &str) -> String {
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/warm"));
        next_commit(&mut web_contents, &host_rx);
        web_contents.navigate(server.url(path));
        let title = loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(title) = msg
                && !title.is_empty()
                && title != "warm"
            {
                break title;
            }
        };
        web_contents.shutdown();
        title.into_inner()
    }

    /// A child frame's too.
    #[test]
    fn a_child_frames_body_is_parsed_as_it_comes() {
        let server = server(&[
            (
                "/",
                Route::ok(
                    "text/html",
                    "<iframe src=/child onload='document.title = this.contentDocument.title'></iframe>",
                ),
            ),
            ("/child", timed_page()),
        ]);
        assert_eq!(title_of(&server.url("/")), "true,true");
    }

    /// While the parser waits for a script, the body is read on (past what
    /// its pipe holds): it has all come before the script runs.
    #[test]
    fn a_body_is_read_while_its_parser_waits_for_a_script() {
        let page = page_ending(
            0,
            &format!(
                "<script src=/slow.js></script><!--{}--><script>onload = () => \
                 document.title = performance.getEntriesByType('navigation')[0].responseEnd \
                 < ran;</script>",
                "x".repeat(2 << 20)
            ),
        );
        let server = server(&[
            ("/", Route::ok("text/html", page)),
            (
                "/slow.js",
                Route::ok("text/javascript", "window.ran = performance.now();")
                    .with_delay(Duration::from_millis(1000)),
            ),
        ]);
        assert_eq!(title_of(&server.url("/")), "true");
    }

    /// The title a tab whose parser lets other work run after each slice
    /// of 64 bytes has once it has navigated to `url`.
    fn title_yielding(url: &str) -> String {
        let (mut web_contents, host_rx) =
            tab_with_parser_budget(browser::ParserBudget::yield_every_slice(64));
        web_contents.navigate(url);
        let title = loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(title) = msg
                && !title.is_empty()
            {
                break title;
            }
        };
        web_contents.shutdown();
        title.into_inner()
    }

    /// A page whose first script, then `tail`, logs what runs: a timer it
    /// sets, and its last script, past more than a slice of `<p>`s.
    fn timer_or_script(head: bool) -> String {
        let first = "<script>window.log = []; setTimeout(() => log.push('timer'));</script>";
        let filler = "<p>x</p>".repeat(64);
        let last = "<script>log.push('script'); \
                    onload = () => document.title = log.join();</script>";
        if head {
            format!("<!DOCTYPE html><head>{first}<!--{filler}-->{last}</head>")
        } else {
            format!("<!DOCTYPE html><body>{first}{filler}{last}")
        }
    }

    /// Once the document has its body, its parser lets other work run
    /// past its budget, even of a body that came at once: a timer runs
    /// between two scripts (Blink's `HTMLDocumentParser::PumpTokenizer`).
    #[test]
    fn a_parser_lets_timers_run_between_its_slices() {
        let server = server(&[("/", Route::ok("text/html", timer_or_script(false)))]);
        assert_eq!(title_yielding(&server.url("/")), "timer,script");
    }

    /// Not before: the head is parsed in one go, its sheets and scripts
    /// found at once.
    #[test]
    fn a_parser_doesnt_let_other_work_run_in_the_head() {
        let server = server(&[("/", Route::ok("text/html", timer_or_script(true)))]);
        assert_eq!(title_yielding(&server.url("/")), "script,timer");
    }

    /// The encoding is the one the body's start declares, its first 1024
    /// bytes whatever pause comes in them: a `<meta charset>` after a
    /// pause still decodes what follows.
    #[test]
    fn the_encoding_is_the_one_the_bodys_start_declares_across_a_pause() {
        let doctype = b"<!DOCTYPE html>";
        let page = [
            &doctype[..],
            b"<meta charset=windows-1252><title>caf\xE9</title>",
        ]
        .concat();
        let server = server(&[(
            "/",
            Route::ok("text/html", page)
                .with_pause_in_body(doctype.len(), Duration::from_millis(300)),
        )]);
        assert_eq!(title_of(&server.url("/")), "café");
    }

    /// Its load ends after it commits: by its `load`, Navigation Timing
    /// has the body's size and when it ended, after the pause in it (a
    /// script at its end may run before: as in Chrome, they are 0 till
    /// the end comes).
    #[test]
    fn the_load_ends_after_the_commit() {
        let script = "<script>onload = () => { \
             let e = performance.getEntriesByType('navigation')[0]; \
             document.title = [e.encodedBodySize, e.decodedBodySize, \
             e.responseEnd - e.responseStart >= 400].join(); };</script>";
        let body = page_ending(3000, script);
        let length = body.len();
        let server = server(&[(
            "/",
            Route::ok("text/html", body).with_pause_in_body(2000, Duration::from_millis(500)),
        )]);
        assert_eq!(
            title_of(&server.url("/")),
            format!("{length},{length},true")
        );
    }

    /// One that another replaced while its body still came parses no
    /// more of it: it committed with its body's start (its title, at its
    /// end, never comes), then the one after it commits.
    #[test]
    fn a_navigation_replaced_while_its_body_comes_parses_no_more() {
        let server = server(&[
            (
                "/a",
                Route::ok("text/html", page_ending(4000, "<title>a</title>"))
                    .with_pause_in_body(2000, Duration::from_secs(2)),
            ),
            ("/b", Route::ok("text/html", "<title>b</title>")),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/a"));
        // Its response, and then its body's start: it commits.
        let a = held_response(&mut web_contents, &host_rx);
        web_contents.on_navigation_event(a);
        let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
        assert_eq!(
            (committed.as_str(), title.as_str()),
            (server.url("/a").as_str(), "")
        );
        web_contents.navigate(server.url("/b"));
        let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
        assert_eq!(
            (committed.as_str(), title.as_str()),
            (server.url("/b").as_str(), "b")
        );
        // Nothing else commits, nor is `/a`'s title parsed, though its
        // body would have come by then.
        nothing_more_of_a(&mut web_contents, &host_rx, Duration::from_secs(3));
        web_contents.shutdown();
    }

    /// Over `time`, the renderer commits nothing more, and sets no title
    /// `a`.
    fn nothing_more_of_a(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        time: Duration,
    ) {
        let until = std::time::Instant::now() + time;
        while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
            let Ok(msg) = next_message(web_contents, host_rx, left) else {
                break;
            };
            web_contents.on_renderer_message(&msg);
            assert!(
                !matches!(&msg, RendererHostMsg::DidCommitNavigation { .. })
                    && !matches!(&msg, RendererHostMsg::UpdateTitle(title) if title == "a"),
                "{msg:?}"
            );
        }
    }

    /// One that a page of the browser's own replaced while its body still
    /// came parses no more of it: the page commits at once after it.
    #[test]
    fn a_navigation_replaced_by_a_page_while_its_body_comes_parses_no_more() {
        let server = server(&[(
            "/a",
            Route::ok("text/html", page_ending(4000, "<title>a</title>"))
                .with_pause_in_body(2000, Duration::from_secs(1)),
        )]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/a"));
        let a = held_response(&mut web_contents, &host_rx);
        web_contents.on_navigation_event(a);
        let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
        assert_eq!(
            (committed.as_str(), title.as_str()),
            (server.url("/a").as_str(), "")
        );
        web_contents.navigate("about:demo");
        let (_, committed, title) = next_commit(&mut web_contents, &host_rx);
        assert_eq!(
            (committed.as_str(), title.as_str()),
            ("about:demo", "machopo demo")
        );
        nothing_more_of_a(&mut web_contents, &host_rx, Duration::from_secs(2));
        web_contents.shutdown();
    }

    /// `data` as a zlib stream (`Content-Encoding: deflate`) that stops
    /// short: one stored block that isn't the last, and no more. It
    /// decodes to `data`, then fails at its end.
    fn deflate_cut_short(data: &[u8]) -> Vec<u8> {
        let length = u16::try_from(data.len()).expect("a stored block's");
        let mut stream = vec![0x78, 0x01, 0x00];
        stream.extend(length.to_le_bytes());
        stream.extend((!length).to_le_bytes());
        stream.extend(data);
        stream
    }

    /// What the document's script saw of its loading: its readiness as it
    /// changed, and `DOMContentLoaded` and `load` if they came, as its
    /// title once it is complete.
    const READINESS: &str = "<title>start</title><script>
let seen = [];
document.addEventListener('DOMContentLoaded', () => seen.push('dcl'));
addEventListener('load', () => seen.push('load'));
document.addEventListener('readystatechange', () => {
  seen.push(document.readyState);
  if (document.readyState == 'complete') setTimeout(() => document.title = seen.join(), 100);
});
</script>";

    /// The first title a fresh tab's document has once it has navigated
    /// to `url` that isn't `before`.
    fn title_after(url: &str, before: &str) -> String {
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(url);
        let title = loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(title) = msg
                && !title.is_empty()
                && title != before
            {
                break title;
            }
        };
        web_contents.shutdown();
        title.into_inner()
    }

    /// A body that stops short with an error after its head keeps what
    /// came, its parser aborted: interactive, then complete, with no
    /// `DOMContentLoaded` or `load`.
    #[test]
    fn a_body_that_stops_short_keeps_what_came_and_aborts_its_parser() {
        let page = format!("{READINESS}<p id=came>{}", "x".repeat(3000));
        let server = server(&[(
            "/",
            Route::ok("text/html", deflate_cut_short(page.as_bytes()))
                .with_header("Content-Encoding", "deflate"),
        )]);
        assert_eq!(
            title_after(&server.url("/"), "start"),
            "interactive,complete"
        );
    }

    /// One whose body fails before its start is in commits what came, not
    /// the error page: it has a head. Its load ends, as the browser hears.
    #[test]
    fn a_body_that_fails_at_once_commits_no_error_page() {
        let server = server(&[(
            "/",
            Route::ok("text/html", "not gzip").with_header("Content-Encoding", "gzip"),
        )]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let (id, committed, title) = next_commit(&mut web_contents, &host_rx);
        assert_eq!(
            (committed.as_str(), title.as_str()),
            (server.url("/").as_str(), "")
        );
        loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("its load ends");
            web_contents.on_renderer_message(&msg);
            if let RendererHostMsg::DidFinishLoad { navigation_id, .. } = msg {
                assert_eq!(navigation_id, id);
                break;
            }
        }
        web_contents.shutdown();
    }

    /// A child frame's body that stops short doesn't hold up its parent's
    /// `load`.
    #[test]
    fn a_child_frames_aborted_document_lets_its_parent_load() {
        let server = server(&[
            (
                "/",
                Route::ok(
                    "text/html",
                    "<iframe src=/child></iframe><script>onload = () => document.title = \
                     'loaded ' + frames[0].document.readyState</script>",
                ),
            ),
            (
                "/child",
                Route::ok("text/html", deflate_cut_short(b"<p>child"))
                    .with_header("Content-Encoding", "deflate"),
            ),
        ]);
        assert_eq!(title_of(&server.url("/")), "loaded complete");
    }

    /// Stopping the tab's loading stops a document whose body still comes:
    /// it keeps what came, its parser aborted.
    #[test]
    fn stopping_stops_a_document_whose_body_still_comes() {
        let page = format!("{READINESS}{}", page_ending(3000, "<p>late"));
        let server = server(&[(
            "/",
            Route::ok("text/html", page).with_pause_in_body(2000, Duration::from_secs(5)),
        )]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate("about:demo");
        next_commit(&mut web_contents, &host_rx);
        web_contents.navigate(server.url("/"));
        // Its head and the body's start come, and it commits.
        let until = std::time::Instant::now() + Duration::from_millis(500);
        while let Some(left) = until.checked_duration_since(std::time::Instant::now()) {
            let Ok(event) = host_rx.recv_timeout(left) else {
                break;
            };
            if let Some(msg) = renderer_message(&mut web_contents, event) {
                web_contents.on_renderer_message(&msg);
            }
        }
        // Back to the entry it shows: everything stops.
        assert!(web_contents.go_to_offset(0));
        let started = std::time::Instant::now();
        let title = loop {
            let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(title) = msg
                && !["", "start", "machopo demo"].contains(&title.as_str())
            {
                break title;
            }
        };
        assert_eq!(title, "interactive,complete");
        assert!(
            started.elapsed() < Duration::from_secs(4),
            "{:?}",
            started.elapsed()
        );
        web_contents.shutdown();
    }

    #[test]
    fn a_child_frames_body_comes_through_its_pipe() {
        let server = server(&[
            (
                "/",
                Route::ok(
                    "text/html",
                    "<iframe src=/child onload='document.title = this.contentDocument.title'></iframe>",
                ),
            ),
            (
                "/child",
                Route::ok("text/html", page_ending(4000, "<title>child</title>"))
                    .with_pause_in_body(2000, Duration::from_millis(300)),
            ),
        ]);
        assert_eq!(title_of(&server.url("/")), "child");
    }
}

mod permissions_policy {
    use super::*;

    fn wait_for<T>(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        mut wanted: impl FnMut(&RendererHostMsg) -> Option<T>,
    ) -> T {
        loop {
            let msg = next_message(web_contents, host_rx, TIMEOUT).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let Some(found) = wanted(&msg) {
                return found;
            }
        }
    }

    /// Invalid container permissions policies on `DidCreateChildFrame` or
    /// `DidChangeFramePolicy` terminate the renderer as `InvalidFramePolicy`
    /// while valid container policies are accepted and stored.
    #[test]
    fn invalid_container_permissions_policy_is_bad_message() {
        use protocol::permissions_policy::{WireContainerPolicy, WirePolicyDeclaration};
        use protocol::{BoundedString, BoundedVec};
        use site::PermissionsPolicyFeature;

        let server = server(&[("/", Route::ok("text/html", "<iframe></iframe>"))]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let mut child = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCreateChildFrame { frame, .. } => Some(*frame),
            _ => None,
        });

        // Conforming `WireContainerPolicy` from `parse_allow_attribute` succeeds.
        let root_origin = web_contents
            .frame_tree()
            .origin(web_contents.frame_tree().root())
            .unwrap()
            .clone();
        let parsed = site::permissions_policy::parse_allow_attribute(
            "geolocation 'self'; sync-xhr 'none'",
            &root_origin,
            Some(&root_origin),
        );
        let valid_wire = WireContainerPolicy::from_site(&parsed);
        web_contents.on_renderer_message(&RendererHostMsg::DidChangeFramePolicy {
            frame: protocol::FrameToken::Local(child),
            sandbox: protocol::sandbox::SandboxFlags::NONE,
            container_policy: valid_wire,
        });
        assert!(!web_contents.is_crashed());

        // Rogue policies: unknown feature, wildcard origin, duplicate feature, non-canonical `*`.
        let mut unknown_feature = WireContainerPolicy::empty();
        unknown_feature
            .declarations
            .try_push(WirePolicyDeclaration {
                feature: 250,
                matches_all: false,
                matches_opaque_src: false,
                matches_self: false,
                allowed_origins: BoundedVec::new(),
            })
            .unwrap();

        let mut wildcard_origin = WireContainerPolicy::empty();
        let mut origins = BoundedVec::new();
        origins
            .try_push(BoundedString::try_new("https://*.example.com".to_owned()).unwrap())
            .unwrap();
        wildcard_origin
            .declarations
            .try_push(WirePolicyDeclaration {
                feature: PermissionsPolicyFeature::Geolocation as u8,
                matches_all: false,
                matches_opaque_src: false,
                matches_self: false,
                allowed_origins: origins,
            })
            .unwrap();

        let mut duplicate_feature = WireContainerPolicy::empty();
        for _ in 0..2 {
            duplicate_feature
                .declarations
                .try_push(WirePolicyDeclaration {
                    feature: PermissionsPolicyFeature::SyncXhr as u8,
                    matches_all: false,
                    matches_opaque_src: false,
                    matches_self: false,
                    allowed_origins: BoundedVec::new(),
                })
                .unwrap();
        }

        let mut non_canonical = WireContainerPolicy::empty();
        non_canonical
            .declarations
            .try_push(WirePolicyDeclaration {
                feature: PermissionsPolicyFeature::Geolocation as u8,
                matches_all: true,
                matches_opaque_src: true,
                matches_self: false,
                allowed_origins: BoundedVec::new(),
            })
            .unwrap();

        let bad_messages: [Box<dyn Fn(LocalFrameToken, LocalFrameToken) -> RendererHostMsg>; 4] = [
            Box::new(move |main, _| RendererHostMsg::DidCreateChildFrame {
                parent: main,
                frame: LocalFrameToken([0xCA; 16]),
                name: protocol::BoundedFrameName::new(),
                created_by_script: false,
                sandbox: protocol::sandbox::SandboxFlags::NONE,
                container_policy: unknown_feature.clone(),
            }),
            Box::new(move |_, c| RendererHostMsg::DidChangeFramePolicy {
                frame: protocol::FrameToken::Local(c),
                sandbox: protocol::sandbox::SandboxFlags::NONE,
                container_policy: wildcard_origin.clone(),
            }),
            Box::new(move |_, c| RendererHostMsg::DidChangeFramePolicy {
                frame: protocol::FrameToken::Local(c),
                sandbox: protocol::sandbox::SandboxFlags::NONE,
                container_policy: duplicate_feature.clone(),
            }),
            Box::new(move |_, c| RendererHostMsg::DidChangeFramePolicy {
                frame: protocol::FrameToken::Local(c),
                sandbox: protocol::sandbox::SandboxFlags::NONE,
                container_policy: non_canonical.clone(),
            }),
        ];

        for make_bad in bad_messages {
            let main = web_contents.frame_tree().root_local_token();
            let bad = make_bad(main, child);
            web_contents.on_renderer_message(&bad);
            assert!(web_contents.is_crashed(), "expected crash for {bad:?}");
            web_contents.reload();
            child = wait_for(&mut web_contents, &host_rx, |msg| match msg {
                RendererHostMsg::DidCreateChildFrame { frame, .. } => Some(*frame),
                _ => None,
            });
        }
        web_contents.shutdown();
    }

    /// HTTP `Permissions-Policy` header is parsed authoritatively in the
    /// browser, stored on `FrameTree`, and controls `crossOriginIsolated`
    /// alongside COOP+COEP.
    #[test]
    fn http_permissions_policy_controls_cross_origin_isolated_and_frame_tree() {
        use site::PermissionsPolicyFeature;

        let isolated_disabled = Route::ok(
            "text/html",
            "<script>document.title = 'coi=' + crossOriginIsolated</script>",
        )
        .with_header("Cross-Origin-Opener-Policy", "same-origin")
        .with_header("Cross-Origin-Embedder-Policy", "require-corp")
        .with_header(
            "Permissions-Policy",
            "cross-origin-isolated=(), geolocation=()",
        );

        let isolated_enabled = Route::ok(
            "text/html",
            "<script>document.title = 'coi=' + crossOriginIsolated</script>",
        )
        .with_header("Cross-Origin-Opener-Policy", "same-origin")
        .with_header("Cross-Origin-Embedder-Policy", "require-corp");

        let server = server(&[
            ("/disabled", isolated_disabled),
            ("/enabled", isolated_enabled),
        ]);

        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/disabled"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(t) if t.starts_with("coi=") => Some(t.clone()),
            _ => None,
        });
        assert_eq!(title, "coi=false");
        let root = web_contents.frame_tree().root();
        let policy = web_contents.frame_tree().permissions_policy(root).unwrap();
        assert!(!policy.is_feature_enabled(PermissionsPolicyFeature::CrossOriginIsolated));
        assert!(!policy.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        assert!(policy.is_feature_enabled(PermissionsPolicyFeature::SyncXhr));

        web_contents.navigate(server.url("/enabled"));
        let title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::UpdateTitle(t) if t.starts_with("coi=") => Some(t.clone()),
            _ => None,
        });
        assert_eq!(title, "coi=true");
        let policy = web_contents.frame_tree().permissions_policy(root).unwrap();
        assert!(policy.is_feature_enabled(PermissionsPolicyFeature::CrossOriginIsolated));
        assert!(policy.is_feature_enabled(PermissionsPolicyFeature::Geolocation));
        web_contents.shutdown();
    }

    /// Child frame `PermissionsPolicy` inherits from parent's HTTP header and
    /// snapshotted container policy; mutating `DidChangeFramePolicy` after
    /// commit does not alter the committed document until its next navigation;
    /// and a sandboxed frame's self-navigation clears `matches_opaque_src`.
    #[test]
    fn subframe_permissions_policy_timing_and_opaque_src_self_navigation() {
        use protocol::permissions_policy::WireContainerPolicy;
        use site::PermissionsPolicyFeature;

        let server = server(&[
            (
                "/",
                Route::ok("text/html", "<iframe id=f src=/child1></iframe>"),
            ),
            (
                "/child1",
                Route::ok("text/html", "<script>location.assign('/child2');</script>"),
            ),
            ("/child2", Route::ok("text/html", "<p>child2</p>")),
            (
                "/opaque-host",
                Route::ok("text/html", "<iframe id=o src=/opaque1></iframe>"),
            ),
            (
                "/opaque1",
                Route::ok("text/html", "<script>location.assign('/opaque2');</script>"),
            ),
            ("/opaque2", Route::ok("text/html", "<p>opaque2</p>")),
        ]);
        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server.url("/"));
        let child_token = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCreateChildFrame { frame, .. } => Some(*frame),
            _ => None,
        });

        let root_origin = web_contents
            .frame_tree()
            .origin(web_contents.frame_tree().root())
            .unwrap()
            .clone();
        // Apply `sync-xhr 'none'` before the iframe's own `BeginNavigation("/child1")`
        // is processed by the browser.
        let disallow_sync_xhr =
            WireContainerPolicy::from_site(&site::permissions_policy::parse_allow_attribute(
                "sync-xhr 'none'",
                &root_origin,
                Some(&root_origin),
            ));
        web_contents.on_renderer_message(&RendererHostMsg::DidChangeFramePolicy {
            frame: protocol::FrameToken::Local(child_token),
            sandbox: protocol::sandbox::SandboxFlags::NONE,
            container_policy: disallow_sync_xhr,
        });
        wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCommitNavigation { frame, url, .. }
                if *frame == child_token && url.ends_with("/child1") =>
            {
                Some(())
            }
            _ => None,
        });
        let child_node = web_contents
            .frame_tree()
            .node_of_local(child_token)
            .unwrap();
        assert!(
            !web_contents
                .frame_tree()
                .permissions_policy(child_node)
                .unwrap()
                .is_feature_enabled(PermissionsPolicyFeature::SyncXhr)
        );

        // Mutate pending frame policy AFTER `/child1` committed (before pumping
        // `/child1`'s `BeginNavigation("/child2")`): committed `/child1` must
        // stay disabled, while `/child2` picks up the new policy.
        let allow_sync_xhr =
            WireContainerPolicy::from_site(&site::permissions_policy::parse_allow_attribute(
                "sync-xhr *",
                &root_origin,
                Some(&root_origin),
            ));
        web_contents.on_renderer_message(&RendererHostMsg::DidChangeFramePolicy {
            frame: protocol::FrameToken::Local(child_token),
            sandbox: protocol::sandbox::SandboxFlags::NONE,
            container_policy: allow_sync_xhr,
        });
        assert!(
            !web_contents
                .frame_tree()
                .permissions_policy(child_node)
                .unwrap()
                .is_feature_enabled(PermissionsPolicyFeature::SyncXhr)
        );
        wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCommitNavigation { frame, url, .. }
                if *frame == child_token && url.ends_with("/child2") =>
            {
                Some(())
            }
            _ => None,
        });
        assert!(
            web_contents
                .frame_tree()
                .permissions_policy(child_node)
                .unwrap()
                .is_feature_enabled(PermissionsPolicyFeature::SyncXhr)
        );

        // Sandboxed child with `allow="geolocation"` (`matches_opaque_src = true`):
        // parent-initiated `/opaque1` gets `geolocation`, then `/opaque1` calls
        // `location.assign('/opaque2')` which strips `matches_opaque_src`.
        web_contents.navigate(server.url("/opaque-host"));
        let opaque_child = wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCreateChildFrame { frame, .. } => Some(*frame),
            _ => None,
        });
        let opaque_allow = WireContainerPolicy::from_site(
            &site::permissions_policy::parse_allow_attribute("geolocation", &root_origin, None),
        );
        web_contents.on_renderer_message(&RendererHostMsg::DidChangeFramePolicy {
            frame: protocol::FrameToken::Local(opaque_child),
            sandbox: protocol::sandbox::SandboxFlags::ORIGIN,
            container_policy: opaque_allow,
        });
        wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCommitNavigation { frame, url, .. }
                if *frame == opaque_child && url.ends_with("/opaque1") =>
            {
                Some(())
            }
            _ => None,
        });
        let opaque_node = web_contents
            .frame_tree()
            .node_of_local(opaque_child)
            .unwrap();
        assert!(
            web_contents
                .frame_tree()
                .permissions_policy(opaque_node)
                .unwrap()
                .is_feature_enabled(PermissionsPolicyFeature::Geolocation)
        );
        wait_for(&mut web_contents, &host_rx, |msg| match msg {
            RendererHostMsg::DidCommitNavigation { frame, url, .. }
                if *frame == opaque_child && url.ends_with("/opaque2") =>
            {
                Some(())
            }
            _ => None,
        });
        assert!(
            !web_contents
                .frame_tree()
                .permissions_policy(opaque_node)
                .unwrap()
                .is_feature_enabled(PermissionsPolicyFeature::Geolocation)
        );
        web_contents.shutdown();
    }

    /// Main-frame `Accept-CH` + `Permissions-Policy` and `<iframe allow>` wire
    /// end-to-end through `WebContents` and `LoaderParams`: cross-origin
    /// subresources receive header-delegated high-entropy hints only, while
    /// cross-origin `<iframe>` navigations additionally honor `<iframe allow>`.
    #[test]
    fn client_hints_delegated_across_origins_by_header_and_iframe_allow() {
        let server_b = server(&[
            (
                "/sub",
                Route::ok("text/plain", "sub").with_header("Access-Control-Allow-Origin", "*"),
            ),
            ("/frame-allow", Route::ok("text/html", "<p>allow</p>")),
            ("/frame-plain", Route::ok("text/html", "<p>plain</p>")),
        ]);
        let sub_url = server_b.url("/sub");
        let frame_allow_url = server_b.url("/frame-allow");
        let frame_plain_url = server_b.url("/frame-plain");
        let page = format!(
            "<!doctype html>\
             <iframe src=\"{frame_allow_url}\" allow=\"ch-ua-arch\"></iframe>\
             <iframe src=\"{frame_plain_url}\"></iframe>\
             <iframe src=\"/frame-sandboxed\" sandbox=\"allow-scripts\"></iframe>\
             <script>\
               fetch(\"{sub_url}\").then(() => {{ document.title = 'fetched'; }});\
             </script>"
        );
        let server_a = server(&[
            (
                "/",
                Route::ok("text/html", page.as_str())
                    .with_header("Accept-CH", "Sec-CH-UA-Arch, Sec-CH-UA-Platform-Version")
                    .with_header("Permissions-Policy", "ch-ua-platform-version=*"),
            ),
            ("/frame-sandboxed", Route::ok("text/html", "<p>sandbox</p>")),
        ]);

        let (mut web_contents, host_rx) = tab();
        web_contents.navigate(server_a.url("/"));

        let mut saw_title = false;
        let mut saw_load = false;
        wait_for(&mut web_contents, &host_rx, |msg| {
            match msg {
                RendererHostMsg::UpdateTitle(t) if t == "fetched" => saw_title = true,
                RendererHostMsg::DidFinishLoad { .. } => saw_load = true,
                _ => {}
            }
            (saw_title && saw_load).then_some(())
        });

        let reqs_a = server_a.requests();
        let frame_sandboxed = reqs_a
            .iter()
            .find(|r| r.target == "/frame-sandboxed")
            .expect("missing request to /frame-sandboxed");
        assert!(frame_sandboxed.header("sec-ch-ua").is_some());
        assert!(
            frame_sandboxed
                .header("sec-ch-ua-platform-version")
                .is_some()
        );
        assert_eq!(
            frame_sandboxed.header("sec-ch-ua-arch"),
            None,
            "sandboxed iframe without allow-same-origin must not receive self-only high-entropy hints"
        );

        let reqs = server_b.requests();
        let find = |target: &str| {
            reqs.iter()
                .find(|r| r.target == target)
                .unwrap_or_else(|| panic!("missing request to {target}"))
        };

        let sub = find("/sub");
        assert_eq!(sub.header("accept-language"), Some("en-US,en;q=0.9"));
        assert!(sub.header("sec-ch-ua").is_some());
        assert!(sub.header("sec-ch-ua-platform-version").is_some());
        assert_eq!(sub.header("sec-ch-ua-arch"), None);

        let frame_allow = find("/frame-allow");
        assert!(frame_allow.header("sec-ch-ua-platform-version").is_some());
        assert!(frame_allow.header("sec-ch-ua-arch").is_some());

        let frame_plain = find("/frame-plain");
        assert!(frame_plain.header("sec-ch-ua-platform-version").is_some());
        assert_eq!(frame_plain.header("sec-ch-ua-arch"), None);

        web_contents.shutdown();
    }
}

/// A closed tab's renderer, threads of this process whose script runs on
/// and on, is ended all the same: its script is stopped (a thread can't
/// be killed), on a thread of its own, the tab not waiting for it.
#[test]
fn a_closed_tabs_renderer_whose_script_runs_on_is_stopped() {
    let page = "<!DOCTYPE html><script>const x = new XMLHttpRequest(); \
        x.open('GET', '/started', false); x.send(); for (;;) {}</script>";
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        ("/started", Route::ok("text/plain", "")),
    ]);
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate(server.url("/"));
    // Answered, the request leaves the script nothing to do but run on:
    // the renderer reads nothing it is told after.
    let asked = std::time::Instant::now();
    while !server
        .requests()
        .iter()
        .any(|request| request.target == "/started")
    {
        assert!(asked.elapsed() < TIMEOUT, "the page's script didn't start");
        if let Ok(msg) = next_message(&mut web_contents, &host_rx, Duration::from_millis(10)) {
            web_contents.on_renderer_message(&msg);
        }
    }
    let TestTab {
        contents, hosts, ..
    } = &mut web_contents;
    let ending = contents.shutdown(hosts);
    let (ended, ends) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || ended.send(ending.join()));
    assert_eq!(ends.recv_timeout(TIMEOUT), Ok(true), "stopped and ended");
}

/// Cross-process URL limit (2 MiB):
/// - Same-document `location.hash` > 2 MiB stays intact inside the renderer
///   while the browser receives `about:blank#blocked`, preserves the frame's
///   URL without killing the renderer, and keeps `document.cookie` working.
/// - `fetch()` with a > 2 MiB URL rejects cleanly locally without hitting the
///   server.
/// - A browser-initiated navigation above 2 MiB commits an `InvalidUrl` error
///   page (`about:blank#blocked`) cleanly.
/// - A real `about:blank` document setting `#blocked` still commits
///   `about:blank#blocked` rather than treating it as omitted.
#[test]
fn oversized_url_limits_across_browser_and_same_document() {
    fn wait_for<T>(
        web_contents: &mut TestTab,
        host_rx: &Receiver<ContentsEvent>,
        mut wanted: impl FnMut(&RendererHostMsg) -> Option<T>,
    ) -> T {
        let deadline = std::time::Instant::now() + TIMEOUT;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            let msg = next_message(web_contents, host_rx, remaining).expect("renderer answers");
            web_contents.on_renderer_message(&msg);
            if let Some(found) = wanted(&msg) {
                return found;
            }
        }
    }

    let page = format!(
        r#"<!doctype html><title>start</title><script>
(async () => {{
  const big = 'a'.repeat(3 * 1024 * 1024);
  location.hash = big;
  const hashLen = location.hash.length;
  document.cookie = 'kept=yes';
  const cookie = document.cookie;
  let fetchRejected = false;
  try {{
    await fetch('/oversized?' + 'b'.repeat({}));
  }} catch (_) {{
    fetchRejected = true;
  }}
  document.title = hashLen + '|' + cookie + '|' + fetchRejected;
}})();
</script>"#,
        protocol::MAX_URL_BYTES
    );
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        ("/oversized", Route::ok("text/plain", "nope")),
    ]);
    let (mut web_contents, host_rx) = tab();
    let base_url = server.url("/");
    web_contents.navigate(base_url.clone());

    let done_title = wait_for(&mut web_contents, &host_rx, |msg| match msg {
        RendererHostMsg::UpdateTitle(t) if t != "start" => Some(t.clone()),
        _ => None,
    });
    let expected_hash_len = 3 * 1024 * 1024 + 1;
    assert_eq!(done_title, format!("{expected_hash_len}|kept=yes|true"));
    assert!(
        !web_contents.is_crashed(),
        "oversized same-document URL must not kill renderer"
    );
    assert_eq!(
        web_contents.last_committed_url(),
        Some(base_url.as_str()),
        "browser keeps the existing frame URL when same-document URL exceeds 2 MiB"
    );
    assert_eq!(
        web_contents.visible_url(),
        Some(base_url.as_str()),
        "visible_url stays on the kept URL"
    );
    assert!(
        !server
            .requests()
            .iter()
            .any(|r| r.target.starts_with("/oversized")),
        "oversized fetch URL must be rejected before reaching the server"
    );

    // Browser-initiated navigation exceeding 2 MiB commits an InvalidUrl error page.
    let too_long_nav = format!("{}?{}", base_url, "z".repeat(protocol::MAX_URL_BYTES));
    web_contents.navigate(too_long_nav);
    let committed_url = wait_for(&mut web_contents, &host_rx, |msg| match msg {
        RendererHostMsg::DidCommitNavigation { url, .. } => Some(url.as_str().to_owned()),
        _ => None,
    });
    assert_eq!(committed_url, protocol::BLOCKED_URL);
    assert!(!web_contents.is_crashed());

    // Genuine `about:blank` setting `#blocked` updates its URL to `about:blank#blocked`.
    web_contents.navigate("about:blank");
    wait_for(&mut web_contents, &host_rx, |msg| match msg {
        RendererHostMsg::DidCommitNavigation { url, .. } if url.as_str() == "about:blank" => {
            Some(())
        }
        _ => None,
    });
    let main = web_contents.frame_tree().root_local_token();
    web_contents.on_renderer_message(&RendererHostMsg::DidCommitSameDocumentNavigation {
        frame: main,
        url: protocol::blocked_url(),
        replace: false,
        state: None,
        blobs: protocol::BoundedHistoryBlobs::new(),
        resolved_blobs_token: None,
        navigation_id: None,
    });
    assert!(!web_contents.is_crashed());
    assert_eq!(
        web_contents.last_committed_url(),
        Some(protocol::BLOCKED_URL)
    );

    web_contents.shutdown();
}

/// Renderer truncates `document.title` to 4,096 UTF-16 code units (without
/// splitting a surrogate pair) BEFORE deduplicating against the previously
/// sent title, while keeping the full title readable in the DOM.
#[test]
fn document_title_truncates_utf16_before_dedup_and_preserves_dom_getter() {
    let page = r#"<!DOCTYPE html>
<script>
const prefix = 'a'.repeat(4095);
// 4095 ASCII + 1 non-BMP emoji (2 UTF-16 units) = 4097 UTF-16 units -> truncates to 4095 'a's.
document.title = prefix + '\u{1F600}' + 'first';
onload = () => {
  // Mutating characters past the 4096 UTF-16 cap must not resend UpdateTitle,
  // while DOM `document.title` still observes the full updated string.
  setTimeout(() => {
    document.title = prefix + '\u{1F600}' + 'second-longer';
    const observed = document.title.length;
    setTimeout(() => {
      document.title = 'done:' + observed;
    }, 50);
  }, 50);
};
</script>"#;
    let server = server(&[("/", Route::ok("text/html", page))]);
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate(server.url("/"));
    let mut received = Vec::new();
    loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        web_contents.on_renderer_message(&msg);
        if let RendererHostMsg::UpdateTitle(title) = msg {
            let done = title.starts_with("done:");
            received.push(title.into_inner());
            if done {
                break;
            }
        }
    }
    assert!(!web_contents.is_crashed());
    // Exactly two non-empty titles: the truncated 4,095-'a' prefix (sent ONCE,
    // NOT resent when the tail changed) and the final sentinel carrying the
    // full DOM length (4095 + 2 + 13 = 4110).
    let non_empty: Vec<&str> = received
        .iter()
        .map(String::as_str)
        .filter(|s| !s.is_empty())
        .collect();
    assert_eq!(
        non_empty.len(),
        2,
        "unexpected UpdateTitle list: {non_empty:?}"
    );
    assert_eq!(non_empty[0].len(), 4095);
    assert!(non_empty[0].bytes().all(|b| b == b'a'));
    assert_eq!(non_empty[1], "done:4110");
    web_contents.shutdown();
}

/// Cross-document navigation resets the per-document `pushState`/`replaceState`
/// rate limiter, and pruning at 50 entries synchronizes `SetHistoryOffsetAndLength`
/// back to the renderer.
#[test]
fn session_history_pruning_syncs_and_cross_document_navigation_resets_rate_limit() {
    let page1 = r#"<!DOCTYPE html>
<script>
for (let i = 0; i < 210; i++) history.pushState(i, '', '?p1=' + i);
document.title = `p1:${history.length}:${location.search}`;
</script>"#;
    let page2 = r#"<!DOCTYPE html>
<script>
history.pushState('fresh', '', '?p2=ok');
document.title = `p2:${history.length}:${location.search}:${history.state}`;
</script>"#;
    let server = server(&[
        ("/p1", Route::ok("text/html", page1)),
        ("/p2", Route::ok("text/html", page2)),
    ]);
    let (mut web_contents, host_rx) = tab();
    let wait_title = |web_contents: &mut TestTab, prefix: &str| loop {
        let msg = next_message(web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        web_contents.on_renderer_message(&msg);
        if let RendererHostMsg::UpdateTitle(t) = msg
            && t.starts_with(prefix)
        {
            return t.into_inner();
        }
    };
    web_contents.navigate(server.url("/p1"));
    let t1 = wait_title(&mut web_contents, "p1:");
    assert_eq!(t1, "p1:50:?p1=199");
    assert_eq!(
        web_contents.controller().entry_count(),
        browser::MAX_SESSION_HISTORY_ENTRIES
    );
    assert_eq!(
        web_contents.controller().current_index(),
        Some(browser::MAX_SESSION_HISTORY_ENTRIES - 1)
    );

    web_contents.navigate(server.url("/p2"));
    let t2 = wait_title(&mut web_contents, "p2:");
    assert_eq!(t2, "p2:50:?p2=ok:fresh");
    assert_eq!(
        web_contents.controller().entry_count(),
        browser::MAX_SESSION_HISTORY_ENTRIES
    );
    web_contents.shutdown();
}

/// Oversized `window.name` and `<iframe name>` (> 64 KiB) keep the full value
/// locally while mapping cross-process names to `""`. (That repeated
/// oversized assignments send one `""` is the renderer's to test: the
/// browser forwards only a frame's newest name behind the one on the way.)
#[test]
fn oversized_window_name_and_iframe_name_cap_at_64kib_and_preserve_local_read() {
    let page = r#"<!DOCTYPE html>
<body>
<script>
window.name = 'init';
const big1 = 'x'.repeat(70000);
const big2 = 'y'.repeat(70000);
window.name = big1;
const localLen = window.name.length;
window.name = big2;
const f = document.createElement('iframe');
f.name = 'z'.repeat(70000);
f.srcdoc = '<title>loaded</title><p>ok</p>';
f.onload = () => {
  document.title = `done:${localLen}:${f.contentDocument.body.textContent}`;
};
document.body.append(f);
</script>
</body>"#;
    let server = server(&[("/", Route::ok("text/html", page))]);
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate(server.url("/"));
    let mut name_updates = Vec::new();
    let mut created_child_names = Vec::new();
    let title = loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        match &msg {
            RendererHostMsg::DidChangeName { name, .. } => {
                name_updates.push(name.as_str().to_owned());
            }
            RendererHostMsg::DidCreateChildFrame { name, .. } => {
                created_child_names.push(name.as_str().to_owned());
            }
            _ => {}
        }
        web_contents.on_renderer_message(&msg);
        if let RendererHostMsg::UpdateTitle(t) = msg
            && t.starts_with("done:")
        {
            break t.into_inner();
        }
    };
    assert_eq!(title, "done:70000:ok");
    // `""` is forwarded on its own, or set as `"init"` is routed when it
    // came before that: which, the threads' timing decides.
    let updates: Vec<&str> = name_updates.iter().map(String::as_str).collect();
    assert!(
        matches!(updates.as_slice(), ["init"] | ["init", ""]),
        "{updates:?}"
    );
    assert_eq!(created_child_names, vec![""]);
    let tree = web_contents.frame_tree();
    assert_eq!(tree.name(tree.root()), Some(""));
    let child = tree.children(tree.root())[0];
    assert_eq!(tree.name(child), Some(""));
    assert!(!web_contents.is_crashed());
    web_contents.shutdown();
}

/// Normal `<iframe src>` sends zero `DidChangeSrcDoc` messages, an `<iframe srcdoc>`
/// exceeding 16 MiB clears any prior `srcdoc` and commits an empty same-origin
/// `about:srcdoc`, and exceeding the 64 MiB per-tab `srcdoc` budget likewise
/// commits an empty same-origin `about:srcdoc` without ending the renderer.
#[test]
fn oversized_srcdoc_and_tab_budget_commit_empty_same_origin_document() {
    let page = format!(
        r#"<!DOCTYPE html>
<body>
<script>
const results = [];
let plainLoaded = false;
const plain = document.createElement('iframe');
plain.src = '/sub';
plain.onload = () => {{ plainLoaded = true; }};
document.body.append(plain);

const big = document.createElement('iframe');
big.srcdoc = '<p>prior</p>';
let step = 0;
big.onload = () => {{
  if (step === 0) {{
    step = 1;
    results.push('first:' + big.contentDocument.body.textContent);
    big.srcdoc = '<!--' + 'a'.repeat({over_inner}) + '-->';
  }} else if (step === 1) {{
    step = 2;
    results.push('over:' + big.contentDocument.URL + ':' + (big.contentWindow.origin === window.origin) + ':' + big.contentDocument.body.textContent.length);
    const chunk = '<!--' + 'b'.repeat({chunk_inner}) + '-->';
    let remaining = 5;
    for (let i = 0; i < 5; i++) {{
      const f = document.createElement('iframe');
      f.srcdoc = i < 4 ? chunk : '<p>fifth</p>';
      f.onload = () => {{
        if (i === 4) {{
          results.push('fifth:' + f.contentDocument.URL + ':' + (f.contentWindow.origin === window.origin) + ':' + f.contentDocument.body.textContent.length);
        }}
        remaining--;
        if (remaining === 0) {{
          document.title = 'done:' + plainLoaded + ':' + results.join('|');
        }}
      }};
      document.body.append(f);
    }}
  }}
}};
document.body.append(big);
</script>
</body>"#,
        over_inner = protocol::MAX_SRCDOC_BYTES + 1 - 7,
        chunk_inner = protocol::MAX_SRCDOC_BYTES - 7,
    );
    let server = server(&[
        ("/", Route::ok("text/html", page)),
        ("/sub", Route::ok("text/html", "<p>sub</p>")),
    ]);
    let (mut web_contents, host_rx) = tab();
    web_contents.navigate(server.url("/"));
    let mut srcdoc_frames = Vec::new();
    let mut plain_child = None;
    let title = loop {
        let msg = next_message(&mut web_contents, &host_rx, TIMEOUT).expect("renderer answers");
        match &msg {
            RendererHostMsg::DidCreateChildFrame { frame, .. } if plain_child.is_none() => {
                plain_child = Some(protocol::FrameToken::Local(*frame));
            }
            RendererHostMsg::DidChangeSrcDoc { frame, .. } => {
                srcdoc_frames.push(*frame);
            }
            _ => {}
        }
        web_contents.on_renderer_message(&msg);
        if let RendererHostMsg::UpdateTitle(t) = msg
            && t.starts_with("done:")
        {
            break t.into_inner();
        }
    };
    assert_eq!(
        title,
        "done:true:first:prior|over:about:srcdoc:true:0|fifth:about:srcdoc:true:0"
    );
    assert!(
        !srcdoc_frames.contains(&plain_child.expect("plain iframe created")),
        "plain <iframe src> must not emit DidChangeSrcDoc"
    );
    assert_eq!(
        web_contents.frame_tree().total_srcdoc_bytes(),
        browser::MAX_TAB_SRCDOC_BYTES
    );
    assert!(!web_contents.is_crashed());
    web_contents.shutdown();
}

#[test]
fn history_scroll_restoration_same_doc_cross_doc_reload_and_manual_e2e() {
    let page_a = r#"<!doctype html>
<style>body { margin: 0; width: 2000px; height: 3000px; }</style>
<div style="height: 900px"></div>
<div id="frag" style="height: 200px">frag</div>
<script>
const log = [];
window.addEventListener('popstate', () => {
  log.push('pop:' + location.hash + ':' + Math.round(scrollX) + ',' + Math.round(scrollY));
});
window.addEventListener('hashchange', () => {
  log.push('hash:' + location.hash + ':' + Math.round(scrollX) + ',' + Math.round(scrollY));
  if (location.hash === '#1') {
    document.title = 'same-doc:' + log.join('|');
  }
});
window.addEventListener('load', () => {
  const step = sessionStorage.getItem('step') || 'init';
  if (step === 'init') {
    history.pushState('s1', '', '#1');
    scrollTo(30, 120);
    history.pushState('s2', '', '#2');
    scrollTo(60, 240);
    setTimeout(() => history.back(), 0);
  } else if (step === 'reloaded') {
    document.title = 'reloaded:' + Math.round(scrollX) + ',' + Math.round(scrollY);
  } else if (step === 'backed') {
    document.title = 'backed:' + Math.round(scrollX) + ',' + Math.round(scrollY);
  } else if (step === 'manual-backed') {
    document.title = 'manual:' + history.scrollRestoration + ':' + Math.round(scrollX) + ',' + Math.round(scrollY);
  }
});
</script>"#;

    let page_b = r#"<!doctype html>
<script>
window.addEventListener('load', () => {
  document.title = 'on-b';
});
</script>"#;

    let srv = server(&[
        ("/a", Route::ok("text/html", page_a)),
        ("/b", Route::ok("text/html", page_b)),
    ]);
    let (mut web_contents, host_rx) = tab();
    let wait_title = |wc: &mut TestTab, rx: &_, prefix: &str| -> String {
        let mut seen = Vec::new();
        loop {
            let msg = next_message(wc, rx, TIMEOUT)
                .unwrap_or_else(|e| panic!("renderer answers for {prefix}: {e}; seen={seen:?}"));
            wc.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(t) = msg {
                if t.starts_with(prefix) {
                    return t.into_inner();
                }
                seen.push(t.into_inner());
            }
        }
    };

    // 1. Same-document traversal: popstate sees old scroll (60, 240), hashchange sees restored (30, 120).
    web_contents.navigate(srv.url("/a"));
    let same_doc = wait_title(&mut web_contents, &host_rx, "same-doc:");
    assert_eq!(same_doc, "same-doc:pop:#1:60,240|hash:#1:30,120");

    // 2. Reload restores (30, 120).
    let reload_page = r#"<!doctype html>
<style>body { margin: 0; width: 2000px; height: 3000px; }</style>
<div style="height: 900px"></div>
<div id="frag" style="height: 200px">frag</div>
<script>
window.addEventListener('load', () => {
  const phase = sessionStorage.getItem('phase') || 'first';
  if (phase === 'first') {
    sessionStorage.setItem('phase', 'reloaded');
    scrollTo(45, 420);
    location.reload();
  } else if (phase === 'reloaded') {
    sessionStorage.setItem('phase', 'cross');
    document.title = 'reload-ok:' + Math.round(scrollX) + ',' + Math.round(scrollY);
    setTimeout(() => { location.href = '/b'; }, 0);
  } else if (phase === 'cross') {
    document.title = 'back-ok:' + Math.round(scrollX) + ',' + Math.round(scrollY);
  }
});
</script>"#;
    let manual_page = r#"<!doctype html>
<style>body { margin: 0; width: 2000px; height: 3000px; }</style>
<div style="height: 900px"></div>
<div id="frag" style="height: 200px">frag</div>
<script>
window.addEventListener('load', () => {
  const m = sessionStorage.getItem('manual-phase') || 'first';
  if (m === 'first') {
    sessionStorage.setItem('manual-phase', 'back');
    history.scrollRestoration = 'manual';
    setTimeout(() => { location.href = '/b'; }, 0);
  } else {
    requestAnimationFrame(() => {
      document.title = 'manual-ok:' + history.scrollRestoration + ':' + Math.round(scrollX) + ',' + Math.round(scrollY);
    });
  }
});
</script>"#;
    let srv2 = server(&[
        ("/reload", Route::ok("text/html", reload_page)),
        ("/manual", Route::ok("text/html", manual_page)),
        ("/b", Route::ok("text/html", page_b)),
    ]);

    web_contents.navigate(srv2.url("/reload"));
    let reloaded = wait_title(&mut web_contents, &host_rx, "reload-ok:");
    assert_eq!(reloaded, "reload-ok:45,420");
    let _ = wait_title(&mut web_contents, &host_rx, "on-b");

    // 3. Cross-document Back restores (45, 420).
    assert!(web_contents.go_back());
    let backed = wait_title(&mut web_contents, &host_rx, "back-ok:");
    assert_eq!(backed, "back-ok:45,420");

    // 4. Cross-document Back with history.scrollRestoration = 'manual' suppresses #frag scroll.
    web_contents.navigate(srv2.url("/manual#frag"));
    let _ = wait_title(&mut web_contents, &host_rx, "on-b");
    assert!(web_contents.go_back());
    let manual = wait_title(&mut web_contents, &host_rx, "manual-ok:");
    assert_eq!(manual, "manual-ok:manual:0,0");

    assert!(!web_contents.is_crashed());
    web_contents.shutdown();
}

#[test]
fn history_scroll_restoration_popstate_manual_subframe_and_cross_site_sync_e2e() {
    let popstate_manual_page = r#"<!doctype html>
<style>body { margin: 0; width: 2000px; height: 3000px; }</style>
<script>
const log = [];
window.addEventListener('popstate', () => {
  log.push('pop:' + Math.round(scrollY));
  history.scrollRestoration = 'manual';
});
window.addEventListener('hashchange', () => {
  log.push('hash:' + history.scrollRestoration + ':' + Math.round(scrollY));
  document.title = 'pop-manual:' + log.join('|');
});
window.addEventListener('load', () => {
  history.pushState('a', '', '#a');
  scrollTo(0, 150);
  history.pushState('b', '', '#b');
  scrollTo(0, 400);
  setTimeout(() => history.back(), 0);
});
</script>"#;

    let child_page = r#"<!doctype html>
<style>body { margin: 0; height: 1500px; }</style>
<script>
window.addEventListener('load', () => {
  const phase = sessionStorage.getItem('sub') || 'init';
  if (phase === 'init') {
    sessionStorage.setItem('sub', 'nav');
    scrollTo(0, 260);
    setTimeout(() => { location.href = '/child-b'; }, 0);
  } else {
    parent.postMessage('child-back:' + Math.round(scrollY), '*');
  }
});
</script>"#;

    let child_b = r#"<!doctype html>
<script>
window.addEventListener('load', () => {
  parent.postMessage('child-on-b', '*');
});
</script>"#;

    let host_page = r#"<!doctype html>
<style>iframe { width: 200px; height: 200px; }</style>
<iframe src="/child-a"></iframe>
<script>
window.addEventListener('message', (e) => {
  if (e.data === 'child-on-b') {
    history.back();
  } else if (typeof e.data === 'string' && e.data.startsWith('child-back:')) {
    document.title = e.data;
  }
});
</script>"#;

    // Cross-site test using browser-initiated navigate() after the 500ms
    // throttled SyncScrollState timer flushes UpdateState to Browser.
    let throttled_page = r#"<!doctype html>
<style>body { margin: 0; height: 2500px; }</style>
<script>
window.addEventListener('load', () => {
  const phase = sessionStorage.getItem('xsite') || 'first';
  if (phase === 'first') {
    sessionStorage.setItem('xsite', 'back');
    scrollTo(0, 380);
    setTimeout(() => { document.title = 'throttled-ready'; }, 650);
  } else {
    document.title = 'xsite-back:' + Math.round(scrollY);
  }
});
</script>"#;

    let remote_page = r#"<!doctype html>
<script>
window.addEventListener('load', () => { document.title = 'remote-loaded'; });
</script>"#;

    let srv_a = server(&[
        ("/pop-manual", Route::ok("text/html", popstate_manual_page)),
        ("/host", Route::ok("text/html", host_page)),
        ("/child-a", Route::ok("text/html", child_page)),
        ("/child-b", Route::ok("text/html", child_b)),
        ("/throttled", Route::ok("text/html", throttled_page)),
    ]);
    let srv_b = server(&[("/remote", Route::ok("text/html", remote_page))]);

    let (mut web_contents, host_rx) = tab();
    let wait_title = |wc: &mut TestTab, rx: &_, prefix: &str| -> String {
        let mut seen = Vec::new();
        loop {
            let msg = next_message(wc, rx, TIMEOUT)
                .unwrap_or_else(|e| panic!("renderer answers for {prefix}: {e}; seen={seen:?}"));
            wc.on_renderer_message(&msg);
            if let RendererHostMsg::UpdateTitle(t) = msg {
                if t.starts_with(prefix) {
                    return t.into_inner();
                }
                seen.push(t.into_inner());
            }
        }
    };

    // 1. popstate flipping history.scrollRestoration = 'manual' suppresses restoration.
    web_contents.navigate(srv_a.url("/pop-manual"));
    let pop_manual = wait_title(&mut web_contents, &host_rx, "pop-manual:");
    assert_eq!(pop_manual, "pop-manual:pop:400|hash:manual:400");

    // 2. Subframe history traversal restores the iframe's viewport scroll offset.
    web_contents.navigate(srv_a.url("/host"));
    let child_back = wait_title(&mut web_contents, &host_rx, "child-back:");
    assert_eq!(child_back, "child-back:260");

    // 3. Cross-site browser-initiated navigate() after 500ms throttled sync, then go_back().
    web_contents.navigate(srv_a.url("/throttled"));
    let _ = wait_title(&mut web_contents, &host_rx, "throttled-ready");
    let remote_url = srv_b.url("/remote").replace("127.0.0.1", "localhost");
    web_contents.navigate(remote_url);
    let _ = wait_title(&mut web_contents, &host_rx, "remote-loaded");
    assert!(web_contents.go_back());
    let xsite_back = wait_title(&mut web_contents, &host_rx, "xsite-back:");
    assert_eq!(xsite_back, "xsite-back:380");

    assert!(!web_contents.is_crashed());
    web_contents.shutdown();
}
