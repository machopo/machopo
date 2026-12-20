//! End-to-end tests for multiple `LocalRootWidget`s sharing one
//! `RenderProcessHost`, in both in-process (`RendererLauncher::InProcess`) and
//! real multi-process (`RendererLauncher::Process`) modes:
//!
//! 1. Two `WebContents` sharing one `BrowsingInstanceId`, `SiteInfo`, and
//!    `RenderProcessHost`: independent rendering to distinct `FrameSinkId`s,
//!    independent titles / input / `localStorage` / `fetch()` cancellation,
//!    closing the launching tab first leaves the remaining tab fully working,
//!    and clean shutdown with no renderer-thread panic.
//! 2. DevTools isolation & IO-thread `DestroyLocalRoot` breakpoint unblock:
//!    DOM change isolation across tabs, `DevToolsWants` union when one tab
//!    disables `DOM`, and closing a tab paused at `debugger;` unblocks the
//!    main thread without disrupting the sibling tab's DevTools session.
//! 3. Hidden tab `DidFinishLoad` without VSync, and leaving & rejoining a
//!    shared host with a fresh `LocalFrameToken`.
//! 4. Crash (`about:crash`) on a shared multi-process renderer notifies both
//!    tabs and allows recovery.
//! 5. Single `RenderProcessHost` hosting two `LocalRootWidget`s under one
//!    `PageToken` (`is_main_frame: true` and `is_main_frame: false`):
//!    independent commits and painting to distinct `FrameSinkId`s, and
//!    destroying one leaves the other unaffected.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use browser::{
    BrowsingInstanceId, ContentsEvent, LocalRootInit, RenderProcessHost, RenderProcessHosts,
    RendererFlags, RendererLauncher, Route as HostRoute, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::Size;
use net::test_server::Route;
use protocol::input::{InputEvent, Modifiers, MouseButton};
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{
    FrameLoadType, HistoryEntryParams, RendererHostMsg, RendererMsg, Routed, VisualProperties,
};
use protocol::sandbox::SandboxFlags;
use protocol::viz::{
    CompositorFrame, CompositorFrameSinkClientMsg, CompositorFrameSinkMsg, FrameSinkClient,
    FrameSinkId, LocalSurfaceId, Mailbox, Material, VizHostMsg, VizMsg,
};
use protocol::{DevToolsFrameToken, LocalFrameToken, PageToken, TabId};
use serde_json::{Value, json};
use viz::BeginFrameSource;

use crate::navigation::{SCRIPT_ENGINES, TIMEOUT, in_memory, server};
use crate::renderer_process::as_a_process;

fn in_process_launcher() -> RendererLauncher {
    RendererLauncher::InProcess(SCRIPT_ENGINES)
}

fn default_flags() -> RendererFlags {
    RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        wait_for_all_pipeline_stages_before_draw: true,
        automation: true,
        user_agent: browser::user_agent(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: browser::ParserBudget::default(),
        new_content_rendering_delay: Duration::ZERO,
    }
}

/// A shared image's center pixel, if it has one.
fn center_rgba(pixels: protocol::RegionBuffer) -> Option<[u8; 4]> {
    let pixels = protocol::SharedBuffer::from(pixels);
    let mid = ((pixels.len() / 4) / 2) * 4;
    let mut rgba = [0; 4];
    pixels.copy_to(mid, &mut rgba).then_some(rgba)
}

/// Samples a representative solid RGBA pixel from a submitted compositor frame
/// (either the center pixel of a rastered tile's shared image, among
/// `images`, its sink's by mailbox, or a `SolidColor` quad).
fn sample_frame_rgba(
    frame: &CompositorFrame,
    images: &HashMap<Mailbox, [u8; 4]>,
) -> Option<[u8; 4]> {
    for resource in &frame.resource_list {
        if let Some(&rgba) = images.get(&resource.shared_image.mailbox)
            && rgba[3] > 0
        {
            return Some(rgba);
        }
    }
    for pass in &frame.render_pass_list {
        for quad in &pass.quad_list {
            if let Material::SolidColor { color } = quad.material {
                return Some([color.r, color.g, color.b, color.a]);
            }
        }
    }
    None
}

/// Lightweight multi-sink Viz driver for shared-renderer tests.
struct MultiSinkViz {
    tx: Sender<VizMsg>,
    colors: Arc<Mutex<HashMap<FrameSinkId, [u8; 4]>>>,
    frame_counts: Arc<Mutex<HashMap<FrameSinkId, usize>>>,
    /// Each sink's client's end, to tell it what Viz would.
    clients: Arc<Mutex<HashMap<FrameSinkId, FrameSinkClient>>>,
    /// The shared images each sink's client has made and not destroyed.
    live: Arc<Mutex<HashMap<FrameSinkId, HashSet<Mailbox>>>>,
}

impl MultiSinkViz {
    /// Viz, which tells the browser by `told` what it refuses of a
    /// renderer process's.
    fn start(told: impl Fn(VizHostMsg) + Send + 'static) -> Self {
        let (tx, sent) = unbounded::<VizMsg>();
        let rx = crate::navigation::checked_by_viz(sent, told);
        let colors: Arc<Mutex<HashMap<FrameSinkId, [u8; 4]>>> = Arc::default();
        let frame_counts: Arc<Mutex<HashMap<FrameSinkId, usize>>> = Arc::default();
        let clients: Arc<Mutex<HashMap<FrameSinkId, FrameSinkClient>>> = Arc::default();
        let live: Arc<Mutex<HashMap<FrameSinkId, HashSet<Mailbox>>>> = Arc::default();
        let colors_bg = colors.clone();
        let counts_bg = frame_counts.clone();
        let clients_bg = clients.clone();
        let live_bg = live.clone();
        std::thread::spawn(move || {
            let mut begin_frames = BeginFrameSource::new();
            let mut images: HashMap<FrameSinkId, HashMap<Mailbox, [u8; 4]>> = HashMap::new();
            let mut frame_time = 0.0;
            loop {
                if begin_frames.wants_begin_frame() {
                    begin_frames.issue(frame_time);
                    frame_time += 1000.0 / 60.0;
                }
                match rx.recv() {
                    Ok(VizMsg::FrameSink(
                        sink,
                        CompositorFrameSinkMsg::CreateSharedImage {
                            mailbox, pixels, ..
                        },
                    )) => {
                        live_bg
                            .lock()
                            .unwrap()
                            .entry(sink)
                            .or_default()
                            .insert(mailbox);
                        if let Some(rgba) = center_rgba(pixels) {
                            images.entry(sink).or_default().insert(mailbox, rgba);
                        }
                    }
                    Ok(VizMsg::FrameSink(sink, msg)) => {
                        if let CompositorFrameSinkMsg::DestroySharedImage { mailbox } = &msg
                            && let Some(live) = live_bg.lock().unwrap().get_mut(&sink)
                        {
                            live.remove(mailbox);
                        }
                        if let CompositorFrameSinkMsg::SubmitCompositorFrame { frame, .. } = &msg {
                            let made = images.entry(sink).or_default();
                            if let Some(rgba) = sample_frame_rgba(frame, made) {
                                colors_bg.lock().unwrap().insert(sink, rgba);
                            }
                            *counts_bg.lock().unwrap().entry(sink).or_insert(0) += 1;
                        }
                        begin_frames.did_receive(sink, &msg);
                    }
                    Ok(VizMsg::InvalidateFrameSinkId(sink)) => begin_frames.remove_client(sink),
                    Ok(VizMsg::RegisterFrameSinkId(sink, _, client)) => {
                        clients_bg.lock().unwrap().insert(sink, client.clone());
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
        Self {
            tx,
            colors,
            frame_counts,
            clients,
            live,
        }
    }

    fn client(&self, sink: FrameSinkId) -> FrameSinkClient {
        self.clients.lock().unwrap()[&sink].clone()
    }

    fn live(&self, sink: FrameSinkId) -> HashSet<Mailbox> {
        self.live
            .lock()
            .unwrap()
            .get(&sink)
            .cloned()
            .unwrap_or_default()
    }

    fn color(&self, sink: FrameSinkId) -> Option<[u8; 4]> {
        self.colors.lock().unwrap().get(&sink).copied()
    }

    fn frames(&self, sink: FrameSinkId) -> usize {
        self.frame_counts
            .lock()
            .unwrap()
            .get(&sink)
            .copied()
            .unwrap_or(0)
    }
}

/// Multi-tab test browser sharing one `RenderProcessHosts`, one `Viz`, one
/// `StoragePartition`, and one event channel.
struct SharedBrowser {
    hosts: RenderProcessHosts,
    tabs: HashMap<TabId, WebContents>,
    events_tx: Sender<(Option<TabId>, ContentsEvent)>,
    events_rx: Receiver<(Option<TabId>, ContentsEvent)>,
    viz: MultiSinkViz,
    partition: browser::StoragePartition,
    launcher: RendererLauncher,
    next_tab: u32,
    devtools_events: Vec<(TabId, String, Value)>,
}

impl SharedBrowser {
    fn new(launcher: RendererLauncher) -> Self {
        let (events_tx, events_rx) = unbounded();
        let viz_host = events_tx.clone();
        Self {
            hosts: RenderProcessHosts::new(),
            tabs: HashMap::new(),
            events_tx,
            events_rx,
            viz: MultiSinkViz::start(move |msg| {
                if let Some(event) = browser::viz_host_event(msg) {
                    let _ = viz_host.send(event);
                }
            }),
            partition: in_memory(),
            launcher,
            next_tab: 100,
            devtools_events: Vec::new(),
        }
    }

    fn open_tab(&mut self, browsing_instance: BrowsingInstanceId, size: Size) -> TabId {
        let tab = TabId(self.next_tab);
        self.next_tab += 1;
        let tx = self.events_tx.clone();
        let mut contents = WebContents::new_in_browsing_instance(
            tab,
            &mut self.hosts,
            browsing_instance,
            default_flags(),
            self.launcher.clone(),
            self.viz.tx.clone(),
            self.partition.clone(),
            Box::new(move |tab_opt, event| {
                let _ = tx.send((tab_opt, event));
            }),
        )
        .expect("tab starts");
        let _ = self.viz.tx.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.frame_sink_process(),
            contents.frame_sink_client(),
        ));
        contents.resize(size, 1.0);
        self.tabs.insert(tab, contents);
        tab
    }

    /// Viz tells the browser `msg`, which the embedder posts to its UI
    /// thread (`browser::viz_host_event`).
    fn viz_tells_the_browser(&self, msg: VizHostMsg) {
        if let Some(event) = browser::viz_host_event(msg) {
            let _ = self.events_tx.send(event);
        }
    }

    fn tab(&self, tab: TabId) -> &WebContents {
        self.tabs.get(&tab).expect("tab exists")
    }

    fn tab_mut(&mut self, tab: TabId) -> &mut WebContents {
        self.tabs.get_mut(&tab).expect("tab exists")
    }

    fn navigate(&mut self, tab: TabId, url: impl Into<String>) {
        let contents = self.tabs.get_mut(&tab).expect("tab exists");
        contents.navigate(&mut self.hosts, url);
    }

    fn close_tab(&mut self, tab: TabId) -> bool {
        let mut contents = self.tabs.remove(&tab).expect("tab exists");
        contents.shutdown(&mut self.hosts).join()
    }

    /// Processes one event from `events_rx`, routing renderer messages through
    /// `RenderProcessHosts::route`, and returns every `(TabId, RendererHostMsg)`
    /// delivered.
    fn step(&mut self, timeout: Duration) -> Option<Vec<(TabId, RendererHostMsg)>> {
        let (event_tab, event) = self.events_rx.recv_timeout(timeout).ok()?;
        let mut delivered = Vec::new();
        match event {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => match self.hosts.route(renderer, local_root, &msg) {
                HostRoute::LocalRoot { tab, .. } => {
                    if let Some(contents) = self.tabs.get_mut(&tab)
                        && contents.is_current_renderer(renderer)
                    {
                        contents.on_renderer_message(&mut self.hosts, &msg);
                        if let RendererHostMsg::DevToolsMessage { session, message } = &msg
                            && let Ok(val) = serde_json::from_str::<Value>(message)
                        {
                            self.devtools_events.push((tab, session.clone(), val));
                        }
                        delivered.push((tab, msg));
                    }
                }
                route @ (HostRoute::Renderer(_) | HostRoute::EveryTab) => {
                    let tabs = match route {
                        HostRoute::Renderer(tabs) => tabs,
                        _ => self.tabs.keys().copied().collect(),
                    };
                    for tab in tabs {
                        if let Some(contents) = self.tabs.get_mut(&tab)
                            && contents.is_current_renderer(renderer)
                        {
                            contents.on_renderer_message(&mut self.hosts, &msg);
                            delivered.push((tab, msg.clone()));
                        }
                    }
                }
                HostRoute::Bad(tabs, reason) => {
                    for tab in tabs {
                        if let Some(contents) = self.tabs.get_mut(&tab)
                            && contents.is_current_renderer(renderer)
                        {
                            contents.received_bad_message(&mut self.hosts, reason);
                        }
                    }
                }
                HostRoute::Retired | HostRoute::Gone => {}
            },
            ContentsEvent::BadMessage { renderer, reason } => {
                let targets: Vec<TabId> = self
                    .tabs
                    .iter()
                    .filter(|(_, c)| c.is_current_renderer(renderer))
                    .map(|(&t, _)| t)
                    .collect();
                for tab in targets {
                    if let Some(contents) = self.tabs.get_mut(&tab) {
                        contents.received_bad_message(&mut self.hosts, reason);
                    }
                }
            }
            event => {
                if let Some(tab) = event_tab
                    && let Some(contents) = self.tabs.get_mut(&tab)
                {
                    contents.on_navigation_event(&mut self.hosts, event);
                }
            }
        }
        Some(delivered)
    }

    fn wait_for(&mut self, mut pred: impl FnMut(&mut Self, &[(TabId, RendererHostMsg)]) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let Some(delivered) = self.step(remaining.min(Duration::from_millis(50))) else {
                if pred(self, &[]) {
                    return;
                }
                continue;
            };
            if pred(self, &delivered) {
                return;
            }
        }
        panic!("timed out waiting for condition");
    }

    fn load_and_wait_finish(&mut self, tab: TabId, url: &str) {
        self.navigate(tab, url);
        let nav_id = self.tab(tab).latest_navigation_id();
        self.wait_for(|_, msgs| {
            msgs.iter().any(|(t, msg)| {
                *t == tab
                    && matches!(
                        msg,
                        RendererHostMsg::DidFinishLoad { navigation_id, .. }
                            if *navigation_id >= nav_id
                    )
            })
        });
    }

    fn wait_for_color(&mut self, tab: TabId, expected: [u8; 4]) {
        let sink = self.tab(tab).frame_sink_id();
        self.wait_for(|browser, _| browser.viz.color(sink) == Some(expected));
    }

    fn send_cdp(&mut self, tab: TabId, session: &str, id: i64, method: &str, params: Value) {
        let msg = json!({ "id": id, "method": method, "params": params }).to_string();
        self.tab_mut(tab)
            .devtools_message(session, msg, false)
            .expect("the command is sent");
    }

    fn wait_for_cdp_id(&mut self, tab: TabId, session: &str, id: i64) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(pos) = self.devtools_events.iter().position(|(t, s, v)| {
                *t == tab && s == session && v.get("id").and_then(Value::as_i64) == Some(id)
            }) {
                return self.devtools_events.remove(pos).2;
            }
            let _ = self.step(Duration::from_millis(50));
        }
        panic!("timed out waiting for CDP response id={id} on session {session}");
    }

    fn wait_for_cdp_method(&mut self, tab: TabId, session: &str, method: &str) -> Value {
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            if let Some(pos) = self.devtools_events.iter().position(|(t, s, v)| {
                *t == tab && s == session && v.get("method").and_then(Value::as_str) == Some(method)
            }) {
                return self.devtools_events.remove(pos).2;
            }
            let _ = self.step(Duration::from_millis(50));
        }
        panic!("timed out waiting for CDP event {method} on session {session}");
    }
}

fn run_two_tabs_share_process_and_paint(launcher: RendererLauncher, expect_child_pid: bool) {
    let srv = server(&[
        (
            "/red",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><style>html,body{margin:0;background:#ff0000;height:2000px}</style>
                   <title>Red</title>
                   <script>
                     localStorage.setItem('shared_key', 'from-red');
                     window.addEventListener('mousedown', () => { document.title = 'RedClicked'; });
                   </script>"#,
            ),
        ),
        (
            "/blue",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><style>html,body{margin:0;background:#0000ff;height:2000px}</style>
                   <title>Blue</title>
                   <script>
                     window.addEventListener('mousedown', () => { document.title = 'BlueClicked'; });
                     fetch('/slow-b').then(r => r.text()).then(t => {
                       document.title = 'Blue:' + t + ':' + localStorage.getItem('shared_key');
                     });
                   </script>"#,
            ),
        ),
        (
            "/red2",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><style>html,body{margin:0;background:#ffff00}</style><title>Red2</title>"#,
            ),
        ),
        (
            "/green",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><style>html,body{margin:0;background:#00ff00}</style><title>Green</title>"#,
            ),
        ),
        (
            "/slow-b",
            Route::ok("text/plain", "ok-b").with_delay(Duration::from_millis(500)),
        ),
    ]);

    let mut browser = SharedBrowser::new(launcher);
    let bi = BrowsingInstanceId::new();
    let tab_a = browser.open_tab(bi, Size::new(100, 80));
    let tab_b = browser.open_tab(bi, Size::new(120, 90));

    browser.load_and_wait_finish(tab_a, &srv.url("/red"));
    browser.load_and_wait_finish(tab_b, &srv.url("/blue"));

    // Both tabs share the exact same RenderProcessHost (and child OS PID in
    // multi-process mode), with distinct FrameSinkIds.
    assert_eq!(
        browser.tab(tab_a).renderer_id(),
        browser.tab(tab_b).renderer_id(),
        "same BrowsingInstance + SiteInfo must share one RenderProcessHost"
    );
    assert_ne!(
        browser.tab(tab_a).frame_sink_id(),
        browser.tab(tab_b).frame_sink_id()
    );
    if expect_child_pid {
        let pid_a = browser.tab(tab_a).renderer_pid(&browser.hosts);
        let pid_b = browser.tab(tab_b).renderer_pid(&browser.hosts);
        assert!(pid_a.is_some());
        assert_eq!(pid_a, pid_b);
        assert_ne!(pid_a, Some(std::process::id()));
    }

    // Independent painting onto distinct FrameSinkIds.
    browser.wait_for_color(tab_a, [255, 0, 0, 255]);
    browser.wait_for_color(tab_b, [0, 0, 255, 255]);

    // Independent titles & input routing: click tab_a only.
    assert_eq!(browser.tab(tab_a).title(), "Red");
    assert_eq!(browser.tab(tab_b).title(), "Blue");
    browser
        .tab_mut(tab_a)
        .forward_input_event(InputEvent::MouseDown {
            x: 20.0,
            y: 20.0,
            button: MouseButton::Left,
            buttons: 1,
            modifiers: Modifiers::default(),
            click_count: 1,
        });
    browser.wait_for(|b, _| b.tab(tab_a).title() == "RedClicked");
    assert_eq!(
        browser.tab(tab_b).title(),
        "Blue",
        "input to tab_a must not affect tab_b"
    );

    // Navigating tab_a must NOT cancel tab_b's in-flight fetch('/slow-b').
    browser.load_and_wait_finish(tab_a, &srv.url("/red2"));
    assert_eq!(browser.tab(tab_a).title(), "Red2");
    browser.wait_for_color(tab_a, [255, 255, 0, 255]);
    browser.wait_for(|b, _| b.tab(tab_b).title() == "Blue:ok-b:from-red");

    // Closing tab_a (the tab that originally launched the shared host) must
    // keep the host and IO forwarding alive for tab_b.
    assert!(browser.close_tab(tab_a));
    browser.load_and_wait_finish(tab_b, &srv.url("/green"));
    assert_eq!(browser.tab(tab_b).title(), "Green");
    browser.wait_for_color(tab_b, [0, 255, 0, 255]);

    // Closing the last tab shuts down the renderer cleanly without any thread panic.
    assert!(browser.close_tab(tab_b));
}

#[test]
fn two_tabs_share_one_process_and_paint_independently_in_process() {
    run_two_tabs_share_process_and_paint(in_process_launcher(), false);
}

#[test]
fn two_tabs_share_one_process_and_paint_independently_multi_process() {
    run_two_tabs_share_process_and_paint(as_a_process(), true);
}

/// What Viz tells of shared images it didn't make reaches the renderer
/// process: a context lost, which Viz tells each of its sinks, has each
/// local root let its images go and make them again, and a bad message
/// for any of its sinks ends it, in each tab it is in.
fn run_viz_tells_the_renderer_process_of_images_not_made(launcher: RendererLauncher) {
    // A dot: its tile has pixels, a shared image.
    let page = r#"<!DOCTYPE html><style>html,body{margin:0;background:#fff}</style>
        <div style="position:absolute;left:10px;top:10px;width:4px;height:4px;background:#000"></div>"#;
    let srv = server(&[("/dot", Route::ok("text/html", page))]);
    let mut browser = SharedBrowser::new(launcher);
    let bi = BrowsingInstanceId::new();
    let tab_a = browser.open_tab(bi, Size::new(100, 80));
    let tab_b = browser.open_tab(bi, Size::new(100, 80));
    browser.load_and_wait_finish(tab_a, &srv.url("/dot"));
    browser.load_and_wait_finish(tab_b, &srv.url("/dot"));
    assert_eq!(
        browser.tab(tab_a).renderer_id(),
        browser.tab(tab_b).renderer_id()
    );
    let sinks = [
        browser.tab(tab_a).frame_sink_id(),
        browser.tab(tab_b).frame_sink_id(),
    ];
    browser.wait_for(|b, _| sinks.iter().all(|&sink| !b.viz.live(sink).is_empty()));
    let before = sinks.map(|sink| browser.viz.live(sink));

    // Each by its own end, to its own local root.
    for (&sink, old) in sinks.iter().zip(&before) {
        browser
            .viz
            .client(sink)
            .send(CompositorFrameSinkClientMsg::ContextLost);
        browser.wait_for(|b, _| {
            let now = b.viz.live(sink);
            !now.is_empty() && now.is_disjoint(old)
        });
    }
    assert!(!browser.tab(tab_a).is_crashed());

    browser.viz_tells_the_browser(VizHostMsg::BadMessage(
        browser.tab(tab_b).renderer_id().child_process_id(),
        protocol::viz::FrameSinkBadMessage::SharedImagesPastLimit,
    ));
    browser.wait_for(|b, _| b.tab(tab_a).is_crashed() && b.tab(tab_b).is_crashed());
    assert!(browser.close_tab(tab_a));
    assert!(browser.close_tab(tab_b));
}

#[test]
fn viz_tells_the_renderer_process_of_images_not_made_in_process() {
    run_viz_tells_the_renderer_process_of_images_not_made(in_process_launcher());
}

#[test]
fn viz_tells_the_renderer_process_of_images_not_made_multi_process() {
    run_viz_tells_the_renderer_process_of_images_not_made(as_a_process());
}

fn run_devtools_isolation_and_breakpoint_destroy(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/a",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><title>A</title><div id="a">hello-a</div>"#,
            ),
        ),
        (
            "/b",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><title>B</title><div id="b">hello-b</div>"#,
            ),
        ),
    ]);

    let mut browser = SharedBrowser::new(launcher);
    let bi = BrowsingInstanceId::new();
    let tab_a = browser.open_tab(bi, Size::new(100, 80));
    let tab_b = browser.open_tab(bi, Size::new(100, 80));

    browser.load_and_wait_finish(tab_a, &srv.url("/a"));
    browser.load_and_wait_finish(tab_b, &srv.url("/b"));
    assert_eq!(
        browser.tab(tab_a).renderer_id(),
        browser.tab(tab_b).renderer_id()
    );

    browser.tab_mut(tab_a).devtools_attach("sa");
    browser.tab_mut(tab_b).devtools_attach("sb");

    // Enable DOM + Debugger + Runtime on both tabs.
    for (tab, session) in [(tab_a, "sa"), (tab_b, "sb")] {
        browser.send_cdp(tab, session, 1, "DOM.enable", json!({}));
        browser.wait_for_cdp_id(tab, session, 1);
        browser.send_cdp(tab, session, 2, "DOM.getDocument", json!({ "depth": -1 }));
        browser.wait_for_cdp_id(tab, session, 2);
        browser.send_cdp(tab, session, 3, "Debugger.enable", json!({}));
        browser.wait_for_cdp_id(tab, session, 3);
        browser.send_cdp(tab, session, 4, "Runtime.enable", json!({}));
        browser.wait_for_cdp_id(tab, session, 4);
    }
    browser.devtools_events.clear();

    // Mutate tab_a's DOM: sa receives a DOM event, sb receives none.
    browser.send_cdp(
        tab_a,
        "sa",
        10,
        "Runtime.evaluate",
        json!({ "expression": "document.body.appendChild(document.createElement('p'))" }),
    );
    browser.wait_for_cdp_id(tab_a, "sa", 10);
    browser.wait_for_cdp_method(tab_a, "sa", "DOM.childNodeInserted");
    assert!(
        !browser.devtools_events.iter().any(|(t, s, v)| {
            *t == tab_b
                && s == "sb"
                && v.get("method")
                    .and_then(Value::as_str)
                    .is_some_and(|m| m.starts_with("DOM."))
        }),
        "tab_a's DOM mutation must not emit DOM events to tab_b"
    );

    // Disable DOM on tab_a; DevToolsWants union must keep DOM change tracking
    // enabled for tab_b.
    browser.send_cdp(tab_a, "sa", 11, "DOM.disable", json!({}));
    browser.wait_for_cdp_id(tab_a, "sa", 11);
    browser.devtools_events.clear();

    browser.send_cdp(
        tab_b,
        "sb",
        12,
        "Runtime.evaluate",
        json!({ "expression": "document.body.appendChild(document.createElement('span'))" }),
    );
    browser.wait_for_cdp_id(tab_b, "sb", 12);
    browser.wait_for_cdp_method(tab_b, "sb", "DOM.childNodeInserted");

    // Pause tab_a at a `debugger;` statement, then close tab_a while paused.
    // IO-thread DestroyLocalRoot must synthetically detach sa to unblock the
    // pause without disturbing sb.
    browser.send_cdp(
        tab_a,
        "sa",
        20,
        "Runtime.evaluate",
        json!({ "expression": "setTimeout(() => { debugger; }, 0)" }),
    );
    browser.wait_for_cdp_id(tab_a, "sa", 20);
    browser.wait_for_cdp_method(tab_a, "sa", "Debugger.paused");

    assert!(browser.close_tab(tab_a));

    // tab_b's session sb must remain live and responsive immediately after.
    browser.send_cdp(
        tab_b,
        "sb",
        21,
        "Runtime.evaluate",
        json!({ "expression": "21 + 21" }),
    );
    let reply = browser.wait_for_cdp_id(tab_b, "sb", 21);
    assert_eq!(reply["result"]["result"]["value"], json!(42));

    assert!(browser.close_tab(tab_b));
}

#[test]
fn shared_process_devtools_breakpoint_detach_and_dom_isolation_in_process() {
    run_devtools_isolation_and_breakpoint_destroy(in_process_launcher());
}

#[test]
fn shared_process_devtools_breakpoint_detach_and_dom_isolation_multi_process() {
    run_devtools_isolation_and_breakpoint_destroy(as_a_process());
}

fn run_hidden_tab_load_and_rejoin(launcher: RendererLauncher) {
    let srv1 = server(&[
        (
            "/a",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><style>html,body{margin:0;background:#ff0000}</style><title>A1</title>"#,
            ),
        ),
        (
            "/b",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><style>html,body{margin:0;background:#00ff00}</style><title>B1</title>"#,
            ),
        ),
        (
            "/b2",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html><style>html,body{margin:0;background:#0000ff}</style><title>B2</title>"#,
            ),
        ),
    ]);
    // Distinct origin (different port/host? Wait: SiteInfo keys on scheme +
    // eTLD+1, and 127.0.0.1 vs localhost are different sites!). Let's use
    // `data:` (opaque origin) to leave srv1's site cleanly!

    let mut browser = SharedBrowser::new(launcher);
    let bi = BrowsingInstanceId::new();
    let tab_a = browser.open_tab(bi, Size::new(100, 80));
    let tab_b = browser.open_tab(bi, Size::new(100, 80));

    browser.load_and_wait_finish(tab_a, &srv1.url("/a"));
    let host_1 = browser.tab(tab_a).renderer_id();

    // Hide tab_b before navigating it onto the shared host: it must still emit
    // DidFinishLoad without waiting for a VSync frame.
    browser.tab_mut(tab_b).was_hidden();
    browser.load_and_wait_finish(tab_b, &srv1.url("/b"));
    assert_eq!(browser.tab(tab_b).renderer_id(), host_1);
    assert_eq!(browser.tab(tab_b).title(), "B1");

    // Navigate tab_b away to an opaque-origin data: URL (swaps off host_1,
    // retiring its old LocalFrameToken), then show it and navigate BACK to
    // srv1: it must rejoin host_1 with a fresh LocalFrameToken and paint cleanly.
    browser.tab_mut(tab_b).was_shown();
    browser.load_and_wait_finish(tab_b, "data:text/html,<title>Away</title>away");
    assert_ne!(browser.tab(tab_b).renderer_id(), host_1);
    assert_eq!(browser.tab(tab_b).title(), "Away");

    // The page navigates back itself: a navigation the browser starts to
    // another site takes the tab to a browsing instance of its own (as
    // Chrome's address bar does), away from host_1.
    browser.tab_mut(tab_b).devtools_attach("back");
    let b2 = srv1.url("/b2");
    browser.send_cdp(
        tab_b,
        "back",
        1,
        "Runtime.evaluate",
        json!({ "expression": format!("location.href = '{b2}'") }),
    );
    browser.wait_for(|browser, msgs| {
        browser.tab(tab_b).title() == "B2"
            && msgs
                .iter()
                .any(|(t, msg)| *t == tab_b && matches!(msg, RendererHostMsg::DidFinishLoad { .. }))
    });
    assert_eq!(
        browser.tab(tab_b).renderer_id(),
        host_1,
        "returning to the same site in the same BrowsingInstance reuses host_1"
    );
    assert_eq!(browser.tab(tab_b).title(), "B2");
    browser.wait_for_color(tab_b, [0, 0, 255, 255]);
    browser.wait_for_color(tab_a, [255, 0, 0, 255]);

    assert!(browser.close_tab(tab_a));
    assert!(browser.close_tab(tab_b));
}

#[test]
fn shared_process_hidden_tab_load_and_rejoin_in_process() {
    run_hidden_tab_load_and_rejoin(in_process_launcher());
}

#[test]
fn shared_process_hidden_tab_load_and_rejoin_multi_process() {
    run_hidden_tab_load_and_rejoin(as_a_process());
}

#[test]
fn shared_process_crash_notifies_both_tabs_multi_process() {
    let srv = server(&[
        (
            "/a",
            Route::ok("text/html", "<!DOCTYPE html><title>A</title>"),
        ),
        (
            "/b",
            Route::ok("text/html", "<!DOCTYPE html><title>B</title>"),
        ),
        (
            "/recovered",
            Route::ok("text/html", "<!DOCTYPE html><title>Recovered</title>"),
        ),
    ]);

    let mut browser = SharedBrowser::new(as_a_process());
    let bi = BrowsingInstanceId::new();
    let tab_a = browser.open_tab(bi, Size::new(100, 80));
    let tab_b = browser.open_tab(bi, Size::new(100, 80));

    browser.load_and_wait_finish(tab_a, &srv.url("/a"));
    browser.load_and_wait_finish(tab_b, &srv.url("/b"));
    let shared_id = browser.tab(tab_a).renderer_id();
    assert_eq!(browser.tab(tab_b).renderer_id(), shared_id);

    // Crashing via tab_a must notify BOTH tab_a and tab_b.
    browser.navigate(tab_a, "about:crash");
    browser.wait_for(|b, _| b.tab(tab_a).is_crashed() && b.tab(tab_b).is_crashed());

    // tab_b can recover cleanly in a fresh renderer process.
    browser.load_and_wait_finish(tab_b, &srv.url("/recovered"));
    assert!(!browser.tab(tab_b).is_crashed());
    assert_ne!(browser.tab(tab_b).renderer_id(), shared_id);
    assert_eq!(browser.tab(tab_b).title(), "Recovered");

    assert!(browser.close_tab(tab_a));
    assert!(browser.close_tab(tab_b));
}

fn run_two_local_roots_under_one_page_token(launcher: RendererLauncher) {
    // What Viz would refuse of the renderer's ends the test's Viz.
    let viz = MultiSinkViz::start(|msg| panic!("Viz refused: {msg:?}"));
    let (msg_tx, msg_rx) = unbounded::<(Option<LocalFrameToken>, RendererHostMsg)>();
    let mut host = RenderProcessHost::launch(
        default_flags(),
        &launcher,
        viz.tx.clone(),
        in_memory(),
        Box::new(move |_renderer, result| {
            if let Ok(Routed { local_root, msg }) = result {
                let _ = msg_tx.send((local_root, msg));
            }
        }),
    )
    .expect("host launches");

    // Mount TWO LocalRootWidgets under the EXACT SAME PageToken (A-B-A shape:
    // one main frame and one subframe local root).
    let shared_page = PageToken(42);
    let root_a = LocalFrameToken([0xA1; 16]);
    let root_b = LocalFrameToken([0xB2; 16]);
    let sink_a = FrameSinkId {
        client_id: 50,
        sink_id: 1,
    };
    let sink_b = FrameSinkId {
        client_id: 50,
        sink_id: 2,
    };
    let props = VisualProperties {
        viewport_size: Size::new(100, 80),
        device_scale_factor: 1.0,
        local_surface_id: LocalSurfaceId {
            parent_sequence_number: 1,
            child_sequence_number: 1,
            ..Default::default()
        },
        viewport_intersection: None,
        throttled: false,
        scrolling_disabled: false,
    };

    let handle_a = host.create_local_root(LocalRootInit {
        local_root: root_a,
        devtools_frame_token: DevToolsFrameToken([0x11; 16]),
        page: shared_page,
        is_main_frame: true,
        parent: None,
        replication: protocol::renderer::FrameReplicationState::default(),
        replaces: None,
        opener: None,
        permitted_sandboxed_navigator: None,
        opened_by_script: false,
        frame_sink_id: sink_a,
        visual_properties: props,
        hidden: false,
        focused: true,
        is_focused_frame: true,
    });
    let handle_b = host.create_local_root(LocalRootInit {
        local_root: root_b,
        devtools_frame_token: DevToolsFrameToken([0x22; 16]),
        page: shared_page,
        is_main_frame: false,
        parent: None,
        replication: protocol::renderer::FrameReplicationState::default(),
        replaces: None,
        opener: None,
        permitted_sandboxed_navigator: None,
        opened_by_script: false,
        frame_sink_id: sink_b,
        visual_properties: props,
        hidden: false,
        focused: false,
        is_focused_frame: false,
    });

    // Register both FrameSinkIds with Viz so both receive BeginFrames.
    let register = |sink: FrameSinkId, handle: &browser::RendererHandle| {
        let _ = viz.tx.send(VizMsg::RegisterFrameSinkId(
            sink,
            handle.id().child_process_id(),
            handle.frame_sink_client(),
        ));
    };
    register(sink_a, &handle_a);
    register(sink_b, &handle_b);

    let commit_html = |handle: &browser::RendererHandle, nav_id: u64, url: &str, html: &str| {
        handle.send(RendererMsg::CommitNavigation {
            frame: handle.local_root(),
            loader: 0,
            navigation_id: nav_id,
            browser_request_id: nav_id,
            begin_id: None,
            url: protocol::BoundedUrl::try_new(url).unwrap(),
            error_page: false,
            mime_type: "text/html".to_owned(),
            charset: Some("utf-8".to_owned()),
            content_language: None,
            body: protocol::BigBuffer::copy_from_slice(html.as_bytes()),
            body_pipe: None,
            history: HistoryEntryParams {
                index: 0,
                length: 1,
                entries_heard: 0,
                state: None,
                blobs: protocol::BoundedHistoryBlobs::new(),
                manual_scroll_restoration: false,
                scroll_offset: None,
            },
            navigation_start: ipc::TimeTicks::now(),
            loaded: None,
            navigation_type: FrameLoadType::Standard,
            paint_holding: false,
            sandbox_flags: SandboxFlags::NONE,
            script_engine: ScriptEngineKind::JavaScript,
            frame_name: None,
            cross_origin_isolated: false,
            is_secure_context: false,
            prohibits_mixed_security_contexts: false,
            insecure_requests_policy:
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            origin_agent_cluster: true,
            origin_source: None,
            referrer: String::new(),
            referrer_policy: Default::default(),
            permissions_policy: protocol::permissions_policy::WirePermissionsPolicy::default(),
            content_security_policies: Default::default(),
        });
    };

    commit_html(
        &handle_a,
        1,
        "about:blank",
        "<!DOCTYPE html><style>html,body{margin:0;background:#ff0000}</style><title>RootA</title>",
    );
    commit_html(
        &handle_b,
        2,
        "about:blank",
        "<!DOCTYPE html><style>html,body{margin:0;background:#0000ff}</style><title>RootB</title>",
    );

    // Wait for both local roots to emit DidFinishLoad tagged with their own
    // LocalFrameToken and paint their distinct colors onto distinct FrameSinkIds.
    let deadline = Instant::now() + TIMEOUT;
    let (mut loaded_a, mut loaded_b) = (false, false);
    while Instant::now() < deadline {
        if let Ok((lr, msg)) = msg_rx.recv_timeout(Duration::from_millis(50))
            && matches!(msg, RendererHostMsg::DidFinishLoad { .. })
        {
            if lr == Some(root_a) {
                loaded_a = true;
            } else if lr == Some(root_b) {
                loaded_b = true;
            }
        }
        if loaded_a
            && loaded_b
            && viz.color(sink_a) == Some([255, 0, 0, 255])
            && viz.color(sink_b) == Some([0, 0, 255, 255])
        {
            break;
        }
    }
    assert!(loaded_a && loaded_b, "both local roots must finish load");
    assert_eq!(viz.color(sink_a), Some([255, 0, 0, 255]));
    assert_eq!(viz.color(sink_b), Some([0, 0, 255, 255]));

    // Destroy root_b while keeping the shared PageToken and root_a alive.
    host.destroy_local_root(root_b, None, 0);
    let _ = viz.tx.send(VizMsg::InvalidateFrameSinkId(sink_b));

    let frames_before = viz.frames(sink_a);
    commit_html(
        &handle_a,
        3,
        "about:blank",
        "<!DOCTYPE html><style>html,body{margin:0;background:#00ff00}</style><title>RootA2</title>",
    );
    let deadline = Instant::now() + TIMEOUT;
    let mut loaded_a2 = false;
    while Instant::now() < deadline {
        if let Ok((lr, RendererHostMsg::DidFinishLoad { navigation_id, .. })) =
            msg_rx.recv_timeout(Duration::from_millis(50))
            && lr == Some(root_a)
            && navigation_id == 3
        {
            loaded_a2 = true;
        }
        if loaded_a2
            && viz.frames(sink_a) > frames_before
            && viz.color(sink_a) == Some([0, 255, 0, 255])
        {
            break;
        }
    }
    assert!(
        loaded_a2,
        "root_a must keep committing after root_b destroyed"
    );
    assert_eq!(viz.color(sink_a), Some([0, 255, 0, 255]));

    assert!(
        host.shutdown()
            .is_none_or(|ending| ending.join().unwrap_or(false)),
        "host shuts down without thread panic"
    );
}

#[test]
fn single_host_two_local_roots_under_one_page_token_in_process() {
    run_two_local_roots_under_one_page_token(in_process_launcher());
}

#[test]
fn single_host_two_local_roots_under_one_page_token_multi_process() {
    run_two_local_roots_under_one_page_token(as_a_process());
}
