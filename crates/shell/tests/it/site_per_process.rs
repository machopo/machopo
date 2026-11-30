//! Dual-mode (in-process + real multi-process OS PID) OOPIF end-to-end tests
//! through `shell::BrowserView`:
//! - Cross-site OOPIF `window.open()` shares the subframe's site-locked process
//!   (passing `ProcessLock`) rather than the parent tab's process.
//! - Subframe local-root `DidFinishLoad` and child OOPIF crash do not corrupt
//!   main-tab load completion or crash state.
//! - `BrowserView::shutdown()` cleanly reaps every renderer process (zero orphans).

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use browser::{
    ContentsEvent, HostMappingRules, NetworkContextParams, NewWindowParams, Profile,
    RenderProcessHosts, RendererFlags, RendererLauncher, RendererProcess, StoragePartition,
    WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::Size;
use net::test_server::{Route, TestServer};
use protocol::TabId;
use protocol::renderer::RendererHostMsg;
use protocol::viz::VizMsg;
use shell::browser_view::{BrowserView, TabFactory};
use shell::omnibox::Clipboard;
use viz::BeginFrameSource;

const TIMEOUT: Duration = Duration::from_secs(30);

fn server(routes: &[(&str, Route)]) -> TestServer {
    let routes: HashMap<String, Route> = routes
        .iter()
        .map(|(path, route)| ((*path).to_owned(), route.clone()))
        .collect();
    TestServer::start(routes).expect("test server starts")
}

struct NoClipboard;

impl Clipboard for NoClipboard {
    fn read(&mut self) -> Option<String> {
        None
    }
    fn write(&mut self, _: &str) {}
}

fn in_process() -> RendererLauncher {
    RendererLauncher::InProcess(shell::SCRIPT_ENGINES)
}

fn multi_process() -> RendererLauncher {
    RendererLauncher::Process {
        start: Arc::new(|| {
            let mut command = Command::new(crate::renderer_process::MACHOPO);
            command
                .arg(shell::RENDERER_PROCESS_SWITCH)
                .stdin(Stdio::null());
            RendererProcess::new(command)
        }),
        wasm_engine: false,
    }
}

struct OopifTabs {
    launcher: RendererLauncher,
    flags: RendererFlags,
    viz: Sender<VizMsg>,
    host: Sender<(Option<TabId>, ContentsEvent)>,
    partition: StoragePartition,
}

impl TabFactory for OopifTabs {
    fn create(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
    ) -> Result<WebContents, String> {
        let host = self.host.clone();
        let mut contents = WebContents::new(
            tab,
            hosts,
            self.flags.clone(),
            self.launcher.clone(),
            self.viz.clone(),
            None,
            self.partition.clone(),
            Box::new(move |tab, ev| {
                let _ = host.send((tab, ev));
            }),
        )
        .map_err(|e| format!("failed to start renderer: {e}"))?;
        contents.set_site_per_process(true);
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.begin_frame_observer(),
        ));
        Ok(contents)
    }

    fn create_window(
        &mut self,
        hosts: &mut RenderProcessHosts,
        tab: TabId,
        opener: &WebContents,
        params: &NewWindowParams,
    ) -> Result<(WebContents, u64), String> {
        let host = self.host.clone();
        let (contents, initial_loader) = WebContents::new_window_in(
            hosts,
            tab,
            opener,
            params,
            self.flags.clone(),
            self.launcher.clone(),
            self.viz.clone(),
            Box::new(move |tab, ev| {
                let _ = host.send((tab, ev));
            }),
        )
        .ok_or_else(|| "opener renderer is gone".to_owned())?;
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.begin_frame_observer(),
        ));
        Ok((contents, initial_loader))
    }

    fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
        let sinks = contents.all_frame_sink_ids();
        contents.shutdown(hosts);
        for sink in sinks {
            let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
        }
    }
}

struct Harness {
    view: BrowserView,
    host: Receiver<(Option<TabId>, ContentsEvent)>,
    viz: Receiver<VizMsg>,
    begin_frames: BeginFrameSource,
    frame_time: f64,
    delivered: Vec<(TabId, RendererHostMsg)>,
}

impl Harness {
    fn start(launcher: RendererLauncher) -> Self {
        let (viz_tx, viz) = unbounded::<VizMsg>();
        let (host_tx, host) = unbounded();
        let partition = StoragePartition::new(
            &Profile::in_memory(),
            NetworkContextParams {
                user_agent: browser::user_agent(),
                host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
                    .expect("host mapping parses"),
                ..Default::default()
            },
        )
        .expect("storage starts");
        let mut hosts = RenderProcessHosts::new();
        let mut factory = OopifTabs {
            launcher,
            flags: RendererFlags {
                test_fonts: true,
                web_tests: false,
                wait_for_all_pipeline_stages_before_draw: true,
                automation: true,
                user_agent: browser::user_agent(),
                system_colors: gfx::SystemColors::DEFAULT,
                num_raster_threads: None,
                tile_memory_limit: None,
                caret_blink_interval: None,
                parser_budget: Default::default(),
                new_content_rendering_delay: Duration::ZERO,
            },
            viz: viz_tx.clone(),
            host: host_tx,
            partition,
        };
        let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
        let mut view = BrowserView::new(first, hosts, viz_tx, None, true, Box::new(NoClipboard));
        view.set_tab_factory(Box::new(factory));
        view.resize(Size::new(640, 480), 1.0);
        Self {
            view,
            host,
            viz,
            begin_frames: BeginFrameSource::new(),
            frame_time: 0.0,
            delivered: Vec::new(),
        }
    }

    fn drain_viz(&mut self) {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, observer) => {
                    self.begin_frames
                        .add_client(sink, Box::new(move |args| observer.on_begin_frame(args)));
                }
                VizMsg::InvalidateFrameSinkId(sink) => self.begin_frames.remove_client(sink),
                VizMsg::FrameSink(sink, msg) => self.begin_frames.did_receive(sink, &msg),
                _ => {}
            }
        }
        if self.begin_frames.wants_begin_frame() {
            self.begin_frames.issue(self.frame_time);
            self.frame_time += 1000.0 / 60.0;
        }
    }

    fn until(&mut self, mut done: impl FnMut(&BrowserView) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !done(&self.view) {
            self.drain_viz();
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for BrowserView state (tabs={}, hosts={}, active_url={:?})",
                self.view.tab_count(),
                self.view.hosts().len(),
                self.view.web_contents().visible_url(),
            );
            match self
                .host
                .recv_timeout(remaining.min(Duration::from_millis(20)))
            {
                Ok((tab, event)) => {
                    let delivered = self.view.on_contents_event(tab, event);
                    self.delivered.extend(delivered);
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    panic!("host channel closed");
                }
            }
        }
    }

    fn shutdown(mut self) {
        self.view.shutdown();
        assert!(
            self.view.hosts().is_empty(),
            "BrowserView::shutdown must release every OOPIF host (remaining: {})",
            self.view.hosts().len()
        );
    }
}

/// An OOPIF `b.test` iframe inside an `a.test` page opening a `b.test` popup
/// passes `ProcessLock` synchronously and shares Process B (same `RendererId`
/// and OS PID) with the popup; closing the opener tab keeps the popup alive in
/// Process B, and shutting down leaves zero hosts.
fn run_oopif_window_open(launcher: RendererLauncher, multi_process: bool) {
    let srv = server(&[
        (
            "/popup",
            Route::ok("text/html", "<title>popup-b</title><p>ok</p>"),
        ),
        (
            "/iframe-b",
            Route::ok(
                "text/html",
                "<script>window.__w = window.open('/popup', 'bpop');</script>",
            ),
        ),
    ]);
    let iframe_b_url = srv.url_for_host("b.test", "/iframe-b");
    let popup_b_url = srv.url_for_host("b.test", "/popup");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>top-a</title><iframe src=\"{iframe_b_url}\"></iframe>"),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut h = Harness::start(launcher);
    h.view.navigate(&a_url);
    h.until(|view| {
        view.tab_count() == 2
            && view.contents(TabId(1)).is_some_and(|c| {
                c.last_committed_url() == Some(popup_b_url.as_str()) && c.title() == "popup-b"
            })
    });

    let tab0 = h.view.contents(TabId(0)).unwrap();
    let tab1 = h.view.contents(TabId(1)).unwrap();
    let root0 = tab0.frame_tree().root();
    let child_b = tab0.frame_tree().children(root0)[0];
    let r_a = tab0.frame_tree().renderer_id(root0).unwrap();
    let r_b = tab0.frame_tree().renderer_id(child_b).unwrap();
    assert_ne!(r_a, r_b);
    assert_eq!(
        tab1.renderer_id(),
        r_b,
        "popup opened by b.test OOPIF must share Process B, not Process A"
    );
    assert_eq!(h.view.hosts().len(), 2);
    if multi_process {
        let pid_a = tab0.frame_pid(h.view.hosts(), root0).unwrap();
        let pid_b = tab0.frame_pid(h.view.hosts(), child_b).unwrap();
        let pid_popup = tab1.renderer_pid(h.view.hosts()).unwrap();
        assert_ne!(pid_a, pid_b);
        assert_eq!(pid_b, pid_popup);
    }

    // Closing Tab 0 releases Process A and Tab 0's local root on Process B,
    // leaving Tab 1 alive in Process B.
    assert!(h.view.close(TabId(0)));
    assert_eq!(h.view.tab_count(), 1);
    assert_eq!(h.view.hosts().len(), 1);
    assert!(!h.view.contents(TabId(1)).unwrap().is_crashed());

    h.shutdown();
}

#[test]
fn oopif_window_open_in_process() {
    run_oopif_window_open(in_process(), false);
}

#[test]
fn oopif_window_open_multi_process() {
    run_oopif_window_open(multi_process(), true);
}

/// Under `BrowserView` with `--site-per-process`:
/// - Main tab finishes loading cleanly (`DidFinishLoad` only forwarded for the
///   main local root, never prematurely by a subframe local root).
/// - A child OOPIF crash does NOT mark the main tab crashed and does NOT
///   forward `RendererGone` to automation observers.
/// - `BrowserView::shutdown()` reaps every renderer process (zero orphans).
fn run_browser_view_oopif_crash_and_shutdown(launcher: RendererLauncher) {
    let srv = server(&[("/b", Route::ok("text/html", "<title>sub-b</title><p>b</p>"))]);
    let b_url = srv.url_for_host("b.test", "/b");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<title>main-a</title><iframe src=\"{b_url}\"></iframe>"),
        ),
    )]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut h = Harness::start(launcher);
    h.view.navigate(&a_url);
    h.until(|view| {
        let tab0 = view.contents(TabId(0)).unwrap();
        let tree = tab0.frame_tree();
        tree.children(tree.root())
            .first()
            .is_some_and(|&c| tree.url(c) == Some(b_url.as_str()) && !tree.has_speculative(c))
    });
    // Wait until main tab's own `DidFinishLoad` arrives (with `main_nav_id`).
    let main_nav_id = h.view.contents(TabId(0)).unwrap().latest_navigation_id();
    let deadline = Instant::now() + TIMEOUT;
    while !h.delivered.iter().any(|(tab, msg)| {
        *tab == TabId(0)
            && matches!(msg, RendererHostMsg::DidFinishLoad { navigation_id, .. } if *navigation_id == main_nav_id)
    }) {
        h.drain_viz();
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "timed out waiting for main DidFinishLoad");
        if let Ok((tab, event)) = h.host.recv_timeout(remaining.min(Duration::from_millis(20))) {
            let delivered = h.view.on_contents_event(tab, event);
            h.delivered.extend(delivered);
        }
    }
    // Every `DidFinishLoad` forwarded to automation observers must match the
    // main navigation id, never the subframe's higher navigation id.
    for (_, msg) in &h.delivered {
        if let RendererHostMsg::DidFinishLoad { navigation_id, .. } = msg {
            assert_eq!(*navigation_id, main_nav_id);
        }
    }

    // Verify a subframe local-root `DidFinishLoad` routed through
    // `BrowserView::on_contents_event` is NOT forwarded to automation observers.
    let (child, r_b, child_local) = {
        let tab0 = h.view.contents(TabId(0)).unwrap();
        let child = tab0.frame_tree().children(tab0.frame_tree().root())[0];
        (
            child,
            tab0.frame_tree().renderer_id(child).unwrap(),
            tab0.frame_tree().local_token(child).unwrap(),
        )
    };
    let sub_delivered = h.view.on_contents_event(
        None,
        ContentsEvent::Renderer {
            renderer: r_b,
            local_root: Some(child_local),
            msg: RendererHostMsg::DidFinishLoad {
                navigation_id: 999_999,
                frame_token: Some(1),
                failed_subresources: Vec::new(),
                reftest_wait: false,
            },
        },
    );
    assert!(
        sub_delivered.is_empty(),
        "subframe local-root DidFinishLoad must not be forwarded as main tab load"
    );

    // Deliver an asynchronous `RendererGone` for the child OOPIF renderer
    // through `BrowserView::on_contents_event` and ensure the main tab stays
    // alive, only the child node is marked crashed, the dead host is reaped,
    // and no `RendererGone` is forwarded to automation observers.
    let crash_delivered = h.view.on_contents_event(
        None,
        ContentsEvent::Renderer {
            renderer: r_b,
            local_root: None,
            msg: RendererHostMsg::RendererGone,
        },
    );
    let tab0 = h.view.contents(TabId(0)).unwrap();
    assert!(!tab0.is_crashed());
    assert!(tab0.frame_tree().is_crashed(child));
    assert!(
        !crash_delivered
            .iter()
            .any(|(_, msg)| matches!(msg, RendererHostMsg::RendererGone)),
        "child OOPIF crash must not forward RendererGone for the main tab"
    );
    assert_eq!(h.view.hosts().len(), 1);

    h.shutdown();
}

#[test]
fn browser_view_oopif_crash_and_shutdown_in_process() {
    run_browser_view_oopif_crash_and_shutdown(in_process());
}

#[test]
fn browser_view_oopif_crash_and_shutdown_multi_process() {
    run_browser_view_oopif_crash_and_shutdown(multi_process());
}
