//! Multi-renderer negative authorization tests driven through detached
//! `RenderProcessHost`s (`RendererLauncher::Detached`), exercising the real
//! `IoThreadHost` -> `RenderProcessHosts` -> `WebContents` /
//! `SharedWorkerService` / `PortRouter` / `IdbContext` pipeline without mocking
//! any authorization check.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use base::AtomicSequenceNumber;
use browser::{
    BadMessageReason, ContentsEvent, HostMappingRules, NetworkContextParams, Peers, Profile,
    RenderProcessHosts, RendererFlags, RendererId, RendererLauncher, Route as HostRoute,
    StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{Color, PointF, RectF, ScrollAlignment, ScrollIntoViewParams, Size, SizeF, Transform};
use net::test_server::{Route, TestServer};
use protocol::indexed_db::{
    BoundedIdbName, BoundedIdbOp, BoundedIdbScope, IdbClientEvent, IdbHostRequest, IdbKey,
    IdbKeyRange, IdbSource, IdbString, IdbTransactionMode, IdbWireError, IdbWireOp,
    IdbWireOpResult, IdbWireQuerySource,
};
use protocol::input::{InputEvent, Modifiers, MouseButton};
use protocol::network::{CredentialsMode, LoadFlags, ReferrerPolicy};
use protocol::permissions_policy::WireContainerPolicy;
use protocol::renderer::{
    BeginNavigationKind, CreateNewWindowReply, JavaScriptDialog, JavaScriptDialogReply,
    JavaScriptDialogType, MenuItem, MenuItemKind, PopupMenu, PopupMenuResult, RemoteHitTestResult,
    RendererHostMsg, RendererMsg, TransferableMessage, WindowOpenDisposition,
};
use protocol::sandbox::SandboxFlags;
use protocol::viz::{AggregatedHitTestRegion, FrameSinkId, HitTestFlags, LocalSurfaceId, VizMsg};
use protocol::{
    BigBuffer, BoundedFrameName, BoundedUrl, FrameToken, LocalFrameToken, PortId, RelayBuffer,
    RemoteFrameToken, SharedWorkerToken, TabId, Unverified,
};

use crate::navigation::{TIMEOUT, server};

static AUTH_TABS: AtomicSequenceNumber<u32> = AtomicSequenceNumber::<u32>::starting_at(2 << 20);
static NEXT_TOKEN_BYTE: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);

fn fresh_local_token() -> LocalFrameToken {
    let n = NEXT_TOKEN_BYTE.get_next();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&n.to_le_bytes());
    bytes[8..].copy_from_slice(&0xA07Au64.to_le_bytes());
    LocalFrameToken(bytes)
}

fn fresh_port_id() -> PortId {
    let n = NEXT_TOKEN_BYTE.get_next();
    let mut bytes = [0u8; 16];
    bytes[..8].copy_from_slice(&n.to_le_bytes());
    bytes[8..].copy_from_slice(&0xB07Bu64.to_le_bytes());
    PortId(bytes)
}

fn default_flags() -> RendererFlags {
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
        new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
    }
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

#[derive(Debug, Clone)]
struct CommittedDoc {
    renderer: RendererId,
    local_root: LocalFrameToken,
    frame: LocalFrameToken,
    loader: u64,
    navigation_id: u64,
    url: String,
    frame_sink_id: Option<FrameSinkId>,
    initial_lsid: Option<LocalSurfaceId>,
}

#[derive(Debug, Clone)]
struct CommittedChild {
    doc: CommittedDoc,
    proxy_in_parent: RemoteFrameToken,
}

type SharedEventTx = Arc<Mutex<Sender<(Option<TabId>, ContentsEvent)>>>;

/// Multi-tab, multi-renderer detached harness exercising the full browser
/// `IoThreadHost` + `RenderProcessHosts` + `WebContents` pipeline.
struct DetachedWorld {
    partition: StoragePartition,
    hosts: RenderProcessHosts,
    viz_tx: Sender<VizMsg>,
    _viz_rx: Receiver<VizMsg>,
    events_tx: SharedEventTx,
    events_rx: Receiver<(Option<TabId>, ContentsEvent)>,
    tabs: Vec<WebContents>,
    tab_ids: Vec<TabId>,
    /// DevTools frame ids seen via `CreateLocalRoot` so we can detect subframe
    /// bad-message crashes without peeking private `FrameTree` APIs.
    known_devtools_tokens: Vec<String>,
    refused: Vec<(RendererId, BadMessageReason)>,
    heard: HashMap<RendererId, Vec<(Option<LocalFrameToken>, RendererMsg)>>,
    visual_state_ready: Vec<u64>,
    next_nav_req_id: u64,
}

impl DetachedWorld {
    fn new() -> Self {
        let (viz_tx, viz_rx) = unbounded();
        let (events_tx, events_rx) = unbounded();
        Self {
            partition: site_partition(),
            hosts: RenderProcessHosts::new(),
            viz_tx,
            _viz_rx: viz_rx,
            events_tx: Arc::new(Mutex::new(events_tx)),
            events_rx,
            tabs: Vec::new(),
            tab_ids: Vec::new(),
            known_devtools_tokens: Vec::new(),
            refused: Vec::new(),
            heard: HashMap::new(),
            visual_state_ready: Vec::new(),
            next_nav_req_id: 1,
        }
    }

    fn new_tab(&mut self) -> usize {
        let tab_id = TabId(AUTH_TABS.get_next());
        let tx = Arc::clone(&self.events_tx);
        let mut wc = WebContents::new(
            tab_id,
            &mut self.hosts,
            default_flags(),
            RendererLauncher::Detached,
            self.viz_tx.clone(),
            self.partition.clone(),
            Box::new(move |tab, event| {
                let _ = tx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .send((tab, event));
            }),
        )
        .expect("detached tab starts");
        wc.resize(Size::new(800, 600), 1.0);
        wc.set_opens_windows(true);
        let idx = self.tabs.len();
        self.tabs.push(wc);
        self.tab_ids.push(tab_id);
        self.settle();
        idx
    }

    fn open_popup_tab(
        &mut self,
        opener_idx: usize,
        params: &browser::NewWindowParams,
    ) -> Option<usize> {
        let tab_id = TabId(AUTH_TABS.get_next());
        let tx = Arc::clone(&self.events_tx);
        let (mut wc, initial_loader) = WebContents::new_window_in(
            &mut self.hosts,
            tab_id,
            &self.tabs[opener_idx],
            params,
            default_flags(),
            RendererLauncher::Detached,
            self.viz_tx.clone(),
            Box::new(move |tab, event| {
                let _ = tx
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .send((tab, event));
            }),
        )?;
        wc.resize(Size::new(800, 600), 1.0);
        wc.set_opens_windows(true);
        self.tabs[opener_idx]
            .window_opened(params, &wc, initial_loader)
            .expect("window_opened reply delivered");
        let idx = self.tabs.len();
        self.tabs.push(wc);
        self.tab_ids.push(tab_id);
        self.settle();
        Some(idx)
    }

    fn send_from(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: RendererHostMsg,
    ) {
        let delivered = self
            .hosts
            .deliver_from_renderer_for_testing(renderer, local_root, msg);
        assert!(delivered, "detached renderer {renderer:?} not found");
        self.settle();
    }

    fn heard_for(&self, renderer: RendererId) -> &[(Option<LocalFrameToken>, RendererMsg)] {
        self.heard.get(&renderer).map_or(&[], Vec::as_slice)
    }

    fn clear_heard(&mut self, renderer: RendererId) {
        self.heard.entry(renderer).or_default().clear();
    }

    fn drain_renderer_messages(&mut self) {
        for id in self.hosts.host_ids_for_testing() {
            let msgs = self.hosts.take_sent_to_renderer_for_testing(id);
            if !msgs.is_empty() {
                for (_, msg) in &msgs {
                    if let RendererMsg::CreateLocalRoot {
                        devtools_frame_token,
                        ..
                    } = msg
                    {
                        let s = devtools_frame_token.to_string();
                        if !self.known_devtools_tokens.contains(&s) {
                            self.known_devtools_tokens.push(s);
                        }
                    }
                }
                self.heard.entry(id).or_default().extend(msgs);
            }
        }
    }

    fn settle(&mut self) {
        while let Ok((tab, event)) = self.events_rx.try_recv() {
            self.handle_event(tab, event);
        }
        self.drain_renderer_messages();
    }

    fn wait_for(&mut self, timeout: Duration, mut done: impl FnMut(&Self) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        self.settle();
        while !done(self) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return done(self);
            }
            let slice = left.min(Duration::from_millis(5));
            if let Ok((tab, event)) = self.events_rx.recv_timeout(slice) {
                self.handle_event(tab, event);
            }
            self.settle();
        }
        true
    }

    fn handle_event(&mut self, tab: Option<TabId>, event: ContentsEvent) {
        match event {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => match self.hosts.route(renderer, local_root, &msg) {
                HostRoute::Renderer(target_tabs) => {
                    self.hosts.handle_process_message(renderer, &msg);
                    for tab_id in target_tabs {
                        self.deliver_to_tab(tab_id, renderer, None, &msg);
                    }
                }
                HostRoute::LocalRoot {
                    tab: tab_id,
                    local_root,
                    ..
                } => {
                    self.deliver_to_tab(tab_id, renderer, Some(local_root), &msg);
                }
                HostRoute::EveryTab => {
                    self.hosts.handle_process_message(renderer, &msg);
                    let ids = self.tab_ids.clone();
                    for tab_id in ids {
                        self.deliver_to_tab(tab_id, renderer, None, &msg);
                    }
                }
                HostRoute::Bad(target_tabs, reason) => {
                    self.refused.push((renderer, reason));
                    if target_tabs.is_empty() {
                        let _ = self.hosts.kill_renderer(renderer, reason);
                    } else {
                        for tab_id in target_tabs {
                            if let Some(idx) = self.tab_ids.iter().position(|id| *id == tab_id) {
                                self.tabs[idx].received_bad_message_from(
                                    &mut self.hosts,
                                    renderer,
                                    reason,
                                );
                            }
                        }
                    }
                }
                HostRoute::Retired | HostRoute::Gone => {}
            },
            ContentsEvent::BadMessage { renderer, reason } => {
                self.refused.push((renderer, reason));
                let mut handled = false;
                for wc in &mut self.tabs {
                    if wc.has_renderer(renderer) {
                        wc.received_bad_message_from(&mut self.hosts, renderer, reason);
                        handled = true;
                    }
                }
                if !handled {
                    let _ = self.hosts.kill_renderer(renderer, reason);
                }
            }
            ContentsEvent::SharedWorkerScriptFetched {
                worker,
                result,
                body_pipe,
            } => {
                self.hosts
                    .on_shared_worker_script_fetched(worker, *result, body_pipe);
            }
            ContentsEvent::SharedWorkerScriptEnded { worker, status } => {
                self.hosts.on_shared_worker_script_ended(worker, status);
            }
            ContentsEvent::SharedWorkerScriptViolations { worker, violations } => {
                self.hosts
                    .on_shared_worker_script_violations(worker, &violations);
            }
            ContentsEvent::VisualStateReady { request_id, .. } => {
                self.visual_state_ready.push(request_id);
            }
            ContentsEvent::NavigationStarted(_)
            | ContentsEvent::NavigationRefused { .. }
            | ContentsEvent::NavigationAborted { .. }
            | ContentsEvent::CspViolation { .. }
            | ContentsEvent::FullscreenChanged(_)
            | ContentsEvent::StorageAccessPrompt { .. }
            | ContentsEvent::StorageAccessPromptDismissed
            | ContentsEvent::TakeFocus { .. } => {}
            other => {
                if let Some(tab_id) = tab
                    && let Some(idx) = self.tab_ids.iter().position(|id| *id == tab_id)
                {
                    let (before, rest) = self.tabs.split_at_mut(idx);
                    let (target, after) = rest.split_first_mut().expect("tab exists");
                    let peers_vec: Vec<&mut WebContents> =
                        before.iter_mut().chain(after.iter_mut()).collect();
                    let mut peers = Peers::new(peers_vec);
                    target.on_navigation_event_with(&mut self.hosts, &mut peers, other);
                }
            }
        }
    }

    fn deliver_to_tab(
        &mut self,
        tab_id: TabId,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: &RendererHostMsg,
    ) {
        let Some(idx) = self.tab_ids.iter().position(|id| *id == tab_id) else {
            return;
        };
        if !self.tabs[idx].has_renderer(renderer) {
            return;
        }
        let was_crashed = self.tabs[idx].is_crashed();
        let uncrushed_subframes: Vec<String> = self
            .known_devtools_tokens
            .iter()
            .filter(|dt| self.tabs[idx].frame_crashed_info(dt).is_none())
            .cloned()
            .collect();

        let (before, rest) = self.tabs.split_at_mut(idx);
        let (target, after) = rest.split_first_mut().expect("tab exists");
        let peers_vec: Vec<&mut WebContents> = before.iter_mut().chain(after.iter_mut()).collect();
        let mut peers = Peers::new(peers_vec);
        target.on_renderer_message_for_root_with(
            &mut self.hosts,
            &mut peers,
            renderer,
            local_root,
            msg,
        );

        if !was_crashed
            && let Some(reason) = target.crashed_info().and_then(|info| info.bad_message)
        {
            self.refused.push((renderer, reason));
        } else {
            for dt in uncrushed_subframes {
                if let Some(reason) = target
                    .frame_crashed_info(&dt)
                    .and_then(|info| info.bad_message)
                {
                    self.refused.push((renderer, reason));
                    break;
                }
            }
        }
    }

    fn commit_main(&mut self, tab_idx: usize, url: &str) -> CommittedDoc {
        let heard_before: HashMap<RendererId, usize> = self
            .heard
            .iter()
            .map(|(&id, msgs)| (id, msgs.len()))
            .collect();
        self.tabs[tab_idx].navigate(&mut self.hosts, url);
        self.settle();

        let mut committed: Option<CommittedDoc> = None;
        assert!(
            self.wait_for(TIMEOUT, |world| {
                for (&rid, msgs) in &world.heard {
                    let start = heard_before.get(&rid).copied().unwrap_or(0);
                    for (routed_root, msg) in &msgs[start..] {
                        if let RendererMsg::CommitNavigation {
                            frame,
                            loader,
                            navigation_id,
                            url: commit_url,
                            ..
                        } = msg
                            && commit_url.as_str() == url
                        {
                            let local_root = routed_root.unwrap_or(*frame);
                            let (frame_sink_id, initial_lsid) = msgs[start..]
                                .iter()
                                .find_map(|(_, m)| match m {
                                    RendererMsg::CreateLocalRoot {
                                        local_root: lr,
                                        frame_sink_id,
                                        visual_properties,
                                        ..
                                    } if *lr == local_root => {
                                        Some((*frame_sink_id, visual_properties.local_surface_id))
                                    }
                                    _ => None,
                                })
                                .map_or((None, None), |(s, l)| (Some(s), Some(l)));
                            committed = Some(CommittedDoc {
                                renderer: rid,
                                local_root,
                                frame: *frame,
                                loader: *loader,
                                navigation_id: *navigation_id,
                                url: commit_url.as_str().to_owned(),
                                frame_sink_id,
                                initial_lsid,
                            });
                            return true;
                        }
                    }
                }
                false
            }),
            "CommitNavigation did not arrive for {url}"
        );
        let mut doc = committed.expect("committed main doc");
        if doc.frame_sink_id.is_none() {
            doc.frame_sink_id = Some(self.tabs[tab_idx].frame_sink_id());
        }
        self.send_from(
            doc.renderer,
            Some(doc.local_root),
            RendererHostMsg::DidCommitNavigation {
                frame: doc.frame,
                navigation_id: doc.navigation_id,
                url: BoundedUrl::try_new(&doc.url).expect("valid commit URL"),
            },
        );
        doc
    }

    /// Inserts a child iframe inside `parent` and navigates it to `child_url`,
    /// waiting for either a cross-process local root or a same-process commit.
    fn create_child_frame(
        &mut self,
        parent: &CommittedDoc,
        name: &str,
        sandbox: SandboxFlags,
        child_url: &str,
    ) -> CommittedChild {
        let initial_child_token = fresh_local_token();
        let heard_before: HashMap<RendererId, usize> = self
            .heard
            .iter()
            .map(|(&id, msgs)| (id, msgs.len()))
            .collect();

        self.send_from(
            parent.renderer,
            Some(parent.local_root),
            RendererHostMsg::DidCreateChildFrame {
                parent: parent.frame,
                frame: initial_child_token,
                name: BoundedFrameName::try_new(name).expect("valid frame name"),
                created_by_script: false,
                sandbox,
                container_policy: WireContainerPolicy::empty(),
            },
        );

        let nav_req = self.next_nav_req_id;
        self.next_nav_req_id += 1;
        self.send_from(
            parent.renderer,
            Some(parent.local_root),
            RendererHostMsg::BeginNavigation {
                frame: FrameToken::Local(initial_child_token),
                initiator: parent.frame,
                id: nav_req,
                kind: BeginNavigationKind::To {
                    url: BoundedUrl::try_new(child_url).expect("valid child URL"),
                    replace: false,
                    post_data: None,
                    form_submission: false,
                },
                devtools_initiator: None,
                history_in_new_child_frame: false,
                load_flags: LoadFlags::default(),
                has_user_activation: false,
                referrer_policy: ReferrerPolicy::NoReferrerWhenDowngrade,
            },
        );
        self.send_from(
            parent.renderer,
            Some(parent.local_root),
            RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![nav_req] },
        );

        let mut committed: Option<CommittedDoc> = None;
        assert!(
            self.wait_for(TIMEOUT, |world| {
                for (&rid, msgs) in &world.heard {
                    let start = heard_before.get(&rid).copied().unwrap_or(0);
                    for (routed_root, msg) in &msgs[start..] {
                        if let RendererMsg::CommitNavigation {
                            frame,
                            loader,
                            navigation_id,
                            url: commit_url,
                            ..
                        } = msg
                            && commit_url.as_str() == child_url
                        {
                            let local_root = routed_root.unwrap_or(if rid == parent.renderer {
                                parent.local_root
                            } else {
                                *frame
                            });
                            let (frame_sink_id, initial_lsid) = msgs[start..]
                                .iter()
                                .find_map(|(_, m)| match m {
                                    RendererMsg::CreateLocalRoot {
                                        local_root: lr,
                                        frame_sink_id,
                                        visual_properties,
                                        ..
                                    } if *lr == local_root => {
                                        Some((*frame_sink_id, visual_properties.local_surface_id))
                                    }
                                    _ => None,
                                })
                                .map_or((None, None), |(s, l)| (Some(s), Some(l)));
                            committed = Some(CommittedDoc {
                                renderer: rid,
                                local_root,
                                frame: *frame,
                                loader: *loader,
                                navigation_id: *navigation_id,
                                url: commit_url.as_str().to_owned(),
                                frame_sink_id,
                                initial_lsid,
                            });
                            return true;
                        }
                    }
                }
                false
            }),
            "child CommitNavigation did not arrive for {child_url}"
        );
        let doc = committed.expect("committed child doc");
        self.send_from(
            doc.renderer,
            Some(doc.local_root),
            RendererHostMsg::DidCommitNavigation {
                frame: doc.frame,
                navigation_id: doc.navigation_id,
                url: BoundedUrl::try_new(&doc.url).expect("valid child commit URL"),
            },
        );

        // Locate the proxy token in `parent.renderer` if the child swapped
        // out of `parent.local_root` (either cross-process or `A -> B -> A`).
        let parent_start = heard_before.get(&parent.renderer).copied().unwrap_or(0);
        let proxy_in_parent = self.heard_for(parent.renderer)[parent_start..]
            .iter()
            .rev()
            .find_map(|(_, msg)| match msg {
                RendererMsg::SwapLocalToRemote { frame, remote, .. }
                    if *frame == initial_child_token =>
                {
                    Some(*remote)
                }
                _ => None,
            })
            .unwrap_or(RemoteFrameToken([0; 16]));

        CommittedChild {
            doc,
            proxy_in_parent,
        }
    }

    /// Sends a parent-allocated `SynchronizeChildVisualProperties` using the
    /// child's `EmbedToken` with a bumped `parent_sequence_number`.
    fn sync_child_viewport(
        &mut self,
        parent: &CommittedDoc,
        child: &CommittedChild,
        width: f32,
        height: f32,
    ) {
        let mut lsid = child.doc.initial_lsid.expect("child LocalSurfaceId");
        lsid.parent_sequence_number += 1;
        self.send_from(
            parent.renderer,
            Some(parent.local_root),
            RendererHostMsg::SynchronizeChildVisualProperties {
                remote: child.proxy_in_parent,
                size: SizeF::new(width, height),
                viewport_intersection: RectF::new(0.0, 0.0, width, height),
                visible: true,
                scrolling_disabled: false,
                local_surface_id: Some(lsid),
            },
        );
    }

    fn shutdown(mut self) {
        for mut tab in self.tabs.drain(..) {
            tab.shutdown(&mut self.hosts);
        }
    }
}

fn simple_server() -> TestServer {
    server(&[
        ("/a", Route::ok("text/html", "<title>A</title>")),
        ("/b", Route::ok("text/html", "<title>B</title>")),
        ("/c", Route::ok("text/html", "<title>C</title>")),
        ("/sub", Route::ok("text/html", "<title>Sub</title>")),
        (
            "/coop",
            Route::ok("text/html", "<title>COOP</title>")
                .with_header("Cross-Origin-Opener-Policy", "same-origin"),
        ),
        (
            "/worker.js",
            Route::ok("application/javascript", "onconnect = () => {};"),
        ),
    ])
}

fn default_scroll_params() -> ScrollIntoViewParams {
    ScrollIntoViewParams {
        block: ScrollAlignment::Nearest,
        inline: ScrollAlignment::Nearest,
        nearest_only: false,
        behavior: gfx::ScrollBehaviorOption::Instant,
    }
}

fn simple_transferable_message(bytes: &[u8], ports: Vec<PortId>) -> TransferableMessage {
    TransferableMessage {
        message: protocol::renderer::CloneableMessage {
            data: RelayBuffer::from(bytes.to_vec()),
            ..Default::default()
        },
        ports,
        ..Default::default()
    }
}

/// Row #1 (`DidChangeOpener`): a non-root frame or another site's frame cannot
/// clear a tab's opener, whereas the tab's current main frame can.
#[test]
fn did_change_opener_ignores_non_root_and_cross_site_frames() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab1 = world.new_tab();
    let doc1 = world.commit_main(tab1, &srv.url_for_host("a.test", "/a"));

    // Tab 1 opens Tab 2 via CreateNewWindow so Tab 2 has `opener = Some((tab1, root))`.
    world.send_from(
        doc1.renderer,
        Some(doc1.local_root),
        RendererHostMsg::CreateNewWindow {
            request_id: 1,
            opener: doc1.frame,
            url: BoundedUrl::try_new("").unwrap(),
            name: BoundedFrameName::new(),
            user_gesture: true,
            noopener: false,
            noreferrer: false,
            referrer_policy: ReferrerPolicy::NoReferrerWhenDowngrade,
            post_data: None,
            form_submission: false,
        },
    );
    let params = world.tabs[tab1]
        .take_new_windows()
        .pop()
        .expect("new window requested");
    let tab2 = world
        .open_popup_tab(tab1, &params)
        .expect("popup tab opened");

    // Navigate Tab 2 to `b.test` so Tab 1 (`a.test`) holds a remote proxy of
    // Tab 2's main frame and observes `UpdateOpener { opener: None }`.
    let doc2 = world.commit_main(tab2, &srv.url_for_host("b.test", "/b"));
    let same_proc_child = fresh_local_token();
    world.send_from(
        doc2.renderer,
        Some(doc2.local_root),
        RendererHostMsg::DidCreateChildFrame {
            parent: doc2.frame,
            frame: same_proc_child,
            name: BoundedFrameName::try_new("local_child").unwrap(),
            created_by_script: false,
            sandbox: SandboxFlags::NONE,
            container_policy: WireContainerPolicy::empty(),
        },
    );
    let child_c = world.create_child_frame(
        &doc2,
        "remote_child",
        SandboxFlags::NONE,
        &srv.url_for_host("c.test", "/c"),
    );

    world.clear_heard(doc1.renderer);

    // 1. Same-process non-root child frame cannot clear opener.
    world.send_from(
        doc2.renderer,
        Some(doc2.local_root),
        RendererHostMsg::DidChangeOpener {
            frame: same_proc_child,
        },
    );
    // 2. Cross-site child frame cannot clear opener with its own token or the
    //    main frame's stolen token.
    world.send_from(
        child_c.doc.renderer,
        Some(child_c.doc.local_root),
        RendererHostMsg::DidChangeOpener {
            frame: child_c.doc.frame,
        },
    );
    world.send_from(
        child_c.doc.renderer,
        Some(child_c.doc.local_root),
        RendererHostMsg::DidChangeOpener { frame: doc2.frame },
    );
    assert!(
        !world
            .heard_for(doc1.renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::UpdateOpener { opener: None, .. })),
        "spoofed DidChangeOpener must not clear opener"
    );

    // 3. Legitimate current main frame clears opener and notifies Tab 1 proxy.
    world.send_from(
        doc2.renderer,
        Some(doc2.local_root),
        RendererHostMsg::DidChangeOpener { frame: doc2.frame },
    );
    assert!(
        world
            .heard_for(doc1.renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::UpdateOpener { opener: None, .. })),
        "legitimate main-frame DidChangeOpener must clear opener"
    );

    world.shutdown();
}

/// Rows #2 & #19 (`StopLoading` / `RendererMsg::StopFrameLoading`): another
/// site's renderer or a child frame cannot stop a parent's or sibling's
/// subtree, and no `StopFrameLoading` is forwarded to target local roots.
#[test]
fn stop_loading_ignores_non_owner_and_does_not_forward_stop_frame_loading() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );
    let child_c = world.create_child_frame(
        &child_b.doc,
        "c",
        SandboxFlags::NONE,
        &srv.url_for_host("c.test", "/c"),
    );

    world.clear_heard(child_b.doc.renderer);
    world.clear_heard(child_c.doc.renderer);

    // Child C tries to stop A's main frame or B's frame using stolen tokens.
    world.send_from(
        child_c.doc.renderer,
        Some(child_c.doc.local_root),
        RendererHostMsg::StopLoading { frame: doc_a.frame },
    );
    world.send_from(
        child_c.doc.renderer,
        Some(child_c.doc.local_root),
        RendererHostMsg::StopLoading {
            frame: child_b.doc.frame,
        },
    );
    // Child B tries to stop A's main frame.
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::StopLoading { frame: doc_a.frame },
    );

    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::StopFrameLoading { .. })),
        "spoofed StopLoading must not forward StopFrameLoading to B"
    );
    assert!(
        !world
            .heard_for(child_c.doc.renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::StopFrameLoading { .. })),
        "spoofed StopLoading must not forward StopFrameLoading to C"
    );

    // Legitimate StopLoading from A forwards StopFrameLoading to descendant roots B and C.
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::StopLoading { frame: doc_a.frame },
    );
    assert!(
        world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, msg)| matches!(
                msg,
                RendererMsg::StopFrameLoading { frame } if *frame == child_b.doc.frame
            )),
        "legitimate main-frame StopLoading must notify B"
    );
    assert!(
        world
            .heard_for(child_c.doc.renderer)
            .iter()
            .any(|(_, msg)| matches!(
                msg,
                RendererMsg::StopFrameLoading { frame } if *frame == child_c.doc.frame
            )),
        "legitimate main-frame StopLoading must notify C"
    );

    world.shutdown();
}

/// Row #3 (`HidePopupMenu`): a local root that did not open the active popup
/// menu cannot hide it.
#[test]
fn hide_popup_menu_ignores_non_owning_local_root() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );

    // Main frame A opens a popup menu.
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::ShowPopupMenu {
            id: 11,
            menu: Unverified::new(PopupMenu {
                bounds: RectF::new(10.0, 20.0, 100.0, 24.0),
                font_size: 14.0,
                color: Color::BLACK,
                items: vec![MenuItem {
                    label: "One".into(),
                    kind: MenuItemKind::Option,
                    enabled: true,
                    rtl: false,
                }],
                selected: Some(0),
                right_aligned: false,
            }),
        },
    );
    assert!(world.tabs[tab].take_popup_menu().is_some());
    assert!(!world.tabs[tab].take_popup_menu_hidden());

    // Cross-site child B sends HidePopupMenu: must be ignored.
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::HidePopupMenu,
    );
    assert!(
        !world.tabs[tab].take_popup_menu_hidden(),
        "non-owning local root must not hide another root's popup menu"
    );

    // Popup is still owned by A: closing from embedder answers A.
    world.clear_heard(doc_a.renderer);
    world.tabs[tab].popup_menu_closed(PopupMenuResult::Accepted {
        index: 0,
        by_keyboard: false,
    });
    world.settle();
    assert!(
        world
            .heard_for(doc_a.renderer)
            .iter()
            .any(|(_, msg)| matches!(
                msg,
                RendererMsg::PopupMenuClosed {
                    id: 11,
                    result: PopupMenuResult::Accepted {
                        index: 0,
                        by_keyboard: false,
                    },
                }
            )),
        "popup menu must remain owned by A until A hides or embedder closes it"
    );

    world.shutdown();
}

/// Row #4 (`ScrollRectToVisibleInParent`): another renderer cannot spoof a
/// sibling local root's `ScrollRectToVisibleInParent`.
#[test]
fn scroll_rect_to_visible_in_parent_ignores_non_owning_local_root() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );
    let child_c = world.create_child_frame(
        &doc_a,
        "c",
        SandboxFlags::NONE,
        &srv.url_for_host("c.test", "/c"),
    );

    // Give child B a non-empty viewport so clamping allows a legitimate scroll.
    world.sync_child_viewport(&doc_a, &child_b, 200.0, 200.0);

    world.clear_heard(doc_a.renderer);

    // Direct WebContents check: child C claims child B's local_root token.
    let mut peers = Peers::none();
    world.tabs[tab].on_renderer_message_for_root_with(
        &mut world.hosts,
        &mut peers,
        child_c.doc.renderer,
        Some(child_b.doc.local_root),
        &RendererHostMsg::ScrollRectToVisibleInParent {
            rect: Unverified::new(RectF::new(5.0, 5.0, 20.0, 20.0)),
            params: default_scroll_params(),
        },
    );
    world.settle();
    assert!(
        !world
            .heard_for(doc_a.renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::ScrollRectToVisible { .. })),
        "non-owning renderer must not trigger ScrollRectToVisible on another root's parent"
    );

    // Route-level check: child C sending with child B's local_root through the
    // channel is rejected as UnknownLocalRoot.
    world.send_from(
        child_c.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::ScrollRectToVisibleInParent {
            rect: Unverified::new(RectF::new(5.0, 5.0, 20.0, 20.0)),
            params: default_scroll_params(),
        },
    );
    assert!(
        world
            .refused
            .contains(&(child_c.doc.renderer, BadMessageReason::UnknownLocalRoot)),
        "forged local_root on channel must fail routing with UnknownLocalRoot"
    );

    // Legitimate child B triggers ScrollRectToVisible in parent A.
    world.clear_heard(doc_a.renderer);
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::ScrollRectToVisibleInParent {
            rect: Unverified::new(RectF::new(5.0, 5.0, 20.0, 20.0)),
            params: default_scroll_params(),
        },
    );
    assert!(
        world.heard_for(doc_a.renderer).iter().any(|(_, msg)| matches!(
            msg,
            RendererMsg::ScrollRectToVisible { remote, .. } if *remote == child_b.proxy_in_parent
        )),
        "legitimate child local root must forward ScrollRectToVisible to parent"
    );

    world.shutdown();
}

/// Rows #5, #6, #7 (`SharedWorkerStarted`, `SharedWorkerScriptFailed`,
/// `SharedWorkerGone`): a non-hosting renderer cannot start, fail, or close
/// another renderer's shared worker.
#[test]
fn shared_worker_lifecycle_messages_ignore_non_hosting_renderer() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab_a = world.new_tab();
    let tab_b = world.new_tab();
    let doc_a = world.commit_main(tab_a, &srv.url_for_host("a.test", "/a"));
    let doc_b = world.commit_main(tab_b, &srv.url_for_host("b.test", "/b"));

    // Tab A exports a MessagePort pair and requests a SharedWorker.
    let port_local = fresh_port_id();
    let port_worker = fresh_port_id();
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::ExportPort {
            port: port_worker,
            peer: port_local,
        },
    );
    let worker_url = srv.url_for_host("a.test", "/worker.js");
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::ConnectSharedWorker {
            loader: doc_a.loader,
            client_id: 1,
            url: BoundedUrl::try_new(&worker_url).unwrap(),
            name: "auth-sw".into(),
            module: false,
            credentials: CredentialsMode::SameOrigin,
            port: port_worker,
        },
    );

    // Wait for the browser to fetch `/worker.js` and spawn the detached
    // worker-only renderer with `CreateSharedWorker`.
    let mut worker_info: Option<(RendererId, SharedWorkerToken)> = None;
    assert!(
        world.wait_for(TIMEOUT, |w| {
            for (&rid, msgs) in &w.heard {
                for (_, msg) in msgs {
                    if let RendererMsg::CreateSharedWorker(init) = msg {
                        worker_info = Some((rid, init.worker));
                        return true;
                    }
                }
            }
            false
        }),
        "browser did not spawn detached shared worker"
    );
    let (worker_renderer, worker_token) = worker_info.expect("worker spawned");
    assert_ne!(worker_renderer, doc_a.renderer);
    assert_ne!(worker_renderer, doc_b.renderer);

    world.clear_heard(doc_a.renderer);
    world.clear_heard(worker_renderer);

    // Spoof #5 (`SharedWorkerStarted`), #6 (`SharedWorkerScriptFailed`), and #7
    // (`SharedWorkerGone`) from attacker B and from non-hosting client A.
    for attacker in [doc_b.renderer, doc_a.renderer] {
        world.send_from(
            attacker,
            None,
            RendererHostMsg::SharedWorkerStarted {
                worker: worker_token,
            },
        );
        world.send_from(
            attacker,
            None,
            RendererHostMsg::SharedWorkerScriptFailed {
                worker: worker_token,
            },
        );
        world.send_from(
            attacker,
            None,
            RendererHostMsg::SharedWorkerGone {
                worker: worker_token,
            },
        );
    }

    assert!(
        !world
            .heard_for(doc_a.renderer)
            .iter()
            .any(|(_, msg)| matches!(
                msg,
                RendererMsg::SharedWorkerConnected { .. } | RendererMsg::SharedWorkerError { .. }
            )),
        "spoofed SharedWorker lifecycle messages must not resolve or fail pending clients"
    );
    assert!(
        !world
            .heard_for(worker_renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::SharedWorkerConnect { .. })),
        "spoofed SharedWorkerStarted must not deliver client ports"
    );

    // Legitimate worker host reports SharedWorkerStarted -> client A connects.
    world.send_from(
        worker_renderer,
        None,
        RendererHostMsg::SharedWorkerStarted {
            worker: worker_token,
        },
    );
    assert!(
        world
            .heard_for(doc_a.renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::SharedWorkerConnected { client_id: 1 })),
        "legitimate SharedWorkerStarted must connect waiting client"
    );
    assert!(
        world
            .heard_for(worker_renderer)
            .iter()
            .any(|(_, msg)| matches!(
                msg,
                RendererMsg::SharedWorkerConnect { worker, .. } if *worker == worker_token
            )),
        "legitimate SharedWorkerStarted must hand port to worker"
    );

    // While running, attacker B sending SharedWorkerGone must NOT tear down the
    // worker: a second client from A still connects to the same running worker
    // without triggering a fresh CreateSharedWorker.
    world.clear_heard(doc_a.renderer);
    world.clear_heard(worker_renderer);
    world.send_from(
        doc_b.renderer,
        None,
        RendererHostMsg::SharedWorkerGone {
            worker: worker_token,
        },
    );

    let port_local2 = fresh_port_id();
    let port_worker2 = fresh_port_id();
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::ExportPort {
            port: port_worker2,
            peer: port_local2,
        },
    );
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::ConnectSharedWorker {
            loader: doc_a.loader,
            client_id: 2,
            url: BoundedUrl::try_new(&worker_url).unwrap(),
            name: "auth-sw".into(),
            module: false,
            credentials: CredentialsMode::SameOrigin,
            port: port_worker2,
        },
    );
    assert!(
        world.wait_for(TIMEOUT, |w| w.heard_for(doc_a.renderer).iter().any(
            |(_, msg)| matches!(msg, RendererMsg::SharedWorkerConnected { client_id: 2 })
        )),
        "second client must attach to the surviving worker"
    );
    assert!(
        !world
            .heard_for(worker_renderer)
            .iter()
            .any(|(_, msg)| matches!(msg, RendererMsg::CreateSharedWorker(_))),
        "spoofed SharedWorkerGone must not have destroyed the live worker"
    );

    world.shutdown();
}

/// Row #8 (`CookiesEnabled`): unknown loader, opaque origin, and cross-origin
/// URL each fail with the corresponding `BadMessageReason`, while a valid
/// same-origin URL succeeds.
#[test]
fn cookies_enabled_rejects_unknown_loader_opaque_and_cross_origin() {
    let srv = simple_server();

    // 1. Same-origin succeeds; cross-origin fails with CookieUrlMismatch.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));

        world.clear_heard(doc_a.renderer);
        world.send_from(
            doc_a.renderer,
            None,
            RendererHostMsg::CookiesEnabled {
                loader: doc_a.loader,
                url: BoundedUrl::try_new(&doc_a.url).unwrap(),
                request_id: 1,
            },
        );
        assert!(
            world.wait_for(TIMEOUT, |w| w.heard_for(doc_a.renderer).iter().any(
                |(_, m)| matches!(
                    m,
                    RendererMsg::CookiesEnabled {
                        request_id: 1,
                        enabled: true,
                    }
                )
            )),
            "valid same-origin CookiesEnabled must answer true"
        );

        world.send_from(
            doc_a.renderer,
            None,
            RendererHostMsg::CookiesEnabled {
                loader: doc_a.loader,
                url: BoundedUrl::try_new(srv.url_for_host("b.test", "/b")).unwrap(),
                request_id: 2,
            },
        );
        assert!(
            world
                .refused
                .contains(&(doc_a.renderer, BadMessageReason::CookieUrlMismatch)),
            "cross-origin CookiesEnabled must be rejected: {:?}",
            world.refused
        );
        world.shutdown();
    }

    // 2. Unknown loader fails with UnknownLoader.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        world.send_from(
            doc_a.renderer,
            None,
            RendererHostMsg::CookiesEnabled {
                loader: 999_999,
                url: BoundedUrl::try_new(&doc_a.url).unwrap(),
                request_id: 3,
            },
        );
        assert!(
            world
                .refused
                .contains(&(doc_a.renderer, BadMessageReason::UnknownLoader)),
            "unknown loader CookiesEnabled must be rejected: {:?}",
            world.refused
        );
        world.shutdown();
    }

    // 3. Opaque origin (sandboxed child frame without allow-same-origin) fails
    //    with CookiesOfOpaqueOrigin.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let opaque_child = world.create_child_frame(
            &doc_a,
            "opaque",
            SandboxFlags::ORIGIN,
            &srv.url_for_host("b.test", "/b"),
        );
        world.send_from(
            opaque_child.doc.renderer,
            None,
            RendererHostMsg::CookiesEnabled {
                loader: opaque_child.doc.loader,
                url: BoundedUrl::try_new(&opaque_child.doc.url).unwrap(),
                request_id: 4,
            },
        );
        assert!(
            world.refused.contains(&(
                opaque_child.doc.renderer,
                BadMessageReason::CookiesOfOpaqueOrigin
            )),
            "opaque origin CookiesEnabled must be rejected: {:?}",
            world.refused
        );
        world.shutdown();
    }
}

/// Rows #9, #10, #11, #12, #16 + Z5 `BeginTransaction`: another client cannot
/// hijack a connection (`BeginTransaction`, `AckVersionChange`,
/// `CloseConnection`) or another client's transaction (`SubmitOp` ->
/// `OpResult`, `CommitTransaction`, `AbortTransaction`).
#[test]
fn indexed_db_messages_enforce_client_ownership() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab_a = world.new_tab();
    let tab_b = world.new_tab();
    let doc_a = world.commit_main(tab_a, &srv.url_for_host("a.test", "/a"));
    let doc_b = world.commit_main(tab_b, &srv.url_for_host("b.test", "/b"));

    let src_a = IdbSource::Document {
        loader: doc_a.loader,
        scope_id: 1,
    };
    let src_b = IdbSource::Document {
        loader: doc_b.loader,
        scope_id: 1,
    };
    let db_name = BoundedIdbName::try_new("secret-db".encode_utf16().collect()).unwrap();
    let key_1 = IdbKey::Number(1.0).encode().expect("valid numeric key");

    // Helper: causally fence `IdbContext`'s FIFO background thread for attacker B.
    let mut barrier_id = 9000u64;
    let fence_b = |world: &mut DetachedWorld, barrier_id: &mut u64| {
        let id = *barrier_id;
        *barrier_id += 1;
        world.send_from(
            doc_b.renderer,
            None,
            RendererHostMsg::IndexedDb(IdbHostRequest::Databases {
                source: src_b,
                request_id: id,
            }),
        );
        assert!(
            world.wait_for(TIMEOUT, |w| w.heard_for(doc_b.renderer).iter().any(
                |(_, m)| {
                    matches!(
                        m,
                        RendererMsg::IndexedDb {
                            event: IdbClientEvent::DatabasesResult { request_id, .. },
                            ..
                        } if *request_id == id
                    )
                }
            )),
            "IndexedDB causal fence did not complete"
        );
    };

    // 1. Tab A opens v1, creates object store #1 ("secrets") with key 1 = b"topsecret", commits.
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::Open {
            source: src_a,
            request_id: 1,
            name: db_name.clone(),
            version: Some(1),
        }),
    );
    let mut upgrade_info: Option<(u64, u64)> = None;
    assert!(
        world.wait_for(TIMEOUT, |w| {
            w.heard_for(doc_a.renderer).iter().any(|(_, m)| {
                if let RendererMsg::IndexedDb {
                    event:
                        IdbClientEvent::UpgradeNeeded {
                            request_id: 1,
                            connection_id,
                            transaction_id,
                            ..
                        },
                    ..
                } = m
                {
                    upgrade_info = Some((*connection_id, *transaction_id));
                    true
                } else {
                    false
                }
            })
        }),
        "UpgradeNeeded did not arrive for Tab A"
    );
    let (conn_a, upgrade_tx) = upgrade_info.expect("upgrade info");
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::SubmitOp {
            source: src_a,
            transaction_id: upgrade_tx,
            request_id: 2,
            op: BoundedIdbOp::try_encode(&IdbWireOp::CreateObjectStore {
                store_id: 1,
                name: IdbString("secrets".encode_utf16().collect()),
                key_path: None,
                auto_increment: false,
            })
            .unwrap(),
        }),
    );
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::SubmitOp {
            source: src_a,
            transaction_id: upgrade_tx,
            request_id: 3,
            op: BoundedIdbOp::try_encode(&IdbWireOp::Put {
                store_id: 1,
                key: Some(key_1.clone()),
                value: BigBuffer::from(b"topsecret".to_vec()),
                blobs: Vec::new(),
                index_keys: Vec::new(),
                no_overwrite: false,
            })
            .unwrap(),
        }),
    );
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::CommitTransaction {
            source: src_a,
            transaction_id: upgrade_tx,
        }),
    );
    assert!(
        world.wait_for(TIMEOUT, |w| w.heard_for(doc_a.renderer).iter().any(
            |(_, m)| {
                matches!(
                    m,
                    RendererMsg::IndexedDb {
                        event: IdbClientEvent::OpenSuccess {
                            request_id: 1,
                            connection_id,
                            ..
                        },
                        ..
                    } if *connection_id == conn_a
                )
            }
        )),
        "OpenSuccess did not arrive for Tab A"
    );

    // 2. Z5 `BeginTransaction`: attacker B steals `conn_a` -> TransactionAbort(InvalidState).
    world.clear_heard(doc_b.renderer);
    world.send_from(
        doc_b.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::BeginTransaction {
            source: src_b,
            connection_id: conn_a,
            transaction_id: 77,
            mode: IdbTransactionMode::ReadOnly,
            scope: BoundedIdbScope::try_new(vec![1]).unwrap(),
        }),
    );
    assert!(
        world.wait_for(TIMEOUT, |w| w.heard_for(doc_b.renderer).iter().any(
            |(_, m)| {
                matches!(
                    m,
                    RendererMsg::IndexedDb {
                        event: IdbClientEvent::TransactionAbort {
                            transaction_id: 77,
                            error: IdbWireError::InvalidState,
                        },
                        ..
                    }
                )
            }
        )),
        "non-owner BeginTransaction must abort with InvalidState"
    );

    // 3. Tab A begins a live transaction `tx_a = 10` on `conn_a`.
    let tx_a = 10u64;
    world.clear_heard(doc_a.renderer);
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::BeginTransaction {
            source: src_a,
            connection_id: conn_a,
            transaction_id: tx_a,
            mode: IdbTransactionMode::ReadWrite,
            scope: BoundedIdbScope::try_new(vec![1]).unwrap(),
        }),
    );

    // 4. Row #16 (`SubmitOp` -> `OpResult`): attacker B submits Get on `tx_a`
    //    -> rejected with TransactionInactive, never receives A's value.
    world.clear_heard(doc_b.renderer);
    world.send_from(
        doc_b.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::SubmitOp {
            source: src_b,
            transaction_id: tx_a,
            request_id: 88,
            op: BoundedIdbOp::try_encode(&IdbWireOp::Get {
                source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(key_1.clone()),
            })
            .unwrap(),
        }),
    );
    assert!(
        world.wait_for(TIMEOUT, |w| w.heard_for(doc_b.renderer).iter().any(
            |(_, m)| {
                matches!(
                    m,
                    RendererMsg::IndexedDb {
                        event: IdbClientEvent::OpResult {
                            transaction_id,
                            request_id: 88,
                            result: Err(IdbWireError::TransactionInactive),
                        },
                        ..
                    } if *transaction_id == tx_a
                )
            }
        )),
        "non-owner SubmitOp must fail with TransactionInactive"
    );

    // 5. Row #11 (`CommitTransaction`) & Row #12 (`AbortTransaction`): attacker B
    //    tries to commit or abort `tx_a` -> ignored; `tx_a` stays alive for A.
    world.send_from(
        doc_b.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::CommitTransaction {
            source: src_b,
            transaction_id: tx_a,
        }),
    );
    world.send_from(
        doc_b.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::AbortTransaction {
            source: src_b,
            transaction_id: tx_a,
            error: IdbWireError::Abort,
        }),
    );
    fence_b(&mut world, &mut barrier_id);
    assert!(
        !world
            .heard_for(doc_a.renderer)
            .iter()
            .any(|(_, m)| matches!(
                m,
                RendererMsg::IndexedDb {
                    event: IdbClientEvent::TransactionComplete { .. }
                        | IdbClientEvent::TransactionAbort { .. },
                    ..
                }
            )),
        "non-owner CommitTransaction / AbortTransaction must not end Tab A's transaction"
    );

    // Verify `tx_a` is genuinely still active: Tab A reads key 1 and commits.
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::SubmitOp {
            source: src_a,
            transaction_id: tx_a,
            request_id: 11,
            op: BoundedIdbOp::try_encode(&IdbWireOp::Get {
                source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(key_1),
            })
            .unwrap(),
        }),
    );
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::CommitTransaction {
            source: src_a,
            transaction_id: tx_a,
        }),
    );
    assert!(
        world.wait_for(TIMEOUT, |w| {
            let msgs = w.heard_for(doc_a.renderer);
            let got_secret = msgs.iter().any(|(_, m)| {
                if let RendererMsg::IndexedDb {
                    event:
                        IdbClientEvent::OpResult {
                            request_id: 11,
                            result: Ok(wire),
                            ..
                        },
                    ..
                } = m
                {
                    matches!(
                        wire.decode(),
                        Ok(IdbWireOpResult::OptionalValue(Some(val)))
                            if &*val.value == b"topsecret"
                    )
                } else {
                    false
                }
            });
            let committed = msgs.iter().any(|(_, m)| {
                matches!(
                    m,
                    RendererMsg::IndexedDb {
                        event: IdbClientEvent::TransactionComplete { transaction_id },
                        ..
                    } if *transaction_id == tx_a
                )
            });
            got_secret && committed
        }),
        "Tab A's transaction must still read its value and commit cleanly"
    );

    // 6. Row #9 (`AckVersionChange`) & Row #10 (`CloseConnection`): Tab A opens
    //    v2 while `conn_a` is open, putting the engine in `WaitingForClose`.
    world.clear_heard(doc_a.renderer);
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::Open {
            source: src_a,
            request_id: 20,
            name: db_name,
            version: Some(2),
        }),
    );
    assert!(
        world.wait_for(TIMEOUT, |w| w.heard_for(doc_a.renderer).iter().any(
            |(_, m)| {
                matches!(
                    m,
                    RendererMsg::IndexedDb {
                        event: IdbClientEvent::VersionChange {
                            connection_id,
                            request_id: 20,
                            ..
                        },
                        ..
                    } if *connection_id == conn_a
                )
            }
        )),
        "VersionChange did not arrive for Tab A"
    );

    // Attacker B spoofs AckVersionChange and CloseConnection for `conn_a`.
    world.send_from(
        doc_b.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::AckVersionChange {
            source: src_b,
            connection_id: conn_a,
            request_id: 20,
        }),
    );
    world.send_from(
        doc_b.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::CloseConnection {
            source: src_b,
            connection_id: conn_a,
        }),
    );
    fence_b(&mut world, &mut barrier_id);
    assert!(
        !world
            .heard_for(doc_a.renderer)
            .iter()
            .any(|(_, m)| matches!(
                m,
                RendererMsg::IndexedDb {
                    event: IdbClientEvent::Blocked { request_id: 20, .. }
                        | IdbClientEvent::UpgradeNeeded { request_id: 20, .. },
                    ..
                }
            )),
        "non-owner AckVersionChange / CloseConnection must not advance versionchange"
    );

    // Legitimate Tab A sends AckVersionChange -> Blocked, then CloseConnection -> UpgradeNeeded.
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::AckVersionChange {
            source: src_a,
            connection_id: conn_a,
            request_id: 20,
        }),
    );
    assert!(
        world.wait_for(TIMEOUT, |w| w.heard_for(doc_a.renderer).iter().any(
            |(_, m)| {
                matches!(
                    m,
                    RendererMsg::IndexedDb {
                        event: IdbClientEvent::Blocked { request_id: 20, .. },
                        ..
                    }
                )
            }
        )),
        "legitimate AckVersionChange must trigger Blocked while conn_a stays open"
    );
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::IndexedDb(IdbHostRequest::CloseConnection {
            source: src_a,
            connection_id: conn_a,
        }),
    );
    assert!(
        world.wait_for(TIMEOUT, |w| w.heard_for(doc_a.renderer).iter().any(
            |(_, m)| {
                matches!(
                    m,
                    RendererMsg::IndexedDb {
                        event: IdbClientEvent::UpgradeNeeded {
                            request_id: 20,
                            new_version: 2,
                            ..
                        },
                        ..
                    }
                )
            }
        )),
        "legitimate CloseConnection must unblock UpgradeNeeded to v2"
    );

    world.shutdown();
}

/// Row #13 (`VisualStateReady`): a renderer that was not queried for an
/// internal visual-state id cannot forge `VisualStateReady` to complete another
/// renderer's wait.
#[test]
fn visual_state_ready_ignores_non_queried_renderer() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );

    // Make child B non-throttled so `request_visual_state` queries both A and B.
    world.sync_child_viewport(&doc_a, &child_b, 200.0, 150.0);

    world.clear_heard(doc_a.renderer);
    world.clear_heard(child_b.doc.renderer);
    world.visual_state_ready.clear();

    world.tabs[tab].request_visual_state(42);
    world.settle();

    // Wave 1 queries main frame A (`id_a`).
    let id_a = world
        .heard_for(doc_a.renderer)
        .iter()
        .find_map(|(_, m)| match m {
            RendererMsg::RequestVisualState { request_id } => Some(*request_id),
            _ => None,
        })
        .expect("A queried for visual state");

    // Non-queried child B spoofs A's `id_a`: must be ignored (no Wave 2 yet,
    // and caller request 42 does not complete).
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::VisualStateReady {
            request_id: id_a,
            frame_token: None,
        },
    );
    assert!(
        !world.visual_state_ready.contains(&42),
        "non-queried child B must not complete A's VisualStateReady"
    );
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::RequestVisualState { .. })),
        "spoofed Wave 1 VisualStateReady must not advance to Wave 2"
    );

    // Legitimate A answers `id_a` -> browser advances to Wave 2 querying child B (`id_b`).
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::VisualStateReady {
            request_id: id_a,
            frame_token: None,
        },
    );
    let id_b = world
        .heard_for(child_b.doc.renderer)
        .iter()
        .find_map(|(_, m)| match m {
            RendererMsg::RequestVisualState { request_id } => Some(*request_id),
            _ => None,
        })
        .expect("B queried in Wave 2 after A answers");
    assert!(
        !world.visual_state_ready.contains(&42),
        "VisualStateReady must wait for Wave 2 child B"
    );

    // Non-queried A spoofs child B's `id_b`: must be ignored.
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::VisualStateReady {
            request_id: id_b,
            frame_token: None,
        },
    );
    assert!(
        !world.visual_state_ready.contains(&42),
        "non-queried A must not complete child B's VisualStateReady"
    );

    // Once B itself answers `id_b`, the visual state wait completes.
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::VisualStateReady {
            request_id: id_b,
            frame_token: None,
        },
    );
    assert!(
        world.visual_state_ready.contains(&42),
        "queried renderer answering its own id must complete VisualStateReady"
    );

    world.shutdown();
}

/// Rows #14 & #18 (`SynchronizeChildVisualProperties` /
/// `RendererMsg::UpdateVisualProperties`): a grandparent holding a remote
/// proxy for a grandchild is not that grandchild's direct parent and must not
/// update its visual properties.
#[test]
fn synchronize_child_visual_properties_ignores_non_parent_renderer() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );

    let a_before = world.heard_for(doc_a.renderer).len();
    let child_c = world.create_child_frame(
        &child_b.doc,
        "c",
        SandboxFlags::NONE,
        &srv.url_for_host("c.test", "/c"),
    );
    let c_proxy_in_a = world.heard_for(doc_a.renderer)[a_before..]
        .iter()
        .find_map(|(_, m)| match m {
            RendererMsg::CreateRemoteFrame {
                token,
                parent: Some(FrameToken::Remote(p)),
                ..
            } if *p == child_b.proxy_in_parent => Some(*token),
            _ => None,
        })
        .expect("grandparent A has a proxy for grandchild C");

    world.clear_heard(child_c.doc.renderer);

    // Grandparent A (not direct parent of C) spoofs SynchronizeChildVisualProperties
    // even with a valid bumped LocalSurfaceId for C.
    let mut c_lsid = child_c.doc.initial_lsid.expect("C LocalSurfaceId");
    c_lsid.parent_sequence_number += 1;
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::SynchronizeChildVisualProperties {
            remote: c_proxy_in_a,
            size: SizeF::new(777.0, 555.0),
            viewport_intersection: RectF::new(0.0, 0.0, 777.0, 555.0),
            visible: true,
            scrolling_disabled: false,
            local_surface_id: Some(c_lsid),
        },
    );
    assert!(
        !world
            .heard_for(child_c.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::UpdateVisualProperties(_))),
        "non-parent renderer must not forward UpdateVisualProperties to C"
    );

    // Direct parent B legitimately updates C's visual properties.
    world.sync_child_viewport(&child_b.doc, &child_c, 320.0, 240.0);
    assert!(
        world
            .heard_for(child_c.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(
                m,
                RendererMsg::UpdateVisualProperties(vp)
                    if vp.viewport_size == Size::new(320, 240)
            )),
        "direct parent B must forward UpdateVisualProperties to C"
    );

    world.shutdown();
}

/// Row #15 (`RendererMsg::PostMessageEvent`): the browser filters mismatched
/// `target_origin` against the target frame's authoritative origin before
/// sending `PostMessageEvent` to the target renderer.
#[test]
fn post_message_event_filters_mismatched_target_origin_before_sending() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );

    let a_origin = url::Url::parse(&doc_a.url)
        .unwrap()
        .origin()
        .ascii_serialization();
    let b_origin = url::Url::parse(&child_b.doc.url)
        .unwrap()
        .origin()
        .ascii_serialization();
    let payload = simple_transferable_message(b"secret", Vec::new());

    world.clear_heard(child_b.doc.renderer);

    // Mismatched target_origin: browser drops before sending to B's process.
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::RouteMessageEvent {
            source: Some(doc_a.frame),
            source_origin: Unverified::new(
                protocol::BoundedUrl::try_new(a_origin.clone()).unwrap(),
            ),
            target: child_b.proxy_in_parent,
            target_origin: Some(protocol::BoundedUrl::try_new("http://wrong.test:9999").unwrap()),
            message: payload.clone(),
        },
    );
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::PostMessageEvent { .. })),
        "mismatched target_origin must not send PostMessageEvent to B's renderer"
    );

    // Matching target_origin: browser delivers PostMessageEvent to B's renderer.
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::RouteMessageEvent {
            source: Some(doc_a.frame),
            source_origin: Unverified::new(protocol::BoundedUrl::try_new(a_origin).unwrap()),
            target: child_b.proxy_in_parent,
            target_origin: Some(protocol::BoundedUrl::try_new(b_origin).unwrap()),
            message: payload,
        },
    );
    assert!(
        world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(
                m,
                RendererMsg::PostMessageEvent { target, .. } if *target == child_b.doc.frame
            )),
        "matching target_origin must deliver PostMessageEvent to B's renderer"
    );

    world.shutdown();
}

/// Row #17 (`RendererMsg::NewWindowCreated::Created`): when COOP suppresses
/// opener linkage, the browser forces `noopener` and replies `Ignored` instead
/// of `Created` (and `new_window_in` refuses to share the opener process).
#[test]
fn new_window_created_downgrades_to_ignored_when_opener_suppressed() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    // COOP is honored on potentially trustworthy origins (`localhost`).
    let doc_coop = world.commit_main(tab, &srv.url_for_host("localhost", "/coop"));
    let child_b = world.create_child_frame(
        &doc_coop,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );

    world.clear_heard(child_b.doc.renderer);
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::CreateNewWindow {
            request_id: 55,
            opener: child_b.doc.frame,
            url: BoundedUrl::try_new(srv.url_for_host("b.test", "/b")).unwrap(),
            name: BoundedFrameName::try_new("win").unwrap(),
            user_gesture: true,
            noopener: false,
            noreferrer: false,
            referrer_policy: ReferrerPolicy::NoReferrerWhenDowngrade,
            post_data: None,
            form_submission: false,
        },
    );
    let params = world.tabs[tab]
        .take_new_windows()
        .pop()
        .expect("new window params recorded");
    assert!(
        params.noopener,
        "cross-origin subframe inside COOP same-origin page must degrade to noopener"
    );
    assert!(
        world.open_popup_tab(tab, &params).is_none(),
        "new_window_in must refuse to share opener process when noopener is forced"
    );

    // Even calling `window_opened` with a separate tab replies `Ignored`, never `Created`.
    let other_tab = world.new_tab();
    world.tabs[tab]
        .window_opened(&params, &world.tabs[other_tab], 0)
        .expect("window_opened reply sent");
    world.settle();
    assert!(
        world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(
                m,
                RendererMsg::NewWindowCreated {
                    request_id: 55,
                    reply: CreateNewWindowReply::Ignored,
                }
            )),
        "forced-noopener window must reply Ignored rather than Created"
    );
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(
                m,
                RendererMsg::NewWindowCreated {
                    reply: CreateNewWindowReply::Created { .. },
                    ..
                }
            )),
        "forced-noopener window must never send CreateNewWindowReply::Created"
    );

    world.shutdown();
}

/// Z5 (`RouteCloseEvent` & `FocusPage`): targeting a non-root subframe proxy
/// triggers `RemoteMainFrameRequestOfSubframe`, while an unknown proxy is
/// silently ignored.
#[test]
fn route_close_event_and_focus_page_reject_subframe_proxy_and_ignore_unknown() {
    let srv = simple_server();

    // 1. Unknown proxy silently ignored; subframe proxy rejected for RouteCloseEvent.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let child_b = world.create_child_frame(
            &doc_a,
            "b",
            SandboxFlags::NONE,
            &srv.url_for_host("b.test", "/b"),
        );

        let unknown = RemoteFrameToken([0xEE; 16]);
        world.send_from(
            doc_a.renderer,
            Some(doc_a.local_root),
            RendererHostMsg::RouteCloseEvent { target: unknown },
        );
        world.send_from(
            doc_a.renderer,
            Some(doc_a.local_root),
            RendererHostMsg::FocusPage { target: unknown },
        );
        assert!(world.refused.is_empty());
        assert!(!world.tabs[tab].take_close_requested());
        assert!(!world.tabs[tab].take_focus_requested());

        world.send_from(
            doc_a.renderer,
            Some(doc_a.local_root),
            RendererHostMsg::RouteCloseEvent {
                target: child_b.proxy_in_parent,
            },
        );
        assert!(
            world.refused.contains(&(
                doc_a.renderer,
                BadMessageReason::RemoteMainFrameRequestOfSubframe
            )),
            "RouteCloseEvent on subframe proxy must fail: {:?}",
            world.refused
        );
        assert!(!world.tabs[tab].take_close_requested());
        world.shutdown();
    }

    // 2. Subframe proxy rejected for FocusPage.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let child_b = world.create_child_frame(
            &doc_a,
            "b",
            SandboxFlags::NONE,
            &srv.url_for_host("b.test", "/b"),
        );

        world.send_from(
            doc_a.renderer,
            Some(doc_a.local_root),
            RendererHostMsg::FocusPage {
                target: child_b.proxy_in_parent,
            },
        );
        assert!(
            world.refused.contains(&(
                doc_a.renderer,
                BadMessageReason::RemoteMainFrameRequestOfSubframe
            )),
            "FocusPage on subframe proxy must fail: {:?}",
            world.refused
        );
        assert!(!world.tabs[tab].take_focus_requested());
        world.shutdown();
    }
}

/// Z5 (`DidFocusRemoteFrame`): an unknown remote proxy is silently ignored and
/// leaves focus unchanged, while a real proxy focuses that frame.
#[test]
fn did_focus_remote_frame_ignores_unknown_proxy() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );

    let root_node = world.tabs[tab].frame_tree().root();
    assert_eq!(world.tabs[tab].focused_frame(), root_node);

    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::DidFocusRemoteFrame {
            target: RemoteFrameToken([0xDD; 16]),
        },
    );
    assert!(world.refused.is_empty());
    assert_eq!(world.tabs[tab].focused_frame(), root_node);

    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::DidFocusRemoteFrame {
            target: child_b.proxy_in_parent,
        },
    );
    assert_ne!(world.tabs[tab].focused_frame(), root_node);

    world.shutdown();
}

/// Z5 (`OpenUrl` & `CreateNewWindow`): a compromised sandboxed frame without
/// `allow-popups` triggers `NewTabOfSandboxedFrame`.
#[test]
fn sandboxed_frame_open_url_and_create_new_window_rejected() {
    let srv = simple_server();

    // 1. OpenUrl with `new_window: true` from a sandboxed frame.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let child_b = world.create_child_frame(
            &doc_a,
            "sb",
            SandboxFlags::POPUPS,
            &srv.url_for_host("b.test", "/b"),
        );

        world.send_from(
            child_b.doc.renderer,
            Some(child_b.doc.local_root),
            RendererHostMsg::OpenUrl {
                initiator: child_b.doc.frame,
                url: BoundedUrl::try_new(srv.url_for_host("b.test", "/b")).unwrap(),
                disposition: WindowOpenDisposition::NewForegroundTab,
                new_window: true,
                has_user_activation: true,
                referrer_policy: ReferrerPolicy::NoReferrerWhenDowngrade,
                noreferrer: false,
            },
        );
        assert!(
            world.refused.contains(&(
                child_b.doc.renderer,
                BadMessageReason::NewTabOfSandboxedFrame
            )),
            "sandboxed OpenUrl must trigger NewTabOfSandboxedFrame: {:?}",
            world.refused
        );
        assert!(world.tabs[tab].take_opened().is_empty());
        world.shutdown();
    }

    // 2. CreateNewWindow from a sandboxed frame.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let child_b = world.create_child_frame(
            &doc_a,
            "sb",
            SandboxFlags::POPUPS,
            &srv.url_for_host("b.test", "/b"),
        );

        world.send_from(
            child_b.doc.renderer,
            Some(child_b.doc.local_root),
            RendererHostMsg::CreateNewWindow {
                request_id: 66,
                opener: child_b.doc.frame,
                url: BoundedUrl::try_new(srv.url_for_host("b.test", "/b")).unwrap(),
                name: BoundedFrameName::new(),
                user_gesture: true,
                noopener: false,
                noreferrer: false,
                referrer_policy: ReferrerPolicy::NoReferrerWhenDowngrade,
                post_data: None,
                form_submission: false,
            },
        );
        assert!(
            world.refused.contains(&(
                child_b.doc.renderer,
                BadMessageReason::NewTabOfSandboxedFrame
            )),
            "sandboxed CreateNewWindow must trigger NewTabOfSandboxedFrame: {:?}",
            world.refused
        );
        assert!(world.tabs[tab].take_new_windows().is_empty());
        world.shutdown();
    }
}

fn run_modal_dialog(
    request_id: u64,
    frame: LocalFrameToken,
    kind: JavaScriptDialogType,
) -> RendererHostMsg {
    RendererHostMsg::RunModalDialog {
        request_id,
        frame,
        dialog: JavaScriptDialog {
            message: protocol::bounded_dialog_text("?"),
            kind,
        },
    }
}

/// What `renderer`'s script heard of its dialogs, by request.
fn dialog_replies(
    world: &DetachedWorld,
    renderer: RendererId,
) -> Vec<(u64, JavaScriptDialogReply)> {
    world
        .heard_for(renderer)
        .iter()
        .filter_map(|(_, msg)| match msg {
            RendererMsg::ModalDialogClosed { request_id, reply } => {
                Some((*request_id, reply.clone()))
            }
            _ => None,
        })
        .collect()
}

/// A renderer refuses a dialog of a frame sandboxed without `allow-modals`
/// before it asks, and names each frame through its own local root.
#[test]
fn a_dialog_of_a_sandboxed_frame_or_through_another_root_is_refused() {
    let srv = simple_server();
    for (sandbox, refused) in [
        (
            SandboxFlags::MODALS,
            Some(BadMessageReason::DialogOfSandboxedFrame),
        ),
        (SandboxFlags::POPUPS, None),
    ] {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let b = world
            .create_child_frame(&a, "b", sandbox, &srv.url_for_host("b.test", "/b"))
            .doc;
        world.send_from(
            b.renderer,
            Some(b.local_root),
            run_modal_dialog(1, b.frame, JavaScriptDialogType::Alert),
        );
        assert_eq!(
            world.refused,
            Vec::from_iter(refused.map(|reason| (b.renderer, reason)))
        );
        world.shutdown();
    }

    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let mut child = |name, path| {
        let url = srv.url_for_host("b.test", path);
        world
            .create_child_frame(&a, name, SandboxFlags::NONE, &url)
            .doc
    };
    let (one, two) = (child("one", "/b"), child("two", "/c"));
    assert_eq!(one.renderer, two.renderer);
    assert_ne!(one.local_root, two.local_root);
    world.send_from(
        one.renderer,
        Some(two.local_root),
        run_modal_dialog(1, one.frame, JavaScriptDialogType::Alert),
    );
    assert_eq!(
        world.refused,
        [(one.renderer, BadMessageReason::DialogOfUnknownFrame)]
    );
    world.shutdown();
}

/// A tab has one dialog, whichever renderer's: another site's frame waits
/// for the page's as the page itself does, and one of its own takes that
/// one's place.
#[test]
fn a_cross_site_frame_waits_for_the_pages_dialog_or_takes_its_place() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    world.tabs[tab].set_javascript_dialogs_enabled(true);
    let a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let b = world
        .create_child_frame(
            &a,
            "b",
            SandboxFlags::NONE,
            &srv.url_for_host("b.test", "/b"),
        )
        .doc;
    world.send_from(
        a.renderer,
        Some(a.local_root),
        run_modal_dialog(1, a.frame, JavaScriptDialogType::Confirm),
    );
    let shown = world.tabs[tab].javascript_dialog().expect("shows").id;
    world.clear_heard(a.renderer);
    world.clear_heard(b.renderer);

    // Even one the user started, in a frame.
    let to = srv.url_for_host("b.test", "/c");
    world.send_from(
        b.renderer,
        Some(b.local_root),
        RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(b.frame),
            initiator: b.frame,
            id: 900,
            kind: BeginNavigationKind::To {
                url: BoundedUrl::try_new(&to).unwrap(),
                replace: false,
                post_data: None,
                form_submission: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: LoadFlags::default(),
            has_user_activation: true,
            referrer_policy: ReferrerPolicy::Default,
        },
    );
    world.send_from(
        b.renderer,
        Some(b.local_root),
        RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![900] },
    );
    let commits = |world: &DetachedWorld| {
        world
            .heard_for(b.renderer)
            .iter()
            .filter(|(_, msg)| matches!(msg, RendererMsg::CommitNavigation { .. }))
            .count()
    };
    assert!(world.wait_for(TIMEOUT, |world| {
        !world.tabs[tab].frame_tree().held_navigations().is_empty()
    }));
    assert_eq!(commits(&world), 0);

    world.send_from(
        b.renderer,
        Some(b.local_root),
        run_modal_dialog(2, b.frame, JavaScriptDialogType::Confirm),
    );
    assert_eq!(
        dialog_replies(&world, a.renderer),
        [(1, JavaScriptDialogReply::Canceled)]
    );
    let dialog = world.tabs[tab].javascript_dialog().expect("shows").clone();
    assert_ne!(dialog.id, shown);
    assert_eq!(dialog.origin.ascii_serialization(), {
        let url = url::Url::parse(&srv.url_for_host("b.test", "/")).unwrap();
        url.origin().ascii_serialization()
    });
    assert!(!dialog.same_origin_as_main_frame);
    world.settle();
    assert_eq!(commits(&world), 0, "waits for this one now");
    let accepted = JavaScriptDialogReply::Accepted {
        user_input: protocol::BoundedDialogText::default(),
    };
    world.tabs[tab].respond_javascript_dialog(dialog.id, accepted.clone());
    world.settle();
    assert_eq!(dialog_replies(&world, b.renderer), [(2, accepted)]);
    assert_eq!(commits(&world), 1);
    world.shutdown();
}

/// Two tabs in one renderer: the one with a dialog closes, and the other's
/// script goes on, and is held to answer again.
#[test]
fn a_dialog_goes_with_its_tab_and_not_with_another_of_its_renderer() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab1 = world.new_tab();
    let doc = world.commit_main(tab1, &srv.url_for_host("a.test", "/a"));
    world.send_from(
        doc.renderer,
        Some(doc.local_root),
        RendererHostMsg::CreateNewWindow {
            request_id: 1,
            opener: doc.frame,
            url: BoundedUrl::try_new("").unwrap(),
            name: BoundedFrameName::new(),
            user_gesture: true,
            noopener: false,
            noreferrer: false,
            referrer_policy: ReferrerPolicy::NoReferrerWhenDowngrade,
            post_data: None,
            form_submission: false,
        },
    );
    let params = world.tabs[tab1].take_new_windows().pop().expect("asked");
    let tab2 = world.open_popup_tab(tab1, &params).expect("opened");
    world.tabs[tab2].set_javascript_dialogs_enabled(true);
    let elsewhere = world.new_tab();
    let other = world.commit_main(elsewhere, &srv.url_for_host("b.test", "/b"));
    assert_ne!(other.renderer, doc.renderer);
    let popup = world.tabs[tab2].frame_tree().root_local_token();
    world.send_from(
        doc.renderer,
        Some(popup),
        run_modal_dialog(2, popup, JavaScriptDialogType::Confirm),
    );
    assert!(world.tabs[tab2].javascript_dialog().is_some());

    for tab in [tab1, elsewhere] {
        world.tabs[tab].forward_input_event(InputEvent::mouse_move(1.0, 1.0));
    }
    assert_eq!(world.tabs[tab1].next_hang_deadline(&world.hosts), None);
    assert!(
        world.tabs[elsewhere]
            .next_hang_deadline(&world.hosts)
            .is_some(),
        "another renderer's script isn't in the dialog"
    );
    // What the other tab hears of the renderer changes nothing.
    world.send_from(
        doc.renderer,
        Some(doc.local_root),
        RendererHostMsg::HidePopupMenu,
    );
    assert_eq!(world.tabs[tab1].next_hang_deadline(&world.hosts), None);

    world.tabs[tab2].shutdown(&mut world.hosts);
    world.drain_renderer_messages();
    assert_eq!(
        dialog_replies(&world, doc.renderer),
        [(2, JavaScriptDialogReply::Canceled)]
    );
    assert!(world.tabs[tab1].next_hang_deadline(&world.hosts).is_some());
    world.shutdown();
}

/// Z5 (`RequestFocus` & `UpdateUserActivationState`): non-main frames —
/// including a nested `a.test -> b.test -> sub.a.test` child sharing Process A
/// with the main frame — cannot impersonate the main local root.
#[test]
fn request_focus_and_user_activation_reject_non_main_and_nested_same_process_child() {
    let srv = simple_server();

    // 1. Nested same-process child (`sub.a.test` under `b.test`) sending RequestFocus.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let child_b = world.create_child_frame(
            &doc_a,
            "b",
            SandboxFlags::NONE,
            &srv.url_for_host("b.test", "/b"),
        );
        let nested_a = world.create_child_frame(
            &child_b.doc,
            "nested_a",
            SandboxFlags::NONE,
            &srv.url_for_host("sub.a.test", "/sub"),
        );
        assert_eq!(
            nested_a.doc.renderer, doc_a.renderer,
            "sub.a.test must share Process A with a.test"
        );
        assert_ne!(
            nested_a.doc.local_root, doc_a.local_root,
            "nested sub.a.test must have its own distinct local_root"
        );

        world.send_from(
            nested_a.doc.renderer,
            Some(nested_a.doc.local_root),
            RendererHostMsg::RequestFocus,
        );
        assert!(
            world
                .refused
                .contains(&(nested_a.doc.renderer, BadMessageReason::UnknownLocalRoot)),
            "nested same-process child sending RequestFocus must fail: {:?}",
            world.refused
        );
        assert!(!world.tabs[tab].take_focus_requested());
        world.shutdown();
    }

    // 2. Nested same-process child `sub.a.test` telling that the user acted
    // in the main frame.
    {
        let mut world = DetachedWorld::new();
        let tab = world.new_tab();
        let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
        let child_b = world.create_child_frame(
            &doc_a,
            "b",
            SandboxFlags::NONE,
            &srv.url_for_host("b.test", "/b"),
        );
        let nested_a = world.create_child_frame(
            &child_b.doc,
            "nested_a",
            SandboxFlags::NONE,
            &srv.url_for_host("sub.a.test", "/sub"),
        );
        assert_eq!(nested_a.doc.renderer, doc_a.renderer);

        world.send_from(
            nested_a.doc.renderer,
            Some(nested_a.doc.local_root),
            RendererHostMsg::UpdateUserActivationState {
                frame: doc_a.local_root,
                update: protocol::renderer::UserActivationUpdate::Notify,
            },
        );
        assert!(
            world.refused.contains(&(
                nested_a.doc.renderer,
                BadMessageReason::UserActivationOfUnknownFrame
            )),
            "nested same-process child sending the main frame's activation must fail: {:?}",
            world.refused
        );
        world.shutdown();
    }
}

/// Z5 (`HitTestResult`): through the real `FrameTree`, a parent renderer's
/// `HitTestResult::Remote` naming a non-child proxy (such as a grandchild `C`
/// beneath `B`) is rejected and falls back to the queried root rather than
/// dispatching input into `C`.
#[test]
fn hit_test_result_rejects_non_child_proxy_via_real_frame_tree() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );
    let a_before = world.heard_for(doc_a.renderer).len();
    let child_c = world.create_child_frame(
        &child_b.doc,
        "c",
        SandboxFlags::NONE,
        &srv.url_for_host("c.test", "/c"),
    );
    let c_proxy_in_a = world.heard_for(doc_a.renderer)[a_before..]
        .iter()
        .find_map(|(_, m)| match m {
            RendererMsg::CreateRemoteFrame {
                token,
                parent: Some(FrameToken::Remote(p)),
                ..
            } if *p == child_b.proxy_in_parent => Some(*token),
            _ => None,
        })
        .expect("A holds proxy for grandchild C");

    // Give B and C non-empty viewports so legitimate remote hit tests clamp cleanly.
    world.sync_child_viewport(&doc_a, &child_b, 300.0, 300.0);
    world.sync_child_viewport(&child_b.doc, &child_c, 150.0, 150.0);

    let main_sink = doc_a.frame_sink_id.expect("A frame sink");
    let b_sink = child_b.doc.frame_sink_id.expect("B frame sink");
    let c_sink = child_c.doc.frame_sink_id.expect("C frame sink");

    // Put ASK regions on A, B, and C so forwarding into B emits `HitTestAt`
    // and any erroneous dispatch into C leaves A's `InputEventAck` unmatched.
    world.tabs[tab].set_hit_test_regions(Arc::from([
        AggregatedHitTestRegion {
            frame_sink_id: main_sink,
            flags: HitTestFlags::MINE.union(HitTestFlags::ASK),
            rect: RectF::new(0.0, 0.0, 800.0, 600.0),
            child_count: 2,
            transform: Transform::IDENTITY,
            device_scale_factor: 1.0,
            sorting_context_id: 0,
        },
        AggregatedHitTestRegion {
            frame_sink_id: b_sink,
            flags: HitTestFlags::MINE.union(HitTestFlags::ASK),
            rect: RectF::new(0.0, 0.0, 300.0, 300.0),
            child_count: 1,
            transform: Transform::IDENTITY,
            device_scale_factor: 1.0,
            sorting_context_id: 0,
        },
        AggregatedHitTestRegion {
            frame_sink_id: c_sink,
            flags: HitTestFlags::MINE.union(HitTestFlags::ASK),
            rect: RectF::new(0.0, 0.0, 150.0, 150.0),
            child_count: 0,
            transform: Transform::IDENTITY,
            device_scale_factor: 1.0,
            sorting_context_id: 0,
        },
    ]));

    // 1. Trigger hit test on A; A tries to redirect directly to grandchild C.
    world.clear_heard(doc_a.renderer);
    world.clear_heard(child_b.doc.renderer);
    world.clear_heard(child_c.doc.renderer);
    world.tabs[tab].forward_input_event(InputEvent::mouse_down(
        50.0,
        50.0,
        MouseButton::Left,
        Modifiers::NONE,
    ));
    world.settle();
    let req_1 = world
        .heard_for(doc_a.renderer)
        .iter()
        .find_map(|(_, m)| match m {
            RendererMsg::HitTestAt { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .expect("A received HitTestAt");
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::HitTestResult {
            request_id: req_1,
            result: RemoteHitTestResult::Remote {
                remote: c_proxy_in_a,
                point: Unverified::new(PointF::new(10.0, 10.0)),
            },
        },
    );
    assert!(
        !world
            .heard_for(child_c.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::HitTestAt { .. })),
        "non-child proxy C must be rejected by real FrameTree::remote_child_local_root"
    );
    assert_eq!(
        world.tabs[tab].input_in_flight(),
        1,
        "fallback MouseDown must be dispatched and awaiting ack"
    );
    // Acking from A must clear `input_in_flight`: if the event had wrongly
    // been dispatched to C, A's ack would be ignored and `input_in_flight`
    // would remain 1.
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::InputEventAck {
            frame_token: None,
            wheel_outcome: None,
            key_scroll: None,
        },
    );
    assert_eq!(
        world.tabs[tab].input_in_flight(),
        0,
        "fallback MouseDown must have been dispatched to A rather than grandchild C"
    );
    world.tabs[tab].forward_input_event(InputEvent::mouse_up(
        50.0,
        50.0,
        MouseButton::Left,
        Modifiers::NONE,
    ));
    world.settle();
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::InputEventAck {
            frame_token: None,
            wheel_outcome: None,
            key_scroll: None,
        },
    );

    // 2. Legitimate direct child proxy B IS accepted and receives HitTestAt.
    world.clear_heard(doc_a.renderer);
    world.clear_heard(child_b.doc.renderer);
    world.tabs[tab].forward_input_event(InputEvent::mouse_down(
        50.0,
        50.0,
        MouseButton::Left,
        Modifiers::NONE,
    ));
    world.settle();
    let req_2 = world
        .heard_for(doc_a.renderer)
        .iter()
        .find_map(|(_, m)| match m {
            RendererMsg::HitTestAt { request_id, .. } => Some(*request_id),
            _ => None,
        })
        .expect("A received second HitTestAt");
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::HitTestResult {
            request_id: req_2,
            result: RemoteHitTestResult::Remote {
                remote: child_b.proxy_in_parent,
                point: Unverified::new(PointF::new(10.0, 10.0)),
            },
        },
    );
    assert!(
        world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::HitTestAt { .. })),
        "direct child proxy B must be accepted by FrameTree::remote_child_local_root"
    );

    world.shutdown();
}

/// Z5 (`PortLaneLeft` via real `IoThreadHost`): an unrelated renderer or the
/// wrong endpoint cannot spoof `PortLaneLeft` to release another renderer's
/// port lane prematurely.
#[test]
fn port_lane_left_via_io_thread_host_ignores_non_owner() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let tab_attacker = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );
    let doc_c = world.commit_main(tab_attacker, &srv.url_for_host("c.test", "/c"));

    // A exports entangled ports (p1, p2) and ships p2 to child B via RouteMessageEvent.
    let p1 = fresh_port_id();
    let p2 = fresh_port_id();
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::ExportPort { port: p2, peer: p1 },
    );
    let a_origin = url::Url::parse(&doc_a.url)
        .unwrap()
        .origin()
        .ascii_serialization();
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::RouteMessageEvent {
            source: Some(doc_a.frame),
            source_origin: Unverified::new(protocol::BoundedUrl::try_new(a_origin).unwrap()),
            target: child_b.proxy_in_parent,
            target_origin: None,
            message: simple_transferable_message(b"port", vec![p2]),
        },
    );

    // Wait until A and B are connected via PortLane; now B releases p2, which
    // asks A (`PortLane { port: p1, lane: None, browser_request_id: Some(req_id) }`)
    // to leave B's lane before sending `PortReleased { port: p2, .. }` to B.
    world.clear_heard(doc_a.renderer);
    world.clear_heard(child_b.doc.renderer);
    world.send_from(
        child_b.doc.renderer,
        None,
        RendererHostMsg::ReleasePort { port: p2 },
    );
    let leave_req_id = world
        .heard_for(doc_a.renderer)
        .iter()
        .find_map(|(_, m)| match m {
            RendererMsg::PortLane {
                port,
                lane: None,
                browser_request_id: req_id,
            } if *port == p1 && *req_id != 0 => Some(*req_id),
            _ => None,
        })
        .expect("A must be asked to leave B's port lane");
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::PortReleased { port, .. } if *port == p2)),
        "PortReleased must wait until A acknowledges PortLaneLeft"
    );

    // Attacker C and wrong side B try to spoof PortLaneLeft through real IoThreadHost.
    for spoofer in [doc_c.renderer, child_b.doc.renderer] {
        world.send_from(
            spoofer,
            None,
            RendererHostMsg::PortLaneLeft {
                port: p1,
                browser_request_id: leave_req_id,
            },
        );
    }
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::PortReleased { port, .. } if *port == p2)),
        "non-owner PortLaneLeft must not release B's port"
    );

    // Legitimate owner A sends PortLaneLeft -> B now receives PortReleased.
    world.send_from(
        doc_a.renderer,
        None,
        RendererHostMsg::PortLaneLeft {
            port: p1,
            browser_request_id: leave_req_id,
        },
    );
    assert!(
        world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::PortReleased { port, .. } if *port == p2)),
        "owner PortLaneLeft must deliver PortReleased to B"
    );

    world.shutdown();
}

/// Cross-OOPIF single active selection: when child OOPIF B sends
/// `SelectionFocusClaimed`, the browser sends `RendererMsg::ClearSelection` to
/// the prior owning local root A (and not back to B), while a foreign renderer
/// C spoofing `SelectionFocusClaimed` with A's or a forged `LocalFrameToken`
/// cannot clear B's selection.
#[test]
fn selection_focus_claimed_clears_prior_oopif_and_rejects_spoofed_owner() {
    let srv = simple_server();
    let mut world = DetachedWorld::new();
    let tab = world.new_tab();
    let tab_attacker = world.new_tab();
    let doc_a = world.commit_main(tab, &srv.url_for_host("a.test", "/a"));
    let child_b = world.create_child_frame(
        &doc_a,
        "b",
        SandboxFlags::NONE,
        &srv.url_for_host("b.test", "/b"),
    );
    let doc_c = world.commit_main(tab_attacker, &srv.url_for_host("c.test", "/c"));

    world.clear_heard(doc_a.renderer);
    world.clear_heard(child_b.doc.renderer);
    world.clear_heard(doc_c.renderer);

    // 1. A claims selection focus -> no prior owner, so nobody receives ClearSelection.
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::SelectionFocusClaimed,
    );
    assert!(
        !world
            .heard_for(doc_a.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::ClearSelection)),
        "claiming local root must not clear itself"
    );

    // 2. Child OOPIF B claims selection focus -> prior owner A receives ClearSelection.
    world.clear_heard(doc_a.renderer);
    world.clear_heard(child_b.doc.renderer);
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::SelectionFocusClaimed,
    );
    assert!(
        world.heard_for(doc_a.renderer).iter().any(
            |(lr, m)| *lr == Some(doc_a.local_root) && matches!(m, RendererMsg::ClearSelection)
        ),
        "previous owning local root A must receive ClearSelection"
    );
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::ClearSelection)),
        "new owning local root B must not receive ClearSelection"
    );

    // 3. Re-claiming by B is a no-op (no self-clear).
    world.clear_heard(doc_a.renderer);
    world.clear_heard(child_b.doc.renderer);
    world.send_from(
        child_b.doc.renderer,
        Some(child_b.doc.local_root),
        RendererHostMsg::SelectionFocusClaimed,
    );
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::ClearSelection)),
        "re-claiming by current owner B must not self-clear"
    );

    // 4. Foreign renderer C spoofing SelectionFocusClaimed using A's or a forged
    //    LocalFrameToken must NOT clear B's selection in tab 0.
    world.clear_heard(child_b.doc.renderer);
    for spoofed_lr in [Some(doc_a.local_root), Some(fresh_local_token()), None] {
        world.send_from(
            doc_c.renderer,
            spoofed_lr,
            RendererHostMsg::SelectionFocusClaimed,
        );
    }
    assert!(
        !world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(_, m)| matches!(m, RendererMsg::ClearSelection)),
        "spoofed SelectionFocusClaimed from foreign renderer C must not clear B"
    );

    // 5. A legitimately reclaims selection focus -> B receives ClearSelection.
    world.clear_heard(child_b.doc.renderer);
    world.send_from(
        doc_a.renderer,
        Some(doc_a.local_root),
        RendererHostMsg::SelectionFocusClaimed,
    );
    assert!(
        world
            .heard_for(child_b.doc.renderer)
            .iter()
            .any(|(lr, m)| *lr == Some(child_b.doc.local_root)
                && matches!(m, RendererMsg::ClearSelection)),
        "prior owner B must receive ClearSelection when A reclaims"
    );

    world.shutdown();
}
