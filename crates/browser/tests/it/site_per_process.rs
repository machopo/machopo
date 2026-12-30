//! Cross-process `FrameTree`, sender `RendererId` validation, site isolation
//! per-frame `ProcessLock`, and dual-mode (in-process + multi-process OS PID)
//! OOPIF end-to-end tests.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use browser::{
    BadMessageReason, ContentsEvent, HostMappingRules, NetworkContextParams, Profile,
    RenderProcessHosts, RendererFlags, RendererId, RendererLauncher, Route as HostRoute,
    StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{Color, Size};
use net::test_server::{Route, TestServer, refused_port};
use protocol::renderer::{
    BeginNavigationKind, RendererHostMsg, StorageKind, WindowOpenDisposition,
};
use protocol::sandbox::SandboxFlags;
use protocol::viz::{
    ChildProcessId, CompositorFrame, CompositorFrameSinkClientMsg, CompositorFrameSinkMsg,
    EmbedToken, FrameSinkClient, FrameSinkId, LocalSurfaceId, Material, SinkGrant, SurfaceId,
    VizHostMsg, VizMsg,
};
use protocol::webdriver::{ErrorKind, Locator, WebDriverCommand, WebDriverError, WebDriverValue};
use protocol::{FrameToken, LocalFrameToken, TabId};
use serde_json::{Value, json};
use viz::BeginFrameSource;
use viz::surface_aggregator::{SurfaceAggregator, SurfaceManager};

use crate::navigation::{SCRIPT_ENGINES, TIMEOUT, TestTab, in_memory, server, tab_launched};
use crate::renderer_process::as_a_process;

pub(crate) fn in_process_launcher() -> RendererLauncher {
    RendererLauncher::InProcess(SCRIPT_ENGINES)
}

/// Viz tells the browser `msg`, which reaches the tab's events at `events`
/// as the embedder posts it (`browser::viz_host_event`).
fn viz_tells_the_browser(events: &Sender<(Option<TabId>, ContentsEvent)>, msg: VizHostMsg) {
    if let Some(event) = browser::viz_host_event(msg) {
        let _ = events.send(event);
    }
}

/// `client`'s `BeginFrame`s, as a `BeginFrameSource` sends them.
fn begin_frames_to(client: FrameSinkClient) -> viz::BeginFrameClient {
    Box::new(move |args| client.send(CompositorFrameSinkClientMsg::OnBeginFrame(args)))
}

fn site_partition() -> StoragePartition {
    StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
                .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("storage partition starts")
}

/// Observed Viz state recorded by [`OopifTab`]'s multi-sink pump thread.
#[derive(Default)]
struct VizLog {
    hierarchy: HashSet<(FrameSinkId, FrameSinkId)>,
    unregistered_hierarchy: Vec<(FrameSinkId, FrameSinkId)>,
    invalidated_sinks: HashSet<FrameSinkId>,
    latest_frames: HashMap<FrameSinkId, (LocalSurfaceId, CompositorFrame)>,
    frame_counts: HashMap<FrameSinkId, usize>,
    needs_begin_frame: HashMap<FrameSinkId, bool>,
    /// The process each sink was registered as in.
    processes: HashMap<FrameSinkId, ChildProcessId>,
    /// The last epoch each process told Viz it acknowledged, which lets
    /// Viz forget the sinks retired up to it.
    retired_acks: HashMap<ChildProcessId, u64>,
    /// Each sink registered and each embedding registered, in the order
    /// Viz was told them.
    registrations: Vec<Registration>,
    /// What each process's sinks were let do, in the order Viz was told.
    grants: Vec<(ChildProcessId, SinkGrant)>,
    /// The Viz there was has gone: the pump goes on as another, which knows
    /// of no sink yet ([`OopifTab::start_gpu_process_again`]).
    another: bool,
}

/// A registration Viz was told of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Registration {
    /// A sink, as one of a process's.
    Sink(FrameSinkId, ChildProcessId),
    /// A sink's frames embed another's.
    Hierarchy(FrameSinkId, FrameSinkId),
}

/// Multi-sink Viz pump + single-tab harness for frames in renderers of their own,
/// DevTools `Runtime.evaluate`, and both in-process and multi-process modes.
pub(crate) struct OopifTab {
    pub(crate) contents: WebContents,
    pub(crate) hosts: RenderProcessHosts,
    events_rx: Receiver<(Option<TabId>, ContentsEvent)>,
    _viz_tx: Sender<VizMsg>,
    viz_log: Arc<Mutex<VizLog>>,
    devtools_answers: HashMap<i64, Value>,
    next_cdp_id: i64,
    hold_lifecycle_acks: bool,
    held_lifecycle_acks: Vec<(RendererId, Option<LocalFrameToken>, RendererHostMsg)>,
    acked_lifecycle_epoch: HashMap<RendererId, u64>,
    pub(crate) storage_access_prompts: Vec<(String, String)>,
    pub(crate) storage_access_dismissed: usize,
}

impl OopifTab {
    pub(crate) fn start(launcher: RendererLauncher) -> Self {
        Self::start_with_partition(launcher, site_partition())
    }

    pub(crate) fn start_with_partition(
        launcher: RendererLauncher,
        partition: StoragePartition,
    ) -> Self {
        let (viz_tx, viz_sent) = unbounded::<VizMsg>();
        let viz_log = Arc::new(Mutex::new(VizLog::default()));
        let pump_log = Arc::clone(&viz_log);
        let (events_tx, events_rx) = unbounded();
        let viz_host = events_tx.clone();
        let viz_rx = {
            // What Viz takes and keeps no trace of the test sees on the
            // way in.
            let (to_check, checked) = unbounded();
            let ack_log = Arc::clone(&viz_log);
            std::thread::spawn(move || {
                for msg in viz_sent {
                    if let VizMsg::RetiredAckFrom(process, epoch) = msg {
                        let mut log = ack_log.lock().unwrap();
                        let acked = log.retired_acks.entry(process).or_default();
                        *acked = (*acked).max(epoch);
                    }
                    if let VizMsg::Grant(process, grant) = msg {
                        ack_log.lock().unwrap().grants.push((process, grant));
                    }
                    if to_check.send(msg).is_err() {
                        break;
                    }
                }
            });
            let viz_host = viz_host.clone();
            crate::navigation::checked_by_viz(checked, move |msg| {
                if let Some(event) = browser::viz_host_event(msg) {
                    let _ = viz_host.send(event);
                }
            })
        };
        std::thread::spawn(move || {
            let mut begin_frames = BeginFrameSource::new();
            let mut clients = HashSet::new();
            let mut frame_time = 0.0;
            loop {
                {
                    // Locked as it sends: it sends nothing while another
                    // Viz takes its place.
                    let log = pump_log.lock().unwrap();
                    if !log.another && begin_frames.wants_begin_frame() {
                        begin_frames.issue(frame_time);
                        frame_time += 1000.0 / 60.0;
                    }
                }
                let msg = viz_rx.recv();
                if std::mem::take(&mut pump_log.lock().unwrap().another) {
                    begin_frames = BeginFrameSource::new();
                    clients.clear();
                }
                match msg {
                    Ok(VizMsg::FrameSink(sink, msg)) => {
                        begin_frames.did_receive(sink, &msg);
                        match msg {
                            CompositorFrameSinkMsg::SubmitCompositorFrame {
                                local_surface_id,
                                frame,
                            } => {
                                let token = frame.metadata.frame_token;
                                {
                                    let mut log = pump_log.lock().unwrap();
                                    log.latest_frames.insert(sink, (local_surface_id, frame));
                                    *log.frame_counts.entry(sink).or_default() += 1;
                                }
                                if clients.contains(&sink) {
                                    viz_tells_the_browser(
                                        &viz_host,
                                        VizHostMsg::FrameTokenChanged(
                                            sink,
                                            token,
                                            local_surface_id,
                                        ),
                                    );
                                }
                            }
                            CompositorFrameSinkMsg::SetNeedsBeginFrame(wants) => {
                                pump_log
                                    .lock()
                                    .unwrap()
                                    .needs_begin_frame
                                    .insert(sink, wants);
                            }
                            _ => {}
                        }
                    }
                    Ok(VizMsg::RegisterFrameSinkId(sink, process, client)) => {
                        let mut log = pump_log.lock().unwrap();
                        log.processes.insert(sink, process);
                        log.registrations.push(Registration::Sink(sink, process));
                        begin_frames.add_client(sink, begin_frames_to(client));
                        clients.insert(sink);
                    }
                    Ok(VizMsg::InvalidateFrameSinkId(sink)) => {
                        begin_frames.remove_client(sink);
                        clients.remove(&sink);
                        let mut log = pump_log.lock().unwrap();
                        log.invalidated_sinks.insert(sink);
                        log.hierarchy
                            .retain(|&(parent, child)| parent != sink && child != sink);
                    }
                    Ok(VizMsg::RegisterFrameSinkHierarchy { parent, child }) => {
                        let mut log = pump_log.lock().unwrap();
                        log.hierarchy.insert((parent, child));
                        log.registrations
                            .push(Registration::Hierarchy(parent, child));
                    }
                    Ok(VizMsg::UnregisterFrameSinkHierarchy { parent, child }) => {
                        let mut log = pump_log.lock().unwrap();
                        log.hierarchy.remove(&(parent, child));
                        log.unregistered_hierarchy.push((parent, child));
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
        });
        let mut hosts = RenderProcessHosts::new();
        let mut contents = WebContents::new(
            TabId(0),
            &mut hosts,
            RendererFlags {
                test_fonts: true,
                web_tests: false,
                hide_scrollbars: false,
                autoplay_without_gesture: false,
                wait_for_all_pipeline_stages_before_draw: true,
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
            },
            launcher,
            viz_tx.clone(),
            partition,
            Box::new(move |tab, ev| {
                let _ = events_tx.send((tab, ev));
            }),
        )
        .expect("tab starts");
        // What the embedder does with a tab it shows.
        contents.resize(Size::new(640, 480), 1.0);
        contents.devtools_attach("s1");
        Self {
            contents,
            hosts,
            events_rx,
            _viz_tx: viz_tx,
            viz_log,
            devtools_answers: HashMap::new(),
            next_cdp_id: 1,
            hold_lifecycle_acks: false,
            held_lifecycle_acks: Vec::new(),
            acked_lifecycle_epoch: HashMap::new(),
            storage_access_prompts: Vec::new(),
            storage_access_dismissed: 0,
        }
    }

    /// Withhold `AckFrameLifecycleEpoch` messages from renderers so tests can
    /// deterministically exercise the pre-ack in-flight retirement window
    /// before the browser reclaims retired frame tokens.
    pub(crate) fn set_hold_lifecycle_acks(&mut self, hold: bool) {
        self.hold_lifecycle_acks = hold;
    }

    /// Resume delivering `AckFrameLifecycleEpoch` messages and dispatch any
    /// acknowledgements queued while held.
    pub(crate) fn flush_lifecycle_acks(&mut self) {
        self.hold_lifecycle_acks = false;
        let held = std::mem::take(&mut self.held_lifecycle_acks);
        for (renderer, local_root, msg) in held {
            let _ = self.dispatch_renderer_event(renderer, local_root, msg);
        }
    }

    /// Highest `AckFrameLifecycleEpoch` delivered to `WebContents` from `renderer`.
    pub(crate) fn acked_lifecycle_epoch(&self, renderer: RendererId) -> u64 {
        self.acked_lifecycle_epoch
            .get(&renderer)
            .copied()
            .unwrap_or(0)
    }

    fn viz<R>(&self, f: impl FnOnce(&VizLog) -> R) -> R {
        f(&self.viz_log.lock().unwrap())
    }

    pub(crate) fn navigate(&mut self, url: impl Into<String>) {
        self.contents.navigate(&mut self.hosts, url);
    }

    /// A GPU process is started in place of one gone, and told the tab's
    /// sinks. The pump is Viz in both: the one gone sends nothing after the
    /// renderers hear of it, as it ended before the other was started, and
    /// the other nothing before.
    fn start_gpu_process_again(&mut self) {
        let mut log = self.viz_log.lock().unwrap();
        log.another = true;
        self.contents.gpu_process_started_again();
        self.hosts.gpu_process_started_again();
    }

    fn dispatch_renderer_event(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: RendererHostMsg,
    ) -> Option<RendererHostMsg> {
        match self.hosts.route(renderer, local_root, &msg) {
            HostRoute::LocalRoot { .. } | HostRoute::Renderer(_) | HostRoute::EveryTab
                if self.contents.has_renderer(renderer) =>
            {
                if let RendererHostMsg::AckFrameLifecycleEpoch(epoch) = msg {
                    let entry = self.acked_lifecycle_epoch.entry(renderer).or_default();
                    *entry = (*entry).max(epoch);
                }
                self.contents.on_renderer_message_for_root(
                    &mut self.hosts,
                    renderer,
                    local_root,
                    &msg,
                );
                if let RendererHostMsg::DevToolsMessage { session, message } = &msg
                    && session == "s1"
                    && let Ok(val) = serde_json::from_str::<Value>(message)
                    && let Some(id) = val.get("id").and_then(Value::as_i64)
                {
                    self.devtools_answers.insert(id, val);
                }
                Some(msg)
            }
            HostRoute::Bad(_, reason) if self.contents.has_renderer(renderer) => {
                self.contents
                    .received_bad_message_from(&mut self.hosts, renderer, reason);
                None
            }
            _ => None,
        }
    }

    fn step(&mut self, timeout: Duration) -> Option<RendererHostMsg> {
        let (_, event) = self.events_rx.recv_timeout(timeout).ok()?;
        match event {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                if self.hold_lifecycle_acks
                    && matches!(msg, RendererHostMsg::AckFrameLifecycleEpoch(_))
                {
                    self.held_lifecycle_acks.push((renderer, local_root, msg));
                    return None;
                }
                self.dispatch_renderer_event(renderer, local_root, msg)
            }
            ContentsEvent::BadMessage { renderer, reason } => {
                if self.contents.has_renderer(renderer) {
                    self.contents
                        .received_bad_message_from(&mut self.hosts, renderer, reason);
                }
                None
            }
            ContentsEvent::StorageAccessPrompt {
                embedded_site,
                top_level_site,
            } => {
                self.storage_access_prompts
                    .push((embedded_site, top_level_site));
                None
            }
            ContentsEvent::StorageAccessPromptDismissed => {
                self.storage_access_dismissed += 1;
                None
            }
            event => {
                self.contents.on_navigation_event(&mut self.hosts, event);
                None
            }
        }
    }

    pub(crate) fn wait_for(&mut self, mut pred: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !pred(self) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for OopifTab condition (crashed={}, hosts={}, frames={})",
                self.contents.is_crashed(),
                self.hosts.len(),
                self.contents.frame_tree().len(),
            );
            let _ = self.step(remaining.min(Duration::from_millis(20)));
        }
    }

    pub(crate) fn eval_main(&mut self, expression: &str) -> Value {
        self.eval_main_meanwhile(expression, |_| {})
    }

    /// The value of `expression` in the main frame (a promise's, once it is
    /// settled), `meanwhile` called as each event comes: what script waits
    /// for of the embedder.
    pub(crate) fn eval_main_meanwhile(
        &mut self,
        expression: &str,
        mut meanwhile: impl FnMut(&mut Self),
    ) -> Value {
        let id = self.next_cdp_id;
        self.next_cdp_id += 1;
        let msg = json!({
            "id": id,
            "method": "Runtime.evaluate",
            "params": { "expression": expression, "returnByValue": true, "awaitPromise": true }
        })
        .to_string();
        self.contents
            .devtools_message("s1", msg, false)
            .expect("the command is sent");
        let deadline = Instant::now() + TIMEOUT;
        while !self.devtools_answers.contains_key(&id) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out evaluating {expression}");
            let _ = self.step(remaining.min(Duration::from_millis(20)));
            meanwhile(self);
        }
        self.devtools_answers.remove(&id).expect("answer present")["result"]["result"]["value"]
            .clone()
    }

    pub(crate) fn shutdown(mut self) {
        assert!(self.contents.shutdown(&mut self.hosts).join());
        assert!(
            self.hosts.is_empty(),
            "all renderer hosts must be released on tab close (remaining: {})",
            self.hosts.len()
        );
    }
}

fn wait_loaded(tab: &mut TestTab, rx: &Receiver<ContentsEvent>) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let ev = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("loads before timeout");
        match ev {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                if matches!(
                    tab.hosts.route(renderer, local_root, &msg),
                    HostRoute::LocalRoot { .. } | HostRoute::Renderer(_) | HostRoute::EveryTab
                ) {
                    tab.contents
                        .on_renderer_message_from(&mut tab.hosts, renderer, &msg);
                    if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                        return;
                    }
                }
            }
            ev => tab.on_navigation_event(ev),
        }
    }
}

/// Messages delivered from a spoofed `RendererId` (not owning the referenced
/// `LocalFrameToken`) must neither mutate browser state nor kill the innocent
/// main renderer.
#[test]
fn spoofed_renderer_id_cannot_mutate_or_kill_main_renderer() {
    let srv = server(&[
        (
            "/",
            Route::ok("text/html", "<title>safe</title><iframe></iframe>"),
        ),
        ("/other", Route::ok("text/html", "<title>other</title>")),
    ]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);

    let main_renderer = tab.renderer_id();
    let main_token = tab.frame_tree().root_local_token();
    let root_node = tab.frame_tree().root();
    let child_node = tab.frame_tree().children(root_node)[0];
    let child_token = tab.frame_tree().local_token(child_node).unwrap();

    // Launch a separate dummy tab to obtain a distinct valid `RendererId`.
    let (mut other_tab, _) = tab_launched(
        RendererLauncher::Detached,
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    let rogue = other_tab.renderer_id();
    assert_ne!(rogue, main_renderer);
    assert!(tab.contents.has_renderer(main_renderer));
    assert!(!tab.contents.has_renderer(rogue));
    assert_eq!(tab.contents.all_frame_sink_ids(), vec![tab.frame_sink_id()]);
    assert_eq!(
        tab.contents.renderer_of_local(main_token),
        Some(main_renderer)
    );
    assert_eq!(
        tab.contents.renderer_of_local(child_token),
        Some(main_renderer)
    );

    // Non-main renderer cannot overwrite title or request tab close.
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        rogue,
        &RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("spoofed").unwrap()),
    );
    assert_eq!(tab.title(), "safe");
    tab.contents
        .on_renderer_message_from(&mut tab.hosts, rogue, &RendererHostMsg::RequestClose);
    assert!(!tab.take_close_requested());

    // Spoofing main or child tokens from `rogue` is rejected without harming main.
    for msg in [
        RendererHostMsg::DidChangeName {
            frame: main_token,
            name: protocol::bounded_frame_name("pwned"),
        },
        RendererHostMsg::UpdateState {
            frame: main_token,
            manual_scroll_restoration: true,
            scroll_offset: None,
        },
        RendererHostMsg::DidCommitSameDocumentNavigation {
            frame: main_token,
            url: protocol::BoundedUrl::try_new(format!("{}#spoof", srv.url("/"))).unwrap(),
            replace: false,
            state: None,
            blobs: protocol::BoundedHistoryBlobs::new(),
            resolved_blobs_token: None,
            navigation_id: None,
        },
        RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(main_token),
            initiator: main_token,
            id: 99,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(srv.url("/other")).unwrap(),
                replace: false,
                post_data: None,
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: false,
            referrer_policy: Default::default(),
        },
        RendererHostMsg::OpenUrl {
            initiator: main_token,
            url: protocol::BoundedUrl::try_new(srv.url("/other")).unwrap(),
            disposition: WindowOpenDisposition::NewForegroundTab,
            new_window: true,
            has_user_activation: true,
            noreferrer: false,
            referrer_policy: Default::default(),
        },
        RendererHostMsg::CreateNewWindow {
            request_id: 42,
            opener: main_token,
            url: protocol::BoundedUrl::try_new(srv.url("/other")).unwrap(),
            name: protocol::bounded_frame_name("popup"),
            user_gesture: true,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        },
        RendererHostMsg::OpenStorageArea {
            frame: main_token,
            kind: StorageKind::Local,
            request_id: 7,
        },
        RendererHostMsg::DidCreateChildFrame {
            parent: main_token,
            frame: LocalFrameToken([0xFA; 16]),
            name: protocol::bounded_frame_name("evil"),
            created_by_script: true,
            sandbox: SandboxFlags::NONE,
            container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
        },
        RendererHostMsg::DidChangeFramePolicy {
            frame: FrameToken::Local(child_token),
            sandbox: SandboxFlags::ALL,
            container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
        },
        RendererHostMsg::DidChangeSrcDoc {
            frame: FrameToken::Local(child_token),
            srcdoc: protocol::BoundedSrcdoc::try_copy_from_slice(b"<b>evil</b>").unwrap(),
        },
        RendererHostMsg::DidDetachFrame {
            frame: FrameToken::Local(child_token),
        },
    ] {
        tab.contents
            .on_renderer_message_from(&mut tab.hosts, rogue, &msg);
        assert!(
            !tab.is_crashed(),
            "spoofed message from rogue must not crash main renderer: {msg:?}"
        );
    }
    assert_eq!(tab.frame_tree().name(root_node), Some(""));
    assert_eq!(tab.frame_tree().len(), 2);
    assert_eq!(tab.frame_tree().srcdoc(child_node), Some(""));
    assert_eq!(tab.frame_tree().sandbox(child_node), SandboxFlags::NONE);
    assert!(tab.take_opened().is_empty());
    assert!(tab.take_new_windows().is_empty());

    other_tab.shutdown();
    tab.shutdown();
}

/// A frame's storage area is its renderer's alone: the page's renderer
/// asking for that of a frame of another site, which isn't in it, is ended
/// (the frame isn't its; were it, its lock is checked against the frame's
/// own origin, not the tab's top-level site, which a frame in its site's
/// renderer always passes).
#[test]
fn a_storage_area_is_its_frames_renderers_alone() {
    let child_srv = server(&[("/child", Route::ok("text/html", "<title>child</title>"))]);
    let cross_site_child = child_srv.url_for_host("localhost", "/child");
    let page_html = format!("<title>top</title><iframe src=\"{cross_site_child}\"></iframe>");
    let srv = server(&[("/", Route::ok("text/html", page_html))]);

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(srv.url("/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(cross_site_child.as_str()) && !tree.has_speculative(child)
        })
    });
    assert!(!tab.contents.is_crashed());

    let main_renderer = tab.contents.renderer_id();
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let child_token = tab.contents.frame_tree().local_token(child).unwrap();
    assert_ne!(
        tab.contents.frame_tree().renderer_id(child),
        Some(main_renderer)
    );
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        main_renderer,
        &RendererHostMsg::OpenStorageArea {
            frame: child_token,
            kind: StorageKind::Local,
            request_id: 2,
        },
    );
    assert!(tab.contents.is_crashed());
    tab.shutdown();
}

/// `A -> B`: the cross-site iframe is in a dedicated site-locked renderer
/// (a distinct `RendererId`, and a distinct OS PID as processes), runs JS and
/// `localStorage` under its own lock, and leaves zero processes after the tab
/// closes.
fn run_a_to_b_isolation(launcher: RendererLauncher, multi_process: bool) {
    let srv = server(&[
        (
            "/b",
            Route::ok(
                "text/html",
                "<title>child-b</title><script>localStorage.setItem('k','v'); fetch('/ls?v=' + localStorage.getItem('k'));</script>",
            ),
        ),
        ("/ls", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top-a</title><iframe id=\"f\" src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let ls_before = 0;

    // The cross-site iframe is in its own `b.test` renderer.
    let mut tab = OopifTab::start(launcher);
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let root = tab.contents.frame_tree().root();
        let Some(&child) = tab.contents.frame_tree().children(root).first() else {
            return false;
        };
        tab.contents.frame_tree().url(child) == Some(b_url.as_str())
            && !tab.contents.frame_tree().has_speculative(child)
            && srv
                .requests()
                .iter()
                .filter(|r| r.target == "/ls?v=v")
                .count()
                > ls_before
    });
    assert!(!tab.contents.is_crashed());
    // Child's `<title>` must not overwrite the tab's title (`top-a`).
    assert_eq!(tab.contents.title(), "top-a");
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let renderer_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let renderer_b = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(renderer_a, renderer_b);
    assert_eq!(tab.hosts.len(), 2);
    assert!(tab.contents.frame_tree().has_proxy_in(root, renderer_b));
    assert!(tab.contents.frame_tree().has_proxy_in(child, renderer_a));
    assert_eq!(tab.contents.all_frame_sink_ids().len(), 2);
    if multi_process {
        let pid_a = tab.contents.frame_pid(&tab.hosts, root).unwrap();
        let pid_b = tab.contents.frame_pid(&tab.hosts, child).unwrap();
        assert_ne!(pid_a, pid_b, "OOPIF must run in a distinct OS process");
    }
    // Process B completed `localStorage.setItem` + `getItem` + `fetch('/ls?v=v')`
    // under its own `b.test` `ProcessLock` without tripping `ProcessLockMismatch`.
    assert_eq!(tab.eval_main("document.title"), json!("top-a"));
    assert!(!tab.contents.frame_tree().is_crashed(child));
    tab.shutdown();
}

#[test]
fn a_to_b_isolation_in_process() {
    run_a_to_b_isolation(in_process_launcher(), false);
}

#[test]
fn a_to_b_isolation_multi_process() {
    run_a_to_b_isolation(as_a_process(), true);
}

/// A GPU process started in place of one gone is told what the one gone
/// was: the tab's sinks, each as its process's, before which embeds which
/// (Chromium's `HostFrameSinkManager::RegisterAfterConnectionLoss`); then
/// each renderer process's grants, its sinks before what they embed. Each
/// renderer's context is lost, and it draws all again.
fn run_a_gpu_process_started_again_is_told_the_tab_again(
    launcher: RendererLauncher,
    multi_process: bool,
) {
    let srv = server(&[("/b", Route::ok("text/html", "<p>child-b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<p>top-a</p><iframe id=\"f\" src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let mut tab = OopifTab::start(launcher);
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let Some(&child) = tree.children(tree.root()).first() else {
            return false;
        };
        let (Some(sink_a), Some(sink_b)) =
            (tree.frame_sink_id(tree.root()), tree.frame_sink_id(child))
        else {
            return false;
        };
        tree.url(child) == Some(b_url.as_str())
            && !tree.has_speculative(child)
            && tab.viz(|log| {
                log.hierarchy.contains(&(sink_a, sink_b))
                    && log.frame_counts.contains_key(&sink_a)
                    && log.frame_counts.contains_key(&sink_b)
            })
    });
    let tree = tab.contents.frame_tree();
    let child = tree.children(tree.root())[0];
    let sink_a = tree.frame_sink_id(tree.root()).unwrap();
    let sink_b = tree.frame_sink_id(child).unwrap();
    let main_sink = tab.contents.frame_sink_id();
    // What Viz was told of as it is now.
    let (sinks, hierarchy) = tab.viz(|log| {
        let sinks: HashSet<Registration> = log
            .processes
            .iter()
            .filter(|(sink, _)| !log.invalidated_sinks.contains(sink))
            .map(|(&sink, &process)| Registration::Sink(sink, process))
            .collect();
        let hierarchy: HashSet<Registration> = log
            .hierarchy
            .iter()
            .map(|&(parent, child)| Registration::Hierarchy(parent, child))
            .collect();
        (sinks, hierarchy)
    });
    assert!(
        sinks
            .iter()
            .any(|r| matches!(r, Registration::Sink(s, _) if *s == main_sink))
    );
    let process_of = |sink| {
        tab.viz(|log| log.processes.get(&sink).copied())
            .expect("a sink of a process's")
    };
    let (process_a, process_b) = (process_of(sink_a), process_of(sink_b));
    {
        let mut log = tab.viz_log.lock().unwrap();
        log.registrations.clear();
        log.grants.clear();
        log.frame_counts.clear();
    }

    tab.start_gpu_process_again();
    tab.wait_for(|tab| {
        tab.viz(|log| {
            log.frame_counts.contains_key(&sink_a) && log.frame_counts.contains_key(&sink_b)
        })
    });
    let (registrations, grants) = tab.viz(|log| (log.registrations.clone(), log.grants.clone()));
    let told_sinks = registrations
        .iter()
        .take_while(|r| matches!(r, Registration::Sink(..)))
        .count();
    let (told_sinks, told_hierarchy) = registrations.split_at(told_sinks);
    assert_eq!(told_sinks.len(), sinks.len(), "{registrations:?}");
    assert_eq!(told_sinks.iter().copied().collect::<HashSet<_>>(), sinks);
    assert_eq!(told_hierarchy.len(), hierarchy.len(), "{registrations:?}");
    assert_eq!(
        told_hierarchy.iter().copied().collect::<HashSet<_>>(),
        hierarchy
    );
    if multi_process {
        // Each process's sinks, then what they may embed.
        let of = |process| -> Vec<SinkGrant> {
            grants
                .iter()
                .filter(|(p, _)| *p == process)
                .map(|(_, grant)| *grant)
                .collect()
        };
        let grants_a = of(process_a);
        assert_eq!(
            grants_a.first(),
            Some(&SinkGrant::Own(sink_a)),
            "{grants_a:?}"
        );
        assert!(
            grants_a.iter().any(
                |grant| matches!(grant, SinkGrant::Embed { parent, child, .. }
                    if *parent == sink_a && *child == sink_b)
            ),
            "{grants_a:?}"
        );
        assert_eq!(of(process_b), [SinkGrant::Own(sink_b)]);
    } else {
        // A renderer in the browser's process has nothing Viz checks.
        assert_eq!(grants, []);
    }
    assert!(!tab.contents.is_crashed());
    tab.shutdown();
}

#[test]
fn a_gpu_process_started_again_is_told_the_tab_again_in_process() {
    run_a_gpu_process_started_again_is_told_the_tab_again(in_process_launcher(), false);
}

#[test]
fn a_gpu_process_started_again_is_told_the_tab_again_multi_process() {
    run_a_gpu_process_started_again_is_told_the_tab_again(as_a_process(), true);
}

/// `A -> B1` + `A -> B2`: two cross-site iframes of the same site share ONE
/// process (same `RendererId` and same OS PID), with zero extra processes.
fn run_two_same_site_iframes_share_process(launcher: RendererLauncher, multi_process: bool) {
    let srv = server(&[
        ("/b1", Route::ok("text/html", "<p>b1</p>")),
        ("/b2", Route::ok("text/html", "<p>b2</p>")),
    ]);
    let b1_url = srv.url_for_host("b.test", "/b1");
    let b2_url = srv.url_for_host("b.test", "/b2");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<title>dual</title><iframe src=\"{b1_url}\"></iframe><iframe src=\"{b2_url}\"></iframe>"
            ),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(launcher);
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let root = tab.contents.frame_tree().root();
        let children = tab.contents.frame_tree().children(root);
        children.len() == 2
            && tab.contents.frame_tree().url(children[0]) == Some(b1_url.as_str())
            && tab.contents.frame_tree().url(children[1]) == Some(b2_url.as_str())
            && !tab.contents.frame_tree().has_speculative(children[0])
            && !tab.contents.frame_tree().has_speculative(children[1])
    });
    let root = tab.contents.frame_tree().root();
    let children = tab.contents.frame_tree().children(root).to_vec();
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_b1 = tab.contents.frame_tree().renderer_id(children[0]).unwrap();
    let r_b2 = tab.contents.frame_tree().renderer_id(children[1]).unwrap();
    assert_ne!(r_a, r_b1);
    assert_eq!(
        r_b1, r_b2,
        "same-site cross-origin iframes must share one process"
    );
    assert_eq!(tab.hosts.len(), 2);
    assert_eq!(tab.contents.all_frame_sink_ids().len(), 3);
    // Viz counts each sink's shared images as its renderer's: the two
    // iframes' together. Viz hears of a sink on its own thread, after the
    // frame is in the tree.
    let told = |tab: &OopifTab, frame| {
        let sink = tab.contents.frame_tree().frame_sink_id(frame).unwrap();
        tab.viz_log.lock().unwrap().processes.get(&sink).copied()
    };
    tab.wait_for(|tab| {
        [root, children[0], children[1]]
            .into_iter()
            .all(|frame| told(tab, frame).is_some())
    });
    assert_eq!(told(&tab, root), Some(r_a.child_process_id()));
    assert_eq!(told(&tab, children[0]), Some(r_b1.child_process_id()));
    assert_eq!(told(&tab, children[1]), Some(r_b1.child_process_id()));
    if multi_process {
        let pid_a = tab.contents.frame_pid(&tab.hosts, root).unwrap();
        let pid_b1 = tab.contents.frame_pid(&tab.hosts, children[0]).unwrap();
        let pid_b2 = tab.contents.frame_pid(&tab.hosts, children[1]).unwrap();
        assert_ne!(pid_a, pid_b1);
        assert_eq!(pid_b1, pid_b2);
    }
    tab.shutdown();
}

#[test]
fn two_same_site_iframes_share_process_in_process() {
    run_two_same_site_iframes_share_process(in_process_launcher(), false);
}

#[test]
fn two_same_site_iframes_share_process_multi_process() {
    run_two_same_site_iframes_share_process(as_a_process(), true);
}

/// `A -> B -> A`: inner `a.test` reuses outer `a.test`'s process as a second
/// `LocalRootWidget` under the same `PageToken` (same `RendererId` and OS PID).
fn run_nested_a_b_a_reuses_outer_process(launcher: RendererLauncher, multi_process: bool) {
    let inner_srv = server(&[("/inner", Route::ok("text/html", "<p>inner-a</p>"))]);
    let inner_a_url = inner_srv.url_for_host("a.test", "/inner");
    let mid_srv = server(&[(
        "/mid",
        Route::ok(
            "text/html",
            format!("<iframe src=\"{inner_a_url}\"></iframe>"),
        ),
    )]);
    let mid_b_url = mid_srv.url_for_host("b.test", "/mid");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>outer-a</title><iframe id=\"f\" src=\"{mid_b_url}\"></iframe>"),
        ),
    )]);
    let outer_a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(launcher);
    tab.navigate(outer_a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let root = tree.root();
        let Some(&mid) = tree.children(root).first() else {
            return false;
        };
        let Some(&inner) = tree.children(mid).first() else {
            return false;
        };
        tree.url(inner) == Some(inner_a_url.as_str()) && !tree.has_speculative(inner)
    });
    let tree = tab.contents.frame_tree();
    let root = tree.root();
    let mid = tree.children(root)[0];
    let inner = tree.children(mid)[0];
    let r_outer = tree.renderer_id(root).unwrap();
    let r_mid = tree.renderer_id(mid).unwrap();
    let r_inner = tree.renderer_id(inner).unwrap();
    assert_ne!(r_outer, r_mid);
    assert_eq!(r_outer, r_inner, "inner a.test must reuse outer Process A");
    assert_eq!(tab.hosts.len(), 2);
    assert_eq!(tab.contents.all_frame_sink_ids().len(), 3);
    assert!(tree.has_proxy_in(mid, r_outer));
    assert!(tree.has_proxy_in(inner, r_mid));
    if multi_process {
        let pid_outer = tab.contents.frame_pid(&tab.hosts, root).unwrap();
        let pid_mid = tab.contents.frame_pid(&tab.hosts, mid).unwrap();
        let pid_inner = tab.contents.frame_pid(&tab.hosts, inner).unwrap();
        assert_ne!(pid_outer, pid_mid);
        assert_eq!(pid_outer, pid_inner);
    }
    tab.shutdown();
}

/// A renderer process that let go of a local root (`A -> B -> A`, the
/// iframe in A removed: A keeps its main frame and loses the inner one)
/// tells Viz the epoch it acknowledged, by the way its frames go, as it
/// tells the browser: Viz forgets the sinks retired up to it only then. A
/// renderer in the browser's process has nothing Viz checks, and says
/// nothing.
#[test]
fn a_renderer_process_tells_viz_the_epoch_it_acknowledged() {
    let inner_srv = server(&[("/inner", Route::ok("text/html", "<p>inner-a</p>"))]);
    let inner_a_url = inner_srv.url_for_host("a.test", "/inner");
    let mid_srv = server(&[(
        "/mid",
        Route::ok(
            "text/html",
            format!("<iframe src=\"{inner_a_url}\"></iframe>"),
        ),
    )]);
    let mid_b_url = mid_srv.url_for_host("b.test", "/mid");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>outer-a</title><iframe id=\"f\" src=\"{mid_b_url}\"></iframe>"),
        ),
    )]);

    let mut tab = OopifTab::start(as_a_process());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let Some(&mid) = tree.children(tree.root()).first() else {
            return false;
        };
        tree.children(mid).first().is_some_and(|&inner| {
            tree.url(inner) == Some(inner_a_url.as_str()) && !tree.has_speculative(inner)
        })
    });
    let r_a = tab
        .contents
        .frame_tree()
        .renderer_id(tab.contents.frame_tree().root())
        .unwrap();
    let process = r_a.child_process_id();
    let (mid_process, inner_sink) = {
        let tree = tab.contents.frame_tree();
        let mid = tree.children(tree.root())[0];
        let inner = tree.children(mid)[0];
        (
            tree.renderer_id(mid).unwrap().child_process_id(),
            tree.frame_sink_id(inner).unwrap(),
        )
    };
    let told_viz =
        |tab: &OopifTab| tab.viz(|log| log.retired_acks.get(&process).copied().unwrap_or(0));

    tab.eval_main("document.getElementById('f').remove(); 0");
    tab.wait_for(|tab| tab.contents.frame_tree().len() == 1);
    // Removing the frames retires more than one thing, each at an epoch of
    // its own: the inner frame's sink is acknowledged once the epoch it
    // was retired at is, and Viz told so. The middle frame's process has
    // gone too, and its channel's end reaches Viz from the IO thread once
    // the process has ended: told before the log is cleared.
    tab.wait_for(|tab| {
        let retired = tab.viz(|log| {
            log.grants.iter().find_map(|(p, grant)| match grant {
                SinkGrant::Retire {
                    sink,
                    epoch: Some(epoch),
                } if *p == process && *sink == inner_sink => Some(*epoch),
                _ => None,
            })
        });
        let told_browser = tab.acked_lifecycle_epoch(r_a);
        let gone = tab.viz(|log| log.grants.contains(&(mid_process, SinkGrant::ChannelGone)));
        retired.is_some_and(|epoch| told_browser >= epoch) && told_viz(tab) == told_browser && gone
    });
    assert_eq!(tab.hosts.len(), 1);

    // Acknowledged, the inner frame's sink is no more to be told a GPU
    // process started again: the main frame's is. (Told before the
    // renderer, whose context is lost, draws again.)
    let main_sink = tab
        .contents
        .frame_tree()
        .frame_sink_id(tab.contents.frame_tree().root())
        .unwrap();
    {
        let mut log = tab.viz_log.lock().unwrap();
        log.grants.clear();
        log.frame_counts.clear();
    }
    tab.start_gpu_process_again();
    tab.wait_for(|tab| tab.viz(|log| log.frame_counts.contains_key(&main_sink)));
    let told = tab.viz(|log| log.grants.clone());
    assert_eq!(told.first(), Some(&(process, SinkGrant::Own(main_sink))));
    assert!(
        told.iter()
            .all(|(p, grant)| *p == process && !matches!(grant, SinkGrant::Retire { .. })),
        "{told:?}"
    );
    tab.shutdown();
}

#[test]
fn nested_a_b_a_reuses_outer_process_in_process() {
    run_nested_a_b_a_reuses_outer_process(in_process_launcher(), false);
}

#[test]
fn nested_a_b_a_reuses_outer_process_multi_process() {
    run_nested_a_b_a_reuses_outer_process(as_a_process(), true);
}

/// Remote -> Remote (`B -> C`), Remote -> Local (`C -> A` via
/// `SwapRemoteToLocal`), re-isolation (`A -> B2`), and detaching a remote
/// `<iframe>` (`DidDetachFrame(Remote)`).
fn run_remote_transitions_and_detach(launcher: RendererLauncher, multi_process: bool) {
    let srv = server(&[
        ("/b1", Route::ok("text/html", "<p>b1</p>")),
        ("/c1", Route::ok("text/html", "<p>c1</p>")),
        ("/b2", Route::ok("text/html", "<p>b2</p>")),
    ]);
    let b1_url = srv.url_for_host("b.test", "/b1");
    let c1_url = srv.url_for_host("c.test", "/c1");
    let b2_url = srv.url_for_host("b.test", "/b2");
    let top_srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!("<title>host</title><iframe id=\"f\" src=\"{b1_url}\"></iframe>"),
            ),
        ),
        (
            "/back",
            Route::ok(
                "text/html",
                "<p id=\"ok\">back-in-a</p><script>parent.__backText = document.getElementById('ok').textContent;</script>",
            ),
        ),
    ]);
    let a_url = top_srv.url_for_host("a.test", "/");
    let a_back_url = top_srv.url_for_host("a.test", "/back");

    let mut tab = OopifTab::start(launcher);
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b1_url.as_str()) && !tree.has_speculative(c))
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_b = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(r_a, r_b);
    assert_eq!(tab.hosts.len(), 2);

    // 1. Remote -> Remote (`B -> C`).
    tab.eval_main(&format!("document.getElementById('f').src = '{c1_url}';"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(c1_url.as_str()) && !tree.has_speculative(child)
    });
    let r_c = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(r_c, r_a);
    assert_ne!(r_c, r_b);
    assert_eq!(
        tab.hosts.len(),
        2,
        "old Process B must be released on B -> C"
    );
    assert!(tab.contents.frame_tree().has_proxy_in(root, r_c));
    assert!(!tab.contents.frame_tree().has_proxy_in(root, r_b));
    assert!(tab.contents.frame_tree().has_proxy_in(child, r_a));
    if multi_process {
        let pid_a = tab.contents.frame_pid(&tab.hosts, root).unwrap();
        let pid_c = tab.contents.frame_pid(&tab.hosts, child).unwrap();
        assert_ne!(pid_a, pid_c);
    }

    // 2. Remote -> Local (`C -> A` via `SwapRemoteToLocal`).
    tab.eval_main(&format!(
        "document.getElementById('f').src = '{a_back_url}';"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(a_back_url.as_str()) && !tree.has_speculative(child)
    });
    assert_eq!(tab.contents.frame_tree().renderer_id(child), Some(r_a));
    assert_eq!(
        tab.hosts.len(),
        1,
        "old Process C must be released on C -> A"
    );
    assert!(!tab.contents.frame_tree().has_proxy_in(child, r_a));
    let deadline = Instant::now() + TIMEOUT;
    while tab.eval_main("window.__backText || ''") != json!("back-in-a") {
        assert!(
            Instant::now() < deadline,
            "timed out waiting for swapped local iframe body to parse"
        );
        let _ = tab.step(Duration::from_millis(20));
    }
    assert_eq!(
        tab.eval_main(
            "document.getElementById('f').contentDocument.getElementById('ok').textContent"
        ),
        json!("back-in-a")
    );

    // 3. Local -> Remote again (`A -> B2`), then remove remote `<iframe>`.
    tab.eval_main(&format!("document.getElementById('f').src = '{b2_url}';"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(b2_url.as_str()) && !tree.has_speculative(child)
    });
    assert_eq!(tab.hosts.len(), 2);
    tab.eval_main("document.getElementById('f').remove();");
    tab.wait_for(|tab| tab.contents.frame_tree().len() == 1);
    assert_eq!(
        tab.hosts.len(),
        1,
        "removing remote iframe must unload its process"
    );
    tab.shutdown();
}

#[test]
fn remote_transitions_and_detach_in_process() {
    run_remote_transitions_and_detach(in_process_launcher(), false);
}

#[test]
fn remote_transitions_and_detach_multi_process() {
    run_remote_transitions_and_detach(as_a_process(), true);
}

/// Subframe special-URL process assignment:
/// initial `about:blank`, `about:srcdoc`, and `data:` stay in parent;
/// sandboxed cross-site iframes and cross-site error pages isolate into their
/// URL's site process; setting `srcdoc` on a remote iframe swaps back to parent.
#[test]
fn subframe_special_urls_follow_assignment_rules() {
    let srv = server(&[("/sb", Route::ok("text/html", "<p>sandboxed-b</p>"))]);
    let b_sb_url = srv.url_for_host("b.test", "/sb");
    let dead_port = refused_port();
    let err_url = format!("http://err.test:{}/fail", dead_port.port());
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<title>special</title>\
                 <iframe id=\"blank\"></iframe>\
                 <iframe id=\"srcdoc\" srcdoc=\"<p>sd</p>\"></iframe>\
                 <iframe id=\"data\" src=\"data:text/html,<p>d</p>\"></iframe>\
                 <iframe id=\"sb\" sandbox=\"allow-scripts\" src=\"{b_sb_url}\"></iframe>\
                 <iframe id=\"err\" src=\"{err_url}\"></iframe>"
            ),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let children = tree.children(tree.root());
        children.len() == 5
            && tree.url(children[1]) == Some("about:srcdoc")
            && tree.url(children[2]) == Some("data:text/html,<p>d</p>")
            && tree.url(children[3]) == Some(b_sb_url.as_str())
            && !tree.has_speculative(children[3])
            && tree.url(children[4]) == Some(err_url.as_str())
            && !tree.has_speculative(children[4])
    });
    let tree = tab.contents.frame_tree();
    let root = tree.root();
    let children = tree.children(root);
    let r_a = tree.renderer_id(root).unwrap();
    // Initial `about:blank`, `about:srcdoc`, and `data:` stay in parent Process A.
    assert_eq!(tree.renderer_id(children[0]), Some(r_a));
    assert_eq!(tree.renderer_id(children[1]), Some(r_a));
    assert_eq!(tree.renderer_id(children[2]), Some(r_a));
    // Sandboxed cross-site `b.test` and cross-site error page each isolate.
    let r_sb = tree.renderer_id(children[3]).unwrap();
    let r_err = tree.renderer_id(children[4]).unwrap();
    assert_ne!(r_sb, r_a);
    assert_ne!(r_err, r_a);
    assert_ne!(r_sb, r_err);
    assert_eq!(tab.hosts.len(), 3);

    // Setting `srcdoc` on the remote `b.test` iframe swaps it back to Process A.
    let sb_child = children[3];
    tab.eval_main("document.getElementById('sb').srcdoc = '<p>back-srcdoc</p>';");
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(sb_child) == Some("about:srcdoc") && !tree.has_speculative(sb_child)
    });
    assert_eq!(tab.contents.frame_tree().renderer_id(sb_child), Some(r_a));
    assert_eq!(
        tab.hosts.len(),
        2,
        "Process B unloaded once iframe became srcdoc"
    );
    tab.shutdown();
}

/// A subframe's document goes to a renderer of its site and of its
/// script engine; one with no site of its own (`about:srcdoc`, a `data:`
/// URL's) runs as the renderer it stays in does, whatever it declares, and
/// an `about:blank` as the one that navigated it there: none of them gets
/// a renderer of its own for declaring, or not declaring, wasm scripts.
/// (The wasm engine here is V8 too: which renderer is all that is told
/// apart.)
#[test]
fn a_subframe_with_no_site_runs_as_the_renderer_it_stays_in() {
    const WASM: &str = "<meta name=\"script\" content=\"wasm\">";
    // Goes where its URL says, itself.
    const GOES: &str = "<script>const go = new URLSearchParams(location.search).get('go'); \
                        if (go) location = go;</script>";
    let launcher = || {
        RendererLauncher::InProcess(browser::ScriptEngineFactory {
            wasm_engine: Some(dom_js::V8Engine::boxed),
            ..SCRIPT_ENGINES
        })
    };
    let srv = server(&[
        (
            "/top",
            Route::ok(
                "text/html",
                format!(
                    "{WASM}<title>wasm</title>\
                     <iframe srcdoc=\"<p>sd</p>\"></iframe>\
                     <iframe src=\"data:text/html,<p>d</p>\"></iframe>\
                     <iframe id=\"js\" src=\"/js\"></iframe>\
                     <iframe src=\"/wasm\"></iframe>"
                ),
            ),
        ),
        ("/js", Route::ok("text/html", format!("<p>js</p>{GOES}"))),
        (
            "/wasm",
            Route::ok("text/html", format!("{WASM}<p>wasm</p>")),
        ),
        (
            "/js-top",
            Route::ok(
                "text/html",
                format!(
                    "<title>js</title>\
                     <iframe srcdoc='{WASM}<p>sd</p>'></iframe>\
                     <iframe src='data:text/html,{WASM}<p>d</p>'></iframe>"
                ),
            ),
        ),
    ]);
    let url = |path: &str| srv.url_for_host("a.test", path);
    let committed = |tab: &OopifTab, urls: &[&str]| {
        let tree = tab.contents.frame_tree();
        let children = tree.children(tree.root());
        children.len() == urls.len()
            && children.iter().zip(urls).all(|(&child, url)| {
                tree.url(child).is_some_and(|at| at.ends_with(url)) && !tree.has_speculative(child)
            })
    };

    // In a wasm document.
    let mut tab = OopifTab::start(launcher());
    tab.navigate(url("/top"));
    tab.wait_for(|tab| committed(tab, &["about:srcdoc", "<p>d</p>", "/js", "/wasm"]));
    let tree = tab.contents.frame_tree();
    let children = tree.children(tree.root());
    let top = tree.renderer_id(tree.root()).unwrap();
    // No site: its parent's renderer, and so its engine.
    assert_eq!(tree.renderer_id(children[0]), Some(top), "srcdoc");
    assert_eq!(tree.renderer_id(children[1]), Some(top), "data:");
    // Its site's, by what each declares.
    let js = tree.renderer_id(children[2]).unwrap();
    assert_ne!(js, top, "a JS document of the same site");
    assert_eq!(tree.renderer_id(children[3]), Some(top), "a wasm document");
    assert_eq!(tab.hosts.len(), 2);

    // One with no site that the frame's own document goes to stays with
    // it: its renderer's engine, not its parent's.
    let js_frame = children[2];
    let url_of = |tab: &OopifTab| tab.contents.frame_tree().url(js_frame).map(str::to_owned);
    let settled = |tab: &OopifTab| !tab.contents.frame_tree().has_speculative(js_frame);
    tab.eval_main(
        "document.getElementById('js').src = \
         '/js?go=' + encodeURIComponent('data:text/html,<p>self</p>');",
    );
    tab.wait_for(|tab| {
        url_of(tab).as_deref() == Some("data:text/html,<p>self</p>") && settled(tab)
    });
    assert_eq!(tab.contents.frame_tree().renderer_id(js_frame), Some(js));
    assert_eq!(tab.hosts.len(), 2);

    // `about:blank`, of its initiator's origin, runs as its initiator: the
    // JS document that goes there itself stays, and its wasm parent
    // sending it there takes it back.
    tab.eval_main("document.getElementById('js').src = '/js?go=about:blank';");
    tab.wait_for(|tab| url_of(tab).as_deref() == Some("about:blank") && settled(tab));
    assert_eq!(tab.contents.frame_tree().renderer_id(js_frame), Some(js));
    assert_eq!(tab.hosts.len(), 2);
    tab.eval_main("document.getElementById('js').src = 'about:blank';");
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.renderer_id(js_frame) == Some(top) && !tree.has_speculative(js_frame)
    });
    assert_eq!(tab.contents.frame_tree().url(js_frame), Some("about:blank"));
    tab.wait_for(|tab| tab.hosts.len() == 1);
    tab.shutdown();

    // In a JS document: what they declare makes them no wasm documents.
    let mut tab = OopifTab::start(launcher());
    tab.navigate(url("/js-top"));
    tab.wait_for(|tab| committed(tab, &["about:srcdoc", "<p>d</p>"]));
    let tree = tab.contents.frame_tree();
    let children = tree.children(tree.root());
    let top = tree.renderer_id(tree.root());
    assert_eq!(tree.renderer_id(children[0]), top, "srcdoc");
    assert_eq!(tree.renderer_id(children[1]), top, "data:");
    assert_eq!(tab.hosts.len(), 1);
    tab.shutdown();
}

/// Child crash local sad frame + nested `A -> B -> A` teardown + recovery:
/// killing Process B marks only `B` crashed, tears down inner `A` cleanly
/// without harming main Process A, and re-navigating `iframe.src` recovers `B`
/// in a fresh process.
fn run_child_crash_nested_teardown_and_recovery(launcher: RendererLauncher, multi_process: bool) {
    let inner_srv = server(&[("/inner", Route::ok("text/html", "<p>inner-a</p>"))]);
    let inner_a_url = inner_srv.url_for_host("a.test", "/inner");
    let mid_srv = server(&[
        (
            "/mid",
            Route::ok(
                "text/html",
                format!("<iframe src=\"{inner_a_url}\"></iframe>"),
            ),
        ),
        ("/recovered", Route::ok("text/html", "<p>recovered-b</p>")),
    ]);
    let mid_b_url = mid_srv.url_for_host("b.test", "/mid");
    let recovered_b_url = mid_srv.url_for_host("b.test", "/recovered");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>main-alive</title><iframe id=\"f\" src=\"{mid_b_url}\"></iframe>"),
        ),
    )]);
    let outer_a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(launcher);
    tab.navigate(outer_a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let Some(&mid) = tree.children(tree.root()).first() else {
            return false;
        };
        let Some(&inner) = tree.children(mid).first() else {
            return false;
        };
        tree.url(inner) == Some(inner_a_url.as_str()) && !tree.has_speculative(inner)
    });
    let root = tab.contents.frame_tree().root();
    let child_b = tab.contents.frame_tree().children(root)[0];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_b = tab.contents.frame_tree().renderer_id(child_b).unwrap();
    let pid_b_before = tab.contents.frame_pid(&tab.hosts, child_b);
    assert_eq!(tab.contents.frame_tree().len(), 3);
    assert_eq!(tab.hosts.len(), 2);

    // Kill only Process B (via bad-message termination).
    tab.contents.received_bad_message_from(
        &mut tab.hosts,
        r_b,
        BadMessageReason::ProcessLockMismatch,
    );
    assert!(!tab.contents.is_crashed(), "main tab must stay alive");
    assert!(tab.contents.frame_tree().is_crashed(child_b));
    assert_eq!(
        tab.contents.frame_tree().children(child_b).len(),
        0,
        "nested A -> B -> A grandchild must be torn down when B crashes"
    );
    assert_eq!(tab.contents.frame_tree().len(), 2);
    assert_eq!(tab.hosts.len(), 1, "dead Process B must be released");
    assert_eq!(tab.eval_main("1 + 41"), json!(42));

    // Recover the crashed child iframe by navigating it to a fresh `b.test` URL.
    tab.eval_main(&format!(
        "document.getElementById('f').src = '{recovered_b_url}';"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child_b) == Some(recovered_b_url.as_str()) && !tree.has_speculative(child_b)
    });
    assert!(!tab.contents.frame_tree().is_crashed(child_b));
    let r_b2 = tab.contents.frame_tree().renderer_id(child_b).unwrap();
    assert_ne!(r_b2, r_a);
    assert_ne!(r_b2, r_b);
    assert_eq!(tab.hosts.len(), 2);
    if multi_process {
        let pid_b_after = tab.contents.frame_pid(&tab.hosts, child_b).unwrap();
        assert_ne!(Some(pid_b_after), pid_b_before);
    }
    tab.shutdown();
}

#[test]
fn child_crash_nested_teardown_and_recovery_in_process() {
    run_child_crash_nested_teardown_and_recovery(in_process_launcher(), false);
}

#[test]
fn child_crash_nested_teardown_and_recovery_multi_process() {
    run_child_crash_nested_teardown_and_recovery(as_a_process(), true);
}

/// If a cross-process `speculative` child host crashes before `DidCommitNavigation`,
/// the `speculative` slot is discarded while `current` stays live and intact.
#[test]
fn speculative_child_crash_leaves_current_document_intact() {
    let srv = server(&[
        ("/b", Route::ok("text/html", "<p>stay-b</p>")),
        ("/c", Route::ok("text/html", "<p>spec-c</p>")),
    ]);
    let b_url = srv.url_for_host("b.test", "/b");
    let c_url = srv.url_for_host("c.test", "/c");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top</title><iframe id=\"f\" src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let r_b = tab.contents.frame_tree().renderer_id(child).unwrap();

    // Trigger `B -> C` navigation; drive events until `speculative` is created
    // (before `DidCommitNavigation` from C is processed).
    let eval_id = tab.next_cdp_id;
    tab.next_cdp_id += 1;
    let msg = json!({
        "id": eval_id,
        "method": "Runtime.evaluate",
        "params": { "expression": format!("document.getElementById('f').src = '{c_url}';") }
    })
    .to_string();
    tab.contents
        .devtools_message("s1", msg, false)
        .expect("the command is sent");

    let deadline = Instant::now() + TIMEOUT;
    let mut spec_renderer: Option<RendererId> = None;
    while spec_renderer.is_none() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "timed out waiting for speculative host"
        );
        let Ok((_, event)) = tab
            .events_rx
            .recv_timeout(remaining.min(Duration::from_millis(20)))
        else {
            continue;
        };
        match event {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                // Intercept the first message (e.g., `RendererReady` or
                // `DidCommitNavigation`) from the speculative process and kill
                // it before `DidCommitNavigation` is delivered!
                if tab.contents.frame_tree().has_speculative(child)
                    && renderer != tab.contents.renderer_id()
                    && renderer != r_b
                {
                    spec_renderer = Some(renderer);
                    break;
                }
                if matches!(
                    tab.hosts.route(renderer, local_root, &msg),
                    HostRoute::LocalRoot { .. } | HostRoute::Renderer(_) | HostRoute::EveryTab
                ) && tab.contents.has_renderer(renderer)
                {
                    tab.contents
                        .on_renderer_message_from(&mut tab.hosts, renderer, &msg);
                }
            }
            ev => {
                tab.contents.on_navigation_event(&mut tab.hosts, ev);
            }
        }
    }
    let r_c = spec_renderer.expect("captured speculative renderer");
    tab.contents.received_bad_message_from(
        &mut tab.hosts,
        r_c,
        BadMessageReason::ProcessLockMismatch,
    );

    assert!(!tab.contents.is_crashed());
    assert!(!tab.contents.frame_tree().is_crashed(child));
    assert!(!tab.contents.frame_tree().has_speculative(child));
    assert_eq!(tab.contents.frame_tree().renderer_id(child), Some(r_b));
    assert_eq!(tab.contents.frame_tree().url(child), Some(b_url.as_str()));
    assert_eq!(
        tab.hosts.len(),
        2,
        "Process A and Process B both remain alive"
    );
    tab.shutdown();
}

/// Cross-process subframe session history traversal (`go_back` / `go_forward`)
/// switches the subframe cleanly between Process B and Process C.
#[test]
fn cross_process_subframe_history_back_and_forward() {
    let srv = server(&[
        ("/b", Route::ok("text/html", "<p>b</p>")),
        (
            "/c",
            Route::ok(
                "text/html",
                "<p>c</p><script>history.pushState(null, '', '#s');</script>",
            )
            .with_header("Cache-Control", "no-store")
            .then(
                Route::ok("text/html", "<p>c-reloaded</p>")
                    .with_header("Cache-Control", "no-store"),
            ),
        ),
    ]);
    let b_url = srv.url_for_host("b.test", "/b");
    let c_url = srv.url_for_host("c.test", "/c");
    let c_hash_url = format!("{c_url}#s");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>hist</title><iframe id=\"f\" src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();

    // Navigate iframe `B -> C` (which also pushes same-document `#s`).
    tab.eval_main(&format!("document.getElementById('f').src = '{c_url}';"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(c_hash_url.as_str()) && !tree.has_speculative(child)
    });
    let r_c = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(r_c, r_a);
    assert!(tab.contents.controller().can_go_back());

    // Crash the child (`c.test#s`) and go back one step to same-document
    // `c.test`: because the child crashed, `traverse` must force a fresh
    // `DifferentDocument` load instead of sending `TraverseHistory` to dead C.
    tab.contents.received_bad_message_from(
        &mut tab.hosts,
        r_c,
        BadMessageReason::ProcessLockMismatch,
    );
    assert!(tab.contents.frame_tree().is_crashed(child));
    assert!(tab.contents.go_back(&mut tab.hosts));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(c_url.as_str())
            && !tree.is_crashed(child)
            && !tree.has_speculative(child)
    });
    let r_c_recovered = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(r_c_recovered, r_a);
    assert_ne!(r_c_recovered, r_c);

    // Back: returns child to `b.test` in a `b.test`-locked process.
    assert!(tab.contents.go_back(&mut tab.hosts));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(b_url.as_str()) && !tree.has_speculative(child)
    });
    let r_b_back = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(r_b_back, r_a);
    assert_ne!(r_b_back, r_c_recovered);
    assert_eq!(tab.hosts.len(), 2);

    // Forward: returns child to `c.test` in a `c.test`-locked process.
    assert!(tab.contents.go_forward(&mut tab.hosts));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(c_url.as_str()) && !tree.has_speculative(child)
    });
    let r_c_fwd = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(r_c_fwd, r_a);
    assert_ne!(r_c_fwd, r_b_back);
    assert_eq!(tab.hosts.len(), 2);
    tab.shutdown();
}

/// Navigating the main frame to a site already hosted by an existing OOPIF
/// cleans up child local roots and stale proxies cleanly, leaving one host.
#[test]
fn main_navigation_to_existing_oopif_site_cleans_up_proxies() {
    let srv = server(&[
        ("/sub", Route::ok("text/html", "<p>sub-b</p>")),
        (
            "/top",
            Route::ok("text/html", "<title>top-b</title><p>ok</p>"),
        ),
    ]);
    let b_sub_url = srv.url_for_host("b.test", "/sub");
    let b_top_url = srv.url_for_host("b.test", "/top");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top-a</title><iframe src=\"{b_sub_url}\"></iframe>"),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_sub_url.as_str()) && !tree.has_speculative(c))
    });
    assert_eq!(tab.hosts.len(), 2);

    tab.navigate(b_top_url.clone());
    tab.wait_for(|tab| {
        tab.contents.last_committed_url() == Some(b_top_url.as_str())
            && tab.contents.title() == "top-b"
    });
    assert!(!tab.contents.is_crashed());
    assert_eq!(tab.contents.title(), "top-b");
    assert_eq!(tab.contents.frame_tree().len(), 1);
    assert_eq!(tab.hosts.len(), 1);
    tab.shutdown();
}

/// An unlocked `about:blank` main frame must not absorb a cross-site iframe
/// into its own process: the iframe isolates into a dedicated site-locked host.
#[test]
fn unlocked_about_blank_parent_isolates_cross_site_iframe() {
    let srv = server(&[("/b", Route::ok("text/html", "<p>b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate("about:blank");
    tab.wait_for(|tab| tab.contents.last_committed_url() == Some("about:blank"));
    let root = tab.contents.frame_tree().root();
    let r_blank = tab.contents.frame_tree().renderer_id(root).unwrap();

    tab.eval_main(&format!(
        "const f = document.createElement('iframe'); f.src = '{b_url}'; document.body.appendChild(f);"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    let child = tab.contents.frame_tree().children(root)[0];
    assert_ne!(
        tab.contents.frame_tree().renderer_id(child),
        Some(r_blank),
        "unlocked about:blank parent must not be locked to child's site"
    );
    assert_eq!(tab.hosts.len(), 2);
    tab.shutdown();
}

fn embedded_surfaces(frame: &CompositorFrame) -> Vec<(SurfaceId, Option<SurfaceId>)> {
    frame
        .render_pass_list
        .iter()
        .flat_map(|pass| {
            pass.quad_list
                .iter()
                .filter_map(|quad| match quad.material {
                    Material::Surface { surface_range, .. } => {
                        let cross_allocation_fallback = surface_range.start.filter(|s| {
                            s.frame_sink_id != surface_range.end.frame_sink_id
                                || s.local_surface_id.embed_token
                                    != surface_range.end.local_surface_id.embed_token
                        });
                        Some((surface_range.end, cross_allocation_fallback))
                    }
                    _ => None,
                })
        })
        .collect()
}

fn run_oopif_compositing_and_resize(launcher: RendererLauncher) {
    let srv = server(&[(
        "/child",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: transparent; }</style><div style='width: 50px; height: 50px; background: rgb(0, 128, 0)'></div>",
        ),
    )]);
    let b_url = srv.url_for_host("b.test", "/child");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0 }}</style>\
                 <iframe id='f' style='display: block; width: 200px; height: 120px; border: 5px solid black' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(launcher);
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let parent_sink = tab.contents.frame_tree().frame_sink_id(root).unwrap();
    let child_sink = tab.contents.frame_tree().frame_sink_id(child).unwrap();
    assert_ne!(parent_sink, child_sink);

    // Wait for Viz hierarchy, matching parent Material::Surface, and child's
    // 200x120 transparent-root CompositorFrame with identical EmbedToken.
    tab.wait_for(|tab| {
        tab.viz(|log| {
            if !log.hierarchy.contains(&(parent_sink, child_sink)) {
                return false;
            }
            let Some((_, parent_frame)) = log.latest_frames.get(&parent_sink) else {
                return false;
            };
            let Some((child_lsid, child_frame)) = log.latest_frames.get(&child_sink) else {
                return false;
            };
            let Some(child_pass) = child_frame.root_pass() else {
                return false;
            };
            let surfaces = embedded_surfaces(parent_frame);
            surfaces.len() == 1
                && surfaces[0].0.frame_sink_id == child_sink
                && surfaces[0].1.is_none()
                && surfaces[0].0.local_surface_id == *child_lsid
                && child_lsid.embed_token != EmbedToken::default()
                && child_lsid.parent_sequence_number >= 1
                && child_pass.output_rect.width == 200.0
                && child_pass.output_rect.height == 120.0
                && child_frame.metadata.root_background_color == Color::TRANSPARENT
        })
    });

    // Verify Viz SurfaceAggregator cleanly aggregates parent + child frames
    // under the registered hierarchy and EmbedToken.
    let first_lsid = tab.viz(|log| {
        let (parent_lsid, parent_frame) = log.latest_frames.get(&parent_sink).unwrap().clone();
        let (child_lsid, child_frame) = log.latest_frames.get(&child_sink).unwrap().clone();
        let mut manager = SurfaceManager::default();
        manager.register_hierarchy(parent_sink, child_sink);
        manager.submit(parent_sink, parent_lsid, parent_frame, HashMap::new());
        manager.submit(child_sink, child_lsid, child_frame, HashMap::new());
        let mut agg = SurfaceAggregator::default();
        let aggregated = agg.aggregate(&manager, parent_sink).unwrap();
        assert!(
            aggregated.embedded.contains(&child_sink),
            "child_sink must be tracked as embedded after aggregation"
        );
        assert!(
            aggregated.render_pass_list.iter().all(|p| {
                p.quad_list
                    .iter()
                    .all(|q| !matches!(q.material, Material::Surface { .. }))
            }),
            "all embedded surfaces must be resolved during aggregation"
        );
        child_lsid
    });

    // Resizing the iframe bumps parent_sequence_number while preserving
    // EmbedToken, updates child output_rect to 300x180, and updates parent's
    // embedded SurfaceId in place.
    tab.eval_main("document.getElementById('f').style.width = '300px'; document.getElementById('f').style.height = '180px';");
    tab.wait_for(|tab| {
        tab.viz(|log| {
            let Some((_, parent_frame)) = log.latest_frames.get(&parent_sink) else {
                return false;
            };
            let Some((child_lsid, child_frame)) = log.latest_frames.get(&child_sink) else {
                return false;
            };
            let Some(child_pass) = child_frame.root_pass() else {
                return false;
            };
            let surfaces = embedded_surfaces(parent_frame);
            surfaces.len() == 1
                && surfaces[0].0.frame_sink_id == child_sink
                && surfaces[0].0.local_surface_id == *child_lsid
                && child_lsid.embed_token == first_lsid.embed_token
                && child_lsid.parent_sequence_number > first_lsid.parent_sequence_number
                && child_pass.output_rect.width == 300.0
                && child_pass.output_rect.height == 180.0
        })
    });

    tab.shutdown();
}

#[test]
fn oopif_compositing_embeds_child_surface_with_hierarchy_and_resize_in_process() {
    run_oopif_compositing_and_resize(in_process_launcher());
}

#[test]
fn oopif_compositing_embeds_child_surface_with_hierarchy_and_resize_multi_process() {
    run_oopif_compositing_and_resize(as_a_process());
}

/// Nested `A -> B -> C` and same-site re-entry `A -> B -> A` establish 2-level
/// Viz `FrameSinkHierarchy` chains and submit matching `Material::Surface`
/// embeddings across all three local roots in real multi-process mode.
#[test]
fn oopif_nested_a_b_c_and_a_b_a_compositing_hierarchy_multi_process() {
    let srv_c = server(&[(
        "/leaf",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: blue; }</style>",
        ),
    )]);
    let c_url = srv_c.url_for_host("c.test", "/leaf");
    let srv_a_inner = server(&[(
        "/inner",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: green; }</style>",
        ),
    )]);
    let a_inner_url = srv_a_inner.url_for_host("a.test", "/inner");
    let srv_b = server(&[(
        "/mid",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0 }}</style>\
                 <iframe style='display: block; width: 100px; height: 60px; border: 0' src='{c_url}'></iframe>\
                 <iframe style='display: block; width: 100px; height: 60px; border: 0' src='{a_inner_url}'></iframe>"
            ),
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/mid");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0 }}</style>\
                 <iframe style='display: block; width: 300px; height: 200px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(as_a_process());
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let Some(&b) = tree.children(tree.root()).first() else {
            return false;
        };
        let grandchildren = tree.children(b);
        grandchildren.len() == 2
            && grandchildren.iter().all(|&g| {
                !tree.has_speculative(g)
                    && matches!(
                        tree.url(g),
                        Some(u) if u == c_url.as_str() || u == a_inner_url.as_str()
                    )
            })
    });
    let root = tab.contents.frame_tree().root();
    let b = tab.contents.frame_tree().children(root)[0];
    let grandchildren = tab.contents.frame_tree().children(b);
    let sink_a = tab.contents.frame_tree().frame_sink_id(root).unwrap();
    let sink_b = tab.contents.frame_tree().frame_sink_id(b).unwrap();
    let sink_g0 = tab
        .contents
        .frame_tree()
        .frame_sink_id(grandchildren[0])
        .unwrap();
    let sink_g1 = tab
        .contents
        .frame_tree()
        .frame_sink_id(grandchildren[1])
        .unwrap();
    assert_eq!(
        tab.hosts.len(),
        3,
        "A (shared by root and inner A), B, and C"
    );

    tab.wait_for(|tab| {
        tab.viz(|log| {
            log.hierarchy.contains(&(sink_a, sink_b))
                && log.hierarchy.contains(&(sink_b, sink_g0))
                && log.hierarchy.contains(&(sink_b, sink_g1))
                && log.latest_frames.get(&sink_b).is_some_and(|(_, fb)| {
                    let s = embedded_surfaces(fb);
                    s.iter().any(|(id, _)| id.frame_sink_id == sink_g0)
                        && s.iter().any(|(id, _)| id.frame_sink_id == sink_g1)
                })
                && log.latest_frames.get(&sink_g0).is_some_and(|(_, f)| {
                    f.root_pass().is_some_and(|p| {
                        p.output_rect.width == 100.0 && p.output_rect.height == 60.0
                    })
                })
                && log.latest_frames.get(&sink_g1).is_some_and(|(_, f)| {
                    f.root_pass().is_some_and(|p| {
                        p.output_rect.width == 100.0 && p.output_rect.height == 60.0
                    })
                })
        })
    });
    tab.shutdown();
}

fn run_oopif_offscreen_throttling(launcher: RendererLauncher) {
    let srv_b = server(&[
        (
            "/offscreen",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; background: orange; }</style>\
                 <script>\
                   setTimeout(() => { fetch('/timer-fired'); }, 10);\
                   function raf() { requestAnimationFrame(raf); }\
                   requestAnimationFrame(raf);\
                 </script>",
            ),
        ),
        ("/timer-fired", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv_b.url_for_host("b.test", "/offscreen");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0 }}</style>\
                 <div style='height: 2000px'></div>\
                 <iframe id='f' style='display: block; width: 200px; height: 150px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(launcher);
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let child_sink = tab.contents.frame_tree().frame_sink_id(child).unwrap();

    // Offscreen child pauses BeginFrame (SetNeedsBeginFrame(false)) while its
    // DOM timer still fires normally.
    tab.wait_for(|tab| {
        srv_b.requests().iter().any(|r| r.target == "/timer-fired")
            && tab.viz(|log| log.needs_begin_frame.get(&child_sink) == Some(&false))
    });
    let frames_before_scroll =
        tab.viz(|log| log.frame_counts.get(&child_sink).copied().unwrap_or(0));

    // Scrolling the parent brings the iframe into the 480px viewport: child
    // unthrottles, resumes BeginFrame, and submits a 200x150 frame.
    tab.eval_main("window.scrollTo(0, 1900);");
    tab.wait_for(|tab| {
        tab.viz(|log| {
            log.needs_begin_frame.get(&child_sink) == Some(&true)
                && log.frame_counts.get(&child_sink).copied().unwrap_or(0) > frames_before_scroll
                && log.latest_frames.get(&child_sink).is_some_and(|(_, f)| {
                    f.root_pass().is_some_and(|p| {
                        p.output_rect.width == 200.0 && p.output_rect.height == 150.0
                    })
                })
        })
    });
    tab.shutdown();
}

#[test]
fn oopif_offscreen_throttling_pauses_begin_frame_and_scroll_in_resumes_in_process() {
    run_oopif_offscreen_throttling(in_process_launcher());
}

#[test]
fn oopif_offscreen_throttling_pauses_begin_frame_and_scroll_in_resumes_multi_process() {
    run_oopif_offscreen_throttling(as_a_process());
}

/// A cross-process subframe swap (`Remote -> Remote`) immediately unregisters
/// and invalidates the old child sink without cross-origin fallback content,
/// registers the new child sink hierarchy, and updates the parent's surface.
#[test]
fn oopif_remote_to_remote_swap_revokes_old_sink_and_hierarchy_immediately() {
    let srv_b = server(&[(
        "/b",
        Route::ok(
            "text/html",
            "<!doctype html><style>body { background: red; }</style>",
        ),
    )]);
    let srv_c = server(&[(
        "/c",
        Route::ok(
            "text/html",
            "<!doctype html><style>body { background: blue; }</style>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/b");
    let c_url = srv_c.url_for_host("c.test", "/c");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0 }}</style>\
                 <iframe id='f' style='display: block; width: 180px; height: 100px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(as_a_process());
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let parent_sink = tab.contents.frame_tree().frame_sink_id(root).unwrap();
    let sink_b = tab.contents.frame_tree().frame_sink_id(child).unwrap();
    tab.wait_for(|tab| {
        tab.viz(|log| {
            log.hierarchy.contains(&(parent_sink, sink_b))
                && log.latest_frames.contains_key(&sink_b)
        })
    });

    // Navigate the remote iframe to c.test (`Remote -> Remote`).
    tab.eval_main(&format!("document.getElementById('f').src = '{c_url}';"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(c_url.as_str()) && !tree.has_speculative(child)
    });
    let sink_c = tab.contents.frame_tree().frame_sink_id(child).unwrap();
    assert_ne!(sink_b, sink_c);

    tab.wait_for(|tab| {
        tab.viz(|log| {
            !log.hierarchy.contains(&(parent_sink, sink_b))
                && log.unregistered_hierarchy.contains(&(parent_sink, sink_b))
                && log.invalidated_sinks.contains(&sink_b)
                && log.hierarchy.contains(&(parent_sink, sink_c))
                && log.latest_frames.get(&parent_sink).is_some_and(|(_, f)| {
                    let s = embedded_surfaces(f);
                    s.len() == 1 && s[0].0.frame_sink_id == sink_c && s[0].1.is_none()
                })
                && log.latest_frames.get(&sink_c).is_some_and(|(_, f)| {
                    f.root_pass().is_some_and(|p| {
                        p.output_rect.width == 180.0 && p.output_rect.height == 100.0
                    })
                })
        })
    });
    tab.shutdown();
}

/// Crashing an OOPIF revokes its hierarchy and sink, causes the live parent to
/// stop embedding it (painting the local sad frame instead), and navigating the
/// crashed iframe to another site restores live `Material::Surface` embedding.
#[test]
fn oopif_child_crash_revokes_hierarchy_paints_sad_frame_and_recovers_multi_process() {
    let srv_b = server(&[(
        "/b",
        Route::ok(
            "text/html",
            "<!doctype html><style>body { background: red; }</style>",
        ),
    )]);
    let srv_c = server(&[(
        "/c",
        Route::ok(
            "text/html",
            "<!doctype html><style>body { background: lime; }</style>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/b");
    let c_url = srv_c.url_for_host("c.test", "/c");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0 }}</style>\
                 <iframe id='f' style='display: block; width: 160px; height: 120px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(as_a_process());
    tab.navigate(a_url);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let parent_sink = tab.contents.frame_tree().frame_sink_id(root).unwrap();
    let sink_b = tab.contents.frame_tree().frame_sink_id(child).unwrap();
    let r_b = tab.contents.frame_tree().renderer_id(child).unwrap();

    tab.wait_for(|tab| {
        tab.viz(|log| {
            log.latest_frames
                .get(&parent_sink)
                .is_some_and(|(_, f)| embedded_surfaces(f).len() == 1)
        })
    });

    // Kill the child process: parent stays alive, hierarchy is revoked, and
    // parent submits a new frame with zero Material::Surface quads (sad frame).
    tab.contents
        .received_bad_message_from(&mut tab.hosts, r_b, BadMessageReason::Channel);
    assert!(tab.contents.frame_tree().is_crashed(child));
    assert!(!tab.contents.is_crashed());
    tab.wait_for(|tab| {
        tab.viz(|log| {
            !log.hierarchy.contains(&(parent_sink, sink_b))
                && log.unregistered_hierarchy.contains(&(parent_sink, sink_b))
                && log.invalidated_sinks.contains(&sink_b)
                && log
                    .latest_frames
                    .get(&parent_sink)
                    .is_some_and(|(_, f)| embedded_surfaces(f).is_empty())
        })
    });

    // Recover by navigating the crashed iframe to c.test.
    tab.eval_main(&format!("document.getElementById('f').src = '{c_url}';"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        !tree.is_crashed(child)
            && tree.url(child) == Some(c_url.as_str())
            && !tree.has_speculative(child)
    });
    let sink_c = tab.contents.frame_tree().frame_sink_id(child).unwrap();
    tab.wait_for(|tab| {
        tab.viz(|log| {
            log.hierarchy.contains(&(parent_sink, sink_c))
                && log.latest_frames.get(&parent_sink).is_some_and(|(_, f)| {
                    let s = embedded_surfaces(f);
                    s.len() == 1 && s[0].0.frame_sink_id == sink_c
                })
                && log.latest_frames.get(&sink_c).is_some_and(|(_, f)| {
                    f.root_pass().is_some_and(|p| {
                        p.output_rect.width == 160.0 && p.output_rect.height == 120.0
                    })
                })
        })
    });
    tab.shutdown();
}

/// `WebContents::request_visual_state` holds `ContentsEvent::VisualStateReady`
/// until Viz confirms `FrameTokenChanged` for every participating live
/// unthrottled local root, converges parent/child `LocalSurfaceId` versions
/// across nested `A -> B -> C` frames, skips throttled offscreen children
/// without hanging, and recovers if a child crashes mid-request.
#[test]
fn visual_state_waits_for_viz_frame_token_and_converges_nested_oopifs() {
    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 0, 255); }</style>c",
        ),
    )]);
    let c_url = srv_c.url_for_host("c.test", "/");
    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(0, 255, 0); }}</style>\
                 <iframe style='display: block; width: 100px; height: 60px; border: 0' src='{c_url}'></iframe>"
            ),
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_off = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: yellow; }</style>off",
        ),
    )]);
    let off_url = srv_off.url_for_host("off.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe style='display: block; width: 200px; height: 120px; border: 0' src='{b_url}'></iframe>\
                 <div style='height: 1500px'></div>\
                 <iframe style='display: block; width: 120px; height: 80px; border: 0' src='{off_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    // Manual Viz pump so we can explicitly hold `FrameTokenChanged` for one
    // sink and prove `ContentsEvent::VisualStateReady` waits for Viz.
    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (events_tx, events_rx) = unbounded();
    let viz_host = events_tx.clone();
    let mut hosts = RenderProcessHosts::new();
    let mut contents = WebContents::new(
        TabId(0),
        &mut hosts,
        RendererFlags {
            test_fonts: true,
            web_tests: false,
            hide_scrollbars: false,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: true,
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
        },
        in_process_launcher(),
        viz_tx.clone(),
        site_partition(),
        Box::new(move |tab, ev| {
            let _ = events_tx.send((tab, ev));
        }),
    )
    .expect("tab starts");
    contents.resize(Size::new(400, 300), 1.0);
    contents.navigate(&mut hosts, a_url);

    let mut begin_frames = BeginFrameSource::new();
    let mut clients: HashSet<FrameSinkId> = HashSet::new();
    let mut latest_frames: HashMap<FrameSinkId, (LocalSurfaceId, CompositorFrame)> = HashMap::new();
    let mut held_sink: Option<FrameSinkId> = None;
    let mut held_tokens: Vec<(FrameSinkId, u64, LocalSurfaceId)> = Vec::new();
    let mut ready_states: Vec<(u64, Option<u64>)> = Vec::new();
    let mut frame_time = 0.0;

    let pump = |contents: &mut WebContents,
                hosts: &mut RenderProcessHosts,
                begin_frames: &mut BeginFrameSource,
                clients: &mut HashSet<FrameSinkId>,
                latest_frames: &mut HashMap<FrameSinkId, (LocalSurfaceId, CompositorFrame)>,
                held_sink: Option<FrameSinkId>,
                held_tokens: &mut Vec<(FrameSinkId, u64, LocalSurfaceId)>,
                ready_states: &mut Vec<(u64, Option<u64>)>,
                frame_time: &mut f64| {
        while let Ok(msg) = viz_rx.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, client) => {
                    begin_frames.add_client(sink, begin_frames_to(client));
                    clients.insert(sink);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                }
                VizMsg::FrameSink(sink, msg) => {
                    begin_frames.did_receive(sink, &msg);
                    if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    } = msg
                    {
                        let token = frame.metadata.frame_token;
                        latest_frames.insert(sink, (local_surface_id, frame));
                        if held_sink == Some(sink) {
                            held_tokens.push((sink, token, local_surface_id));
                        } else if clients.contains(&sink) {
                            viz_tells_the_browser(
                                &viz_host,
                                VizHostMsg::FrameTokenChanged(sink, token, local_surface_id),
                            );
                        }
                    }
                }
                _ => {}
            }
        }
        if begin_frames.wants_begin_frame() {
            begin_frames.issue(*frame_time);
            *frame_time += 1000.0 / 60.0;
        }
        if let Ok((_, event)) = events_rx.recv_timeout(Duration::from_millis(10)) {
            match event {
                ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg,
                } => match hosts.route(renderer, local_root, &msg) {
                    HostRoute::LocalRoot { .. } | HostRoute::Renderer(_) | HostRoute::EveryTab
                        if contents.has_renderer(renderer) =>
                    {
                        contents.on_renderer_message_from(hosts, renderer, &msg);
                    }
                    HostRoute::Bad(_, reason) if contents.has_renderer(renderer) => {
                        contents.received_bad_message_from(hosts, renderer, reason);
                    }
                    _ => {}
                },
                ContentsEvent::VisualStateReady {
                    request_id,
                    frame_token,
                } => ready_states.push((request_id, frame_token)),
                ContentsEvent::BadMessage { renderer, reason } => {
                    if contents.has_renderer(renderer) {
                        contents.received_bad_message_from(hosts, renderer, reason);
                    }
                }
                event => contents.on_navigation_event(hosts, event),
            }
        }
    };

    // Wait until A, B, C, and offscreen `off.test` have all committed and
    // finished loading (`!has_pending_subframe_loads()`).
    let deadline = Instant::now() + TIMEOUT;
    while {
        let tree = contents.frame_tree();
        let root = tree.root();
        let children = tree.children(root);
        let ready_tree = children.len() == 2
            && !tree.children(children[0]).is_empty()
            && !contents.has_pending_subframe_loads();
        !ready_tree
    } {
        assert!(Instant::now() < deadline, "nested OOPIFs finish loading");
        pump(
            &mut contents,
            &mut hosts,
            &mut begin_frames,
            &mut clients,
            &mut latest_frames,
            held_sink,
            &mut held_tokens,
            &mut ready_states,
            &mut frame_time,
        );
    }

    let root = contents.frame_tree().root();
    let children = contents.frame_tree().children(root);
    let node_b = children[0];
    let node_off = children[1];
    let node_c = contents.frame_tree().children(node_b)[0];
    let sink_a = contents.frame_tree().frame_sink_id(root).unwrap();
    let sink_b = contents.frame_tree().frame_sink_id(node_b).unwrap();
    let sink_c = contents.frame_tree().frame_sink_id(node_c).unwrap();
    assert!(contents.frame_tree().frame_sink_id(node_off).is_some());

    // Hold `FrameTokenChanged` on sink_b while requesting visual state #101:
    // the offscreen `off.test` child is throttled and must be skipped, while
    // `VisualStateReady` must stay held until Viz confirms sink_b's token.
    held_sink = Some(sink_b);
    contents.request_visual_state(101);
    let wait_until = Instant::now() + Duration::from_millis(400);
    while Instant::now() < wait_until || held_tokens.is_empty() {
        assert!(
            Instant::now() < deadline,
            "sink_b submits a frame while its FrameTokenChanged is held"
        );
        pump(
            &mut contents,
            &mut hosts,
            &mut begin_frames,
            &mut clients,
            &mut latest_frames,
            held_sink,
            &mut held_tokens,
            &mut ready_states,
            &mut frame_time,
        );
        assert!(
            ready_states.is_empty(),
            "VisualStateReady must wait for Viz FrameTokenChanged on child sink_b"
        );
    }

    // Release held `FrameTokenChanged` tokens for sink_b: now #101 must settle
    // with converged parent/child LocalSurfaceIds across A -> B -> C.
    held_sink = None;
    for (sink, token, local_surface_id) in held_tokens.drain(..) {
        if clients.contains(&sink) {
            viz_tells_the_browser(
                &viz_host,
                VizHostMsg::FrameTokenChanged(sink, token, local_surface_id),
            );
        }
    }
    while !ready_states.iter().any(|&(id, _)| id == 101) {
        assert!(
            Instant::now() < deadline,
            "VisualStateReady #101 arrives once Viz confirms all tokens"
        );
        pump(
            &mut contents,
            &mut hosts,
            &mut begin_frames,
            &mut clients,
            &mut latest_frames,
            held_sink,
            &mut held_tokens,
            &mut ready_states,
            &mut frame_time,
        );
    }
    let (_, main_token) = ready_states
        .iter()
        .find(|&&(id, _)| id == 101)
        .copied()
        .unwrap();
    assert!(main_token.is_some());
    let (_, frame_a) = latest_frames.get(&sink_a).expect("A frame");
    let (lsid_b, frame_b) = latest_frames.get(&sink_b).expect("B frame");
    let (lsid_c, _) = latest_frames.get(&sink_c).expect("C frame");
    let emb_a = embedded_surfaces(frame_a);
    let emb_b = embedded_surfaces(frame_b);
    assert!(
        emb_a.iter().any(|(s, _)| *s
            == SurfaceId {
                frame_sink_id: sink_b,
                local_surface_id: *lsid_b,
            }),
        "A's converged frame must embed B's exact LocalSurfaceId"
    );
    assert!(
        emb_b.iter().any(|(s, _)| *s
            == SurfaceId {
                frame_sink_id: sink_c,
                local_surface_id: *lsid_c,
            }),
        "B's converged frame must embed C's exact LocalSurfaceId"
    );

    // Crash B while visual state #102 is already in wave 2 waiting on B
    // (after wave 1 already synced A into `synced_roots`): #102 must not hang,
    // and `dirty_roots` must trigger a re-wave on A so its post-crash frame
    // replaces crashed B with a sad frame before #102 completes.
    let r_b = contents.frame_tree().renderer_id(node_b).unwrap();
    held_sink = Some(sink_b);
    held_tokens.clear();
    contents.request_visual_state(102);
    while held_tokens.is_empty() {
        assert!(
            Instant::now() < deadline,
            "wave 2 reaches sink_b after wave 1 synced A"
        );
        pump(
            &mut contents,
            &mut hosts,
            &mut begin_frames,
            &mut clients,
            &mut latest_frames,
            held_sink,
            &mut held_tokens,
            &mut ready_states,
            &mut frame_time,
        );
    }
    assert!(
        !ready_states.iter().any(|&(id, _)| id == 102),
        "#102 must still wait on sink_b before crash"
    );
    held_sink = None;
    held_tokens.clear();
    contents.received_bad_message_from(&mut hosts, r_b, BadMessageReason::Channel);
    while !ready_states.iter().any(|&(id, _)| id == 102) {
        assert!(
            Instant::now() < deadline,
            "VisualStateReady #102 completes cleanly when child B crashes mid-request"
        );
        pump(
            &mut contents,
            &mut hosts,
            &mut begin_frames,
            &mut clients,
            &mut latest_frames,
            held_sink,
            &mut held_tokens,
            &mut ready_states,
            &mut frame_time,
        );
    }
    let (_, frame_a_after) = latest_frames.get(&sink_a).expect("A frame after B crash");
    assert!(
        !embedded_surfaces(frame_a_after)
            .iter()
            .any(|(s, _)| s.frame_sink_id == sink_b),
        "A's post-crash visual state frame must replace crashed B with a sad frame"
    );

    contents.shutdown(&mut hosts);
}

/// Parent-initiated child navigation (`BeginNavigationKind::To`) and owner
/// mutations (`DidChangeFramePolicy`, `DidDetachFrame`) arriving with a
/// retired child `LocalFrameToken` while `SwapLocalToRemote` is still in
/// flight must resolve to the live swapped child instead of being silently
/// dropped, while self-navigation from the retired child document and `Reload`
/// stay dropped.
#[test]
fn parent_navigation_and_owner_ops_using_retired_child_token_succeed_while_swap_in_flight() {
    let srv = server(&[
        ("/two-c", Route::ok("text/html", "<title>two-c</title>")),
        ("/two-b", Route::ok("text/html", "<title>two-b</title>")),
        ("/nope", Route::ok("text/html", "<title>nope</title>")),
    ]);
    let two_c_url = srv.url_for_host("c.test", "/two-c");
    let two_b_url = srv.url_for_host("b.test", "/two-b");
    let nope_url = srv.url_for_host("b.test", "/nope");
    let top_srv = server(&[(
        "/",
        Route::ok("text/html", "<title>top</title><iframe name=two></iframe>"),
    )]);

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).len() == 1
    });

    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let root_token = tab.contents.frame_tree().local_token(root).unwrap();
    let old_local_two = tab.contents.frame_tree().local_token(child).unwrap();
    assert_eq!(tab.contents.frame_tree().renderer_id(child), Some(r_a));

    // Move `two` to c.test so `old_local_two` is retired and replaced by a
    // remote proxy in Process A (`r_a`). Hold lifecycle acks from `r_a` so
    // steps 1-5 deterministically observe the pre-ack in-flight swap window.
    let prev_ack = tab.acked_lifecycle_epoch(r_a);
    tab.set_hold_lifecycle_acks(true);
    tab.eval_main(&format!(
        "document.querySelector('[name=two]').src = '{two_c_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(two_c_url.as_str())
            && !tree.has_speculative(child)
            && !tab.contents.has_pending_subframe_loads()
            && tree.renderer_id(child).is_some_and(|r| r != r_a)
    });
    let r_c = tab.contents.frame_tree().renderer_id(child).unwrap();
    assert_ne!(r_c, r_a);

    // 1. Self-navigation initiated by the retired child document itself must
    //    be dropped without crashing `r_a`.
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(old_local_two),
            initiator: old_local_two,
            id: 9001,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(nope_url.clone()).unwrap(),
                replace: false,
                post_data: None,
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: false,
            referrer_policy: Default::default(),
        },
    );
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![9001] },
    );
    assert!(!tab.contents.is_crashed());
    assert!(
        !tab.contents.has_pending_subframe_loads(),
        "retired child self-navigation must be dropped"
    );
    assert!(
        !srv.requests().iter().any(|r| r.target == "/nope"),
        "retired child self-navigation must be dropped"
    );

    // 2. Parent `Reload` targeting the retired child local token must also stay
    //    dropped (the old local document is gone).
    let two_c_requests_before = srv
        .requests()
        .iter()
        .filter(|r| r.target == "/two-c")
        .count();
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(old_local_two),
            initiator: root_token,
            id: 9002,
            kind: BeginNavigationKind::Reload,
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: false,
            referrer_policy: Default::default(),
        },
    );
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![9002] },
    );
    assert!(!tab.contents.is_crashed());
    assert!(
        !tab.contents.has_pending_subframe_loads(),
        "Reload via retired local token must be dropped"
    );
    assert_eq!(
        srv.requests()
            .iter()
            .filter(|r| r.target == "/two-c")
            .count(),
        two_c_requests_before,
        "Reload via retired local token must be dropped"
    );

    // 3. Parent `DidChangeFramePolicy` using `old_local_two` updates `child`'s
    //    pending sandbox flags (effective on the next navigation below).
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::DidChangeFramePolicy {
            frame: FrameToken::Local(old_local_two),
            sandbox: SandboxFlags::SCRIPTS,
            container_policy: protocol::permissions_policy::WireContainerPolicy::empty(),
        },
    );

    // 4. Parent-initiated `To` navigation (`iframe.src = two_b_url`) using
    //    `old_local_two` must resolve the live swapped child, commit in b.test,
    //    and apply the sandbox flags set in step 3.
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(old_local_two),
            initiator: root_token,
            id: 9003,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(two_b_url.clone()).unwrap(),
                replace: false,
                post_data: None,
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: false,
            referrer_policy: Default::default(),
        },
    );
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![9003] },
    );
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(two_b_url.as_str())
            && !tree.has_speculative(child)
            && tree
                .renderer_id(child)
                .is_some_and(|r| r != r_a && r != r_c)
    });
    assert_eq!(
        tab.contents.frame_tree().sandbox(child),
        SandboxFlags::SCRIPTS
    );

    // 5. Parent `DidDetachFrame` using `old_local_two` detaches `child`, and a
    //    duplicate detach afterwards is cleanly ignored without crashing `r_a`.
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::DidDetachFrame {
            frame: FrameToken::Local(old_local_two),
        },
    );
    assert!(tab.contents.frame_tree().children(root).is_empty());
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::DidDetachFrame {
            frame: FrameToken::Local(old_local_two),
        },
    );
    assert!(!tab.contents.is_crashed());

    // 6. Once `r_a` acknowledges the retirement epoch, `old_local_two` is
    //    reclaimed and reusing it must terminate `r_a` as a bad message.
    tab.flush_lifecycle_acks();
    tab.wait_for(|tab| tab.acked_lifecycle_epoch(r_a) > prev_ack);
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::DidDetachFrame {
            frame: FrameToken::Local(old_local_two),
        },
    );
    assert!(
        tab.contents.is_crashed(),
        "reusing a retired token after its epoch ack must be rejected"
    );

    tab.shutdown();
}

/// Both `replace_renderer` (including reusing a warm site-locked process) and
/// `prepare_subframe_commit` must enqueue `VizMsg::RegisterFrameSinkId`
/// strictly before sending `CreateLocalRoot` so the renderer's first
/// `SetNeedsBeginFrame` / `SubmitCompositorFrame` can never beat registration
/// and be dropped by `BeginFrameSource`, and interactive (`automation: false`)
/// clicks work immediately after a main-frame swap.
#[test]
fn register_frame_sink_id_precedes_renderer_frames_on_swap_and_subframe() {
    let srv = server(&[
        ("/one", Route::ok("text/html", "<title>one</title><p>b</p>")),
        ("/two", Route::ok("text/html", "<title>two</title><p>c</p>")),
        (
            "/two-b",
            Route::ok("text/html", "<title>two-b</title><p>b2</p>"),
        ),
        (
            "/main-b",
            Route::ok(
                "text/html",
                "<!doctype html><title>main-b</title>\
                 <style>html,body{margin:0;width:100%;height:100%;}</style>\
                 <script>document.addEventListener('click', () => { document.title = 'clicked-b'; });</script>",
            ),
        ),
    ]);
    let one_url = srv.url_for_host("b.test", "/one");
    let two_url = srv.url_for_host("c.test", "/two");
    let two_b_url = srv.url_for_host("b.test", "/two-b");
    let main_b_url = srv.url_for_host("b.test", "/main-b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><title>top</title>\
                 <style>html,body{{margin:0;width:100%;height:100%;}}</style>\
                 <iframe name=one src='{one_url}'></iframe>\
                 <iframe name=two src='{two_url}'></iframe>\
                 <script>document.addEventListener('click', () => {{ \
                 document.querySelector('[name=two]').src = '{two_b_url}'; \
                 }}, {{ once: true }});</script>"
            ),
        ),
    )]);

    // Use a rendezvous (`bounded(0)`) Viz channel so the pump can verify
    // `RegisterFrameSinkId` arrives strictly before any `FrameSink` message
    // for every newly created local root (subframe and replaced main frame).
    let (viz_tx, viz_rx) = crossbeam_channel::bounded::<VizMsg>(0);
    let premature = Arc::new(Mutex::new(Vec::<(FrameSinkId, String)>::new()));
    let drawn_sinks = Arc::new(Mutex::new(HashSet::<FrameSinkId>::new()));
    let viz_events = Arc::new(Mutex::new(Vec::<(bool, FrameSinkId)>::new()));
    let premature_pump = Arc::clone(&premature);
    let drawn_pump = Arc::clone(&drawn_sinks);
    let events_pump = Arc::clone(&viz_events);
    let (events_tx, events_rx) = unbounded();
    let viz_host = events_tx.clone();
    let pump_thread = std::thread::spawn(move || {
        let mut begin_frames = BeginFrameSource::new();
        let mut clients: HashSet<FrameSinkId> = HashSet::new();
        let mut registered: HashSet<FrameSinkId> = HashSet::new();
        let mut invalidated: HashSet<FrameSinkId> = HashSet::new();
        let mut frame_time = 0.0;
        loop {
            if begin_frames.wants_begin_frame() {
                begin_frames.issue(frame_time);
                frame_time += 1000.0 / 60.0;
            }
            match viz_rx.recv() {
                Ok(VizMsg::RegisterFrameSinkId(sink, _, client)) => {
                    registered.insert(sink);
                    events_pump.lock().unwrap().push((true, sink));
                    begin_frames.add_client(sink, begin_frames_to(client));
                    clients.insert(sink);
                }
                Ok(VizMsg::InvalidateFrameSinkId(sink)) => {
                    invalidated.insert(sink);
                    events_pump.lock().unwrap().push((false, sink));
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                }
                Ok(VizMsg::FrameSink(sink, msg)) => {
                    if !registered.contains(&sink) && !invalidated.contains(&sink) {
                        premature_pump
                            .lock()
                            .unwrap()
                            .push((sink, format!("{msg:?}")));
                    }
                    begin_frames.did_receive(sink, &msg);
                    if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    } = msg
                    {
                        drawn_pump.lock().unwrap().insert(sink);
                        if clients.contains(&sink) {
                            viz_tells_the_browser(
                                &viz_host,
                                VizHostMsg::FrameTokenChanged(
                                    sink,
                                    frame.metadata.frame_token,
                                    local_surface_id,
                                ),
                            );
                        }
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
    });

    let mut hosts = RenderProcessHosts::new();
    let mut contents = WebContents::new(
        TabId(0),
        &mut hosts,
        RendererFlags {
            test_fonts: true,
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
            parser_budget: Default::default(),
            new_content_rendering_delay: Duration::ZERO,
        },
        in_process_launcher(),
        viz_tx.clone(),
        site_partition(),
        Box::new(move |tab, ev| {
            let _ = events_tx.send((tab, ev));
        }),
    )
    .expect("tab starts");
    contents.resize(Size::new(640, 480), 1.0);
    contents.set_focus(true);
    contents.navigate(&mut hosts, top_srv.url_for_host("a.test", "/"));

    fn drive_until(
        events_rx: &Receiver<(Option<TabId>, ContentsEvent)>,
        contents: &mut WebContents,
        hosts: &mut RenderProcessHosts,
        mut pred: impl FnMut(&WebContents) -> bool,
    ) {
        let deadline = Instant::now() + TIMEOUT;
        while !pred(contents) {
            assert!(Instant::now() < deadline, "timed out waiting for tab state");
            if let Ok((_, ev)) = events_rx.recv_timeout(Duration::from_millis(20)) {
                match ev {
                    ContentsEvent::Renderer {
                        renderer,
                        local_root,
                        msg,
                    } => match hosts.route(renderer, local_root, &msg) {
                        HostRoute::LocalRoot { .. }
                        | HostRoute::Renderer(_)
                        | HostRoute::EveryTab
                            if contents.has_renderer(renderer) =>
                        {
                            contents
                                .on_renderer_message_for_root(hosts, renderer, local_root, &msg);
                        }
                        _ => {}
                    },
                    ContentsEvent::BadMessage { renderer, reason } => {
                        if contents.has_renderer(renderer) {
                            contents.received_bad_message_from(hosts, renderer, reason);
                        }
                    }
                    event => contents.on_navigation_event(hosts, event),
                }
            }
        }
    }

    // Wait until a.test and both OOPIFs (`b.test` and `c.test`) commit and draw.
    drive_until(&events_rx, &mut contents, &mut hosts, |c| {
        let tree = c.frame_tree();
        let children = tree.children(tree.root());
        drawn_sinks.lock().unwrap().contains(&c.frame_sink_id())
            && children.len() == 2
            && tree.url(children[0]) == Some(one_url.as_str())
            && tree.url(children[1]) == Some(two_url.as_str())
            && !tree.has_speculative(children[0])
            && !tree.has_speculative(children[1])
            && tree
                .frame_sink_id(children[0])
                .is_some_and(|s| drawn_sinks.lock().unwrap().contains(&s))
            && tree
                .frame_sink_id(children[1])
                .is_some_and(|s| drawn_sinks.lock().unwrap().contains(&s))
    });

    // Move `two` into warm Process B (`prepare_subframe_commit` reusing existing
    // host) via a real click below the two iframes on `a.test`.
    let root = contents.frame_tree().root();
    let child_two = contents.frame_tree().children(root)[1];
    contents.forward_input_event(protocol::input::InputEvent::mouse_down(
        50.0,
        220.0,
        protocol::input::MouseButton::Left,
        protocol::input::Modifiers::NONE,
    ));
    contents.forward_input_event(protocol::input::InputEvent::mouse_up(
        50.0,
        220.0,
        protocol::input::MouseButton::Left,
        protocol::input::Modifiers::NONE,
    ));
    drive_until(&events_rx, &mut contents, &mut hosts, |c| {
        let tree = c.frame_tree();
        tree.url(child_two) == Some(two_b_url.as_str())
            && !tree.has_speculative(child_two)
            && tree
                .frame_sink_id(child_two)
                .is_some_and(|s| drawn_sinks.lock().unwrap().contains(&s))
    });

    // Swap main frame into warm Process B (`replace_renderer` reusing existing host).
    let old_main_sink = contents.frame_sink_id();
    contents.navigate(&mut hosts, &main_b_url);
    drive_until(&events_rx, &mut contents, &mut hosts, |c| {
        c.last_committed_url() == Some(main_b_url.as_str())
            && drawn_sinks.lock().unwrap().contains(&c.frame_sink_id())
    });
    let new_main_sink = contents.frame_sink_id();
    assert_ne!(new_main_sink, old_main_sink);

    // With `automation: false`, a click on the swapped page must NOT be dropped
    // as stale (proving the new sink received BeginFrames and drew its document).
    contents.forward_input_event(protocol::input::InputEvent::mouse_down(
        50.0,
        50.0,
        protocol::input::MouseButton::Left,
        protocol::input::Modifiers::NONE,
    ));
    contents.forward_input_event(protocol::input::InputEvent::mouse_up(
        50.0,
        50.0,
        protocol::input::MouseButton::Left,
        protocol::input::Modifiers::NONE,
    ));
    drive_until(&events_rx, &mut contents, &mut hosts, |c| {
        c.title() == "clicked-b"
    });

    // No sink message may ever arrive before its `RegisterFrameSinkId`, and on
    // `replace_renderer` the old main sink is invalidated before the new sink is
    // registered.
    assert!(
        premature.lock().unwrap().is_empty(),
        "FrameSink messages arrived before RegisterFrameSinkId: {:?}",
        *premature.lock().unwrap()
    );
    let events = viz_events.lock().unwrap().clone();
    let old_inv = events
        .iter()
        .position(|&(reg, s)| !reg && s == old_main_sink)
        .expect("old main sink invalidated");
    let new_reg = events
        .iter()
        .position(|&(reg, s)| reg && s == new_main_sink)
        .expect("new main sink registered");
    assert!(
        old_inv < new_reg,
        "old main sink must be invalidated before new main sink is registered"
    );

    contents.shutdown(&mut hosts);
    drop(contents);
    drop(hosts);
    drop(viz_tx);
    pump_thread.join().unwrap();
}

/// Spoofed `DidFocusFrame` and `FocusRemoteFrame` kill only the offending
/// renderer (`BadMessageReason::FocusUnknownFrame`), while retired local
/// tokens and crashed targets are handled cleanly without crashing the sender.
#[test]
fn oopif_focus_bad_messages_and_retired_token_races() {
    use protocol::RemoteFrameToken;

    let grand_srv = server(&[(
        "/grand",
        Route::ok("text/html", "<title>grand</title><p>d</p>"),
    )]);
    let grand_url = grand_srv.url_for_host("d.test", "/grand");
    let srv = server(&[
        ("/one", Route::ok("text/html", "<title>one</title><p>b</p>")),
        (
            "/one-recover",
            Route::ok("text/html", "<title>one2</title><p>b2</p>"),
        ),
        (
            "/two-same",
            Route::ok("text/html", "<title>two-same</title><p>a</p>"),
        ),
        (
            "/two-c",
            Route::ok(
                "text/html",
                format!("<title>two-c</title><iframe name=grand src='{grand_url}'></iframe>"),
            ),
        ),
    ]);
    let one_url = srv.url_for_host("b.test", "/one");
    let one_recover_url = srv.url_for_host("b.test", "/one-recover");
    let two_same_url = srv.url_for_host("a.test", "/two-same");
    let two_c_url = srv.url_for_host("c.test", "/two-c");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><title>top</title>\
                 <iframe name=one src='{one_url}'></iframe>\
                 <iframe name=two src='{two_same_url}'></iframe>"
            ),
        ),
    )]);

    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_focus(true);
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let children = tree.children(tree.root());
        children.len() == 2
            && tree.url(children[0]) == Some(one_url.as_str())
            && tree.url(children[1]) == Some(two_same_url.as_str())
            && !tree.has_speculative(children[0])
            && !tab.contents.has_pending_subframe_loads()
    });

    let root = tab.contents.frame_tree().root();
    let child_one = tab.contents.frame_tree().children(root)[0];
    let child_two = tab.contents.frame_tree().children(root)[1];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_b = tab.contents.frame_tree().renderer_id(child_one).unwrap();
    let root_token = tab.contents.frame_tree().local_token(root).unwrap();
    let one_token = tab.contents.frame_tree().local_token(child_one).unwrap();
    let old_local_two = tab.contents.frame_tree().local_token(child_two).unwrap();
    assert_ne!(r_a, r_b);

    // Move `two` to c.test so `old_local_two` becomes retired in r_a. Hold
    // lifecycle acks so step 1 tests the pre-ack in-flight window.
    tab.set_hold_lifecycle_acks(true);
    tab.eval_main(&format!(
        "document.querySelector('[name=two]').src = '{two_c_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child_two) == Some(two_c_url.as_str())
            && !tree.has_speculative(child_two)
            && !tab.contents.has_pending_subframe_loads()
            && tree
                .renderer_id(child_two)
                .is_some_and(|r| r != r_a && r != r_b)
    });
    let r_c = tab.contents.frame_tree().renderer_id(child_two).unwrap();

    // 1. Late `DidFocusFrame` on retired local token is silently ignored without crashing r_a.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_a,
        Some(root_token),
        &RendererHostMsg::DidFocusFrame {
            frame: old_local_two,
        },
    );
    assert!(!tab.contents.is_crashed());
    assert_eq!(tab.contents.focused_frame(), root);
    tab.flush_lifecycle_acks();

    // 2. Spoofed `DidFocusFrame` from r_b naming root's token kills ONLY r_b.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_b,
        Some(one_token),
        &RendererHostMsg::DidFocusFrame { frame: root_token },
    );
    assert!(tab.contents.frame_tree().is_crashed(child_one));
    assert!(!tab.contents.is_crashed());
    assert!(!tab.contents.frame_tree().is_crashed(child_two));

    // 3. Re-navigate `one` to recover b.test, then test mismatched `local_root` on DidFocusFrame.
    tab.eval_main(&format!(
        "document.querySelector('[name=one]').src = '{one_recover_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        !tree.is_crashed(child_one)
            && tree.url(child_one) == Some(one_recover_url.as_str())
            && !tree.has_speculative(child_one)
            && !tab.contents.has_pending_subframe_loads()
    });
    let r_b2 = tab.contents.frame_tree().renderer_id(child_one).unwrap();
    let one_token2 = tab.contents.frame_tree().local_token(child_one).unwrap();
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_b2,
        Some(LocalFrameToken([0xEE; 16])),
        &RendererHostMsg::DidFocusFrame { frame: one_token2 },
    );
    assert!(tab.contents.frame_tree().is_crashed(child_one));
    assert!(!tab.contents.is_crashed());

    // 4. `FocusRemoteFrame` from grandchild r_d naming its parent `two`'s
    //    ancestor proxy (whose parent is root in r_a, not r_d) kills ONLY r_d;
    //    then `FocusRemoteFrame` from r_c with a wrong `local_root` kills ONLY r_c.
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(child_two)
            .first()
            .is_some_and(|&g| tree.url(g) == Some(grand_url.as_str()) && !tree.has_speculative(g))
    });
    let grandchild = tab.contents.frame_tree().children(child_two)[0];
    let r_d = tab.contents.frame_tree().renderer_id(grandchild).unwrap();
    let grand_token = tab.contents.frame_tree().local_token(grandchild).unwrap();
    let proxy_two_in_d = tab
        .contents
        .frame_tree()
        .proxy_token_in(child_two, r_d)
        .expect("r_d holds ancestor proxy for child_two");
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_d,
        Some(grand_token),
        &RendererHostMsg::FocusRemoteFrame {
            target: proxy_two_in_d,
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(grandchild));
    assert!(!tab.contents.frame_tree().is_crashed(child_two));
    assert!(!tab.contents.is_crashed());

    let proxy_grand_in_c = tab
        .contents
        .frame_tree()
        .proxy_token_in(grandchild, r_c)
        .expect("r_c holds child proxy for grandchild");
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_c,
        Some(LocalFrameToken([0xCC; 16])),
        &RendererHostMsg::FocusRemoteFrame {
            target: proxy_grand_in_c,
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(child_two));
    assert!(!tab.contents.is_crashed());

    // 5. Recover `two` to c.test, then test bogus RemoteFrameToken kills ONLY r_c2.
    tab.eval_main(&format!(
        "document.querySelector('[name=two]').src = '{two_c_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        !tree.is_crashed(child_two)
            && tree.url(child_two) == Some(two_c_url.as_str())
            && !tree.has_speculative(child_two)
            && !tab.contents.has_pending_subframe_loads()
    });
    let r_c2 = tab.contents.frame_tree().renderer_id(child_two).unwrap();
    let two_token2 = tab.contents.frame_tree().local_token(child_two).unwrap();
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_c2,
        Some(two_token2),
        &RendererHostMsg::FocusRemoteFrame {
            target: RemoteFrameToken([0xDD; 16]),
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(child_two));
    assert!(!tab.contents.is_crashed());

    // 6. `iframe.focus()` from r_a targeting crashed child `one` does NOT crash r_a
    //    and recovers focus back to root.
    tab.eval_main("document.querySelector('[name=one]').focus(); 0");
    let deadline = Instant::now() + TIMEOUT;
    while tab.eval_main("document.activeElement.tagName") != json!("BODY") {
        assert!(
            Instant::now() < deadline,
            "crashed target focus must recover activeElement back to BODY"
        );
        let _ = tab.step(Duration::from_millis(20));
    }
    assert!(!tab.contents.is_crashed());
    assert_eq!(tab.contents.focused_frame(), root);

    // 7. Recover `two` to c.test, then navigate it back to a.test (`SwapRemoteToLocal`):
    //    a late `FocusRemoteFrame` from r_a naming the retired proxy token must NOT
    //    kill r_a (race tolerance).
    tab.eval_main(&format!(
        "document.querySelector('[name=two]').src = '{two_c_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        !tree.is_crashed(child_two)
            && tree.url(child_two) == Some(two_c_url.as_str())
            && !tree.has_speculative(child_two)
            && !tab.contents.has_pending_subframe_loads()
    });
    let retired_proxy_two_in_a = tab
        .contents
        .frame_tree()
        .proxy_token_in(child_two, r_a)
        .expect("r_a holds remote proxy for child_two");
    tab.set_hold_lifecycle_acks(true);
    tab.eval_main(&format!(
        "document.querySelector('[name=two]').src = '{two_same_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child_two) == Some(two_same_url.as_str())
            && tree.renderer_id(child_two) == Some(r_a)
            && !tree.has_speculative(child_two)
            && !tab.contents.has_pending_subframe_loads()
    });
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_a,
        Some(root_token),
        &RendererHostMsg::FocusRemoteFrame {
            target: retired_proxy_two_in_a,
        },
    );
    assert!(!tab.contents.is_crashed());
    assert_eq!(tab.contents.focused_frame(), root);
    tab.flush_lifecycle_acks();

    tab.shutdown();
}

/// Lifecycle focus fallbacks in Browser + Renderer:
/// - `iframe.focus()` routes keyboard events to the OOPIF;
/// - cross-process navigation (`b.test -> d.test`) and `SwapRemoteToLocal`
///   (`d.test -> a.test`) preserve focus on the navigating node and re-sync the
///   new host;
/// - crashing an unfocused sibling does not disturb focus, whereas crashing the
///   focused OOPIF falls back to the parent and restores parent keyboard input;
/// - detaching the focused OOPIF falls back to the parent and restores parent
///   keyboard input.
#[test]
fn oopif_focus_lifecycle_fallbacks_detach_crash_and_navigation() {
    use protocol::input::{InputEvent, KeyboardEvent, Modifiers};

    let key_char = |ch: &str| {
        let code_pt = u16::try_from(ch.chars().next().unwrap() as u32).unwrap();
        [
            InputEvent::Key(KeyboardEvent {
                down: true,
                key: ch.to_owned(),
                code: format!("Key{}", ch.to_ascii_uppercase()),
                text: ch.to_owned(),
                location: 0,
                key_code: code_pt,
                repeat: false,
                modifiers: Modifiers::NONE,
                clipboard_token: None,
                mac_shortcuts: cfg!(target_os = "macos"),
            }),
            InputEvent::Key(KeyboardEvent {
                down: false,
                key: ch.to_owned(),
                code: format!("Key{}", ch.to_ascii_uppercase()),
                text: String::new(),
                location: 0,
                key_code: code_pt,
                repeat: false,
                modifiers: Modifiers::NONE,
                clipboard_token: None,
                mac_shortcuts: cfg!(target_os = "macos"),
            }),
        ]
    };

    let key_logger = |tag: &str| {
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><script>\
                 window.addEventListener('keydown', e => {{ fetch('/key?src={tag}&k=' + e.key); }});\
                 </script><p>{tag}</p>"
            ),
        )
    };
    let srv = server(&[
        ("/b", key_logger("b")),
        ("/c", key_logger("c")),
        ("/d", key_logger("d")),
        ("/alocal", key_logger("alocal")),
        ("/key", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv.url_for_host("b.test", "/b");
    let c_url = srv.url_for_host("c.test", "/c");
    let d_url = srv.url_for_host("d.test", "/d");
    let a_local_url = srv.url_for_host("a.test", "/alocal");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><title>top</title>\
                 <iframe id=f1 src='{b_url}'></iframe>\
                 <iframe id=f2 src='{c_url}'></iframe>\
                 <script>\
                   window.parentKeys = '';\
                   window.addEventListener('keydown', e => {{ window.parentKeys += e.key; }});\
                 </script>"
            ),
        ),
    )]);

    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_focus(true);
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let children = tree.children(tree.root());
        children.len() == 2
            && tree.url(children[0]) == Some(b_url.as_str())
            && tree.url(children[1]) == Some(c_url.as_str())
            && !tree.has_speculative(children[0])
            && !tree.has_speculative(children[1])
            && !tab.contents.has_pending_subframe_loads()
    });
    let root = tab.contents.frame_tree().root();
    let child1 = tab.contents.frame_tree().children(root)[0];
    let child2 = tab.contents.frame_tree().children(root)[1];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();

    // 1. Focus f1 (b.test) via `iframe.focus()` and type 'x'.
    tab.eval_main("document.getElementById('f1').focus(); 0");
    tab.wait_for(|tab| tab.contents.focused_frame() == child1);
    for ev in key_char("x") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| {
        tab.contents.input_in_flight() == 0
            && srv.requests().iter().any(|r| r.target == "/key?src=b&k=x")
    });
    assert_eq!(tab.eval_main("window.parentKeys"), "");

    // 2. Cross-process navigation of focused f1 (`b.test -> d.test`): focus
    //    follows the promoted host so 'y' arrives at d.test.
    tab.eval_main(&format!("document.getElementById('f1').src = '{d_url}'; 0"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child1) == Some(d_url.as_str())
            && !tree.has_speculative(child1)
            && !tab.contents.has_pending_subframe_loads()
    });
    assert_eq!(tab.contents.focused_frame(), child1);
    for ev in key_char("y") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| {
        tab.contents.input_in_flight() == 0
            && srv.requests().iter().any(|r| r.target == "/key?src=d&k=y")
    });

    // 3. SwapRemoteToLocal of focused f1 (`d.test -> a.test/alocal`): focus
    //    syncs to the restored same-process local child so 'z' arrives at alocal.
    tab.eval_main(&format!(
        "document.getElementById('f1').src = '{a_local_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child1) == Some(a_local_url.as_str())
            && tree.renderer_id(child1) == Some(r_a)
            && !tree.has_speculative(child1)
            && !tab.contents.has_pending_subframe_loads()
    });
    assert_eq!(tab.contents.focused_frame(), child1);
    for ev in key_char("z") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| {
        tab.contents.input_in_flight() == 0
            && srv
                .requests()
                .iter()
                .any(|r| r.target == "/key?src=alocal&k=z")
    });

    // 4. Move f1 back to b.test, focus sibling f2 (c.test), then crash f1 (b.test):
    //    crashing an unfocused sibling must NOT steal focus from f2!
    tab.eval_main(&format!("document.getElementById('f1').src = '{b_url}'; 0"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child1) == Some(b_url.as_str())
            && tree.renderer_id(child1).is_some_and(|r| r != r_a)
            && !tree.has_speculative(child1)
            && !tab.contents.has_pending_subframe_loads()
    });
    tab.eval_main("document.getElementById('f2').focus(); 0");
    tab.wait_for(|tab| tab.contents.focused_frame() == child2);
    let r_b = tab.contents.frame_tree().renderer_id(child1).unwrap();
    let r_c = tab.contents.frame_tree().renderer_id(child2).unwrap();
    tab.contents.received_bad_message_from(
        &mut tab.hosts,
        r_b,
        BadMessageReason::ProcessLockMismatch,
    );
    assert!(tab.contents.frame_tree().is_crashed(child1));
    assert_eq!(tab.contents.focused_frame(), child2);
    for ev in key_char("k") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| {
        tab.contents.input_in_flight() == 0
            && srv.requests().iter().any(|r| r.target == "/key?src=c&k=k")
    });

    // 5. Crash the focused OOPIF f2 (c.test): focus falls back to root A and
    //    parent A immediately receives subsequent keys.
    tab.contents.received_bad_message_from(
        &mut tab.hosts,
        r_c,
        BadMessageReason::ProcessLockMismatch,
    );
    assert!(tab.contents.frame_tree().is_crashed(child2));
    assert_eq!(tab.contents.focused_frame(), root);
    for ev in key_char("m") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| tab.contents.input_in_flight() == 0);
    assert_eq!(tab.eval_main("window.parentKeys"), "m");
    assert_eq!(tab.eval_main("document.activeElement.tagName"), "BODY");

    // 6. Recover f2, focus it, then detach f2: focus falls back to root A and
    //    parent A receives 'q'.
    tab.eval_main(&format!("document.getElementById('f2').src = '{c_url}'; 0"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        !tree.is_crashed(child2)
            && tree.url(child2) == Some(c_url.as_str())
            && !tree.has_speculative(child2)
            && !tab.contents.has_pending_subframe_loads()
    });
    tab.eval_main("document.getElementById('f2').focus(); 0");
    tab.wait_for(|tab| tab.contents.focused_frame() == child2);
    tab.eval_main("document.getElementById('f2').remove(); 0");
    tab.wait_for(|tab| tab.contents.frame_tree().children(root).len() == 1);
    assert_eq!(tab.contents.focused_frame(), root);
    for ev in key_char("q") {
        tab.contents.forward_input_event(ev);
    }
    tab.wait_for(|tab| tab.contents.input_in_flight() == 0);
    assert_eq!(tab.eval_main("window.parentKeys"), "mq");

    tab.shutdown();
}

/// Security and resilience of cross-process `AdvanceFocus` handoffs:
/// - `AdvanceFocusIntoRemote` with a spoofed remote token, non-parent renderer,
///   or mismatched `local_root` terminates ONLY the offending child renderer;
/// - `AdvanceFocusIntoRemote` on a retired remote token (`SwapRemoteToLocal`)
///   recovers without killing the parent, and no traversal is left going on;
/// - `MAX_FOCUS_ADVANCE_HOPS` (64) ends cyclic handoffs;
/// - stale/mismatched `DidAdvanceFocus` replies are safely ignored;
/// - crashing a target child skips the sad frame and lands on the next sibling.
#[test]
fn oopif_tab_security_hop_limit_and_crashed_skip() {
    use protocol::RemoteFrameToken;

    let grand_srv = server(&[(
        "/grand",
        Route::ok("text/html", "<button id=g>grand</button>"),
    )]);
    let grand_url = grand_srv.url_for_host("d.test", "/grand");
    let srv = server(&[
        ("/b", Route::ok("text/html", "<button id=b>b</button>")),
        (
            "/c",
            Route::ok(
                "text/html",
                format!("<iframe name=grand src='{grand_url}'></iframe>"),
            ),
        ),
        ("/a-local", Route::ok("text/html", "<p>local</p>")),
    ]);
    let b_url = srv.url_for_host("b.test", "/b");
    let c_url = srv.url_for_host("c.test", "/c");
    let a_local_url = srv.url_for_host("a.test", "/a-local");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>iframe{{width:120px;height:60px;}}</style>\
                 <button id=a1>a1</button>\
                 <iframe id=fb src='{b_url}'></iframe>\
                 <iframe id=fc src='{c_url}'></iframe>\
                 <button id=a2>a2</button>"
            ),
        ),
    )]);

    let mut tab = OopifTab::start(in_process_launcher());
    tab.contents.set_focus(true);
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let children = tree.children(tree.root());
        children.len() == 2
            && tree.url(children[0]) == Some(b_url.as_str())
            && tree.url(children[1]) == Some(c_url.as_str())
            && !tree.has_speculative(children[0])
            && !tree.has_speculative(children[1])
            && tree.children(children[1]).first().is_some_and(|&g| {
                tree.url(g) == Some(grand_url.as_str()) && !tree.has_speculative(g)
            })
            && !tab.contents.has_pending_subframe_loads()
    });
    let root = tab.contents.frame_tree().root();
    let child_b = tab.contents.frame_tree().children(root)[0];
    let child_c = tab.contents.frame_tree().children(root)[1];
    let grandchild = tab.contents.frame_tree().children(child_c)[0];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_b = tab.contents.frame_tree().renderer_id(child_b).unwrap();
    let r_c = tab.contents.frame_tree().renderer_id(child_c).unwrap();
    let r_d = tab.contents.frame_tree().renderer_id(grandchild).unwrap();
    let root_token = tab.contents.frame_tree().local_token(root).unwrap();
    let grand_token = tab.contents.frame_tree().local_token(grandchild).unwrap();
    let proxy_c_in_d = tab
        .contents
        .frame_tree()
        .proxy_token_in(child_c, r_d)
        .unwrap();
    let proxy_grand_in_c = tab
        .contents
        .frame_tree()
        .proxy_token_in(grandchild, r_c)
        .unwrap();

    // 1. Grandchild r_d spoofing `AdvanceFocusIntoRemote` on ancestor proxy `c` kills ONLY r_d.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_d,
        Some(grand_token),
        &RendererHostMsg::AdvanceFocusIntoRemote {
            request_id: None,
            remote: proxy_c_in_d,
            reverse: false,
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(grandchild));
    assert!(!tab.contents.frame_tree().is_crashed(child_c));
    assert!(!tab.contents.is_crashed());

    // 2. Child r_c sending `AdvanceFocusIntoRemote` with mismatched `local_root` kills ONLY r_c.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_c,
        Some(LocalFrameToken([0xCC; 16])),
        &RendererHostMsg::AdvanceFocusIntoRemote {
            request_id: None,
            remote: proxy_grand_in_c,
            reverse: false,
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(child_c));
    assert!(!tab.contents.is_crashed());

    // 3. Stale/bogus `DidAdvanceFocus` from r_b is safely ignored without crashing r_b or stalling.
    let b_token = tab.contents.frame_tree().local_token(child_b).unwrap();
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_b,
        Some(b_token),
        &RendererHostMsg::DidAdvanceFocus {
            request_id: 999_999,
            landed: true,
        },
    );
    assert!(!tab.contents.frame_tree().is_crashed(child_b));
    assert!(!tab.contents.focus_advance_pending());

    // 4. `AdvanceFocusIntoRemote` on a retired remote token (`SwapRemoteToLocal`)
    //    recovers without crashing parent r_a.
    let proxy_c_in_a = tab
        .contents
        .frame_tree()
        .proxy_token_in(child_c, r_a)
        .unwrap();
    tab.set_hold_lifecycle_acks(true);
    tab.eval_main(&format!(
        "document.getElementById('fc').src = '{a_local_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child_c) == Some(a_local_url.as_str())
            && tree.renderer_id(child_c) == Some(r_a)
            && !tree.has_speculative(child_c)
            && !tab.contents.has_pending_subframe_loads()
    });
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_a,
        Some(root_token),
        &RendererHostMsg::AdvanceFocusIntoRemote {
            request_id: None,
            remote: proxy_c_in_a,
            reverse: false,
        },
    );
    assert!(!tab.contents.is_crashed());
    assert!(!tab.contents.focus_advance_pending());
    tab.flush_lifecycle_acks();

    // 5. Bogus RemoteFrameToken from r_b kills ONLY r_b (turning `fb` into a sad frame).
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_b,
        Some(b_token),
        &RendererHostMsg::AdvanceFocusIntoRemote {
            request_id: None,
            remote: RemoteFrameToken([0xFA; 16]),
            reverse: false,
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(child_b));
    assert!(!tab.contents.is_crashed());

    // 6. `AdvanceFocusIntoRemote` targeting crashed sad frame `fb` skips it and
    //    lands directly on `#a2` in parent A!
    let proxy_b_in_a = tab
        .contents
        .frame_tree()
        .proxy_token_in(child_b, r_a)
        .unwrap();
    tab.eval_main("document.getElementById('a1').focus(); 0");
    assert_eq!(tab.eval_main("document.activeElement.id"), "a1");
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_a,
        Some(root_token),
        &RendererHostMsg::AdvanceFocusIntoRemote {
            request_id: None,
            remote: proxy_b_in_a,
            reverse: false,
        },
    );
    tab.wait_for(|tab| !tab.contents.focus_advance_pending());
    assert_eq!(tab.eval_main("document.activeElement.id"), "a2");

    // 7. `MAX_FOCUS_ADVANCE_HOPS` (64) ends cyclic `AdvanceFocusIntoRemote`
    //    bouncing. Re-navigate `fb` back to live b.test, then answer each
    //    hop from r_a with the number of the `AdvanceFocus` sent it
    //    (simulating a cyclic/misbehaving loop).
    tab.eval_main(&format!("document.getElementById('fb').src = '{b_url}'; 0"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        !tree.is_crashed(child_b)
            && tree.url(child_b) == Some(b_url.as_str())
            && !tree.has_speculative(child_b)
            && !tab.contents.has_pending_subframe_loads()
    });
    let r_b2 = tab.contents.frame_tree().renderer_id(child_b).unwrap();
    tab.contents.received_bad_message_from(
        &mut tab.hosts,
        r_b2,
        BadMessageReason::ProcessLockMismatch,
    );
    assert!(tab.contents.frame_tree().is_crashed(child_b));
    let proxy_b_in_a2 = tab
        .contents
        .frame_tree()
        .proxy_token_in(child_b, r_a)
        .unwrap();
    // Each AdvanceFocusIntoRemote on crashed `fb` sends AdvanceFocus back to
    // `root_token` with r_a's next request number (the browser's requests of
    // it are numbered from one count, and none other is made meanwhile).
    // Start one, then repeatedly reply on `root_token` with the same crashed
    // proxy: the 64-hop limit must end it.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_a,
        Some(root_token),
        &RendererHostMsg::AdvanceFocusIntoRemote {
            request_id: None,
            remote: proxy_b_in_a2,
            reverse: false,
        },
    );
    assert!(tab.contents.focus_advance_pending());
    // A mismatched `DidAdvanceFocus` while a handoff is active must be ignored
    // rather than finishing the handoff prematurely.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        r_a,
        Some(root_token),
        &RendererHostMsg::DidAdvanceFocus {
            request_id: 999_999,
            landed: true,
        },
    );
    assert!(
        tab.contents.focus_advance_pending(),
        "stale DidAdvanceFocus must not clear an active focus advance"
    );
    // Every number up to well past any r_a has had: those not the hop's are
    // nothing.
    for id in 1..=10_000 {
        if !tab.contents.focus_advance_pending() {
            break;
        }
        tab.contents.on_renderer_message_for_root(
            &mut tab.hosts,
            r_a,
            Some(root_token),
            &RendererHostMsg::AdvanceFocusIntoRemote {
                request_id: Some(id),
                remote: proxy_b_in_a2,
                reverse: false,
            },
        );
    }
    assert!(
        !tab.contents.focus_advance_pending(),
        "MAX_FOCUS_ADVANCE_HOPS must bound cyclic handoffs"
    );

    tab.shutdown();
}

/// Every frame of the tree is, in each renderer that has one of its frames,
/// either that renderer's or proxied there (`CreateProxiesForSiteInstance`,
/// `CreateProxiesForChildFrame`): not its ancestors alone.
fn assert_mirrored(tab: &OopifTab) {
    let tree = tab.contents.frame_tree();
    let mut frames = vec![tree.root()];
    let mut at = 0;
    while let Some(&frame) = frames.get(at) {
        frames.extend(tree.children(frame).iter().copied());
        at += 1;
    }
    let renderers: std::collections::BTreeSet<_> = frames
        .iter()
        .filter_map(|&frame| tree.renderer_id(frame))
        .collect();
    for &frame in &frames {
        for &renderer in &renderers {
            let local = tree.renderer_id(frame) == Some(renderer);
            assert_ne!(
                local,
                tree.has_proxy_in(frame, renderer),
                "frame {frame:?} in renderer {renderer:?}: its own ({local}) or a proxy, not both"
            );
        }
    }
}

/// A page with frames of two other sites, one with a frame of a third
/// inside: each of the four renderers mirrors the whole tree, as each frame
/// commits, as a frame is made later, as one moves to another's process and
/// as one goes.
#[test]
fn every_renderer_of_a_tree_mirrors_all_of_it() {
    let srv = server(&[
        ("/b", Route::ok("text/html", "<p>b</p>")),
        ("/b2", Route::ok("text/html", "<p>b2</p>")),
        ("/d", Route::ok("text/html", "<p>d</p>")),
    ]);
    let b_url = srv.url_for_host("b.test", "/b");
    let b2_url = srv.url_for_host("b.test", "/b2");
    let d_url = srv.url_for_host("d.test", "/d");
    let c_srv = server(&[(
        "/c",
        Route::ok("text/html", format!("<iframe src=\"{d_url}\"></iframe>")),
    )]);
    let c_url = c_srv.url_for_host("c.test", "/c");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<title>top</title><iframe id=one src=\"{b_url}\"></iframe>\
                 <iframe id=two src=\"{c_url}\"></iframe>"
            ),
        ),
    )]);
    let committed = |tab: &OopifTab, frame, url: &str| {
        let tree = tab.contents.frame_tree();
        tree.url(frame) == Some(url) && !tree.has_speculative(frame)
    };

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let children = tree.children(tree.root());
        children.len() == 2
            && committed(tab, children[0], &b_url)
            && committed(tab, children[1], &c_url)
            && tree
                .children(children[1])
                .first()
                .is_some_and(|&inner| committed(tab, inner, &d_url))
    });
    let root = tab.contents.frame_tree().root();
    let children = tab.contents.frame_tree().children(root).to_vec();
    let inner = tab.contents.frame_tree().children(children[1])[0];
    assert_eq!(tab.hosts.len(), 4);
    assert_mirrored(&tab);
    // The frame of `b.test` has a proxy of the one inside its sibling, which
    // is no ancestor of it.
    let r_b = tab.contents.frame_tree().renderer_id(children[0]).unwrap();
    assert!(tab.contents.frame_tree().has_proxy_in(inner, r_b));

    // A frame made later is proxied in the three other renderers.
    tab.eval_main("const f = document.createElement('iframe'); f.id = 'three'; document.body.appendChild(f); 0");
    tab.wait_for(|tab| tab.contents.frame_tree().children(root).len() == 3);
    assert_mirrored(&tab);

    // It goes to its sibling's process: that renderer's proxy of it is no
    // more (the frame took its place), the others keep theirs.
    let third = tab.contents.frame_tree().children(root)[2];
    tab.eval_main(&format!(
        "document.getElementById('three').src = '{b2_url}'; 0"
    ));
    tab.wait_for(|tab| committed(tab, third, &b2_url));
    assert_eq!(tab.contents.frame_tree().renderer_id(third), Some(r_b));
    assert_eq!(tab.hosts.len(), 4);
    assert_mirrored(&tab);

    // The first frame goes to the innermost one's process: the renderer it
    // leaves, which has the third frame still, has a proxy where its local
    // root was.
    tab.eval_main(&format!(
        "document.getElementById('one').src = '{d_url}'; 0"
    ));
    tab.wait_for(|tab| committed(tab, children[0], &d_url));
    assert_eq!(
        tab.contents.frame_tree().renderer_id(children[0]),
        tab.contents.frame_tree().renderer_id(inner)
    );
    assert!(tab.contents.frame_tree().has_proxy_in(children[0], r_b));
    assert_eq!(tab.hosts.len(), 4);
    assert_mirrored(&tab);

    // The frame with one inside goes: its renderer goes with it, and what
    // is left mirrors what is left.
    tab.eval_main("document.getElementById('two').remove(); 0");
    tab.wait_for(|tab| tab.hosts.len() == 3);
    assert_eq!(tab.contents.frame_tree().children(root).len(), 2);
    assert_mirrored(&tab);
    tab.shutdown();
}

/// A `postMessage` a renderer asks the browser to route: for a proxy it
/// doesn't have, nothing happens; of an origin its process may speak for
/// (its site's, or opaque), it goes on; of another's, or of what is no
/// origin, the renderer is ended (`RFPH_POST_MESSAGE_INVALID_SOURCE_ORIGIN`).
#[test]
fn a_message_routed_of_an_origin_its_renderer_doesnt_host_ends_the_renderer() {
    let srv = server(&[("/b", Route::ok("text/html", "<p>b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let b_origin = b_url.trim_end_matches("/b").to_owned();
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top</title><iframe src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str()) && !tree.has_speculative(child)
        })
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let renderer = tab.contents.frame_tree().renderer_id(child).unwrap();
    let source = tab.contents.frame_tree().local_token(child);
    let top = tab
        .contents
        .frame_tree()
        .proxy_token_in(root, renderer)
        .expect("the frame's renderer has a proxy of the page");
    let route = |source_origin: &str, target| RendererHostMsg::RouteMessageEvent {
        source,
        source_origin: protocol::Unverified::new(
            protocol::BoundedUrl::try_new(source_origin).unwrap(),
        ),
        target,
        target_origin: None,
        message: protocol::renderer::TransferableMessage::default(),
    };
    for message in [
        route(&b_origin, top),
        route("null", top),
        // A proxy it doesn't have: one deleted as the message was on its way.
        route(&b_origin, protocol::RemoteFrameToken([0xEE; 16])),
    ] {
        tab.contents
            .on_renderer_message_from(&mut tab.hosts, renderer, &message);
        assert!(!tab.contents.frame_tree().is_crashed(child));
        assert_eq!(tab.hosts.len(), 2);
    }
    // The page's origin isn't the frame's process's to speak for.
    let a_origin = top_srv
        .url_for_host("a.test", "/")
        .trim_end_matches('/')
        .to_owned();
    tab.contents
        .on_renderer_message_from(&mut tab.hosts, renderer, &route(&a_origin, top));
    tab.wait_for(|tab| tab.contents.frame_tree().is_crashed(child));
    tab.shutdown();
}

/// What is no origin's serialization ends the renderer too.
#[test]
fn a_message_routed_of_no_origin_ends_the_renderer() {
    let srv = server(&[("/b", Route::ok("text/html", "<p>b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top</title><iframe src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str()) && !tree.has_speculative(child)
        })
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let renderer = tab.contents.frame_tree().renderer_id(child).unwrap();
    let top = tab
        .contents
        .frame_tree()
        .proxy_token_in(root, renderer)
        .expect("the frame's renderer has a proxy of the page");
    // The frame's own origin, with a path: not how an origin is written.
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        renderer,
        &RendererHostMsg::RouteMessageEvent {
            source: None,
            source_origin: protocol::Unverified::new(
                protocol::BoundedUrl::try_new(b_url.clone()).unwrap(),
            ),
            target: top,
            target_origin: None,
            message: protocol::renderer::TransferableMessage::default(),
        },
    );
    tab.wait_for(|tab| tab.contents.frame_tree().is_crashed(child));
    tab.shutdown();
}

/// A navigation asked of a proxy its renderer doesn't have (the browser
/// deleted it as the request was on its way) is dropped: the renderer isn't
/// ended for it.
#[test]
fn a_navigation_of_a_proxy_that_is_gone_is_dropped() {
    let srv = server(&[("/b", Route::ok("text/html", "<p>b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top</title><iframe src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str()) && !tree.has_speculative(child)
        })
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let renderer = tab.contents.frame_tree().renderer_id(child).unwrap();
    let initiator = tab.contents.frame_tree().local_token(child).unwrap();
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        renderer,
        &RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Remote(protocol::RemoteFrameToken([0xEE; 16])),
            initiator,
            id: 77,
            kind: protocol::renderer::BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(b_url.clone()).unwrap(),
                replace: false,
                post_data: None,
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: protocol::network::LoadFlags::default(),
            has_user_activation: false,
            referrer_policy: Default::default(),
        },
    );
    assert!(!tab.contents.frame_tree().is_crashed(child));
    assert_eq!(tab.hosts.len(), 2);
    assert_eq!(
        tab.contents.frame_tree().url(root),
        Some(top_srv.url_for_host("a.test", "/").as_str())
    );
    tab.shutdown();
}

/// A window's message that ships a port its renderer never exported (or
/// has no say over) ends the renderer: the browser hands no renderer a
/// port another didn't give up.
#[test]
fn a_message_routed_with_a_port_that_isnt_its_renderers_ends_the_renderer() {
    let srv = server(&[("/b", Route::ok("text/html", "<p>b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let b_origin = b_url.trim_end_matches("/b").to_owned();
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top</title><iframe src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str()) && !tree.has_speculative(child)
        })
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let renderer = tab.contents.frame_tree().renderer_id(child).unwrap();
    let top = tab
        .contents
        .frame_tree()
        .proxy_token_in(root, renderer)
        .expect("the frame's renderer has a proxy of the page");
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        renderer,
        &RendererHostMsg::RouteMessageEvent {
            source: tab.contents.frame_tree().local_token(child),
            source_origin: protocol::Unverified::new(
                protocol::BoundedUrl::try_new(b_origin).unwrap(),
            ),
            target: top,
            target_origin: None,
            message: protocol::renderer::TransferableMessage {
                ports: vec![protocol::PortId([0xAB; 16])],
                ..Default::default()
            },
        },
    );
    tab.wait_for(|tab| tab.contents.frame_tree().is_crashed(child));
    assert!(!tab.contents.is_crashed());
    tab.shutdown();
}

/// A window's cross-process message carrying an invalid resizable `ArrayBuffer`
/// (`max_byte_length < data.len()` or sum above `MAX_RESIZABLE_ARRAY_BUFFER_BYTES`)
/// ends the sending renderer without crashing the receiving page.
#[test]
fn a_message_routed_with_invalid_resizable_buffer_ends_the_renderer() {
    let srv = server(&[("/b", Route::ok("text/html", "<p>b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let b_origin = b_url.trim_end_matches("/b").to_owned();
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top</title><iframe src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str()) && !tree.has_speculative(child)
        })
    });
    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let renderer = tab.contents.frame_tree().renderer_id(child).unwrap();
    let top = tab
        .contents
        .frame_tree()
        .proxy_token_in(root, renderer)
        .expect("the frame's renderer has a proxy of the page");
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        renderer,
        &RendererHostMsg::RouteMessageEvent {
            source: tab.contents.frame_tree().local_token(child),
            source_origin: protocol::Unverified::new(
                protocol::BoundedUrl::try_new(b_origin).unwrap(),
            ),
            target: top,
            target_origin: None,
            message: protocol::renderer::TransferableMessage {
                array_buffers: vec![protocol::renderer::TransferredArrayBuffer {
                    data: protocol::RelayBuffer::copy_from_slice(&[1, 2, 3, 4]),
                    max_byte_length: Some(2),
                }],
                ..Default::default()
            },
        },
    );
    tab.wait_for(|tab| tab.contents.frame_tree().is_crashed(child));
    assert!(!tab.contents.is_crashed());
    tab.shutdown();
}

impl OopifTab {
    /// WebDriver's `command` in the frame the driver calls `frame`, and its
    /// answer as the contents gives it.
    fn webdriver(
        &mut self,
        id: u64,
        frame: Option<&str>,
        command: WebDriverCommand,
    ) -> Result<WebDriverValue, WebDriverError> {
        self.contents.webdriver(id, frame, command)?;
        self.webdriver_reply(id)
    }

    /// Waits until the frame DevTools knows as `frame` is `size` in its
    /// own renderer: its commit doesn't say its renderer heard how big
    /// its iframe is, which the embedder's layout tells the browser, and
    /// the browser it, after.
    fn wait_for_frame_size(&mut self, frame: &str, size: (f64, f64)) {
        let n = |v: f64| WebDriverValue::Number(v);
        let deadline = Instant::now() + TIMEOUT;
        // Ids no test's own commands have.
        for id in 1 << 40.. {
            let viewport = self.webdriver(id, Some(frame), WebDriverCommand::FrameViewport);
            if let Ok(WebDriverValue::Object(place)) = &viewport
                && place.contains(&("width".to_owned(), n(size.0)))
                && place.contains(&("height".to_owned(), n(size.1)))
            {
                return;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "frame {frame} is {viewport:?}, not {size:?}"
            );
            let _ = self.step(remaining.min(Duration::from_millis(20)));
        }
    }

    fn webdriver_reply(&mut self, id: u64) -> Result<WebDriverValue, WebDriverError> {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            let mut replies = self.contents.take_webdriver_replies();
            if let Some((of, result)) = replies.pop() {
                assert!(replies.is_empty(), "one command at a time");
                assert_eq!(of, id);
                return result;
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "no answer to WebDriver's {id}");
            let _ = self.step(remaining.min(Duration::from_millis(20)));
        }
    }

    fn script(
        &mut self,
        id: u64,
        frame: Option<&str>,
        body: &str,
        args: Vec<WebDriverValue>,
    ) -> Result<WebDriverValue, WebDriverError> {
        self.webdriver(
            id,
            frame,
            WebDriverCommand::ExecuteScript {
                body: body.to_owned(),
                args,
                is_async: false,
            },
        )
    }

    fn element(&mut self, id: u64, frame: Option<&str>, selector: &str) -> String {
        let found = self
            .webdriver(
                id,
                frame,
                WebDriverCommand::FindElements {
                    using: Locator::Css,
                    value: selector.to_owned(),
                    from: None,
                },
            )
            .expect("found");
        match found {
            WebDriverValue::Array(found) => match &found[..] {
                [WebDriverValue::Element(element)] => element.clone(),
                other => panic!("one {selector}: {other:?}"),
            },
            other => panic!("elements: {other:?}"),
        }
    }
}

fn place(x: f64, y: f64, size: Option<(f64, f64)>) -> WebDriverValue {
    let n = |name: &str, v: f64| (name.to_owned(), WebDriverValue::Number(v));
    let mut properties = vec![n("x", x), n("y", y)];
    if let Some((width, height)) = size {
        properties.push(n("width", width));
        properties.push(n("height", height));
    }
    WebDriverValue::Object(properties)
}

/// A page of `a.test` whose iframe, its content box at (110, 60) and
/// 300x200, shows `child` of `b.test`: the servers, and the tab once both
/// have loaded.
fn a_embedding_b(launcher: RendererLauncher, child: &str) -> (OopifTab, TestServer, TestServer) {
    let srv = server(&[("/b", Route::ok("text/html", child.to_owned()))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<title>top-a</title><body style=\"margin:0\"><iframe id=\"f\" src=\"{b_url}\" \
                 style=\"position:absolute;left:100px;top:50px;width:300px;height:200px;\
                 border:10px solid black\"></iframe><div style=\"height:3000px\"></div>"
            ),
        ),
    )]);
    let mut tab = OopifTab::start(launcher);
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str())
                && !tree.has_speculative(child)
                && tree.renderer_id(child) != tree.renderer_id(tree.root())
        }) && !tab.contents.has_pending_subframe_loads()
    });
    let tree = tab.contents.frame_tree();
    let child = tree.devtools_token(tree.children(tree.root())[0]);
    tab.wait_for_frame_size(&child.unwrap().to_string(), (300.0, 200.0));
    (tab, top_srv, srv)
}

const CHILD_B: &str = "<title>child-b</title><body style=\"margin:0\">\
    <div id=\"t\" style=\"position:absolute;left:20px;top:30px;width:40px;height:20px\"></div>";

/// WebDriver's work in a frame of another site is done by that site's
/// renderer: the driver's id of the frame is the browser's, whichever
/// renderer says it; a window in an answer is named by its frame's id; and
/// a place in the frame is given in the tab's viewport.
fn run_webdriver_works_in_a_frame_of_another_renderer(launcher: RendererLauncher) {
    let (mut tab, _top, _srv) = a_embedding_b(launcher, CHILD_B);
    let tree = tab.contents.frame_tree();
    let child = tree.children(tree.root())[0];
    let id = tree.devtools_token(child).unwrap().to_string();
    let main_id = tree.root_devtools_token().to_string();
    let frame = Some(id.as_str());

    // Switch To Frame, by index and by its iframe: the page's renderer has
    // only a proxy of the frame, and the browser names the frame it is of.
    let by_index = tab.webdriver(
        1,
        None,
        WebDriverCommand::SwitchToFrame {
            index: Some(0),
            element: None,
        },
    );
    assert_eq!(by_index, Ok(WebDriverValue::Frame(id.clone())));
    let iframe = tab.element(2, None, "#f");
    let by_element = tab.webdriver(
        3,
        None,
        WebDriverCommand::SwitchToFrame {
            index: None,
            element: Some(iframe),
        },
    );
    assert_eq!(by_element, Ok(WebDriverValue::Frame(id.clone())));
    // The frame itself, still there: its renderer's top one is no tab's
    // window.
    let still = |index, element| WebDriverCommand::SwitchToFrame { index, element };
    assert_eq!(
        tab.webdriver(4, frame, still(None, None)),
        Ok(WebDriverValue::Frame(id.clone()))
    );
    assert_eq!(
        tab.webdriver(5, None, still(None, None)),
        Ok(WebDriverValue::Window)
    );

    // Script runs in the frame's document, in its renderer.
    assert_eq!(
        tab.script(6, frame, "return document.title", vec![]),
        Ok(WebDriverValue::String("child-b".into()))
    );
    assert_eq!(
        tab.script(7, None, "return document.title", vec![]),
        Ok(WebDriverValue::String("top-a".into()))
    );
    assert_eq!(
        tab.script(8, frame, "return [window]", vec![]),
        Ok(WebDriverValue::Array(vec![WebDriverValue::Frame(
            id.clone()
        )]))
    );
    assert_eq!(
        tab.script(9, None, "return window", vec![]),
        Ok(WebDriverValue::Window)
    );
    // A window of another renderer's frame is a window still: the page's
    // script gives the frame's, the frame's script the tab's.
    assert_eq!(
        tab.script(11, None, "return frames[0]", vec![]),
        Ok(WebDriverValue::Frame(id.clone()))
    );
    assert_eq!(
        tab.script(12, frame, "return [top, parent]", vec![]),
        Ok(WebDriverValue::Array(vec![
            WebDriverValue::Window,
            WebDriverValue::Window
        ]))
    );
    // A window handed to a script is one of its renderer's.
    assert_eq!(
        tab.script(
            10,
            frame,
            "return arguments[0] === window",
            vec![WebDriverValue::Frame(id.clone())]
        ),
        Ok(WebDriverValue::Bool(true))
    );
    for (n, (frame, arg)) in [
        (None, WebDriverValue::Frame(id.clone())),
        (None, WebDriverValue::Frame(main_id.clone())),
        (frame, WebDriverValue::Window),
        (None, WebDriverValue::RemoteFrame(id.clone())),
    ]
    .into_iter()
    .enumerate()
    {
        let refused = tab.contents.webdriver(
            20 + n as u64,
            frame,
            WebDriverCommand::ExecuteScript {
                body: "return 1".into(),
                args: vec![WebDriverValue::Array(vec![arg.clone()])],
                is_async: false,
            },
        );
        assert_eq!(
            refused.map_err(|e| e.kind),
            Err(ErrorKind::NoSuchFrame),
            "{arg:?}"
        );
    }

    // An element of the frame's, and where it is: in the tab's viewport,
    // the frame's content box being at (110, 60).
    let target = tab.element(30, frame, "#t");
    let point = |element: &str, in_view_center_only| WebDriverCommand::ElementClickPoint {
        element: element.to_owned(),
        in_view_center_only,
    };
    assert_eq!(
        tab.webdriver(31, frame, point(&target, false)),
        Ok(place(150.0, 100.0, None))
    );
    // Perform Actions' origin is in the frame's own viewport, which it
    // gets apart.
    assert_eq!(
        tab.webdriver(32, frame, point(&target, true)),
        Ok(place(40.0, 40.0, None))
    );
    assert_eq!(
        tab.webdriver(33, frame, WebDriverCommand::FrameViewport),
        Ok(place(110.0, 60.0, Some((300.0, 200.0))))
    );
    assert_eq!(
        tab.webdriver(
            34,
            frame,
            WebDriverCommand::ElementScreenshotRect { element: target }
        ),
        Ok(place(130.0, 90.0, Some((40.0, 20.0))))
    );
    // The page's own are where its renderer says.
    assert_eq!(
        tab.webdriver(35, None, WebDriverCommand::FrameViewport),
        Ok(place(0.0, 0.0, Some((640.0, 480.0))))
    );

    // The page scrolled: the frame's renderer wasn't told, and needn't be;
    // the page's, asked as the place goes by, says where the frame is now.
    tab.script(36, None, "scrollTo(0, 20)", vec![]).unwrap();
    assert_eq!(
        tab.webdriver(37, frame, WebDriverCommand::FrameViewport),
        Ok(place(110.0, 40.0, Some((300.0, 200.0))))
    );

    // No frame of the tab's: nothing is sent.
    for (n, gone) in ["0123456789abcdef0123456789abcdef", "no token"]
        .into_iter()
        .enumerate()
    {
        let refused =
            tab.contents
                .webdriver(40 + n as u64, Some(gone), WebDriverCommand::FrameViewport);
        assert_eq!(refused.map_err(|e| e.kind), Err(ErrorKind::NoSuchWindow));
    }
    assert!(tab.contents.take_webdriver_replies().is_empty());
    tab.shutdown();
}

#[test]
fn webdriver_works_in_a_frame_of_another_renderer_in_process() {
    run_webdriver_works_in_a_frame_of_another_renderer(in_process_launcher());
}

#[test]
fn webdriver_works_in_a_frame_of_another_renderer_multi_process() {
    run_webdriver_works_in_a_frame_of_another_renderer(as_a_process());
}

/// A place two frames down is moved by each frame around it: the browser
/// asks the renderer of each where the next one in is.
#[test]
fn webdriver_places_through_each_frame_around() {
    let c_srv = server(&[("/c", Route::ok("text/html", CHILD_B))]);
    let c_url = c_srv.url_for_host("c.test", "/c");
    let b = format!(
        "<body style=\"margin:0\"><iframe src=\"{c_url}\" style=\"position:absolute;left:5px;\
         top:7px;width:200px;height:100px;border:0\"></iframe>"
    );
    let (mut tab, _top, _srv) = a_embedding_b(in_process_launcher(), &b);
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let b = tree.children(tree.root())[0];
        tree.children(b).first().is_some_and(|&c| {
            tree.url(c) == Some(c_url.as_str()) && tree.renderer_id(c) != tree.renderer_id(b)
        }) && !tab.contents.has_pending_subframe_loads()
    });
    let tree = tab.contents.frame_tree();
    let b = tree.children(tree.root())[0];
    let c = tree.children(b)[0];
    assert_eq!(tab.hosts.len(), 3);
    let id = tree.devtools_token(c).unwrap().to_string();
    let frame = Some(id.as_str());
    let b_id = tree.devtools_token(b).unwrap().to_string();
    tab.wait_for_frame_size(&id, (200.0, 100.0));
    // B's renderer names C, a proxy there, as the browser does.
    assert_eq!(
        tab.webdriver(
            1,
            Some(&b_id),
            WebDriverCommand::SwitchToFrame {
                index: Some(0),
                element: None,
            },
        ),
        Ok(WebDriverValue::Frame(id.clone()))
    );
    // (110, 60) for B in A, (5, 7) for C in B.
    assert_eq!(
        tab.webdriver(2, frame, WebDriverCommand::FrameViewport),
        Ok(place(115.0, 67.0, Some((200.0, 100.0))))
    );
    let target = tab.element(3, frame, "#t");
    assert_eq!(
        tab.webdriver(
            4,
            frame,
            WebDriverCommand::ElementClickPoint {
                element: target,
                in_view_center_only: false,
            },
        ),
        Ok(place(155.0, 107.0, None))
    );
    tab.shutdown();
}

/// Only the renderer a command went to answers it, and a command whose
/// frame's documents leave that renderer first is given back, to be sent
/// where the frame is then.
#[test]
fn webdriver_takes_the_asked_renderers_answer_alone() {
    let (mut tab, _top, _srv) = a_embedding_b(in_process_launcher(), CHILD_B);
    let c_srv = server(&[("/c", Route::ok("text/html", "<title>child-c</title>"))]);
    let c_url = c_srv.url_for_host("c.test", "/c");
    let tree = tab.contents.frame_tree();
    let child = tree.children(tree.root())[0];
    let id = tree.devtools_token(child).unwrap().to_string();
    let renderer_a = tree.renderer_id(tree.root()).unwrap();
    let renderer_b = tree.renderer_id(child).unwrap();
    let root_a = tree.root_local_token();
    let root_b = tree.local_token(child).unwrap();
    // A script that never settles: nothing of the frame's renderer answers.
    let never = || WebDriverCommand::ExecuteScript {
        body: "".into(),
        args: vec![],
        is_async: true,
    };
    tab.contents.webdriver(1, Some(&id), never()).unwrap();
    // The renderer's number of it, of its requests.
    let (asked, sent) = tab.contents.webdriver_request(1).unwrap();
    assert_eq!(asked, renderer_b);
    let answer = |request_id| RendererHostMsg::WebDriverReply {
        request_id,
        result: Ok(WebDriverValue::Null),
    };
    // The page's renderer answering for it, or the frame's renderer for a
    // request nobody sent: neither is taken.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        renderer_a,
        Some(root_a),
        &answer(sent),
    );
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        renderer_b,
        Some(root_b),
        &answer(sent + 1),
    );
    assert!(tab.contents.take_webdriver_replies().is_empty());
    assert!(!tab.contents.is_crashed());
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        renderer_b,
        Some(root_b),
        &answer(sent),
    );
    assert_eq!(
        tab.contents.take_webdriver_replies(),
        vec![(1, Ok(WebDriverValue::Null))]
    );
    // Once taken, a second answer is nobody's.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        renderer_b,
        Some(root_b),
        &answer(sent),
    );
    assert!(tab.contents.take_webdriver_replies().is_empty());
    // A window the frame's renderer names is one of its own: the page's
    // frame, another renderer's, is none it can give.
    tab.contents.webdriver(5, Some(&id), never()).unwrap();
    let (_, sent) = tab.contents.webdriver_request(5).unwrap();
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        renderer_b,
        Some(root_b),
        &RendererHostMsg::WebDriverReply {
            request_id: sent,
            result: Ok(WebDriverValue::Frame(root_a.to_string())),
        },
    );
    let named = tab.contents.take_webdriver_replies();
    assert_eq!(named.len(), 1);
    assert_eq!(
        named[0].1.clone().map_err(|e| e.kind),
        Err(ErrorKind::NoSuchFrame)
    );

    // The frame goes to another site's renderer with a command on its way.
    tab.contents.webdriver(3, Some(&id), never()).unwrap();
    let (_, sent) = tab.contents.webdriver_request(3).unwrap();
    assert!(tab.contents.take_webdriver_dropped().is_empty());
    tab.eval_main(&format!("document.getElementById('f').src = '{c_url}'"));
    let mut dropped = Vec::new();
    let deadline = Instant::now() + TIMEOUT;
    while dropped.is_empty() {
        assert!(Instant::now() < deadline, "the command wasn't given back");
        let _ = tab.step(Duration::from_millis(20));
        dropped = tab.contents.take_webdriver_dropped();
    }
    assert_eq!(dropped, vec![3]);
    // The frame's id is the same in its new renderer.
    tab.wait_for(|tab| {
        tab.contents.frame_tree().url(child) == Some(c_url.as_str())
            && !tab.contents.has_pending_subframe_loads()
    });
    assert_ne!(
        tab.contents.frame_tree().renderer_id(child),
        Some(renderer_b)
    );
    assert_eq!(
        tab.script(4, Some(&id), "return document.title", vec![]),
        Ok(WebDriverValue::String("child-c".into()))
    );
    // The renderer it left answers nothing more.
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        renderer_b,
        Some(root_b),
        &answer(sent),
    );
    assert!(tab.contents.take_webdriver_replies().is_empty());
    tab.shutdown();
}

/// Script's `focus()` on the window of a frame in another renderer makes
/// that frame the focused one of the tree, as the browser tells every
/// renderer of it: the page's active element is the iframe then; and the
/// frame's script calling its parent's gives the focus back.
fn run_script_focuses_a_window_of_another_renderer(launcher: RendererLauncher) {
    let (mut tab, _top, _srv) = a_embedding_b(launcher, CHILD_B);
    let tree = tab.contents.frame_tree();
    let (root, child) = (tree.root(), tree.children(tree.root())[0]);
    let id = tree.devtools_token(child).unwrap().to_string();
    assert_eq!(tree.focused_frame(), root);
    let active = "return document.activeElement && document.activeElement.id";
    assert_eq!(
        tab.script(1, None, active, vec![]),
        Ok(WebDriverValue::String(String::new()))
    );

    tab.script(2, None, "frames[0].focus()", vec![]).unwrap();
    tab.wait_for(|tab| tab.contents.frame_tree().focused_frame() == child);
    // The page's renderer hears of it from the browser.
    let deadline = Instant::now() + TIMEOUT;
    let mut request = 10;
    loop {
        request += 1;
        if tab.script(request, None, active, vec![]) == Ok(WebDriverValue::String("f".into())) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the iframe isn't the active element"
        );
    }

    tab.script(3, Some(&id), "parent.focus()", vec![]).unwrap();
    tab.wait_for(|tab| tab.contents.frame_tree().focused_frame() == root);
    let deadline = Instant::now() + TIMEOUT;
    loop {
        request += 1;
        if tab.script(request, None, active, vec![]) == Ok(WebDriverValue::String(String::new())) {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the iframe is the active element still"
        );
    }
    assert!(!tab.contents.is_crashed());
    tab.shutdown();
}

#[test]
fn script_focuses_a_window_of_another_renderer_in_process() {
    run_script_focuses_a_window_of_another_renderer(in_process_launcher());
}

#[test]
fn script_focuses_a_window_of_another_renderer_multi_process() {
    run_script_focuses_a_window_of_another_renderer(as_a_process());
}

/// An observer with no root of its own, in a frame of another renderer:
/// its root is the top-level viewport, which that renderer hasn't, so
/// what of its frame shows there is what the page's renderer says. A
/// target in a frame below the window doesn't intersect, and is told so
/// though the frame, out of view, draws nothing; once the page is scrolled
/// to the frame, it does, with no root bounds for a page of another site.
fn run_an_observer_in_a_frame_of_another_renderer(launcher: RendererLauncher) {
    let child = "<body style=\"margin:0\"><div id=\"t\" style=\"height:50px\"></div><script>\
        var log = []; new IntersectionObserver(entries => { for (const e of entries) \
        log.push(e.isIntersecting + ' ' + e.rootBounds + ' ' + e.intersectionRect.height); \
        }).observe(document.getElementById('t'));</script>";
    let srv = server(&[("/b", Route::ok("text/html", child))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<body style=\"margin:0\"><div style=\"height:1000px\"></div>\
                 <iframe id=\"f\" src=\"{b_url}\" style=\"display:block;width:300px;height:200px;\
                 border:0\"></iframe><div style=\"height:1000px\"></div>"
            ),
        ),
    )]);
    let mut tab = OopifTab::start(launcher);
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str())
                && tree.renderer_id(child) != tree.renderer_id(tree.root())
        }) && !tab.contents.has_pending_subframe_loads()
    });
    let tree = tab.contents.frame_tree();
    let id = tree
        .devtools_token(tree.children(tree.root())[0])
        .unwrap()
        .to_string();
    let mut request = 0;
    let mut log_is = |tab: &mut OopifTab, wanted: &[&str]| {
        let wanted = WebDriverValue::Array(
            wanted
                .iter()
                .map(|entry| WebDriverValue::String((*entry).to_owned()))
                .collect(),
        );
        let deadline = Instant::now() + TIMEOUT;
        loop {
            request += 1;
            let log = tab.script(request, Some(&id), "return log", vec![]);
            if log.as_ref() == Ok(&wanted) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the log is {log:?}, not {wanted:?}"
            );
            let _ = tab.step(Duration::from_millis(20));
        }
    };
    // 1000px down a window 480 high: nothing of the frame shows.
    log_is(&mut tab, &["false null 0"]);
    // A target observed now, with the frame out of view and no frame of
    // it to be drawn: the observer hears of it all the same.
    tab.script(
        999,
        Some(&id),
        "window.late = new IntersectionObserver(entries => { \
         log = ['late ' + entries[0].isIntersecting]; }); late.observe(document.body)",
        vec![],
    )
    .unwrap();
    log_is(&mut tab, &["late false"]);
    tab.script(
        998,
        Some(&id),
        "late.disconnect(); log = ['false null 0']",
        vec![],
    )
    .unwrap();
    // Its top 100px show at the window's bottom: the target's 50 are in it.
    tab.script(1000, None, "scrollTo(0, 620)", vec![]).unwrap();
    log_is(&mut tab, &["false null 0", "true null 50"]);
    // Only the frame's last 30px, below the target, at the window's top.
    tab.script(1001, None, "scrollTo(0, 1170)", vec![]).unwrap();
    log_is(&mut tab, &["false null 0", "true null 50", "false null 0"]);
    tab.shutdown();
}

#[test]
fn an_observer_in_a_frame_of_another_renderer_in_process() {
    run_an_observer_in_a_frame_of_another_renderer(in_process_launcher());
}

#[test]
fn an_observer_in_a_frame_of_another_renderer_multi_process() {
    run_an_observer_in_a_frame_of_another_renderer(as_a_process());
}

/// Scrolling into view goes on past the frame's own renderer: the frame
/// scrolls what it can, then the page's renderer scrolls that part of the
/// iframe into view. Script's `scrollIntoView`, and an automated click's
/// scroll, whose point is then in the window.
fn run_scrolling_into_view_goes_on_in_the_embedding_renderer(launcher: RendererLauncher) {
    let child = "<body style=\"margin:0\"><div style=\"height:600px\"></div>\
        <div id=\"t\" style=\"width:40px;height:40px\"></div>";
    let srv = server(&[("/b", Route::ok("text/html", child))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<body style=\"margin:0\"><div style=\"height:1500px\"></div>\
                 <iframe id=\"f\" src=\"{b_url}\" style=\"display:block;width:300px;height:200px;\
                 border:0\"></iframe><div style=\"height:1500px\"></div>"
            ),
        ),
    )]);
    let mut tab = OopifTab::start(launcher);
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str())
                && tree.renderer_id(child) != tree.renderer_id(tree.root())
        }) && !tab.contents.has_pending_subframe_loads()
    });
    let tree = tab.contents.frame_tree();
    let id = tree
        .devtools_token(tree.children(tree.root())[0])
        .unwrap()
        .to_string();
    let frame = Some(id.as_str());
    let mut request = 100;
    let mut page_scrolled_to = |tab: &mut OopifTab, wanted: f64| {
        let deadline = Instant::now() + TIMEOUT;
        loop {
            request += 1;
            let at = tab.script(request, None, "return scrollY", vec![]);
            if at == Ok(WebDriverValue::Number(wanted)) {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "the page is at {at:?}, not {wanted}"
            );
            let _ = tab.step(Duration::from_millis(20));
        }
    };
    // The frame has its iframe's size once the page's renderer has laid
    // out and the browser passed it on: after its load, on a busy machine.
    let deadline = Instant::now() + TIMEOUT;
    let mut sized = 50;
    loop {
        sized += 1;
        let height = tab.script(sized, frame, "return innerHeight", vec![]);
        if height == Ok(WebDriverValue::Number(200.0)) {
            break;
        }
        assert!(Instant::now() < deadline, "the frame is {height:?} high");
        let _ = tab.step(Duration::from_millis(20));
    }
    // The target is 600 down a frame 200 high, whose document is 640: the
    // frame scrolls by 440, the target then 160 down it. The frame is 1500
    // down the page: the target's top at the window's is 1660.
    tab.script(
        1,
        frame,
        "document.getElementById('t').scrollIntoView()",
        vec![],
    )
    .unwrap();
    assert_eq!(
        tab.script(2, frame, "return scrollY", vec![]),
        Ok(WebDriverValue::Number(440.0))
    );
    page_scrolled_to(&mut tab, 1660.0);

    // An automated click's point: the target's bottom at the frame's, the
    // frame's at the window's (480 high), so the frame is 280 down it and
    // the target's middle 180 down the frame.
    tab.script(3, None, "scrollTo(0, 0)", vec![]).unwrap();
    tab.script(4, frame, "scrollTo(0, 0)", vec![]).unwrap();
    let target = tab.element(5, frame, "#t");
    assert_eq!(
        tab.webdriver(
            6,
            frame,
            WebDriverCommand::ElementClickPoint {
                element: target,
                in_view_center_only: false,
            },
        ),
        Ok(place(20.0, 460.0, None))
    );
    page_scrolled_to(&mut tab, 1220.0);
    tab.shutdown();
}

#[test]
fn scrolling_into_view_goes_on_in_the_embedding_renderer_in_process() {
    run_scrolling_into_view_goes_on_in_the_embedding_renderer(in_process_launcher());
}

#[test]
fn scrolling_into_view_goes_on_in_the_embedding_renderer_multi_process() {
    run_scrolling_into_view_goes_on_in_the_embedding_renderer(as_a_process());
}

/// A compromised cross-site OOPIF child renderer cannot escape its parent's
/// `<iframe sandbox>` / `<iframe allow>`, overwrite its own `srcdoc`, or
/// detach itself by sending owner-only messages (`DidChangeFramePolicy`,
/// `DidChangeSrcDoc`, `DidDetachFrame`) targeting its own `LocalFrameToken`:
/// each attempt terminates only the child renderer while leaving the parent's
/// pending policy, `srcdoc`, and frame tree intact across subsequent reloads.
#[test]
fn compromised_oopif_child_cannot_mutate_own_policy_srcdoc_or_detach_itself() {
    use protocol::BoundedVec;
    use protocol::permissions_policy::{WireContainerPolicy, WirePolicyDeclaration};
    use site::PermissionsPolicyFeature;

    let srv = server(&[
        ("/child", Route::ok("text/html", "<title>child</title>")),
        ("/child2", Route::ok("text/html", "<title>child2</title>")),
        ("/child3", Route::ok("text/html", "<title>child3</title>")),
    ]);
    let child_url = srv.url_for_host("b.test", "/child");
    let child2_url = srv.url_for_host("b.test", "/child2");
    let child3_url = srv.url_for_host("b.test", "/child3");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<title>top</title><iframe name=sub sandbox='allow-scripts' allow=\"geolocation 'none'\" src='{child_url}'></iframe>"
            ),
        ),
    )]);

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        let Some(&child) = tree.children(tree.root()).first() else {
            return false;
        };
        let r_a = tree.renderer_id(tree.root());
        tree.url(child) == Some(child_url.as_str())
            && !tree.has_speculative(child)
            && !tab.contents.has_pending_subframe_loads()
            && tree.renderer_id(child).is_some()
            && tree.renderer_id(child) != r_a
    });

    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_b = tab.contents.frame_tree().renderer_id(child).unwrap();
    let child_token = tab.contents.frame_tree().local_token(child).unwrap();
    assert_ne!(r_a, r_b);
    assert!(
        tab.contents
            .frame_tree()
            .sandbox(child)
            .contains(SandboxFlags::ORIGIN)
    );
    assert!(
        !tab.contents
            .frame_tree()
            .permissions_policy(child)
            .unwrap()
            .is_feature_enabled(PermissionsPolicyFeature::Geolocation)
    );

    // 1. Compromised child attempts to clear its own sandbox and grant itself
    //    `geolocation *` via `DidChangeFramePolicy` on its own `LocalFrameToken`.
    let mut escalate = WireContainerPolicy::empty();
    escalate
        .declarations
        .try_push(WirePolicyDeclaration {
            feature: PermissionsPolicyFeature::Geolocation as u8,
            matches_all: true,
            matches_opaque_src: false,
            matches_self: false,
            allowed_origins: BoundedVec::new(),
        })
        .unwrap();
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_b,
        &RendererHostMsg::DidChangeFramePolicy {
            frame: FrameToken::Local(child_token),
            sandbox: SandboxFlags::NONE,
            container_policy: escalate,
        },
    );
    assert!(
        tab.contents.frame_tree().is_crashed(child),
        "compromised OOPIF child renderer must be terminated"
    );
    assert!(
        !tab.contents.is_crashed(),
        "parent main renderer must stay alive"
    );

    // Navigating the iframe again commits a fresh child renderer; parent's
    // original `sandbox` and `allow` restrictions must still be enforced.
    tab.eval_main(&format!(
        "document.querySelector('[name=sub]').src = '{child2_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(child2_url.as_str())
            && !tree.has_speculative(child)
            && !tab.contents.has_pending_subframe_loads()
            && !tree.is_crashed(child)
    });
    assert!(
        tab.contents
            .frame_tree()
            .sandbox(child)
            .contains(SandboxFlags::ORIGIN),
        "sandbox flags must not have been cleared by compromised child"
    );
    assert!(
        !tab.contents
            .frame_tree()
            .permissions_policy(child)
            .unwrap()
            .is_feature_enabled(PermissionsPolicyFeature::Geolocation),
        "container permissions policy must not have been overwritten by compromised child"
    );

    // 2. Compromised child attempts `DidChangeSrcDoc` on its own `LocalFrameToken`.
    let r_b2 = tab.contents.frame_tree().renderer_id(child).unwrap();
    let child_token2 = tab.contents.frame_tree().local_token(child).unwrap();
    assert_ne!(r_b2, r_a);
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_b2,
        &RendererHostMsg::DidChangeSrcDoc {
            frame: FrameToken::Local(child_token2),
            srcdoc: protocol::BoundedSrcdoc::try_copy_from_slice(b"<b>escalated</b>").unwrap(),
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(child));
    assert!(!tab.contents.is_crashed());
    assert_eq!(tab.contents.frame_tree().srcdoc(child), Some(""));

    // 3. Compromised child attempts `DidDetachFrame` on its own `LocalFrameToken`.
    tab.eval_main(&format!(
        "document.querySelector('[name=sub]').src = '{child3_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(child3_url.as_str())
            && !tree.has_speculative(child)
            && !tab.contents.has_pending_subframe_loads()
            && !tree.is_crashed(child)
    });
    let r_b3 = tab.contents.frame_tree().renderer_id(child).unwrap();
    let child_token3 = tab.contents.frame_tree().local_token(child).unwrap();
    assert_ne!(r_b3, r_a);
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_b3,
        &RendererHostMsg::DidDetachFrame {
            frame: FrameToken::Local(child_token3),
        },
    );
    assert!(tab.contents.frame_tree().is_crashed(child));
    assert!(!tab.contents.is_crashed());
    assert_eq!(
        tab.contents.frame_tree().len(),
        2,
        "child frame must not have been detached by itself"
    );

    tab.shutdown();
}

/// Cross-site OOPIF navigations returning HTTP `204` or `205` keep the
/// existing OOPIF document alive and clear remote-frame loading so the parent
/// page's `load` event and subframe-load bookkeeping never hang.
#[test]
fn oopif_http_204_and_205_preserve_document_and_unblock_parent_load() {
    let server_b = server(&[
        (
            "/child",
            Route::ok(
                "text/html",
                "<!doctype html><p id=who>child-v1</p><script>window.__tag='kept';</script>",
            ),
        ),
        ("/204", Route::new(204, b"")),
        ("/205", Route::new(205, b"")),
    ]);
    let child_url = server_b.url_for_host("b.test", "/child");
    let no_content_url = server_b.url_for_host("b.test", "/204");
    let reset_content_url = server_b.url_for_host("b.test", "/205");
    let host_html = format!(
        "<!doctype html><script>\
           window.__frameLoads = 0;\
           window.__parentLoaded = false;\
           window.addEventListener('load', () => {{ window.__parentLoaded = true; }});\
         </script>\
         <iframe name=init204 src='{no_content_url}' onload='window.__frameLoads++'></iframe>\
         <iframe name=sub src='{child_url}'></iframe>"
    );
    let server_a = server(&[("/", Route::ok("text/html", host_html))]);
    let host_url = server_a.url_for_host("a.test", "/");

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(host_url);

    // Parent `load` fires despite `init204` targeting cross-site `/204`, and
    // `sub` commits in its own cross-site OOPIF renderer.
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).len() == 2
            && tree
                .children(tree.root())
                .iter()
                .any(|&f| tree.url(f) == Some(child_url.as_str()) && !tree.has_speculative(f))
            && !tab.contents.has_pending_subframe_loads()
    });
    let deadline = Instant::now() + TIMEOUT;
    while tab.eval_main("window.__parentLoaded === true") != json!(true) {
        assert!(Instant::now() < deadline, "parent load never fired");
        let _ = tab.step(Duration::from_millis(20));
    }
    assert_eq!(tab.eval_main("window.__frameLoads"), json!(0));

    let root = tab.contents.frame_tree().root();
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let sub = tab
        .contents
        .frame_tree()
        .children(root)
        .iter()
        .copied()
        .find(|&f| tab.contents.frame_tree().url(f) == Some(child_url.as_str()))
        .expect("committed OOPIF child");
    let r_b = tab.contents.frame_tree().renderer_id(sub).unwrap();
    assert_ne!(r_a, r_b, "subframe must be an OOPIF");

    // Navigate the already-committed OOPIF to `/204` and `/205` from parent:
    // both abort without replacing `child-v1`, and `has_pending_subframe_loads()`
    // returns to false via `sync_remote_frame_loading()`.
    for (url, path) in [(&no_content_url, "/204"), (&reset_content_url, "/205")] {
        let before = server_b
            .requests()
            .into_iter()
            .filter(|r| r.target == path)
            .count();
        tab.eval_main(&format!(
            "document.querySelector('[name=sub]').src = '{url}'; 0"
        ));
        tab.wait_for(|tab| {
            let count = server_b
                .requests()
                .into_iter()
                .filter(|r| r.target == path)
                .count();
            count > before && !tab.contents.has_pending_subframe_loads()
        });
        assert_eq!(
            tab.contents.frame_tree().url(sub),
            Some(child_url.as_str()),
            "OOPIF URL must stay at /child after {path}"
        );
        assert_eq!(
            tab.contents.frame_tree().renderer_id(sub),
            Some(r_b),
            "OOPIF renderer must stay alive after {path}"
        );
    }

    tab.shutdown();
}
