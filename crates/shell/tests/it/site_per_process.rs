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
        let contents = WebContents::new(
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
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.frame_sink_process(),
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
            contents.frame_sink_process(),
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
    clients: HashMap<protocol::viz::FrameSinkId, protocol::viz::BeginFrameObserver>,
    frame_time: f64,
    /// The loads finished that were delivered to the renderers, for the
    /// automation observers ([`Harness::keep_delivered`]).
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
                parser_budget: Default::default(),
                new_content_rendering_delay: Duration::ZERO,
            },
            viz: viz_tx.clone(),
            host: host_tx,
            partition,
        };
        let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
        let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClipboard));
        view.set_tab_factory(Box::new(factory));
        view.resize(Size::new(640, 480), 1.0);
        Self {
            view,
            host,
            viz,
            begin_frames: BeginFrameSource::new(),
            clients: HashMap::new(),
            frame_time: 0.0,
            delivered: Vec::new(),
        }
    }

    fn drain_viz(&mut self) {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, observer) => {
                    let begin_frame = observer.clone();
                    self.begin_frames
                        .add_client(sink, Box::new(move |args| begin_frame.on_begin_frame(args)));
                    self.clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    self.begin_frames.remove_client(sink);
                    self.clients.remove(&sink);
                }
                VizMsg::FrameSink(sink, msg) => {
                    if let protocol::viz::CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    } = &msg
                        && let Some(client) = self.clients.get(&sink)
                    {
                        client.on_frame_token(frame.metadata.frame_token, *local_surface_id);
                    }
                    self.begin_frames.did_receive(sink, &msg);
                }
                _ => {}
            }
        }
        if self.begin_frames.wants_begin_frame() {
            self.begin_frames.issue(self.frame_time);
            self.frame_time += 1000.0 / 60.0;
        }
    }

    /// Keeps the loads finished of what was delivered; the rest goes, as
    /// the shell's loop lets it go once its observers saw it: kept, what a
    /// message posted carries would be held from its sender, which waits
    /// for it to be let go before it ends.
    fn keep_delivered(&mut self, delivered: Vec<(TabId, RendererHostMsg)>) {
        self.delivered.extend(
            delivered
                .into_iter()
                .filter(|(_, msg)| matches!(msg, RendererHostMsg::DidFinishLoad { .. })),
        );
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
                    self.keep_delivered(delivered);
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

/// Under `BrowserView`, with a cross-site iframe in its own renderer:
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
            h.keep_delivered(delivered);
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
                failed_subresources: protocol::FailedSubresourceList::new(),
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

fn site_network() -> NetworkContextParams {
    NetworkContextParams {
        user_agent: browser::user_agent(),
        host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
            .expect("host mapping parses"),
        ..Default::default()
    }
}

fn frame_pixel(frame: &shell::headless::Frame, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * frame.size.width + x) * 4) as usize;
    frame.pixels[i..i + 4].try_into().unwrap()
}

fn assert_rgba_near(actual: [u8; 4], expected: [u8; 4], tolerance: u8, label: &str) {
    for (channel, (&a, &e)) in actual.iter().zip(expected.iter()).enumerate() {
        assert!(
            a.abs_diff(e) <= tolerance,
            "{label}: channel {channel} got {actual:?}, expected {expected:?} (±{tolerance})"
        );
    }
}

fn run_oopif_pixel_basic_border_padding_and_hidpi(launcher: RendererLauncher) {
    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 200, 0); }</style>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 255, 255); }}</style>\
                 <iframe style='display: block; position: absolute; left: 20px; top: 20px; \
                 border: 10px solid rgb(0, 0, 255); padding: 10px; background: rgb(255, 255, 0); \
                 width: 120px; height: 80px; box-sizing: content-box;' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    for scale in [1.0_f32, 2.0_f32] {
        let physical = Size::new((300.0 * scale) as u32, (200.0 * scale) as u32);
        let frame = shell::headless::render_with(
            &a_url,
            physical,
            scale,
            true,
            site_network(),
            Some(launcher.clone()),
        )
        .expect("headless renders OOPIF");
        let px = |cx: f32, cy: f32| frame_pixel(&frame, (cx * scale) as u32, (cy * scale) as u32);
        assert_eq!(px(5.0, 5.0), [255, 255, 255, 255], "outer white @{scale}x");
        assert_eq!(px(25.0, 25.0), [0, 0, 255, 255], "border blue @{scale}x");
        assert_eq!(
            px(35.0, 35.0),
            [255, 255, 0, 255],
            "padding yellow @{scale}x"
        );
        assert_eq!(
            px(45.0, 45.0),
            [0, 200, 0, 255],
            "content top-left green @{scale}x"
        );
        assert_eq!(
            px(155.0, 115.0),
            [0, 200, 0, 255],
            "content bottom-right green @{scale}x"
        );
        assert_eq!(
            px(165.0, 80.0),
            [255, 255, 0, 255],
            "right padding yellow @{scale}x"
        );
        assert_eq!(
            px(175.0, 80.0),
            [0, 0, 255, 255],
            "right border blue @{scale}x"
        );
        assert_eq!(
            px(190.0, 80.0),
            [255, 255, 255, 255],
            "outside right white @{scale}x"
        );
    }
}

#[test]
fn oopif_pixel_basic_border_padding_and_hidpi_in_process() {
    run_oopif_pixel_basic_border_padding_and_hidpi(in_process());
}

#[test]
fn oopif_pixel_basic_border_padding_and_hidpi_multi_process() {
    run_oopif_pixel_basic_border_padding_and_hidpi(multi_process());
}

/// Headless rendering waits for slow cross-process subframes to
/// finish loading (including subresources fetched after cross-process commit,
/// once the parent has already swapped to a `RemoteFrame` and fired its own
/// `DidFinishLoad`) before requesting the final visual-state snapshot.
#[test]
fn oopif_headless_waits_for_delayed_subframe_load() {
    let srv_b = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html>\
                 <style>html, body { margin: 0; background: rgb(255, 255, 255); }</style>\
                 <script async src='/slow.js'></script>",
            ),
        ),
        (
            "/slow.js",
            Route::ok(
                "application/javascript",
                "document.documentElement.style.background = 'rgb(0, 200, 0)';\
                 document.body.style.background = 'rgb(0, 200, 0)';",
            )
            .with_delay(Duration::from_millis(250)),
        ),
    ]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe style='position: absolute; left: 20px; top: 20px; width: 100px; height: 80px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let frame = shell::headless::render_with(
        &srv_a.url_for_host("a.test", "/"),
        Size::new(200, 150),
        1.0,
        true,
        site_network(),
        None,
    )
    .expect("headless waits for delayed OOPIF");
    assert_eq!(frame_pixel(&frame, 5, 5), [255, 0, 0, 255], "parent red");
    assert_eq!(
        frame_pixel(&frame, 60, 60),
        [0, 200, 0, 255],
        "delayed OOPIF green"
    );
}

/// Scrolling (`overflow: auto` clip, `position: fixed`, programmatic scroll,
/// and wheel-driven scroll-in unthrottling of an initially offscreen OOPIF).
#[test]
fn oopif_pixel_scroll_overflow_fixed_and_offscreen_unthrottle() {
    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 200, 0); }</style>",
        ),
    )]);
    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 0, 255); }</style>",
        ),
    )]);
    let srv_d = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(220, 0, 0); }</style>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let c_url = srv_c.url_for_host("c.test", "/");
    let d_url = srv_d.url_for_host("d.test", "/");

    // (a) `overflow: auto` container clipping an oversized green OOPIF.
    let srv_overflow = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: white; }}</style>\
                 <div style='position: absolute; left: 10px; top: 10px; width: 100px; height: 80px; overflow: auto;'>\
                   <iframe style='display: block; width: 180px; height: 150px; border: 0' src='{b_url}'></iframe>\
                 </div>"
            ),
        ),
    )]);
    let frame = shell::headless::render_with(
        &srv_overflow.url_for_host("a.test", "/"),
        Size::new(300, 200),
        1.0,
        true,
        site_network(),
        None,
    )
    .expect("overflow clip renders");
    assert_eq!(frame_pixel(&frame, 50, 50), [0, 200, 0, 255], "inside clip");
    assert_eq!(
        frame_pixel(&frame, 130, 50),
        [255, 255, 255, 255],
        "clipped outside overflow container"
    );

    // (b) `position: fixed` + programmatic `scrollTo` unthrottling offscreen OOPIF.
    let srv_fixed = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: white; }}</style>\
                 <iframe style='position: fixed; left: 160px; top: 20px; width: 80px; height: 60px; border: 0' src='{c_url}'></iframe>\
                 <div style='height: 600px'></div>\
                 <iframe style='display: block; margin-left: 20px; width: 100px; height: 80px; border: 0' src='{d_url}'></iframe>\
                 <div style='height: 400px'></div>\
                 <script>window.scrollTo(0, 520);</script>"
            ),
        ),
    )]);
    let frame = shell::headless::render_with(
        &srv_fixed.url_for_host("a.test", "/"),
        Size::new(300, 200),
        1.0,
        true,
        site_network(),
        None,
    )
    .expect("fixed + scrolled OOPIFs render");
    assert_eq!(
        frame_pixel(&frame, 200, 50),
        [0, 0, 255, 255],
        "fixed blue OOPIF stays pinned"
    );
    assert_eq!(
        frame_pixel(&frame, 60, 120),
        [220, 0, 0, 255],
        "scrolled-in red OOPIF unthrottled and painted"
    );

    // (c) Real wheel input scrolling an initially-offscreen OOPIF into view.
    let srv_wheel = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: white; }}</style>\
                 <div style='height: 400px'></div>\
                 <iframe style='display: block; width: 140px; height: 100px; border: 0' src='{b_url}'></iframe>\
                 <div style='height: 400px'></div>"
            ),
        ),
    )]);
    let frame = shell::headless::render_after_input_with(
        &srv_wheel.url_for_host("a.test", "/"),
        Size::new(300, 200),
        1.0,
        true,
        &[protocol::input::InputEvent::wheel(
            150.0,
            100.0,
            protocol::input::ScrollDelta::Pixels { x: 0.0, y: 360.0 },
        )],
        site_network(),
        None,
    )
    .expect("wheel scroll-in renders");
    assert_eq!(
        frame_pixel(&frame, 60, 90),
        [0, 200, 0, 255],
        "wheel-scrolled OOPIF unthrottled and painted"
    );

    // (d) Input-triggered OOPIF resize requires post-input multi-root visual
    // state convergence so Process B renders the resized viewport and Process A
    // embeds the updated LocalSurfaceId before headless returns.
    let srv_resize_child = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html>\
             <style>\
               html, body { margin: 0; background: rgb(255, 0, 0); }\
               @media (min-width: 150px) { html, body { background: rgb(0, 200, 0); } }\
             </style>",
        ),
    )]);
    let resize_child_url = srv_resize_child.url_for_host("e.test", "/");
    let srv_resize_parent = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: white; }}</style>\
                 <iframe id='f' style='position: absolute; left: 10px; top: 10px; width: 60px; height: 60px; border: 0' src='{resize_child_url}'></iframe>\
                 <script>\
                   window.addEventListener('wheel', () => {{\
                     const f = document.getElementById('f');\
                     f.style.width = '180px';\
                     f.style.height = '120px';\
                   }});\
                 </script>"
            ),
        ),
    )]);
    let frame = shell::headless::render_after_input_with(
        &srv_resize_parent.url_for_host("a.test", "/"),
        Size::new(300, 200),
        1.0,
        true,
        &[protocol::input::InputEvent::wheel(
            240.0,
            100.0,
            protocol::input::ScrollDelta::Pixels { x: 0.0, y: 10.0 },
        )],
        site_network(),
        Some(multi_process()),
    )
    .expect("input-resized OOPIF converges");
    assert_eq!(
        frame_pixel(&frame, 30, 30),
        [0, 200, 0, 255],
        "resized OOPIF repaints green"
    );
    assert_eq!(
        frame_pixel(&frame, 150, 90),
        [0, 200, 0, 255],
        "expanded OOPIF area paints green after post-input visual sync"
    );
}

/// `z-index` interleaving (parent behind -> OOPIF -> parent overlay) and
/// transparent OOPIF root allowing parent background to show through.
#[test]
fn oopif_pixel_z_index_interleaving_and_transparent_background() {
    let srv_green = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 200, 0); }</style>",
        ),
    )]);
    let green_url = srv_green.url_for_host("b.test", "/");
    let srv_z = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe style='position: absolute; left: 40px; top: 40px; width: 120px; height: 80px; z-index: 1; border: 0' src='{green_url}'></iframe>\
                 <div style='position: absolute; left: 100px; top: 40px; width: 80px; height: 80px; z-index: 2; background: rgb(0, 0, 255);'></div>"
            ),
        ),
    )]);
    let frame = shell::headless::render_with(
        &srv_z.url_for_host("a.test", "/"),
        Size::new(240, 160),
        1.0,
        true,
        site_network(),
        None,
    )
    .expect("z-index interleaving renders");
    assert_eq!(frame_pixel(&frame, 10, 10), [255, 0, 0, 255], "parent bg");
    assert_eq!(
        frame_pixel(&frame, 70, 80),
        [0, 200, 0, 255],
        "exposed left half of OOPIF"
    );
    assert_eq!(
        frame_pixel(&frame, 130, 80),
        [0, 0, 255, 255],
        "parent overlay on top of right half of OOPIF"
    );

    let srv_trans = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: transparent; }</style>\
             <div style='position: absolute; left: 40px; top: 40px; width: 40px; height: 40px; background: rgb(0, 0, 255);'></div>",
        ),
    )]);
    let trans_url = srv_trans.url_for_host("b.test", "/");
    let srv_parent = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe style='position: absolute; left: 20px; top: 20px; width: 120px; height: 120px; border: 0; background: transparent;' src='{trans_url}'></iframe>"
            ),
        ),
    )]);
    let frame = shell::headless::render_with(
        &srv_parent.url_for_host("a.test", "/"),
        Size::new(200, 200),
        1.0,
        true,
        site_network(),
        None,
    )
    .expect("transparent OOPIF renders");
    assert_eq!(
        frame_pixel(&frame, 30, 30),
        [255, 0, 0, 255],
        "parent red shines through transparent subframe root"
    );
    assert_eq!(
        frame_pixel(&frame, 80, 80),
        [0, 0, 255, 255],
        "opaque child square paints over transparent root"
    );
}

/// CSS effects matrix on cross-site OOPIFs: `scale`, `rotate`, `opacity`,
/// `filter`, `clip-path`, and parent+child double `border-radius`.
#[test]
fn oopif_pixel_css_effects_matrix() {
    let srv_b = server(&[
        (
            "/green",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; background: rgb(0, 200, 0); }</style>",
            ),
        ),
        (
            "/red",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; background: rgb(255, 0, 0); }</style>",
            ),
        ),
        (
            "/rounded",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: transparent; }\
                 div { width: 100%; height: 100%; border-radius: 30px; background: rgb(0, 200, 0); }</style><div></div>",
            ),
        ),
    ]);
    let green = srv_b.url_for_host("b.test", "/green");
    let red = srv_b.url_for_host("b.test", "/red");
    let rounded = srv_b.url_for_host("b.test", "/rounded");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 255, 255); }}\
                 iframe {{ position: absolute; border: 0; display: block; }}</style>\
                 <iframe style='left: 10px; top: 10px; width: 50px; height: 40px; transform-origin: 0 0; transform: scale(2);' src='{green}'></iframe>\
                 <iframe style='left: 200px; top: 20px; width: 80px; height: 80px; transform: rotate(45deg);' src='{green}'></iframe>\
                 <iframe style='left: 10px; top: 130px; width: 80px; height: 60px; opacity: 0.5;' src='{red}'></iframe>\
                 <iframe style='left: 110px; top: 130px; width: 80px; height: 60px; filter: invert(1);' src='{red}'></iframe>\
                 <iframe style='left: 210px; top: 130px; width: 80px; height: 80px; clip-path: inset(20px);' src='{green}'></iframe>\
                 <iframe style='left: 310px; top: 130px; width: 80px; height: 80px; border-radius: 30px; overflow: hidden; background: transparent;' src='{rounded}'></iframe>"
            ),
        ),
    )]);

    let frame = shell::headless::render_with(
        &srv_a.url_for_host("a.test", "/"),
        Size::new(400, 240),
        1.0,
        true,
        site_network(),
        None,
    )
    .expect("CSS effects matrix renders");

    // 1. scale(2): 50x40 at (10,10) covers (10..110, 10..90).
    assert_eq!(
        frame_pixel(&frame, 95, 75),
        [0, 200, 0, 255],
        "scale(2) inside"
    );
    assert_eq!(
        frame_pixel(&frame, 120, 75),
        [255, 255, 255, 255],
        "scale(2) outside"
    );

    // 2. rotate(45deg): center (240, 60) green, unrotated corner (202, 22) white.
    assert_eq!(
        frame_pixel(&frame, 240, 60),
        [0, 200, 0, 255],
        "rotate center"
    );
    assert_eq!(
        frame_pixel(&frame, 202, 22),
        [255, 255, 255, 255],
        "rotate corner clipped outside diamond"
    );

    // 3. opacity: 0.5 red over white -> ~(255, 128, 128, 255).
    assert_rgba_near(
        frame_pixel(&frame, 50, 160),
        [255, 128, 128, 255],
        3,
        "opacity 0.5",
    );

    // 4. filter: invert(1) on pure red -> cyan (0, 255, 255, 255).
    assert_rgba_near(
        frame_pixel(&frame, 150, 160),
        [0, 255, 255, 255],
        3,
        "filter invert(1)",
    );

    // 5. clip-path: inset(20px): outer margin white, inner core green.
    assert_eq!(
        frame_pixel(&frame, 215, 135),
        [255, 255, 255, 255],
        "clip-path outer margin"
    );
    assert_eq!(
        frame_pixel(&frame, 250, 170),
        [0, 200, 0, 255],
        "clip-path inner core"
    );

    // 6. Double border-radius: 30px: corner (312, 132) white (no leak), center green.
    assert_eq!(
        frame_pixel(&frame, 312, 132),
        [255, 255, 255, 255],
        "double border-radius corner has zero leak"
    );
    assert_eq!(
        frame_pixel(&frame, 350, 170),
        [0, 200, 0, 255],
        "double border-radius center"
    );
}

/// Nested 2-level OOPIF pixels across real multi-process sandboxes:
/// both `A -> B -> C` (3 processes) and `A -> B -> A` (re-entering Process A).
#[test]
fn oopif_pixel_nested_a_b_c_and_a_b_a_multi_process() {
    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 0, 255); }</style>",
        ),
    )]);
    let c_url = srv_c.url_for_host("c.test", "/");
    let srv_a_inner = server(&[(
        "/inner",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(255, 255, 0); }</style>",
        ),
    )]);
    let a_inner_url = srv_a_inner.url_for_host("a.test", "/inner");
    let srv_b = server(&[
        (
            "/to-c",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><style>html, body {{ margin: 0; background: rgb(0, 200, 0); }}</style>\
                     <iframe style='position: absolute; left: 40px; top: 30px; width: 80px; height: 60px; border: 0' src='{c_url}'></iframe>"
                ),
            ),
        ),
        (
            "/to-a",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><style>html, body {{ margin: 0; background: rgb(0, 200, 0); }}</style>\
                     <iframe style='position: absolute; left: 40px; top: 30px; width: 80px; height: 60px; border: 0' src='{a_inner_url}'></iframe>"
                ),
            ),
        ),
    ]);
    let b_to_c = srv_b.url_for_host("b.test", "/to-c");
    let b_to_a = srv_b.url_for_host("b.test", "/to-a");
    let srv_a = server(&[
        (
            "/abc",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                     <iframe style='position: absolute; left: 40px; top: 30px; width: 160px; height: 120px; border: 0' src='{b_to_c}'></iframe>"
                ),
            ),
        ),
        (
            "/aba",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                     <iframe style='position: absolute; left: 40px; top: 30px; width: 160px; height: 120px; border: 0' src='{b_to_a}'></iframe>"
                ),
            ),
        ),
    ]);

    // A (red) -> B (green) -> C (blue).
    let abc = shell::headless::render_with(
        &srv_a.url_for_host("a.test", "/abc"),
        Size::new(240, 180),
        1.0,
        true,
        site_network(),
        Some(multi_process()),
    )
    .expect("A->B->C renders");
    assert_eq!(
        frame_pixel(&abc, 10, 10),
        [255, 0, 0, 255],
        "A->B->C outer A"
    );
    assert_eq!(
        frame_pixel(&abc, 50, 40),
        [0, 200, 0, 255],
        "A->B->C middle B"
    );
    assert_eq!(
        frame_pixel(&abc, 120, 90),
        [0, 0, 255, 255],
        "A->B->C inner C"
    );

    // A (red) -> B (green) -> A/inner (yellow, sharing Process A).
    let aba = shell::headless::render_with(
        &srv_a.url_for_host("a.test", "/aba"),
        Size::new(240, 180),
        1.0,
        true,
        site_network(),
        Some(multi_process()),
    )
    .expect("A->B->A renders");
    assert_eq!(
        frame_pixel(&aba, 10, 10),
        [255, 0, 0, 255],
        "A->B->A outer A"
    );
    assert_eq!(
        frame_pixel(&aba, 50, 40),
        [0, 200, 0, 255],
        "A->B->A middle B"
    );
    assert_eq!(
        frame_pixel(&aba, 120, 90),
        [255, 255, 0, 255],
        "A->B->A inner A"
    );
}

/// Three-level `BrowserView` compositing (`BROWSER_FRAME_SINK -> Parent -> Child`)
/// with real GPU `Display`, verifying live green OOPIF pixels, Sad Frame gray +
/// sad-face pixels on child crash, and blue pixel recovery on re-navigation.
#[test]
fn oopif_pixel_three_level_browser_view_sad_frame_and_recovery_multi_process() {
    use protocol::viz::{CompositorFrameSinkMsg, CopyOutputRequest, FrameSinkId};
    use shell::browser_view::BROWSER_FRAME_SINK;
    use viz::{Display, GpuSharedImages, WgpuRenderer};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 200, 0); }</style>",
        ),
    )]);
    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 0, 255); }</style>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let c_url = srv_c.url_for_host("c.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe id='f' style='position: absolute; left: 20px; top: 20px; width: 160px; height: 120px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let size = Size::new(400, 300);
    let images = GpuSharedImages::new();
    let mut display = Display::new(
        WgpuRenderer::offscreen(size, images.clone()).expect("GPU adapter"),
        BROWSER_FRAME_SINK,
    );
    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx) = unbounded();
    let partition = StoragePartition::new(&Profile::in_memory(), site_network()).expect("storage");
    let mut hosts = RenderProcessHosts::new();
    let mut factory = OopifTabs {
        launcher: multi_process(),
        flags: RendererFlags {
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
            parser_budget: Default::default(),
            new_content_rendering_delay: Duration::ZERO,
        },
        viz: viz_tx.clone(),
        host: host_tx,
        partition,
    };
    let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
    let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClipboard));
    view.set_tab_factory(Box::new(factory));
    view.resize(size, 1.0);
    view.contents_mut(TabId(0)).unwrap().devtools_attach("s1");

    let mut begin_frames = BeginFrameSource::new();
    let mut clients: HashMap<FrameSinkId, protocol::viz::BeginFrameObserver> = HashMap::new();
    let mut first_frames = std::collections::HashSet::new();
    let mut frame_time = 0.0;

    let pump_viz = |display: &mut Display<WgpuRenderer>,
                    begin_frames: &mut BeginFrameSource,
                    clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
                    first_frames: &mut std::collections::HashSet<FrameSinkId>,
                    frame_time: &mut f64| {
        while let Ok(msg) = viz_rx.try_recv() {
            if let VizMsg::FrameSink(sink, ref sink_msg) = msg {
                begin_frames.did_receive(sink, sink_msg);
            }
            match msg {
                VizMsg::RegisterFrameSinkId(sink, process, observer) => {
                    let bf = observer.clone();
                    display.add_frame_sink(sink, process);
                    begin_frames.add_client(sink, Box::new(move |args| bf.on_begin_frame(args)));
                    clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                    first_frames.remove(&sink);
                    for item in display.remove_frame_sink(sink) {
                        if let Some(client) = clients.get(&item.sink) {
                            if first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                }
                VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                    display.register_frame_sink_hierarchy(parent, child);
                }
                VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                    for item in display.unregister_frame_sink_hierarchy(parent, child) {
                        if let Some(client) = clients.get(&item.sink) {
                            if first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::CreateSharedImage {
                        mailbox,
                        size,
                        pixels,
                    },
                ) => {
                    display.create_shared_image(sink, mailbox, size, &pixels);
                    display.flush_shared_images();
                    drop(pixels);
                    if let Some(client) = clients.get(&sink) {
                        client.on_pixels_returned(mailbox);
                    }
                }
                VizMsg::FrameSink(sink, CompositorFrameSinkMsg::DestroySharedImage { mailbox }) => {
                    display.destroy_shared_image(sink, mailbox);
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    },
                ) => {
                    for item in display.submit_compositor_frame(sink, local_surface_id, frame) {
                        if let Some(client) = clients.get(&item.sink) {
                            if first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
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
        if display.needs_draw() {
            display.draw_and_swap();
        }
    };

    let sync_and_readback =
        |view: &mut BrowserView,
         display: &mut Display<WgpuRenderer>,
         begin_frames: &mut BeginFrameSource,
         clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
         first_frames: &mut std::collections::HashSet<FrameSinkId>,
         frame_time: &mut f64,
         state_id: u64|
         -> protocol::viz::CopyOutputResult {
            view.contents_mut(TabId(0))
                .unwrap()
                .request_visual_state(state_id);
            let deadline = Instant::now() + TIMEOUT;
            let mut ready = false;
            while !ready {
                assert!(Instant::now() < deadline, "visual state {state_id} settles");
                pump_viz(display, begin_frames, clients, first_frames, frame_time);
                if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
                    for (delivered_tab, msg) in view.on_contents_event(tab, event) {
                        if let RendererHostMsg::VisualStateReady { request_id, .. } = msg {
                            assert_eq!(
                                (delivered_tab, request_id),
                                (TabId(0), state_id),
                                "raw internal visual-state replies must not leak past BrowserView"
                            );
                            ready = true;
                        }
                    }
                }
            }
            pump_viz(display, begin_frames, clients, first_frames, frame_time);
            let copy = Arc::new(std::sync::Mutex::new(None));
            let into = copy.clone();
            display.request_copy_of_output(CopyOutputRequest::new(move |res| {
                *into.lock().unwrap() = res;
            }));
            assert!(display.draw_and_swap(), "display draws composite frame");
            copy.lock().unwrap().take().expect("copy output result")
        };

    let px_of = |copy: &protocol::viz::CopyOutputResult, x: u32, y: u32| -> [u8; 4] {
        let i = ((y * copy.size.width + x) * 4) as usize;
        copy.pixels[i..i + 4].try_into().unwrap()
    };

    view.navigate(&a_url);
    let main_nav_id = view.web_contents().latest_navigation_id();
    let deadline = Instant::now() + TIMEOUT;
    let mut main_loaded = false;
    while !main_loaded || view.web_contents().has_pending_subframe_loads() {
        assert!(
            Instant::now() < deadline,
            "a.test and b.test finish loading"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
        );
        if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
            for (delivered_tab, msg) in view.on_contents_event(tab, event) {
                if delivered_tab == TabId(0)
                    && matches!(
                        msg,
                        RendererHostMsg::DidFinishLoad { navigation_id, .. }
                            if navigation_id == main_nav_id
                    )
                {
                    main_loaded = true;
                }
            }
        }
    }

    let bounds = view.web_view_bounds(TabId(0)).expect("web view bounds");
    let top = bounds.y.round() as u32;
    assert!(top >= 20, "browser chrome occupies top region: top={top}");

    // 1. Live 3-level composite: browser chrome + red parent + green child OOPIF.
    let live = sync_and_readback(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        1,
    );
    assert_ne!(px_of(&live, 10, 10), [255, 0, 0, 255], "chrome at top");
    assert_eq!(px_of(&live, 5, top + 5), [255, 0, 0, 255], "parent red");
    assert_eq!(
        px_of(&live, 80, top + 80),
        [0, 200, 0, 255],
        "3-level child OOPIF green"
    );

    // 2. Crash child B: parent stays red while iframe draws Sad Frame gray +
    // centered sad-face icon.
    let (child, r_b) = {
        let tree = view.web_contents().frame_tree();
        let child = tree.children(tree.root())[0];
        (child, tree.renderer_id(child).unwrap())
    };
    view.update_contents(TabId(0), |contents, hosts| {
        contents.received_bad_message_from(hosts, r_b, browser::BadMessageReason::Channel);
    });
    assert!(view.web_contents().frame_tree().is_crashed(child));
    assert!(!view.web_contents().is_crashed());
    let crashed = sync_and_readback(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        2,
    );
    assert_eq!(
        px_of(&crashed, 5, top + 5),
        [255, 0, 0, 255],
        "parent remains red after child crash"
    );
    assert_rgba_near(
        px_of(&crashed, 30, top + 30),
        [248, 249, 250, 255],
        2,
        "sad frame background gray",
    );
    let mut has_sad_face_stroke = false;
    for y in (top + 60)..(top + 100) {
        for x in 80..120 {
            let p = px_of(&crashed, x, y);
            if p[0] < 180 && p[1] < 180 && p[2] < 180 {
                has_sad_face_stroke = true;
            }
        }
    }
    assert!(
        has_sad_face_stroke,
        "sad frame must draw centered sad-face icon strokes when >= 56x56 CSS px"
    );

    // 3. Recover by navigating the crashed iframe in-place to c.test (blue).
    let eval = serde_json::json!({
        "id": 1,
        "method": "Runtime.evaluate",
        "params": {
            "expression": format!("document.getElementById('f').src = '{c_url}';"),
            "returnByValue": true
        }
    })
    .to_string();
    let tab = view.web_contents().tab();
    view.contents_mut(tab)
        .unwrap()
        .devtools_message("s1", eval, false)
        .expect("the command is sent");
    let deadline = Instant::now() + TIMEOUT;
    while {
        let tree = view.web_contents().frame_tree();
        tree.is_crashed(child)
            || tree.url(child) != Some(c_url.as_str())
            || view.web_contents().has_pending_subframe_loads()
    } {
        assert!(
            Instant::now() < deadline,
            "crashed iframe recovers to c.test"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
        );
        if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
            let _ = view.on_contents_event(tab, event);
        }
    }
    let recovered = sync_and_readback(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        3,
    );
    assert_eq!(
        px_of(&recovered, 5, top + 5),
        [255, 0, 0, 255],
        "parent stays red after recovery"
    );
    assert_eq!(
        px_of(&recovered, 80, top + 80),
        [0, 0, 255, 255],
        "recovered OOPIF draws blue"
    );

    view.shutdown();
}

/// Real `machopo --remote-debugging-pipe --headless`, a cross-site iframe in its own process
/// multi-process `Page.captureScreenshot`: verifies 2 renderer OS PIDs and
/// exact parent + child OOPIF pixels in the returned PNG.
#[test]
fn oopif_automation_pipe_capture_screenshot_multi_process() {
    use crate::automation_pipe::{Browser, pixel, png, renderer_pids};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 200, 0); }</style>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe style='position: absolute; left: 40px; top: 40px; width: 160px; height: 120px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut browser = Browser::start_in(
        &[
            "--process-per-tab",
            "--host-resolver-rules=MAP *.test 127.0.0.1",
        ],
        &[],
        Stdio::null(),
    );
    let session = browser.attach();
    browser
        .call(Some(&session), "Network.enable", serde_json::json!({}))
        .expect("Network.enable");
    browser.navigate(&session, &a_url);

    // Wait until Process B has spawned and finished fetching `b.test`.
    let deadline = Instant::now() + TIMEOUT;
    while renderer_pids(&mut browser).len() < 2 || srv_b.requests().is_empty() {
        assert!(Instant::now() < deadline, "OOPIF renderer process spawns");
        std::thread::sleep(Duration::from_millis(20));
    }

    // `Page.captureScreenshot` runs multi-root visual-state convergence and
    // Viz `FrameTokenChanged` gating: once the child has committed, it returns
    // the complete composite PNG.
    let deadline = Instant::now() + TIMEOUT;
    let mut shot_ok = false;
    while Instant::now() < deadline {
        let shot = browser
            .call(
                Some(&session),
                "Page.captureScreenshot",
                serde_json::json!({}),
            )
            .expect("Page.captureScreenshot succeeds");
        let ((width, _height), pixels) = png(shot["data"].as_str().expect("base64 png"));
        let outer = pixel(&pixels, width, 10, 10);
        let inner = pixel(&pixels, width, 100, 100);
        assert_eq!(outer, [255, 0, 0], "parent red in screenshot");
        if inner == [0, 200, 0] {
            shot_ok = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        shot_ok,
        "Page.captureScreenshot must capture green cross-process OOPIF pixels"
    );
    assert!(browser.end().success());
}

/// Real multi-process fast-path OOPIF pointer routing:
/// - Border + padding hits stay in parent A; content box hits route to B with
///   exact local coordinates at both 1x and 2x HiDPI.
/// - Clean CSS transform (`translate + scale(2) + rotate(45deg)`) inversely
///   maps tab coordinates into B's local CSS space.
/// - `opacity: 0` OOPIF still intercepts hits (no pass-through to parent).
/// - `pointer-events: none` OOPIF passes hits straight through to parent.
#[test]
fn oopif_input_fast_path_click_border_padding_transform_opacity_zero_and_pointer_events_none_multi_process()
 {
    use protocol::input::{InputEvent, Modifiers, MouseButton};

    let click = |x: f32, y: f32| {
        [
            InputEvent::mouse_move(x, y),
            InputEvent::mouse_down(x, y, MouseButton::Left, Modifiers::NONE),
            InputEvent::mouse_up(x, y, MouseButton::Left, Modifiers::NONE),
        ]
    };

    // Part 1: border + padding + content box at 1x and 2x HiDPI.
    let srv_b1 = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 200, 0); }</style>\
             <script>document.addEventListener('click', e => {\
               const ok = Math.abs(e.clientX - 40) <= 2 && Math.abs(e.clientY - 30) <= 2;\
               document.body.style.background = ok ? 'rgb(0, 200, 200)' : 'rgb(255, 0, 255)';\
             });</script>",
        ),
    )]);
    let b1_url = srv_b1.url_for_host("b.test", "/");
    let srv_a1 = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 255, 255); }}\
                 #badge {{ position: absolute; left: 0; top: 0; width: 16px; height: 16px; background: rgb(128, 128, 128); }}</style>\
                 <div id='badge'></div>\
                 <iframe style='display: block; position: absolute; left: 20px; top: 20px; \
                 border: 10px solid rgb(0, 0, 255); padding: 10px; background: rgb(255, 255, 0); \
                 width: 120px; height: 80px; box-sizing: content-box;' src='{b1_url}'></iframe>\
                 <script>document.addEventListener('click', () => {{\
                   document.getElementById('badge').style.background = 'rgb(200, 0, 0)';\
                 }});</script>"
            ),
        ),
    )]);
    let a1_url = srv_a1.url_for_host("a.test", "/");

    // Clicking border (25, 25) and padding (35, 35) hits parent A, not child B.
    for (label, pt) in [("border", (25.0, 25.0)), ("padding", (35.0, 35.0))] {
        let frame = shell::headless::render_after_input_with(
            &a1_url,
            Size::new(300, 200),
            1.0,
            true,
            &click(pt.0, pt.1),
            site_network(),
            Some(multi_process()),
        )
        .expect("headless renders after border/padding click");
        assert_eq!(
            frame_pixel(&frame, 8, 8),
            [200, 0, 0, 255],
            "{label} click hits parent A"
        );
        assert_eq!(
            frame_pixel(&frame, 80, 70),
            [0, 200, 0, 255],
            "{label} click does not hit child B"
        );
    }

    // Clicking content box (80, 70) -> child local (40, 30) at both 1x and 2x HiDPI.
    for scale in [1.0_f32, 2.0_f32] {
        let physical = Size::new((300.0 * scale) as u32, (200.0 * scale) as u32);
        let frame = shell::headless::render_after_input_with(
            &a1_url,
            physical,
            scale,
            true,
            &click(80.0, 70.0),
            site_network(),
            Some(multi_process()),
        )
        .expect("headless renders after OOPIF content click");
        let px = |cx: f32, cy: f32| frame_pixel(&frame, (cx * scale) as u32, (cy * scale) as u32);
        assert_eq!(
            px(8.0, 8.0),
            [128, 128, 128, 255],
            "parent badge untouched @{scale}x"
        );
        assert_eq!(
            px(80.0, 70.0),
            [0, 200, 200, 255],
            "child B received exact local (40, 30) click @{scale}x"
        );
    }

    // Part 2: clean transform scale(2) rotate(45deg), opacity: 0, pointer-events: none.
    let srv_b2 = server(&[
        (
            "/rot",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 120, 0); }</style>\
                 <script>document.addEventListener('click', e => {\
                   const ok = Math.abs(e.clientX - 25) <= 2 && Math.abs(e.clientY - 25) <= 2;\
                   document.body.style.background = ok ? 'rgb(0, 240, 0)' : 'rgb(255, 0, 255)';\
                 });</script>",
            ),
        ),
        (
            "/op0",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 0, 255); }</style>\
                 <script>document.addEventListener('click', () => { fetch('/hit-op0'); });</script>",
            ),
        ),
        ("/hit-op0", Route::ok("text/plain", "ok")),
        (
            "/none",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: transparent; }</style>\
                 <script>document.addEventListener('click', () => { document.body.style.background = 'rgb(255, 0, 0)'; });</script>",
            ),
        ),
    ]);
    let rot_url = srv_b2.url_for_host("b.test", "/rot");
    let op0_url = srv_b2.url_for_host("b.test", "/op0");
    let none_url = srv_b2.url_for_host("b.test", "/none");
    let srv_a2 = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 255, 255); }}</style>\
                 <iframe style='position: absolute; left: 40px; top: 40px; width: 50px; height: 50px; border: 0; \
                   transform-origin: 0 0; transform: translate(60px, 20px) scale(2) rotate(45deg);' src='{rot_url}'></iframe>\
                 <div id='under-op0' style='position: absolute; left: 220px; top: 20px; width: 80px; height: 80px; background: rgb(240, 240, 240);'></div>\
                 <iframe style='position: absolute; left: 220px; top: 20px; width: 80px; height: 80px; border: 0; opacity: 0;' src='{op0_url}'></iframe>\
                 <div id='under-none' style='position: absolute; left: 220px; top: 140px; width: 80px; height: 80px; background: rgb(100, 100, 100);'></div>\
                 <iframe style='position: absolute; left: 220px; top: 140px; width: 80px; height: 80px; border: 0; pointer-events: none;' src='{none_url}'></iframe>\
                 <script>\
                   document.getElementById('under-op0').addEventListener('click', e => {{ e.target.style.background = 'rgb(255, 0, 0)'; }});\
                   document.getElementById('under-none').addEventListener('click', e => {{ e.target.style.background = 'rgb(240, 220, 0)'; }});\
                 </script>"
            ),
        ),
    )]);
    let a2_url = srv_a2.url_for_host("a.test", "/");

    let mut inputs = Vec::new();
    // Transformed center of `rot` is (100, 130.71).
    inputs.extend(click(100.0, 131.0));
    // Over `opacity: 0` iframe -> hits b.test/op0, NOT #under-op0.
    inputs.extend(click(260.0, 60.0));
    // Over `pointer-events: none` iframe -> passes through to #under-none.
    inputs.extend(click(260.0, 180.0));

    let frame = shell::headless::render_after_input_with(
        &a2_url,
        Size::new(400, 300),
        1.0,
        true,
        &inputs,
        site_network(),
        Some(multi_process()),
    )
    .expect("headless renders transformed + opacity:0 + pointer-events:none clicks");

    assert_eq!(
        frame_pixel(&frame, 100, 131),
        [0, 240, 0, 255],
        "rotated+scaled OOPIF received inverse-mapped (25, 25) click"
    );
    assert_eq!(
        frame_pixel(&frame, 260, 60),
        [240, 240, 240, 255],
        "opacity:0 OOPIF intercepted click without leaking to parent"
    );
    assert_eq!(
        frame_pixel(&frame, 260, 180),
        [240, 220, 0, 255],
        "pointer-events:none OOPIF passed click through to parent"
    );
    let deadline = Instant::now() + Duration::from_secs(5);
    while !srv_b2.requests().iter().any(|r| r.target == "/hit-op0") {
        assert!(
            Instant::now() < deadline,
            "opacity:0 OOPIF must have received click and fetched /hit-op0"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// Async `ASK` exact hit testing:
/// - Transparent backgroundless `<div>` overlapping left half of an OOPIF.
/// - `<iframe style="border-radius: 50%">` without `overflow: hidden`.
/// - `<iframe style="clip-path: polygon(...)">`.
fn run_oopif_input_ask_exact_overlay_border_radius_and_clip_path(launcher: RendererLauncher) {
    use protocol::input::{InputEvent, Modifiers, MouseButton};

    let click = |x: f32, y: f32| {
        [
            InputEvent::mouse_move(x, y),
            InputEvent::mouse_down(x, y, MouseButton::Left, Modifiers::NONE),
            InputEvent::mouse_up(x, y, MouseButton::Left, Modifiers::NONE),
        ]
    };

    let child_page = |hit_color: &str| {
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; width: 100%; height: 100%; background: rgb(0, 180, 0); }}</style>\
                 <script>document.addEventListener('click', () => {{ document.body.style.background = '{hit_color}'; }});</script>"
            ),
        )
    };
    let srv_b = server(&[
        ("/1", child_page("rgb(0, 0, 220)")),
        ("/2", child_page("rgb(0, 200, 200)")),
        ("/3", child_page("rgb(200, 0, 200)")),
    ]);
    let b1 = srv_b.url_for_host("b.test", "/1");
    let b2 = srv_b.url_for_host("b.test", "/2");
    let b3 = srv_b.url_for_host("b.test", "/3");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; width: 100%; height: 100%; background: rgb(255, 255, 255); }}\
                 .badge {{ position: absolute; top: 0; width: 16px; height: 16px; background: rgb(128, 128, 128); }}</style>\
                 <div id='b1' class='badge' style='left: 0'></div>\
                 <div id='b2' class='badge' style='left: 20px'></div>\
                 <iframe style='position: absolute; left: 20px; top: 40px; width: 100px; height: 100px; border: 0;' src='{b1}'></iframe>\
                 <div id='ov' style='position: absolute; left: 20px; top: 40px; width: 50px; height: 100px;'></div>\
                 <iframe style='position: absolute; left: 150px; top: 40px; width: 100px; height: 100px; border: 0; border-radius: 50%;' src='{b2}'></iframe>\
                 <iframe style='position: absolute; left: 280px; top: 40px; width: 100px; height: 100px; border: 0; clip-path: polygon(50% 0%, 100% 100%, 0% 100%);' src='{b3}'></iframe>\
                 <script>\
                   document.getElementById('ov').addEventListener('click', e => {{ e.stopPropagation(); document.getElementById('b1').style.background = 'rgb(220, 0, 0)'; }});\
                   document.addEventListener('click', () => {{ document.getElementById('b2').style.background = 'rgb(220, 0, 0)'; }});\
                 </script>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    // Case 1: clicks on transparent overlay, clipped border-radius corner, and clipped polygon corner all stay in parent A.
    let mut miss_inputs = Vec::new();
    miss_inputs.extend(click(40.0, 90.0)); // transparent overlay over left half of if1
    miss_inputs.extend(click(155.0, 45.0)); // rounded-off top-left corner of if2
    miss_inputs.extend(click(290.0, 50.0)); // outside triangle polygon of if3
    let miss_frame = shell::headless::render_after_input_with(
        &a_url,
        Size::new(420, 200),
        1.0,
        true,
        &miss_inputs,
        site_network(),
        Some(launcher.clone()),
    )
    .expect("ASK miss cases render");
    assert_eq!(
        frame_pixel(&miss_frame, 8, 8),
        [220, 0, 0, 255],
        "transparent overlay hit A"
    );
    assert_eq!(
        frame_pixel(&miss_frame, 28, 8),
        [220, 0, 0, 255],
        "clipped corners hit A"
    );
    assert_eq!(
        frame_pixel(&miss_frame, 95, 90),
        [0, 180, 0, 255],
        "if1 stayed green"
    );
    assert_eq!(
        frame_pixel(&miss_frame, 200, 90),
        [0, 180, 0, 255],
        "if2 stayed green"
    );
    assert_eq!(
        frame_pixel(&miss_frame, 330, 120),
        [0, 180, 0, 255],
        "if3 stayed green"
    );

    // Case 2: clicks on uncovered right half of if1, center of border-radius circle, and inside polygon hit OOPIFs!
    let mut hit_inputs = Vec::new();
    hit_inputs.extend(click(95.0, 90.0)); // uncovered right half of if1
    hit_inputs.extend(click(200.0, 90.0)); // center of border-radius circle if2
    hit_inputs.extend(click(330.0, 120.0)); // inside triangle polygon if3
    let hit_frame = shell::headless::render_after_input_with(
        &a_url,
        Size::new(420, 200),
        1.0,
        true,
        &hit_inputs,
        site_network(),
        Some(launcher),
    )
    .expect("ASK hit cases render");
    assert_eq!(
        frame_pixel(&hit_frame, 8, 8),
        [128, 128, 128, 255],
        "overlay not hit"
    );
    assert_eq!(
        frame_pixel(&hit_frame, 28, 8),
        [128, 128, 128, 255],
        "parent not hit"
    );
    assert_eq!(
        frame_pixel(&hit_frame, 95, 90),
        [0, 0, 220, 255],
        "if1 resolved Remote and turned blue"
    );
    assert_eq!(
        frame_pixel(&hit_frame, 200, 90),
        [0, 200, 200, 255],
        "if2 resolved Remote and turned cyan"
    );
    assert_eq!(
        frame_pixel(&hit_frame, 330, 120),
        [200, 0, 200, 255],
        "if3 resolved Remote and turned magenta"
    );
}

#[test]
fn oopif_input_ask_exact_overlay_border_radius_and_clip_path_in_process() {
    run_oopif_input_ask_exact_overlay_border_radius_and_clip_path(in_process());
}

#[test]
fn oopif_input_ask_exact_overlay_border_radius_and_clip_path_multi_process() {
    run_oopif_input_ask_exact_overlay_border_radius_and_clip_path(multi_process());
}

/// Synthetic `MouseLeave`:
/// - Moving A -> B clears `:hover` and fires `mouseleave` in A.
/// - Moving B -> A clears `:hover`, `last_mouse`, and `under_mouse_pre_paints`
///   in B so subsequent layout mutations inside B do NOT resurrect `:hover`.
fn run_oopif_input_mouse_leave_clears_hover_and_blocks_recompute_resurrection(
    launcher: RendererLauncher,
) {
    use protocol::input::InputEvent;

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>\
             html, body { margin: 0; width: 100%; height: 100%; }\
             #bbox { position: absolute; left: 0; top: 0; width: 120px; height: 90px; background: rgb(0, 160, 0); }\
             #bbox:hover { background: rgb(0, 220, 220); }\
             #bleave { position: absolute; left: 0; top: 90px; width: 120px; height: 30px; background: rgb(60, 60, 60); }\
             #spacer { height: 0px; }\
             </style>\
             <div id='bbox'></div><div id='bleave'></div><div id='spacer'></div>\
             <script>\
               document.getElementById('bbox').addEventListener('mouseleave', () => {\
                 document.getElementById('bleave').style.background = 'rgb(200, 0, 200)';\
                 requestAnimationFrame(() => { document.getElementById('spacer').style.height = '20px'; });\
               });\
             </script>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>\
                 html, body {{ margin: 0; background: rgb(255, 255, 255); }}\
                 #abox {{ position: absolute; left: 10px; top: 10px; width: 80px; height: 80px; background: rgb(100, 100, 100); }}\
                 #abox:hover {{ background: rgb(240, 220, 0); }}\
                 #aleave {{ position: absolute; left: 10px; top: 100px; width: 80px; height: 30px; background: rgb(60, 60, 60); }}\
                 </style>\
                 <div id='abox'></div><div id='aleave'></div>\
                 <iframe style='position: absolute; left: 120px; top: 10px; width: 120px; height: 120px; border: 0;' src='{b_url}'></iframe>\
                 <script>\
                   document.getElementById('abox').addEventListener('mouseleave', () => {{\
                     document.getElementById('aleave').style.background = 'rgb(0, 0, 220)';\
                   }});\
                 </script>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    // Sequence 1: A -> B clears A's :hover and fires mouseleave on A, hovers B.
    let a_to_b = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 180),
        1.0,
        true,
        &[
            InputEvent::mouse_move(50.0, 50.0),
            InputEvent::mouse_move(160.0, 50.0),
        ],
        site_network(),
        Some(launcher.clone()),
    )
    .expect("A -> B hover transition renders");
    assert_eq!(
        frame_pixel(&a_to_b, 50, 50),
        [100, 100, 100, 255],
        "A :hover cleared"
    );
    assert_eq!(
        frame_pixel(&a_to_b, 50, 115),
        [0, 0, 220, 255],
        "A fired mouseleave"
    );
    assert_eq!(
        frame_pixel(&a_to_b, 160, 50),
        [0, 220, 220, 255],
        "B :hover active"
    );

    // Sequence 2: B -> A clears B's :hover even after B's rAF layout mutation runs recompute_under_mouse.
    let b_to_a = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 180),
        1.0,
        true,
        &[
            InputEvent::mouse_move(160.0, 50.0),
            InputEvent::mouse_move(50.0, 50.0),
        ],
        site_network(),
        Some(launcher),
    )
    .expect("B -> A hover transition renders");
    assert_eq!(
        frame_pixel(&b_to_a, 160, 50),
        [0, 160, 0, 255],
        "B :hover stayed cleared after rAF relayout"
    );
    assert_eq!(
        frame_pixel(&b_to_a, 160, 115),
        [200, 0, 200, 255],
        "B fired mouseleave"
    );
    assert_eq!(
        frame_pixel(&b_to_a, 50, 50),
        [240, 220, 0, 255],
        "A :hover active"
    );
}

#[test]
fn oopif_input_mouse_leave_clears_hover_and_blocks_recompute_resurrection_in_process() {
    run_oopif_input_mouse_leave_clears_hover_and_blocks_recompute_resurrection(in_process());
}

#[test]
fn oopif_input_mouse_leave_clears_hover_and_blocks_recompute_resurrection_multi_process() {
    run_oopif_input_mouse_leave_clears_hover_and_blocks_recompute_resurrection(multi_process());
}

/// Pointer capture across OOPIF boundaries for both primary and non-primary
/// mouse buttons: `MouseDown` inside B captures drags and `MouseUp` outside
/// B's viewport without leaking to parent A.
fn run_oopif_input_pointer_capture_drag_out_of_iframe(launcher: RendererLauncher) {
    use protocol::input::{InputEvent, Modifiers, MouseButton};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 180, 0); }</style>\
             <script>\
               let sawDown = false, sawOutMove = false, sawOutUp = false;\
               const update = () => {\
                 if (sawDown && sawOutMove && sawOutUp) document.body.style.background = 'rgb(0, 200, 200)';\
               };\
               document.addEventListener('mousedown', e => { if (e.clientX > 0 && e.clientY > 0) sawDown = true; update(); });\
               document.addEventListener('mousemove', e => { if (e.clientX < 0 && e.clientY < 0) sawOutMove = true; update(); });\
               document.addEventListener('mouseup', e => { if (e.clientX < 0 && e.clientY < 0) sawOutUp = true; update(); });\
             </script>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; width: 100%; height: 100%; background: rgb(255, 255, 255); }}</style>\
                 <iframe style='position: absolute; left: 100px; top: 50px; width: 100px; height: 100px; border: 0;' src='{b_url}'></iframe>\
                 <script>\
                   const fail = () => {{ document.body.style.background = 'rgb(220, 0, 0)'; }};\
                   document.addEventListener('mousemove', fail);\
                   document.addEventListener('mouseup', fail);\
                 </script>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    for button in [MouseButton::Left, MouseButton::Middle] {
        let drag = [
            InputEvent::mouse_down(120.0, 70.0, button, Modifiers::NONE),
            InputEvent::MouseMove {
                x: 10.0,
                y: 10.0,
                buttons: button.buttons_bit(),
                modifiers: Modifiers::NONE,
            },
            InputEvent::mouse_up(10.0, 10.0, button, Modifiers::NONE),
        ];
        let frame = shell::headless::render_after_input_with(
            &a_url,
            Size::new(300, 200),
            1.0,
            true,
            &drag,
            site_network(),
            Some(launcher.clone()),
        )
        .expect("drag capture renders");
        assert_eq!(
            frame_pixel(&frame, 20, 20),
            [255, 255, 255, 255],
            "{button:?} drag did not leak to parent A"
        );
        assert_eq!(
            frame_pixel(&frame, 150, 100),
            [0, 200, 200, 255],
            "{button:?} drag delivered out-of-viewport move+up to captured B"
        );
    }
}

#[test]
fn oopif_input_pointer_capture_drag_out_of_iframe_in_process() {
    run_oopif_input_pointer_capture_drag_out_of_iframe(in_process());
}

#[test]
fn oopif_input_pointer_capture_drag_out_of_iframe_multi_process() {
    run_oopif_input_pointer_capture_drag_out_of_iframe(multi_process());
}

/// Real multi-process `BrowserView` + `CursorManager` test across 3-level
/// `A1 (Hand) -> B (IBeam) -> A2 (Cross)` where `A1` and `A2` share Process A
/// under distinct `LocalFrameToken`s, plus `pointer_left_window()`.
#[test]
fn oopif_browser_view_cursor_manager_a_b_a_and_a1_b_a2_multi_process() {
    use gfx::PointF;
    use protocol::renderer::CursorType;
    use protocol::viz::{CompositorFrameSinkMsg, FrameSinkId};
    use shell::browser_view::BROWSER_FRAME_SINK;
    use viz::{Display, GpuSharedImages, WgpuRenderer};

    let srv_a = server(&[(
        "/inner",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; cursor: crosshair; background: rgb(0, 0, 200); }</style>",
        ),
    )]);
    let inner_a_url = srv_a.url_for_host("a.test", "/inner");
    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; width: 100%; height: 100%; cursor: text; background: rgb(0, 200, 0); }}</style>\
                 <iframe style='position: absolute; left: 40px; top: 40px; width: 80px; height: 80px; border: 0;' src='{inner_a_url}'></iframe>"
            ),
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_top = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; width: 100%; height: 100%; cursor: pointer; background: rgb(200, 0, 0); }}</style>\
                 <iframe style='position: absolute; left: 40px; top: 40px; width: 180px; height: 180px; border: 0;' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let top_url = srv_top.url_for_host("a.test", "/");

    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx) = unbounded();
    let partition = StoragePartition::new(&Profile::in_memory(), site_network()).unwrap();
    let flags = RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        wait_for_all_pipeline_stages_before_draw: false,
        automation: true,
        user_agent: browser::user_agent(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: browser::NEW_CONTENT_RENDERING_DELAY,
    };
    let mut tabs = OopifTabs {
        launcher: multi_process(),
        flags,
        viz: viz_tx.clone(),
        host: host_tx,
        partition,
    };
    let mut hosts = RenderProcessHosts::new();
    let web_contents = tabs.create(&mut hosts, TabId(0)).unwrap();
    let win_size = Size::new(400, 400);
    let images = GpuSharedImages::new();
    let mut display = Display::new(
        WgpuRenderer::offscreen(win_size, images.clone()).expect("GPU adapter"),
        BROWSER_FRAME_SINK,
    );
    let mut view = BrowserView::new(web_contents, hosts, viz_tx, true, Box::new(NoClipboard));
    view.set_tab_factory(Box::new(tabs));
    view.resize(win_size, 1.0);
    let top = view.web_view_bounds(TabId(0)).expect("web view bounds").y;
    let mut begin_frames = BeginFrameSource::new();
    let mut clients: HashMap<FrameSinkId, protocol::viz::BeginFrameObserver> = HashMap::new();
    let mut first_frames = std::collections::HashSet::new();
    let mut frame_time = 0.0_f64;

    let pump_viz = |view: &mut BrowserView,
                    display: &mut Display<WgpuRenderer>,
                    begin_frames: &mut BeginFrameSource,
                    clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
                    first_frames: &mut std::collections::HashSet<FrameSinkId>,
                    frame_time: &mut f64| {
        while let Ok(msg) = viz_rx.try_recv() {
            if let VizMsg::FrameSink(sink, ref fmsg) = msg {
                begin_frames.did_receive(sink, fmsg);
            }
            match msg {
                VizMsg::RegisterFrameSinkId(sink, process, observer) => {
                    display.add_frame_sink(sink, process);
                    let bf = observer.clone();
                    begin_frames.add_client(sink, Box::new(move |args| bf.on_begin_frame(args)));
                    clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                    first_frames.remove(&sink);
                    for item in display.remove_frame_sink(sink) {
                        if let Some(client) = clients.get(&item.sink) {
                            if first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                }
                VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                    display.register_frame_sink_hierarchy(parent, child);
                }
                VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                    for item in display.unregister_frame_sink_hierarchy(parent, child) {
                        if let Some(client) = clients.get(&item.sink) {
                            if first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::CreateSharedImage {
                        mailbox,
                        size,
                        pixels,
                    },
                ) => {
                    display.create_shared_image(sink, mailbox, size, &pixels);
                    display.flush_shared_images();
                    drop(pixels);
                    if let Some(client) = clients.get(&sink) {
                        client.on_pixels_returned(mailbox);
                    }
                }
                VizMsg::FrameSink(sink, CompositorFrameSinkMsg::DestroySharedImage { mailbox }) => {
                    display.destroy_shared_image(sink, mailbox);
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    },
                ) => {
                    for item in display.submit_compositor_frame(sink, local_surface_id, frame) {
                        if let Some(client) = clients.get(&item.sink) {
                            if first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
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
        if display.needs_draw()
            && display.draw_and_swap()
            && let Some(regions) = display.hit_test_regions()
        {
            view.set_hit_test_regions(Arc::clone(regions));
        }
    };

    view.navigate(&top_url);
    let main_nav_id = view.web_contents().latest_navigation_id();
    let deadline = Instant::now() + TIMEOUT;
    let mut main_loaded = false;
    while !main_loaded || view.web_contents().has_pending_subframe_loads() {
        assert!(Instant::now() < deadline, "A1 -> B -> A2 finishes loading");
        pump_viz(
            &mut view,
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
        );
        if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
            for (_, msg) in view.on_contents_event(tab, event) {
                if let RendererHostMsg::DidFinishLoad { navigation_id, .. } = msg
                    && navigation_id == main_nav_id
                {
                    main_loaded = true;
                }
            }
        }
    }
    // Wait for visual state convergence so Viz has the complete A1 -> B -> A2 hit-test snapshot.
    view.contents_mut(TabId(0)).unwrap().request_visual_state(1);
    let deadline = Instant::now() + TIMEOUT;
    let mut synced = false;
    while !synced {
        assert!(Instant::now() < deadline, "visual state converges");
        pump_viz(
            &mut view,
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
        );
        if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
            for (_, msg) in view.on_contents_event(tab, event) {
                if matches!(msg, RendererHostMsg::VisualStateReady { request_id: 1, .. }) {
                    synced = true;
                }
            }
        }
    }
    // Confirm A1 and A2 share Process A (2 distinct hosts total: Process A + Process B).
    assert_eq!(view.hosts().len(), 2, "A1 and A2 share Process A");

    let wait_input_idle =
        |view: &mut BrowserView,
         display: &mut Display<WgpuRenderer>,
         begin_frames: &mut BeginFrameSource,
         clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
         first_frames: &mut std::collections::HashSet<FrameSinkId>,
         frame_time: &mut f64| {
            let deadline = Instant::now() + TIMEOUT;
            while view.web_contents().input_in_flight() > 0 {
                assert!(Instant::now() < deadline, "input settles");
                pump_viz(
                    view,
                    display,
                    begin_frames,
                    clients,
                    first_frames,
                    frame_time,
                );
                if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
                    let _ = view.on_contents_event(tab, event);
                }
            }
            // Drain any SetCursor messages queued right alongside InputEventAck.
            for _ in 0..5 {
                pump_viz(
                    view,
                    display,
                    begin_frames,
                    clients,
                    first_frames,
                    frame_time,
                );
                while let Ok((tab, event)) = host_rx.try_recv() {
                    let _ = view.on_contents_event(tab, event);
                }
            }
        };

    // A1 (outer, Hand) -> B (IBeam) -> A2 (inner, Cross) -> B (IBeam) -> A1 (Hand)
    view.pointer_moved(PointF::new(15.0, top + 15.0));
    wait_input_idle(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
    );
    assert_eq!(
        view.cursor(),
        CursorType::Hand,
        "cursor in outer A1 is Hand"
    );

    view.pointer_moved(PointF::new(60.0, top + 60.0));
    wait_input_idle(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
    );
    assert_eq!(
        view.cursor(),
        CursorType::IBeam,
        "cursor in OOPIF B is IBeam"
    );

    view.pointer_moved(PointF::new(110.0, top + 110.0));
    wait_input_idle(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
    );
    assert_eq!(
        view.cursor(),
        CursorType::Cross,
        "cursor in inner A2 (same process as A1) is Cross"
    );

    view.pointer_moved(PointF::new(60.0, top + 60.0));
    wait_input_idle(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
    );
    assert_eq!(
        view.cursor(),
        CursorType::IBeam,
        "cursor returns to B's IBeam"
    );

    view.pointer_moved(PointF::new(15.0, top + 15.0));
    wait_input_idle(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
    );
    assert_eq!(
        view.cursor(),
        CursorType::Hand,
        "cursor returns to outer A1's Hand (not A2's Cross)"
    );

    // Leaving window sends synthetic MouseLeave and settles cleanly to 0 in-flight.
    view.pointer_left_window();
    wait_input_idle(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
    );
    assert_eq!(view.web_contents().input_in_flight(), 0);

    view.shutdown();
}

/// Real `machopo --remote-debugging-pipe --headless`, a cross-site iframe in its own process:
/// CDP `Input.dispatchMouseEvent` clicks inside a cross-process OOPIF and
/// `Page.captureScreenshot` observes the child's updated pixels.
#[test]
fn oopif_automation_pipe_click_inside_oopif_multi_process() {
    use crate::automation_pipe::{Browser, pixel, png, renderer_pids};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 200, 0); }</style>\
             <script>document.addEventListener('click', () => { document.body.style.background = 'rgb(0, 0, 220)'; });</script>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe style='position: absolute; left: 40px; top: 40px; width: 160px; height: 120px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut browser = Browser::start_in(
        &[
            "--process-per-tab",
            "--host-resolver-rules=MAP *.test 127.0.0.1",
        ],
        &[],
        Stdio::null(),
    );
    let session = browser.attach();
    browser.navigate(&session, &a_url);

    // Wait until Process B has spawned and rendered its initial green frame
    // (which also guarantees Viz has pushed the aggregated hit-test snapshot).
    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(
            Instant::now() < deadline,
            "OOPIF renders initial green frame"
        );
        if renderer_pids(&mut browser).len() >= 2 && !srv_b.requests().is_empty() {
            let shot = browser
                .call(
                    Some(&session),
                    "Page.captureScreenshot",
                    serde_json::json!({}),
                )
                .expect("initial screenshot");
            let ((width, _), pixels) = png(shot["data"].as_str().expect("base64 png"));
            if pixel(&pixels, width, 100, 100) == [0, 200, 0] {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Click inside the OOPIF via CDP Input.dispatchMouseEvent.
    browser
        .call(
            Some(&session),
            "Input.dispatchMouseEvent",
            serde_json::json!({ "type": "mouseMoved", "x": 100, "y": 100 }),
        )
        .expect("mouseMoved");
    browser
        .call(
            Some(&session),
            "Input.dispatchMouseEvent",
            serde_json::json!({ "type": "mousePressed", "x": 100, "y": 100, "button": "left", "buttons": 1, "clickCount": 1 }),
        )
        .expect("mousePressed");
    browser
        .call(
            Some(&session),
            "Input.dispatchMouseEvent",
            serde_json::json!({ "type": "mouseReleased", "x": 100, "y": 100, "button": "left", "clickCount": 1 }),
        )
        .expect("mouseReleased");

    let shot = browser
        .call(
            Some(&session),
            "Page.captureScreenshot",
            serde_json::json!({}),
        )
        .expect("post-click screenshot");
    let ((width, _), pixels) = png(shot["data"].as_str().expect("base64 png"));
    assert_eq!(
        pixel(&pixels, width, 10, 10),
        [255, 0, 0],
        "parent stays red"
    );
    assert_eq!(
        pixel(&pixels, width, 100, 100),
        [0, 0, 220],
        "CDP click routed to OOPIF Process B and turned it blue"
    );
    assert!(browser.end().success());
}

/// Cross-process wheel scrolling and 3-level scroll bubbling (`A -> B -> C`):
/// - Partial wheel inside C scrolls only C on the compositor fast path.
/// - Overshooting wheel inside C consumes C's remainder (60px), bubbles 180px
///   to B (consumes 120px to reach B's bottom), and bubbles the exact remaining
///   60px to A without firing A's blocking DOM `wheel` listener.
fn run_oopif_wheel_compositor_scroll_and_three_level_bubble(launcher: RendererLauncher) {
    use protocol::input::{InputEvent, ScrollDelta};

    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; }</style>\
             <div style='height: 80px; background: rgb(0, 0, 200)'></div>\
             <div style='height: 60px; background: rgb(255, 140, 0)'></div>",
        ),
    )]);
    let c_url = srv_c.url_for_host("c.test", "/");

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; position: relative; }}</style>\
                 <div style='height: 140px; background: rgb(0, 180, 0)'></div>\
                 <div style='height: 120px; background: rgb(0, 210, 210)'></div>\
                 <iframe style='position: absolute; left: 20px; top: 10px; width: 160px; height: 80px; border: 0' src='{c_url}'></iframe>"
            ),
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");

    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; position: relative; }}</style>\
                 <div id='awheel' style='position: fixed; left: 0; top: 0; width: 24px; height: 24px; background: rgb(0, 160, 0); z-index: 10'></div>\
                 <div style='height: 200px; background: rgb(200, 0, 0)'></div>\
                 <div style='height: 300px; background: rgb(240, 220, 0)'></div>\
                 <iframe style='position: absolute; left: 40px; top: 20px; width: 220px; height: 140px; border: 0' src='{b_url}'></iframe>\
                 <script>\
                   window.addEventListener('wheel', () => {{\
                     document.getElementById('awheel').style.background = 'rgb(220, 0, 220)';\
                   }}, {{ passive: false }});\
                 </script>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    // 1. Wheel 40px inside C: only C scrolls (no bubble to B or A).
    let partial = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            100.0,
            60.0,
            ScrollDelta::Pixels { x: 0.0, y: 40.0 },
        )],
        site_network(),
        Some(launcher.clone()),
    )
    .expect("partial wheel inside C renders");
    assert_eq!(
        frame_pixel(&partial, 100, 40),
        [0, 0, 200, 255],
        "C top half still blue after 40px scroll"
    );
    assert_eq!(
        frame_pixel(&partial, 100, 95),
        [255, 140, 0, 255],
        "C bottom half scrolled into orange"
    );
    assert_eq!(
        frame_pixel(&partial, 240, 140),
        [0, 180, 0, 255],
        "B did not scroll"
    );
    assert_eq!(
        frame_pixel(&partial, 15, 180),
        [200, 0, 0, 255],
        "A did not scroll"
    );
    assert_eq!(
        frame_pixel(&partial, 10, 10),
        [0, 160, 0, 255],
        "A wheel listener did not fire"
    );

    // 2. Single 240px wheel inside C: C consumes 60px -> B consumes 120px -> A consumes remaining 60px.
    let bubbled = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            100.0,
            60.0,
            ScrollDelta::Pixels { x: 0.0, y: 240.0 },
        )],
        site_network(),
        Some(launcher),
    )
    .expect("3-level bubbled wheel renders");
    assert_eq!(
        frame_pixel(&bubbled, 10, 10),
        [0, 160, 0, 255],
        "bubbled scroll must NOT fire ancestor A DOM wheel listener"
    );
    assert_eq!(
        frame_pixel(&bubbled, 15, 170),
        [240, 220, 0, 255],
        "A scrolled down into yellow band"
    );
    assert_eq!(
        frame_pixel(&bubbled, 15, 120),
        [200, 0, 0, 255],
        "A only scrolled the 60px remainder (not the full 240px)"
    );
    assert_eq!(
        frame_pixel(&bubbled, 100, 60),
        [0, 210, 210, 255],
        "B scrolled to its cyan bottom before bubbling to A"
    );
}

#[test]
fn oopif_wheel_compositor_scroll_and_three_level_bubble_in_process() {
    run_oopif_wheel_compositor_scroll_and_three_level_bubble(in_process());
}

#[test]
fn oopif_wheel_compositor_scroll_and_three_level_bubble_multi_process() {
    run_oopif_wheel_compositor_scroll_and_three_level_bubble(multi_process());
}

/// Bubbled scroll from an OOPIF inside an ancestor non-composited `overflow: auto`
/// container scrolls that ancestor container first (via main-thread scroll hit
/// test) without firing ancestor DOM `wheel` listeners and without scrolling
/// the ancestor viewport when the container consumes the delta.
fn run_oopif_wheel_ancestor_container_receives_bubbled_scroll(launcher: RendererLauncher) {
    use protocol::input::{InputEvent, ScrollDelta};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 180, 0); }</style>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");

    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; }}</style>\
                 <div id='badge' style='position: fixed; left: 0; top: 0; width: 20px; height: 20px; background: rgb(0, 160, 0); z-index: 10'></div>\
                 <div style='height: 200px; background: rgb(200, 0, 0); position: relative'>\
                   <div id='box' style='position: absolute; left: 30px; top: 20px; width: 220px; height: 120px; overflow: auto; border-radius: 16px; background: rgb(80, 80, 80)'>\
                     <iframe style='display: block; width: 180px; height: 80px; border: 0' src='{b_url}'></iframe>\
                     <div style='height: 160px; background: rgb(0, 210, 210)'></div>\
                   </div>\
                   <div style='position: absolute; left: 230px; top: 120px; width: 16px; height: 16px; background: rgb(40, 40, 40)'></div>\
                 </div>\
                 <div style='height: 300px; background: rgb(240, 220, 0)'></div>\
                 <script>\
                   const mark = () => {{ document.getElementById('badge').style.background = 'rgb(220, 0, 220)'; }};\
                   document.getElementById('box').addEventListener('wheel', mark, {{ passive: false }});\
                   window.addEventListener('wheel', mark, {{ passive: false }});\
                 </script>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let frame = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            100.0,
            60.0,
            ScrollDelta::Pixels { x: 0.0, y: 80.0 },
        )],
        site_network(),
        Some(launcher),
    )
    .expect("ancestor container bubbled scroll renders");

    assert_eq!(
        frame_pixel(&frame, 10, 10),
        [0, 160, 0, 255],
        "ancestor container and window DOM wheel listeners did not fire"
    );
    assert_eq!(
        frame_pixel(&frame, 100, 60),
        [0, 210, 210, 255],
        "ancestor overflow:auto container scrolled down to cyan"
    );
    assert_eq!(
        frame_pixel(&frame, 10, 190),
        [200, 0, 0, 255],
        "A viewport did not scroll because ancestor container consumed the 80px"
    );
}

#[test]
fn oopif_wheel_ancestor_container_receives_bubbled_scroll_in_process() {
    run_oopif_wheel_ancestor_container_receives_bubbled_scroll(in_process());
}

#[test]
fn oopif_wheel_ancestor_container_receives_bubbled_scroll_multi_process() {
    run_oopif_wheel_ancestor_container_receives_bubbled_scroll(multi_process());
}

/// Wheel event handler interaction with cross-process scroll bubbling:
/// - Blocking `{ passive: false }` calling `preventDefault()` blocks bubbling.
/// - Blocking `{ passive: false }` not calling `preventDefault()` bubbles.
/// - Passive `{ passive: true }` runs listener and bubbles unconsumed delta.
fn run_oopif_wheel_prevent_default_blocks_bubbling_and_passive_bubbles(launcher: RendererLauncher) {
    use protocol::input::{InputEvent, ScrollDelta};

    let srv_b = server(&[
        (
            "/prevent",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 180, 0); }</style>\
                 <script>window.addEventListener('wheel', e => { e.preventDefault(); document.body.style.background = 'rgb(0, 0, 220)'; }, { passive: false });</script>",
            ),
        ),
        (
            "/allow",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 180, 0); }</style>\
                 <script>window.addEventListener('wheel', () => { document.body.style.background = 'rgb(0, 210, 210)'; }, { passive: false });</script>",
            ),
        ),
        (
            "/passive",
            Route::ok(
                "text/html",
                "<!doctype html><style>html, body { margin: 0; width: 100%; height: 100%; background: rgb(0, 180, 0); }</style>\
                 <script>window.addEventListener('wheel', () => { document.body.style.background = 'rgb(255, 140, 0)'; }, { passive: true });</script>",
            ),
        ),
    ]);
    let prevent_url = srv_b.url_for_host("b.test", "/prevent");
    let allow_url = srv_b.url_for_host("b.test", "/allow");
    let passive_url = srv_b.url_for_host("b.test", "/passive");

    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; position: relative; }}</style>\
                 <div style='height: 200px; background: rgb(200, 0, 0)'></div>\
                 <div style='height: 300px; background: rgb(240, 220, 0)'></div>\
                 <iframe style='position: absolute; left: 10px; top: 120px; width: 80px; height: 60px; border: 0' src='{prevent_url}'></iframe>\
                 <iframe style='position: absolute; left: 100px; top: 120px; width: 80px; height: 60px; border: 0' src='{allow_url}'></iframe>\
                 <iframe style='position: absolute; left: 190px; top: 120px; width: 80px; height: 60px; border: 0' src='{passive_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    // 1. preventDefault() in B1 prevents bubbling to A.
    let prevented = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            50.0,
            150.0,
            ScrollDelta::Pixels { x: 0.0, y: 80.0 },
        )],
        site_network(),
        Some(launcher.clone()),
    )
    .expect("preventDefault wheel renders");
    assert_eq!(
        frame_pixel(&prevented, 50, 150),
        [0, 0, 220, 255],
        "B1 wheel listener ran and turned blue"
    );
    assert_eq!(
        frame_pixel(&prevented, 10, 190),
        [200, 0, 0, 255],
        "preventDefault() blocked scroll bubbling to A"
    );

    // 2. Non-canceling blocking wheel in B2 runs listener and bubbles 80px to A.
    let allowed = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            140.0,
            150.0,
            ScrollDelta::Pixels { x: 0.0, y: 80.0 },
        )],
        site_network(),
        Some(launcher.clone()),
    )
    .expect("non-canceling blocking wheel renders");
    assert_eq!(
        frame_pixel(&allowed, 140, 70),
        [0, 210, 210, 255],
        "B2 listener ran and B2 shifted up with A"
    );
    assert_eq!(
        frame_pixel(&allowed, 10, 190),
        [240, 220, 0, 255],
        "unconsumed wheel bubbled to A"
    );

    // 3. Passive wheel in B3 runs listener and bubbles 80px to A.
    let passive = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            230.0,
            150.0,
            ScrollDelta::Pixels { x: 0.0, y: 80.0 },
        )],
        site_network(),
        Some(launcher),
    )
    .expect("passive wheel renders");
    assert_eq!(
        frame_pixel(&passive, 230, 70),
        [255, 140, 0, 255],
        "B3 passive listener ran and B3 shifted up with A"
    );
    assert_eq!(
        frame_pixel(&passive, 10, 190),
        [240, 220, 0, 255],
        "passive unconsumed wheel bubbled to A"
    );
}

#[test]
fn oopif_wheel_prevent_default_blocks_bubbling_and_passive_bubbles_in_process() {
    run_oopif_wheel_prevent_default_blocks_bubbling_and_passive_bubbles(in_process());
}

#[test]
fn oopif_wheel_prevent_default_blocks_bubbling_and_passive_bubbles_multi_process() {
    run_oopif_wheel_prevent_default_blocks_bubbling_and_passive_bubbles(multi_process());
}

/// `<iframe scrolling="no">` disables user scrolling on the OOPIF's root
/// viewport (bubbling full delta to parent A), while still allowing internal
/// `overflow: auto` containers inside the OOPIF to scroll before bubbling the
/// remainder to A.
fn run_oopif_wheel_scrolling_no_bubbles_to_parent(launcher: RendererLauncher) {
    use protocol::input::{InputEvent, ScrollDelta};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; position: relative; }</style>\
             <div style='height: 90px; background: rgb(0, 180, 0)'></div>\
             <div style='height: 310px; background: rgb(220, 0, 220)'></div>\
             <div style='position: absolute; left: 10px; top: 10px; width: 80px; height: 50px; overflow: auto'>\
               <div style='height: 50px; background: rgb(0, 0, 200)'></div>\
               <div style='height: 40px; background: rgb(0, 210, 210)'></div>\
             </div>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");

    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; position: relative; }}</style>\
                 <div style='height: 200px; background: rgb(200, 0, 0)'></div>\
                 <div style='height: 300px; background: rgb(240, 220, 0)'></div>\
                 <iframe scrolling='no' style='position: absolute; left: 40px; top: 100px; width: 200px; height: 90px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    // 1. Wheel over B outside inner container: B viewport does NOT scroll, full 80px bubbles to A.
    let direct = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            180.0,
            150.0,
            ScrollDelta::Pixels { x: 0.0, y: 80.0 },
        )],
        site_network(),
        Some(launcher.clone()),
    )
    .expect("scrolling=no direct bubble renders");
    assert_eq!(
        frame_pixel(&direct, 180, 70),
        [0, 180, 0, 255],
        "B viewport stayed at top (green, not magenta)"
    );
    assert_eq!(
        frame_pixel(&direct, 10, 170),
        [240, 220, 0, 255],
        "full 80px bubbled to A"
    );

    // 2. Wheel over inner container inside B: inner container consumes 40px, B viewport stays at 0,
    //    and remaining 40px bubbles to A.
    let inner = shell::headless::render_after_input_with(
        &a_url,
        Size::new(300, 200),
        1.0,
        true,
        &[InputEvent::wheel(
            80.0,
            130.0,
            ScrollDelta::Pixels { x: 0.0, y: 80.0 },
        )],
        site_network(),
        Some(launcher),
    )
    .expect("scrolling=no inner container wheel renders");
    assert_eq!(
        frame_pixel(&inner, 80, 100),
        [0, 210, 210, 255],
        "inner overflow:auto container inside scrolling=no OOPIF still scrolled to cyan"
    );
    assert_eq!(
        frame_pixel(&inner, 180, 100),
        [0, 180, 0, 255],
        "B viewport still did not scroll (remained green)"
    );
    assert_eq!(
        frame_pixel(&inner, 10, 180),
        [240, 220, 0, 255],
        "remaining 40px bubbled to A"
    );
    assert_eq!(
        frame_pixel(&inner, 10, 140),
        [200, 0, 0, 255],
        "A only scrolled 40px (not 80px)"
    );
}

#[test]
fn oopif_wheel_scrolling_no_bubbles_to_parent_in_process() {
    run_oopif_wheel_scrolling_no_bubbles_to_parent(in_process());
}

#[test]
fn oopif_wheel_scrolling_no_bubbles_to_parent_multi_process() {
    run_oopif_wheel_scrolling_no_bubbles_to_parent(multi_process());
}

/// Real `machopo --remote-debugging-pipe --headless`, a cross-site iframe in its own process:
/// CDP `Input.dispatchMouseEvent` (`mouseWheel`) inside OOPIF B scrolls B to
/// its bottom and bubbles the unconsumed delta to parent A.
#[test]
fn oopif_automation_pipe_wheel_and_bubble_multi_process() {
    use crate::automation_pipe::{Browser, pixel, png, renderer_pids};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; }</style>\
             <div style='height: 100px; background: rgb(0, 180, 0)'></div>\
             <div style='height: 60px; background: rgb(0, 210, 210)'></div>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");

    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; position: relative; }}</style>\
                 <div style='height: 400px; background: rgb(200, 0, 0)'></div>\
                 <div style='height: 800px; background: rgb(240, 220, 0)'></div>\
                 <iframe style='position: absolute; left: 40px; top: 200px; width: 200px; height: 100px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut browser = Browser::start_in(
        &[
            "--process-per-tab",
            "--host-resolver-rules=MAP *.test 127.0.0.1",
        ],
        &[],
        Stdio::null(),
    );
    let session = browser.attach();
    browser.navigate(&session, &a_url);

    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(
            Instant::now() < deadline,
            "OOPIF renders initial green frame"
        );
        if renderer_pids(&mut browser).len() >= 2 && !srv_b.requests().is_empty() {
            let shot = browser
                .call(
                    Some(&session),
                    "Page.captureScreenshot",
                    serde_json::json!({}),
                )
                .expect("initial screenshot");
            let ((width, _), pixels) = png(shot["data"].as_str().expect("base64 png"));
            if pixel(&pixels, width, 100, 250) == [0, 180, 0] {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Dispatch single 160px mouseWheel inside OOPIF B: B consumes 60px, bubbles 100px to A.
    browser
        .call(
            Some(&session),
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": "mouseWheel",
                "x": 100,
                "y": 250,
                "deltaX": 0,
                "deltaY": 160
            }),
        )
        .expect("mouseWheel");

    let shot = browser
        .call(
            Some(&session),
            "Page.captureScreenshot",
            serde_json::json!({}),
        )
        .expect("post-wheel screenshot");
    let ((width, _), pixels) = png(shot["data"].as_str().expect("base64 png"));
    assert_eq!(
        pixel(&pixels, width, 10, 350),
        [240, 220, 0],
        "A scrolled down into yellow band"
    );
    assert_eq!(
        pixel(&pixels, width, 10, 250),
        [200, 0, 0],
        "A only scrolled the 100px remainder (not the full 160px)"
    );
    assert_eq!(
        pixel(&pixels, width, 100, 170),
        [0, 210, 210],
        "OOPIF B scrolled to its cyan bottom"
    );
    assert!(browser.end().success());
}

/// Multi-process regression test for clicking the main page to navigate a
/// cross-process sibling iframe as soon as the first sibling commits (while
/// the second sibling's `SwapLocalToRemote` may still be in flight to the
/// parent renderer). The navigation must never be silently dropped as
/// `LocalLookup::Retired`.
#[test]
fn oopif_click_navigates_sibling_while_swap_in_flight_multi_process() {
    use gfx::PointF;
    use protocol::input::MouseButton;

    for iter in 0..10 {
        let srv = server(&[
            (
                "/one",
                Route::ok(
                    "text/html",
                    "<!doctype html><title>one</title><script>new Image().src = '/report?one=ok';</script>",
                ),
            ),
            (
                "/two",
                Route::ok("text/html", "<!doctype html><title>two-c</title>"),
            ),
            (
                "/two-b",
                Route::ok(
                    "text/html",
                    "<!doctype html><title>two-b</title><script>new Image().src = '/report?two=b';</script>",
                ),
            ),
            ("/report", Route::ok("image/png", "")),
        ]);
        let two_b_url = srv.url_for_host("b.test", "/two-b");
        let page = format!(
            "<!doctype html><title>top</title>\
             <iframe name=one src='{}'></iframe><iframe name=two src='{}'></iframe>\
             <script>\
               const two = document.querySelector('[name=two]');\
               document.addEventListener('click', () => {{ two.src = '{}'; }}, {{ once: true }});\
             </script>",
            srv.url_for_host("b.test", "/one"),
            srv.url_for_host("c.test", "/two"),
            two_b_url,
        );
        let top_srv = server(&[("/", Route::ok("text/html", page))]);

        let mut h = Harness::start(multi_process());
        h.view.navigate(&top_srv.url_for_host("a.test", "/"));
        // Intentionally wait only for `one` (not `two`) so clicking immediately
        // exercises the `SwapLocalToRemote` vs `BeginNavigation` race window.
        h.until(|_| srv.requests().iter().any(|r| r.target == "/report?one=ok"));

        let bounds = h.view.web_view_bounds(TabId(0)).expect("web view bounds");
        h.view
            .pointer_moved(PointF::new(bounds.x + 50.0, bounds.y + 220.0));
        h.view.mouse_input(MouseButton::Left, true);
        h.view.mouse_input(MouseButton::Left, false);

        h.until(|_| srv.requests().iter().any(|r| r.target == "/report?two=b"));
        // The page reports as it runs, which may be before the browser has
        // the renderer's word of its commit: the tree is read once it has.
        h.until(|view| {
            let tree = view.web_contents().frame_tree();
            tree.children(tree.root())
                .get(1)
                .is_some_and(|&child| tree.url(child) == Some(two_b_url.as_str()))
        });
        let root = h.view.web_contents().frame_tree().root();
        let children = h.view.web_contents().frame_tree().children(root);
        assert_eq!(children.len(), 2, "iter {iter}: both iframes remain live");
        assert_eq!(
            h.view.web_contents().frame_tree().url(children[1]),
            Some(two_b_url.as_str()),
            "iter {iter}: second iframe navigated to two-b"
        );
        h.shutdown();
    }
}

/// Interactive multi-process / in-process harness combining `BrowserView` with
/// an offscreen Viz `Display` so Viz generates live `AggregatedHitTestRegion`s
/// for cross-process click routing, keyboard routing, OS focus toggling, and
/// DevTools `Runtime.evaluate`.
struct OopifDisplayHarness {
    view: BrowserView,
    display: viz::Display<viz::WgpuRenderer>,
    viz_rx: Receiver<VizMsg>,
    host_rx: Receiver<(Option<TabId>, ContentsEvent)>,
    begin_frames: BeginFrameSource,
    clients: HashMap<protocol::viz::FrameSinkId, protocol::viz::BeginFrameObserver>,
    first_frames: std::collections::HashSet<protocol::viz::FrameSinkId>,
    frame_time: f64,
    next_state_id: u64,
    next_cdp_id: i64,
    devtools_answers: HashMap<i64, serde_json::Value>,
}

impl OopifDisplayHarness {
    fn start(launcher: RendererLauncher, size: Size) -> Self {
        use shell::browser_view::BROWSER_FRAME_SINK;
        use viz::{Display, GpuSharedImages, WgpuRenderer};

        let images = GpuSharedImages::new();
        let display = Display::new(
            WgpuRenderer::offscreen(size, images.clone()).expect("GPU adapter"),
            BROWSER_FRAME_SINK,
        );
        let (viz_tx, viz_rx) = unbounded::<VizMsg>();
        let (host_tx, host_rx) = unbounded();
        let partition =
            StoragePartition::new(&Profile::in_memory(), site_network()).expect("storage");
        let mut hosts = RenderProcessHosts::new();
        let mut factory = OopifTabs {
            launcher,
            flags: RendererFlags {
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
                parser_budget: Default::default(),
                new_content_rendering_delay: Duration::ZERO,
            },
            viz: viz_tx.clone(),
            host: host_tx,
            partition,
        };
        let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
        let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClipboard));
        view.set_tab_factory(Box::new(factory));
        view.resize(size, 1.0);
        view.contents_mut(TabId(0)).unwrap().devtools_attach("s1");
        Self {
            view,
            display,
            viz_rx,
            host_rx,
            begin_frames: BeginFrameSource::new(),
            clients: HashMap::new(),
            first_frames: std::collections::HashSet::new(),
            frame_time: 0.0,
            next_state_id: 1,
            next_cdp_id: 1,
            devtools_answers: HashMap::new(),
        }
    }

    fn pump_viz(&mut self) {
        use protocol::viz::CompositorFrameSinkMsg;

        while let Ok(msg) = self.viz_rx.try_recv() {
            if let VizMsg::FrameSink(sink, ref sink_msg) = msg {
                self.begin_frames.did_receive(sink, sink_msg);
            }
            match msg {
                VizMsg::RegisterFrameSinkId(sink, process, observer) => {
                    let bf = observer.clone();
                    self.display.add_frame_sink(sink, process);
                    self.begin_frames
                        .add_client(sink, Box::new(move |args| bf.on_begin_frame(args)));
                    self.clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    self.begin_frames.remove_client(sink);
                    self.clients.remove(&sink);
                    self.first_frames.remove(&sink);
                    for item in self.display.remove_frame_sink(sink) {
                        if let Some(client) = self.clients.get(&item.sink) {
                            if self.first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                }
                VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                    self.display.register_frame_sink_hierarchy(parent, child);
                }
                VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                    for item in self.display.unregister_frame_sink_hierarchy(parent, child) {
                        if let Some(client) = self.clients.get(&item.sink) {
                            if self.first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::CreateSharedImage {
                        mailbox,
                        size,
                        pixels,
                    },
                ) => {
                    self.display
                        .create_shared_image(sink, mailbox, size, &pixels);
                    self.display.flush_shared_images();
                    drop(pixels);
                    if let Some(client) = self.clients.get(&sink) {
                        client.on_pixels_returned(mailbox);
                    }
                }
                VizMsg::FrameSink(sink, CompositorFrameSinkMsg::DestroySharedImage { mailbox }) => {
                    self.display.destroy_shared_image(sink, mailbox);
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    },
                ) => {
                    for item in self
                        .display
                        .submit_compositor_frame(sink, local_surface_id, frame)
                    {
                        if let Some(client) = self.clients.get(&item.sink) {
                            if self.first_frames.insert(item.sink) {
                                client.on_first_frame();
                            }
                            client.on_frame_token(item.frame_token, item.local_surface_id);
                        }
                    }
                }
                _ => {}
            }
        }
        if self.begin_frames.wants_begin_frame() {
            self.begin_frames.issue(self.frame_time);
            self.frame_time += 1000.0 / 60.0;
        }
        if self.display.needs_draw()
            && self.display.draw_and_swap()
            && let Some(regions) = self.display.hit_test_regions()
        {
            self.view.set_hit_test_regions(Arc::clone(regions));
        }
    }

    fn drain_one(&mut self, timeout: Duration) -> Vec<(TabId, RendererHostMsg)> {
        self.pump_viz();
        if let Ok((tab, event)) = self.host_rx.recv_timeout(timeout) {
            let delivered = self.view.on_contents_event(tab, event);
            for (_, msg) in &delivered {
                if let RendererHostMsg::DevToolsMessage { session, message } = msg
                    && session == "s1"
                    && let Ok(val) = serde_json::from_str::<serde_json::Value>(message)
                    && let Some(id) = val.get("id").and_then(serde_json::Value::as_i64)
                {
                    self.devtools_answers.insert(id, val);
                }
            }
            delivered
        } else {
            Vec::new()
        }
    }

    fn wait_for(&mut self, mut pred: impl FnMut(&BrowserView) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !pred(&self.view) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for OopifDisplayHarness condition"
            );
            self.drain_one(Duration::from_millis(10));
        }
    }

    fn sync_visual_state(&mut self) {
        let state_id = self.next_state_id;
        self.next_state_id += 1;
        self.view
            .contents_mut(TabId(0))
            .unwrap()
            .request_visual_state(state_id);
        let deadline = Instant::now() + TIMEOUT;
        let mut ready = false;
        while !ready {
            assert!(Instant::now() < deadline, "visual state {state_id} settles");
            for (_, msg) in self.drain_one(Duration::from_millis(10)) {
                if let RendererHostMsg::VisualStateReady { request_id, .. } = msg
                    && request_id == state_id
                {
                    ready = true;
                }
            }
        }
        self.pump_viz();
    }

    fn click_tab(&mut self, x: f32, y: f32) {
        use gfx::PointF;
        use protocol::input::MouseButton;

        let bounds = self
            .view
            .web_view_bounds(TabId(0))
            .expect("web view bounds");
        self.view
            .pointer_moved(PointF::new(bounds.x + x, bounds.y + y));
        self.view.mouse_input(MouseButton::Left, true);
        self.view.mouse_input(MouseButton::Left, false);
        self.wait_for(|view| view.web_contents().input_in_flight() == 0);
    }

    fn type_text(&mut self, text: &str) {
        use protocol::input::{InputEvent, KeyboardEvent, Modifiers};

        for ch in text.chars() {
            let s = ch.to_string();
            let code = if ch.is_ascii_alphabetic() {
                format!("Key{}", ch.to_ascii_uppercase())
            } else {
                String::new()
            };
            let key_code = u16::try_from(ch as u32).unwrap_or(0);
            self.view
                .contents_mut(TabId(0))
                .unwrap()
                .forward_input_event(InputEvent::Key(KeyboardEvent {
                    down: true,
                    key: s.clone(),
                    code: code.clone(),
                    text: s,
                    location: 0,
                    key_code,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                    clipboard_token: None,
                    mac_shortcuts: cfg!(target_os = "macos"),
                }));
            self.view
                .contents_mut(TabId(0))
                .unwrap()
                .forward_input_event(InputEvent::Key(KeyboardEvent {
                    down: false,
                    key: ch.to_string(),
                    code,
                    text: String::new(),
                    location: 0,
                    key_code,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                    clipboard_token: None,
                    mac_shortcuts: cfg!(target_os = "macos"),
                }));
        }
        self.wait_for(|view| view.web_contents().input_in_flight() == 0);
    }

    fn press_tab(&mut self, shift: bool) {
        use shell::keyboard::KeyInput;
        use winit::keyboard::{Key, ModifiersState, NamedKey};

        self.view.set_modifiers(if shift {
            ModifiersState::SHIFT
        } else {
            ModifiersState::empty()
        });
        let down = KeyInput::press(Key::Named(NamedKey::Tab), None);
        let up = down.release();
        self.view.key(&down);
        self.view.key(&up);
        self.view.set_modifiers(ModifiersState::empty());
        // A focus traversal into another process holds no input: what is
        // typed next waits for it to land, as `Machopo.waitForInputHandled`
        // does.
        self.wait_for(|view| {
            view.web_contents().input_in_flight() == 0
                && !view.web_contents().focus_advance_pending()
        });
    }

    fn press_scroll_key(&mut self, key: &str, shift: bool) {
        use protocol::input::{InputEvent, KeyboardEvent, Modifiers};

        let modifiers = Modifiers {
            shift,
            ..Modifiers::NONE
        };
        let text = if key == " " {
            " ".to_owned()
        } else {
            String::new()
        };
        self.view
            .contents_mut(TabId(0))
            .unwrap()
            .forward_input_event(InputEvent::Key(KeyboardEvent {
                down: true,
                key: key.to_owned(),
                code: String::new(),
                text,
                location: 0,
                key_code: 0,
                repeat: false,
                modifiers,
                clipboard_token: None,
                mac_shortcuts: cfg!(target_os = "macos"),
            }));
        self.view
            .contents_mut(TabId(0))
            .unwrap()
            .forward_input_event(InputEvent::Key(KeyboardEvent {
                down: false,
                key: key.to_owned(),
                code: String::new(),
                text: String::new(),
                location: 0,
                key_code: 0,
                repeat: false,
                modifiers,
                clipboard_token: None,
                mac_shortcuts: cfg!(target_os = "macos"),
            }));
        self.wait_for(|view| view.web_contents().input_in_flight() == 0);
    }

    fn eval_main(&mut self, expr: &str) -> serde_json::Value {
        let id = self.next_cdp_id;
        self.next_cdp_id += 1;
        let msg = serde_json::json!({
            "id": id,
            "method": "Runtime.evaluate",
            "params": {
                "expression": expr,
                "returnByValue": true
            }
        })
        .to_string();
        let tab = self.view.web_contents().tab();
        self.view
            .contents_mut(tab)
            .unwrap()
            .devtools_message("s1", msg, false)
            .expect("the command is sent");
        let deadline = Instant::now() + TIMEOUT;
        while !self.devtools_answers.contains_key(&id) {
            assert!(Instant::now() < deadline, "CDP eval timed out: {expr}");
            self.drain_one(Duration::from_millis(10));
        }
        self.devtools_answers.remove(&id).unwrap()["result"]["result"]["value"].clone()
    }

    fn capture_rgba(&mut self) -> (u32, u32, Vec<u8>) {
        use protocol::viz::CopyOutputRequest;

        self.sync_visual_state();
        let (tx, rx) = unbounded();
        self.display
            .request_copy_of_output(CopyOutputRequest::new(move |copy| {
                let _ = tx.send(copy);
            }));
        assert!(self.display.draw_and_swap(), "display draws frame for copy");
        let copy = rx
            .recv_timeout(TIMEOUT)
            .expect("copy output result")
            .expect("offscreen copy succeeds");
        (copy.size.width, copy.size.height, copy.pixels)
    }

    fn shutdown(mut self) {
        self.view.shutdown();
    }
}

/// End-to-end OOPIF click focus, cross-process keyboard routing, parent `<input>`
/// `change`+`blur`, `activeElement`/`hasFocus()` invariants, `mousedown`
/// `preventDefault()` keeping focus in parent, `iframe.focus()`, and OS/tab
/// `set_window_focused(false/true)` event scoping.
fn run_oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus(
    launcher: RendererLauncher,
) {
    let srv_b = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><style>html,body{margin:0;width:100%;height:100%;}\
                 #inp{position:absolute;left:10px;top:10px;width:120px;height:30px;}\
                 #block{position:absolute;left:10px;top:60px;width:120px;height:30px;background:rgb(200,200,200);}</style>\
                 <input id=inp value=''>\
                 <div id=block>block</div>\
                 <script>\
                   const inp = document.getElementById('inp');\
                   inp.addEventListener('input', () => { fetch('/b-val?v=' + encodeURIComponent(inp.value) + '&hf=' + document.hasFocus()); });\
                   window.addEventListener('focus', () => { fetch('/ev?src=b&e=wfocus&hf=' + document.hasFocus()); });\
                   window.addEventListener('blur', () => { fetch('/ev?src=b&e=wblur&hf=' + document.hasFocus()); });\
                   document.getElementById('block').addEventListener('mousedown', e => { e.preventDefault(); fetch('/ev?src=b&e=prevented'); });\
                 </script>",
            ),
        ),
        ("/b-val", Route::ok("text/plain", "ok")),
        ("/ev", Route::ok("text/plain", "ok")),
    ]);
    let srv_c = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><style>html,body{margin:0;width:100%;height:100%;}</style>\
                 <input id=s value=''>\
                 <script>\
                   window.addEventListener('keydown', e => { fetch('/ev?src=c&e=key_' + e.key); });\
                   window.addEventListener('focus', () => { fetch('/ev?src=c&e=wfocus'); });\
                   window.addEventListener('blur', () => { fetch('/ev?src=c&e=wblur'); });\
                 </script>",
            ),
        ),
        ("/ev", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let c_url = srv_c.url_for_host("c.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html,body{{margin:0;position:relative;}}\
                 #p{{position:absolute;left:10px;top:10px;width:160px;height:30px;}}\
                 #fb{{position:absolute;left:10px;top:60px;width:160px;height:110px;border:0;}}\
                 #fc{{position:absolute;left:200px;top:60px;width:160px;height:110px;border:0;}}</style>\
                 <input id=p value=''>\
                 <iframe id=fb src='{b_url}'></iframe>\
                 <iframe id=fc src='{c_url}'></iframe>\
                 <script>\
                   window.events = [];\
                   const p = document.getElementById('p');\
                   p.addEventListener('change', () => window.events.push('p:change:' + p.value));\
                   p.addEventListener('blur', () => window.events.push('p:blur'));\
                   window.addEventListener('focus', () => window.events.push('a:wfocus'));\
                   window.addEventListener('blur', () => window.events.push('a:wblur'));\
                 </script>"
            ),
        ),
    )]);

    let mut h = OopifDisplayHarness::start(launcher, Size::new(500, 360));
    h.view.navigate(&srv_a.url_for_host("a.test", "/"));
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        let children = tree.children(tree.root());
        children.len() == 2
            && tree.url(children[0]) == Some(b_url.as_str())
            && tree.url(children[1]) == Some(c_url.as_str())
            && !tree.has_speculative(children[0])
            && !tree.has_speculative(children[1])
            && !view.web_contents().has_pending_subframe_loads()
    });
    h.sync_visual_state();

    let root = h.view.web_contents().frame_tree().root();
    let child_b = h.view.web_contents().frame_tree().children(root)[0];

    // 1. Click parent `<input id=p>` at (50, 25) and type "hi".
    h.click_tab(50.0, 25.0);
    h.type_text("hi");
    assert_eq!(h.eval_main("document.getElementById('p').value"), "hi");
    assert_eq!(h.eval_main("document.hasFocus()"), true);
    assert_eq!(h.view.web_contents().focused_frame(), root);

    // 2. Click OOPIF B's `<input id=inp>` at (10+50, 60+25) = (60, 85) and type "ok".
    h.click_tab(60.0, 85.0);
    h.wait_for(|view| view.web_contents().focused_frame() == child_b);
    h.type_text("ok");
    h.wait_for(|_| {
        srv_b
            .requests()
            .iter()
            .any(|r| r.target == "/b-val?v=ok&hf=true")
    });
    // Parent `<input id=p>` must have committed `change`, fired `blur`, and
    // moved `activeElement` to `iframe#fb` while keeping `document.hasFocus() === true`.
    assert_eq!(
        h.eval_main("window.events.join(',')"),
        "p:change:hi,p:blur,a:wblur"
    );
    assert_eq!(h.eval_main("document.activeElement.id"), "fb");
    assert_eq!(h.eval_main("document.hasFocus()"), true);
    assert!(
        srv_c
            .requests()
            .iter()
            .all(|r| !r.target.starts_with("/ev")),
        "sibling C must receive no keys or focus events: {:?}",
        srv_c.requests()
    );

    // 3. Toggle OS/tab focus while OOPIF B is focused: B fires wblur then wfocus,
    //    parent A and sibling C fire ZERO focus/blur events, while A.hasFocus() toggles.
    h.eval_main("window.events = []; 0");
    let b_blurs_before = srv_b
        .requests()
        .iter()
        .filter(|r| r.target.starts_with("/ev?src=b&e=wblur"))
        .count();
    let b_focuses_before = srv_b
        .requests()
        .iter()
        .filter(|r| r.target.starts_with("/ev?src=b&e=wfocus"))
        .count();

    h.view.set_window_focused(false);
    h.wait_for(|_| {
        srv_b
            .requests()
            .iter()
            .filter(|r| r.target.starts_with("/ev?src=b&e=wblur"))
            .count()
            > b_blurs_before
    });
    assert_eq!(h.eval_main("document.hasFocus()"), false);
    assert_eq!(
        h.eval_main("window.events.join(',')"),
        "",
        "parent A must not fire blur on OS blur while B is focused"
    );

    h.view.set_window_focused(true);
    h.wait_for(|_| {
        srv_b
            .requests()
            .iter()
            .filter(|r| r.target.starts_with("/ev?src=b&e=wfocus"))
            .count()
            > b_focuses_before
    });
    assert_eq!(h.eval_main("document.hasFocus()"), true);
    assert_eq!(
        h.eval_main("window.events.join(',')"),
        "",
        "parent A must not fire focus on OS focus while B is focused"
    );
    assert!(
        srv_c
            .requests()
            .iter()
            .all(|r| !r.target.starts_with("/ev")),
        "sibling C must not fire focus/blur on OS focus toggle"
    );

    // 4. Click back in parent `<input id=p>`, then click B's `mousedown`
    //    `preventDefault()` div at (10+50, 60+75) = (60, 135): focus MUST stay
    //    in parent A and typing "Z" goes to parent A.
    h.click_tab(50.0, 25.0);
    h.wait_for(|view| view.web_contents().focused_frame() == root);
    h.click_tab(60.0, 135.0);
    h.wait_for(|_| {
        srv_b
            .requests()
            .iter()
            .any(|r| r.target == "/ev?src=b&e=prevented")
    });
    assert_eq!(
        h.view.web_contents().focused_frame(),
        root,
        "preventDefault() on subframe mousedown must keep focus in parent"
    );
    h.type_text("Z");
    assert_eq!(h.eval_main("document.getElementById('p').value"), "hiZ");

    // 5. `iframe.focus()` from parent A moves focus back to OOPIF B.
    let b_focuses_before = srv_b
        .requests()
        .iter()
        .filter(|r| r.target.starts_with("/ev?src=b&e=wfocus"))
        .count();
    h.eval_main("document.getElementById('fb').focus(); 0");
    h.wait_for(|view| {
        view.web_contents().focused_frame() == child_b
            && srv_b
                .requests()
                .iter()
                .filter(|r| r.target.starts_with("/ev?src=b&e=wfocus"))
                .count()
                > b_focuses_before
    });
    assert_eq!(h.eval_main("document.activeElement.id"), "fb");

    h.shutdown();
}

#[test]
fn oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus_in_process() {
    run_oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus(in_process());
}

#[test]
fn oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus_multi_process() {
    run_oopif_focus_click_typing_blur_has_focus_prevent_default_and_os_focus(multi_process());
}

/// A-B-A dual local roots sharing Process A (`a.test -> b.test -> a.test/inner`):
/// clicking inner `A2` focuses only `A2` (`A` becomes `Remote(B)`, `B` becomes
/// `Remote(A2)`), typing goes exclusively to `A2`, and OS focus toggling fires
/// `blur`/`focus` ONLY on `A2` (never on outer `A`) while repainting cleanly.
#[test]
fn oopif_focus_a_b_a_dual_local_root_multi_process() {
    let srv_a2 = server(&[
        (
            "/inner",
            Route::ok(
                "text/html",
                "<!doctype html><style>html,body{margin:0;width:100%;height:100%;background:rgb(255,255,0);}\
                 #a2in{position:absolute;left:5px;top:5px;width:90px;height:28px;}</style>\
                 <input id=a2in value=''>\
                 <script>\
                   const inp = document.getElementById('a2in');\
                   inp.addEventListener('input', () => { fetch('/a2?v=' + encodeURIComponent(inp.value)); });\
                   window.addEventListener('blur', () => { fetch('/a2?e=wblur'); });\
                   window.addEventListener('focus', () => { fetch('/a2?e=wfocus'); });\
                 </script>",
            ),
        ),
        ("/a2", Route::ok("text/plain", "ok")),
    ]);
    let a2_url = srv_a2.url_for_host("a.test", "/inner");
    let srv_b = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><style>html,body{{margin:0;width:100%;height:100%;background:rgb(0,200,0);}}\
                     #fa2{{position:absolute;left:20px;top:20px;width:120px;height:60px;border:0;}}</style>\
                     <iframe id=fa2 src='{a2_url}'></iframe>\
                     <script>\
                       window.addEventListener('blur', () => {{ fetch('/b?e=wblur'); }});\
                       window.addEventListener('focus', () => {{ fetch('/b?e=wfocus'); }});\
                     </script>"
                ),
            ),
        ),
        ("/b", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html,body{{margin:0;position:relative;}}\
                 #a1in{{position:absolute;left:10px;top:10px;width:120px;height:28px;}}\
                 #fb{{position:absolute;left:20px;top:60px;width:180px;height:110px;border:0;}}</style>\
                 <input id=a1in value='outer'>\
                 <iframe id=fb src='{b_url}'></iframe>\
                 <script>\
                   window.outerEvents = [];\
                   window.addEventListener('blur', () => window.outerEvents.push('a1:wblur'));\
                   window.addEventListener('focus', () => window.outerEvents.push('a1:wfocus'));\
                 </script>"
            ),
        ),
    )]);

    let mut h = OopifDisplayHarness::start(multi_process(), Size::new(400, 320));
    h.view.navigate(&srv_a.url_for_host("a.test", "/"));
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        let b_nodes = tree.children(tree.root());
        b_nodes.len() == 1
            && tree.children(b_nodes[0]).len() == 1
            && tree.url(tree.children(b_nodes[0])[0]) == Some(a2_url.as_str())
            && !tree.has_speculative(b_nodes[0])
            && !tree.has_speculative(tree.children(b_nodes[0])[0])
            && !view.web_contents().has_pending_subframe_loads()
    });
    h.sync_visual_state();

    let root_a1 = h.view.web_contents().frame_tree().root();
    let node_b = h.view.web_contents().frame_tree().children(root_a1)[0];
    let node_a2 = h.view.web_contents().frame_tree().children(node_b)[0];
    assert_eq!(
        h.view.web_contents().frame_tree().renderer_id(root_a1),
        h.view.web_contents().frame_tree().renderer_id(node_a2),
        "A1 and A2 must share Process A"
    );

    // Click A1's input, then click A2's input at (20+20+30, 60+20+18) = (70, 98).
    h.click_tab(40.0, 20.0);
    h.click_tab(70.0, 98.0);
    h.wait_for(|view| view.web_contents().focused_frame() == node_a2);

    // Typing goes ONLY to A2, never to A1.
    h.type_text("aba");
    h.wait_for(|_| srv_a2.requests().iter().any(|r| r.target == "/a2?v=aba"));
    assert_eq!(
        h.eval_main("document.getElementById('a1in').value"),
        "outer"
    );
    assert_eq!(h.eval_main("document.activeElement.id"), "fb");
    assert_eq!(h.eval_main("document.hasFocus()"), true);

    // OS focus toggle: fires blur/focus ONLY on A2, NEVER on outer A1 (same process!) or middle B.
    h.eval_main("window.outerEvents = []; 0");
    let a2_blurs = srv_a2
        .requests()
        .iter()
        .filter(|r| r.target == "/a2?e=wblur")
        .count();
    let a2_focuses = srv_a2
        .requests()
        .iter()
        .filter(|r| r.target == "/a2?e=wfocus")
        .count();
    h.view.set_window_focused(false);
    h.wait_for(|_| {
        srv_a2
            .requests()
            .iter()
            .filter(|r| r.target == "/a2?e=wblur")
            .count()
            > a2_blurs
    });
    assert_eq!(h.eval_main("document.hasFocus()"), false);
    assert_eq!(h.eval_main("window.outerEvents.join(',')"), "");

    h.view.set_window_focused(true);
    h.wait_for(|_| {
        srv_a2
            .requests()
            .iter()
            .filter(|r| r.target == "/a2?e=wfocus")
            .count()
            > a2_focuses
    });
    assert_eq!(h.eval_main("document.hasFocus()"), true);
    assert_eq!(h.eval_main("window.outerEvents.join(',')"), "");
    assert!(
        srv_b.requests().iter().all(|r| !r.target.starts_with("/b")),
        "middle B must fire zero blur/focus events on OS focus toggle"
    );

    h.shutdown();
}

/// Real `machopo --remote-debugging-pipe --headless`, a cross-site iframe in its own process:
/// CDP `Input.dispatchMouseEvent` clicks an OOPIF `<input>` and
/// `Input.dispatchKeyEvent` types into it across real sandboxed renderer processes.
#[test]
fn oopif_automation_pipe_click_and_type_multi_process() {
    use crate::automation_pipe::{Browser, pixel, png, renderer_pids};

    let srv_b = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><style>html,body{margin:0;width:100%;height:100%;background:rgb(0,180,0);}\
                 #inp{position:absolute;left:10px;top:10px;width:120px;height:30px;}</style>\
                 <input id=inp value=''>\
                 <script>\
                   const inp = document.getElementById('inp');\
                   inp.addEventListener('input', () => {\
                     if (inp.value === 'hi') { document.body.style.background = 'rgb(0,0,220)'; fetch('/typed'); }\
                   });\
                 </script>",
            ),
        ),
        ("/typed", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html,body{{margin:0;background:rgb(200,0,0);}}</style>\
                 <iframe style='position:absolute;left:40px;top:40px;width:200px;height:120px;border:0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut browser = Browser::start_in(
        &[
            "--process-per-tab",
            "--host-resolver-rules=MAP *.test 127.0.0.1",
        ],
        &[],
        Stdio::null(),
    );
    let session = browser.attach();
    browser.navigate(&session, &a_url);

    let deadline = Instant::now() + TIMEOUT;
    loop {
        assert!(
            Instant::now() < deadline,
            "OOPIF renders initial green frame"
        );
        if renderer_pids(&mut browser).len() >= 2 && !srv_b.requests().is_empty() {
            let shot = browser
                .call(
                    Some(&session),
                    "Page.captureScreenshot",
                    serde_json::json!({}),
                )
                .expect("initial screenshot");
            let ((width, _), pixels) = png(shot["data"].as_str().expect("base64 png"));
            if pixel(&pixels, width, 160, 120) == [0, 180, 0] {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    // Click OOPIF's `<input id=inp>` at (40+50, 40+25) = (90, 65).
    browser
        .call(
            Some(&session),
            "Input.dispatchMouseEvent",
            serde_json::json!({
                "type": "mouseMoved",
                "x": 90,
                "y": 65
            }),
        )
        .expect("mouseMoved");
    for kind in ["mousePressed", "mouseReleased"] {
        browser
            .call(
                Some(&session),
                "Input.dispatchMouseEvent",
                serde_json::json!({
                    "type": kind,
                    "x": 90,
                    "y": 65,
                    "button": "left",
                    "clickCount": 1
                }),
            )
            .expect("mouse event");
    }

    // Type "hi" via CDP `Input.dispatchKeyEvent`.
    for (ch, code, vk) in [("h", "KeyH", 72), ("i", "KeyI", 73)] {
        browser
            .call(
                Some(&session),
                "Input.dispatchKeyEvent",
                serde_json::json!({
                    "type": "keyDown",
                    "key": ch,
                    "code": code,
                    "text": ch,
                    "windowsVirtualKeyCode": vk
                }),
            )
            .expect("keyDown");
        browser
            .call(
                Some(&session),
                "Input.dispatchKeyEvent",
                serde_json::json!({
                    "type": "keyUp",
                    "key": ch,
                    "code": code,
                    "windowsVirtualKeyCode": vk
                }),
            )
            .expect("keyUp");
    }

    let deadline = Instant::now() + TIMEOUT;
    while !srv_b.requests().iter().any(|r| r.target == "/typed") {
        assert!(
            Instant::now() < deadline,
            "OOPIF input must receive typed 'hi'"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    let shot = browser
        .call(
            Some(&session),
            "Page.captureScreenshot",
            serde_json::json!({}),
        )
        .expect("post-type screenshot");
    let ((width, _), pixels) = png(shot["data"].as_str().expect("base64 png"));
    assert_eq!(
        pixel(&pixels, width, 160, 120),
        [0, 0, 220],
        "OOPIF background turned blue after receiving typed text"
    );
    assert!(browser.end().success());
}

/// End-to-end cross-process Tab / Shift+Tab sequential focus traversal:
/// `Omnibox <-> A (tabindex=1 -> a1) <-> empty OOPIF (pass-through) <->
///  tabindex=-1 OOPIF (skipped) <-> B (b1) <-> A-B-A grandchild A2 (a2in) <->
///  B (b2) <-> A (a_last) <-> Omnibox`, plus typing once the `Tab` has
/// landed and skipping a crashed sad-frame OOPIF.
fn run_oopif_tab_traversal_omnibox_nested_empty_tabindex_crashed_and_a_b_a(
    launcher: RendererLauncher,
) {
    let srv_empty = server(&[("/", Route::ok("text/html", "<!doctype html><p>empty</p>"))]);
    let srv_neg = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><button id=neg>neg</button>\
             <script>document.getElementById('neg').addEventListener('focus', () => fetch('/neg-hit'));</script>",
            ),
        ),
        ("/neg-hit", Route::ok("text/plain", "ok")),
    ]);
    let srv_a2 = server(&[
        (
            "/inner",
            Route::ok(
                "text/html",
                "<!doctype html><style>html,body{margin:0;}</style>\
                 <input id=a2in value=''>\
                 <script>\
                   const el = document.getElementById('a2in');\
                   el.addEventListener('focus', () => fetch('/ev?t=a2focus'));\
                   el.addEventListener('input', () => fetch('/ev?t=a2val&v=' + encodeURIComponent(el.value)));\
                 </script>",
            ),
        ),
        ("/ev", Route::ok("text/plain", "ok")),
    ]);
    let a2_url = srv_a2.url_for_host("a.test", "/inner");
    let srv_b = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><style>html,body{{margin:0;}}iframe{{width:100px;height:40px;border:0;}}</style>\
                     <input id=b1 value=''>\
                     <iframe id=fa2 src='{a2_url}'></iframe>\
                     <button id=b2>b2</button>\
                     <script>\
                       const b1 = document.getElementById('b1');\
                       b1.addEventListener('focus', () => fetch('/ev?t=b1focus'));\
                       b1.addEventListener('input', () => fetch('/ev?t=b1val&v=' + encodeURIComponent(b1.value)));\
                       document.getElementById('b2').addEventListener('focus', () => fetch('/ev?t=b2focus'));\
                     </script>"
                ),
            ),
        ),
        ("/ev", Route::ok("text/plain", "ok")),
    ]);
    let empty_url = srv_empty.url_for_host("empty.test", "/");
    let neg_url = srv_neg.url_for_host("neg.test", "/");
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html,body{{margin:0;}}iframe{{width:160px;height:90px;border:0;}}</style>\
                 <button id=a1>a1</button>\
                 <iframe id=f_empty src='{empty_url}'></iframe>\
                 <iframe id=f_neg tabindex=-1 src='{neg_url}'></iframe>\
                 <iframe id=f_b src='{b_url}'></iframe>\
                 <button id=a_last>last</button>\
                 <button id=a_pos tabindex=1>pos</button>"
            ),
        ),
    )]);

    let mut h = OopifDisplayHarness::start(launcher, Size::new(500, 380));
    h.view.navigate(&srv_a.url_for_host("a.test", "/"));
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        let children = tree.children(tree.root());
        children.len() == 3
            && tree.url(children[0]) == Some(empty_url.as_str())
            && tree.url(children[1]) == Some(neg_url.as_str())
            && tree.url(children[2]) == Some(b_url.as_str())
            && !tree.has_speculative(children[0])
            && !tree.has_speculative(children[1])
            && !tree.has_speculative(children[2])
            && tree.children(children[2]).first().is_some_and(|&a2| {
                tree.url(a2) == Some(a2_url.as_str()) && !tree.has_speculative(a2)
            })
            && !view.web_contents().has_pending_subframe_loads()
    });
    h.sync_visual_state();

    let root = h.view.web_contents().frame_tree().root();
    let child_b = h.view.web_contents().frame_tree().children(root)[2];
    let child_a2 = h.view.web_contents().frame_tree().children(child_b)[0];

    // Start in Omnibox.
    h.view.run(shell::browser_view::Command::FocusLocation);
    assert!(h.view.omnibox().is_focused());

    // 1. Forward Tab: Omnibox -> a_pos (tabindex=1) -> a1 -> (skip empty + neg) -> b1 -> a2in -> b2 -> a_last -> Omnibox.
    h.press_tab(false);
    assert!(!h.view.omnibox().is_focused());
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_eq!(h.eval_main("document.activeElement.id"), "a_pos");

    h.press_tab(false);
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_eq!(h.eval_main("document.activeElement.id"), "a1");

    // Tab passes through empty OOPIF and skips tabindex=-1 OOPIF, landing on `b1` in B.
    // Type "hi" with no other wait: `press_tab` waited for the traversal to land in B.
    h.press_tab(false);
    assert_eq!(h.view.web_contents().focused_frame(), child_b);
    assert_eq!(h.eval_main("document.activeElement.id"), "f_b");
    h.type_text("hi");
    h.wait_for(|_| {
        srv_b
            .requests()
            .iter()
            .any(|r| r.target == "/ev?t=b1val&v=hi")
    });

    // Tab enters A-B-A grandchild A2 (`a2in`); immediately type "ok"!
    h.press_tab(false);
    assert_eq!(h.view.web_contents().focused_frame(), child_a2);
    h.type_text("ok");
    h.wait_for(|_| {
        srv_a2
            .requests()
            .iter()
            .any(|r| r.target == "/ev?t=a2val&v=ok")
    });

    // Tab exits A2 back to B's `b2`.
    let b2_before = srv_b
        .requests()
        .iter()
        .filter(|r| r.target == "/ev?t=b2focus")
        .count();
    h.press_tab(false);
    assert_eq!(h.view.web_contents().focused_frame(), child_b);
    h.wait_for(|_| {
        srv_b
            .requests()
            .iter()
            .filter(|r| r.target == "/ev?t=b2focus")
            .count()
            > b2_before
    });

    // Tab exits B back to A's `a_last`.
    h.press_tab(false);
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_eq!(h.eval_main("document.activeElement.id"), "a_last");

    // Tab exits A back to Omnibox!
    h.press_tab(false);
    h.wait_for(|view| view.omnibox().is_focused());
    assert!(h.view.omnibox().is_focused());

    // 2. Reverse Shift+Tab: Omnibox -> a_last -> b2 -> a2in -> b1 -> (skip neg + empty) -> a1 -> a_pos -> Omnibox.
    h.press_tab(true);
    assert!(!h.view.omnibox().is_focused());
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_eq!(h.eval_main("document.activeElement.id"), "a_last");

    h.press_tab(true);
    assert_eq!(h.view.web_contents().focused_frame(), child_b);

    h.press_tab(true);
    assert_eq!(h.view.web_contents().focused_frame(), child_a2);

    h.press_tab(true);
    assert_eq!(h.view.web_contents().focused_frame(), child_b);

    h.press_tab(true);
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_eq!(h.eval_main("document.activeElement.id"), "a1");

    h.press_tab(true);
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_eq!(h.eval_main("document.activeElement.id"), "a_pos");

    h.press_tab(true);
    h.wait_for(|view| view.omnibox().is_focused());

    assert!(
        srv_neg.requests().iter().all(|r| r.target != "/neg-hit"),
        "tabindex=-1 OOPIF must never be visited by Tab/Shift+Tab"
    );

    // 2b. With `a_last` disabled so OOPIF B is the trailing focusable subtree,
    //     Shift+Tab from Omnibox enters B directly, and Tab from B's last
    //     element bubbles through A's empty tail back to Omnibox.
    h.eval_main("document.getElementById('a_last').disabled = true; 0");
    h.press_tab(true);
    assert!(!h.view.omnibox().is_focused());
    assert_eq!(h.view.web_contents().focused_frame(), child_b);
    h.press_tab(false);
    h.wait_for(|view| view.omnibox().is_focused());
    assert!(h.view.omnibox().is_focused());
    h.eval_main("document.getElementById('a_last').disabled = false; 0");

    // 3. Crash OOPIF B while focus is on `a1`, then press Tab: skips crashed sad frame B -> `a_last`!
    h.press_tab(false); // a_pos
    h.press_tab(false); // a1
    assert_eq!(h.eval_main("document.activeElement.id"), "a1");
    let r_b = h
        .view
        .web_contents()
        .frame_tree()
        .renderer_id(child_b)
        .unwrap();
    h.view.update_contents(TabId(0), |contents, hosts| {
        contents.received_bad_message_from(
            hosts,
            r_b,
            browser::BadMessageReason::ProcessLockMismatch,
        );
    });
    assert!(h.view.web_contents().frame_tree().is_crashed(child_b));
    h.press_tab(false);
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_eq!(h.eval_main("document.activeElement.id"), "a_last");

    h.shutdown();
}

#[test]
fn oopif_tab_traversal_omnibox_nested_empty_tabindex_crashed_and_a_b_a_in_process() {
    run_oopif_tab_traversal_omnibox_nested_empty_tabindex_crashed_and_a_b_a(in_process());
}

#[test]
fn oopif_tab_traversal_omnibox_nested_empty_tabindex_crashed_and_a_b_a_multi_process() {
    run_oopif_tab_traversal_omnibox_nested_empty_tabindex_crashed_and_a_b_a(multi_process());
}

/// Tab from the Omnibox into a page with nothing to focus but in an empty
/// OOPIF: the traversal, handed into the OOPIF and back, is still the one
/// from the Omnibox, and doesn't give the focus back to it (Blink's
/// `AdvanceFocusInDocumentOrder` hands it to the browser only if it isn't
/// the initial focus); the next Tab, from the page, does.
#[test]
fn tab_from_the_omnibox_through_an_empty_oopif_stays_in_the_page() {
    let srv_empty = server(&[("/", Route::ok("text/html", "<!doctype html><p>empty</p>"))]);
    let empty_url = srv_empty.url_for_host("empty.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<!doctype html><p>a</p><iframe src='{empty_url}'></iframe>"),
        ),
    )]);
    let mut h = OopifDisplayHarness::start(multi_process(), Size::new(400, 300));
    h.view.navigate(&srv_a.url_for_host("a.test", "/"));
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(empty_url.as_str()) && !tree.has_speculative(child)
        }) && !view.web_contents().has_pending_subframe_loads()
    });
    h.sync_visual_state();

    h.view.run(shell::browser_view::Command::FocusLocation);
    assert!(h.view.omnibox().is_focused());
    h.press_tab(false);
    // A `TakeFocus` the traversal's end posted comes before this answer.
    h.eval_main("0");
    assert!(
        !h.view.omnibox().is_focused(),
        "the Omnibox's own traversal stays in the page"
    );
    h.press_tab(false);
    h.wait_for(|view| view.omnibox().is_focused());

    h.shutdown();
}

/// End-to-end 3-level cross-process keyboard scroll bubbling (`C -> B -> A`):
/// - unconsumed `ArrowDown` / `PageDown` / `Space` in short OOPIF C bubbles
///   through non-scrollable B to parent A, scrolling A's enclosing
///   `overflow: auto` container FIRST and then A's viewport once the container
///   hits bottom;
/// - ancestor documents never fire DOM `keydown` events;
/// - calling `e.preventDefault()` on `keydown` in C blocks bubbling completely.
fn run_oopif_keyboard_scroll_bubbling_three_level_container_and_prevent_default(
    launcher: RendererLauncher,
) {
    let srv_c = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><style>html,body{margin:0;width:100%;height:100%;}</style>\
                 <div id=c tabindex=0 style='width:80px;height:40px;'>c</div>\
                 <button id=tog style='position:absolute;left:0;top:45px;width:80px;height:30px;'>tog</button>\
                 <script>\
                   window.block = false;\
                   document.getElementById('tog').addEventListener('click', () => { window.block = true; fetch('/c-block'); });\
                   window.addEventListener('keydown', e => { if (window.block) { e.preventDefault(); fetch('/c-prevented'); } });\
                 </script>",
            ),
        ),
        ("/c-block", Route::ok("text/plain", "ok")),
        ("/c-prevented", Route::ok("text/plain", "ok")),
    ]);
    let c_url = srv_c.url_for_host("c.test", "/");
    let srv_b = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><style>html,body{{margin:0;width:100%;height:100%;overflow:hidden;}}</style>\
                     <iframe id=fc style='position:absolute;left:10px;top:10px;width:100px;height:90px;border:0;' src='{c_url}'></iframe>\
                     <script>window.addEventListener('keydown', () => fetch('/b-key'));</script>"
                ),
            ),
        ),
        ("/b-key", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html,body{{margin:0;}}\
                 #box{{position:absolute;left:10px;top:10px;width:200px;height:140px;overflow:auto;}}\
                 #fb{{display:block;width:140px;height:110px;border:0;}}</style>\
                 <div id=box>\
                   <iframe id=fb src='{b_url}'></iframe>\
                   <div style='height:120px'>container-tail</div>\
                 </div>\
                 <div style='height:1600px'>page-tail</div>\
                 <script>\
                   window.parentKeydowns = 0;\
                   window.addEventListener('keydown', () => {{ window.parentKeydowns++; }});\
                 </script>"
            ),
        ),
    )]);

    let mut h = OopifDisplayHarness::start(launcher, Size::new(400, 320));
    h.view.navigate(&srv_a.url_for_host("a.test", "/"));
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        let children = tree.children(tree.root());
        children.len() == 1
            && tree.url(children[0]) == Some(b_url.as_str())
            && !tree.has_speculative(children[0])
            && tree
                .children(children[0])
                .first()
                .is_some_and(|&c| tree.url(c) == Some(c_url.as_str()) && !tree.has_speculative(c))
            && !view.web_contents().has_pending_subframe_loads()
    });
    h.sync_visual_state();

    let root = h.view.web_contents().frame_tree().root();
    let child_b = h.view.web_contents().frame_tree().children(root)[0];
    let child_c = h.view.web_contents().frame_tree().children(child_b)[0];

    // 1. Click `#c` inside grandchild OOPIF C at (10+10+20, 10+10+20) = (40, 40).
    h.click_tab(40.0, 40.0);
    h.wait_for(|view| view.web_contents().focused_frame() == child_c);

    // 2. Press ArrowDown: C & B cannot scroll -> bubbles to A, scrolling enclosing `#box` FIRST!
    assert_eq!(h.eval_main("document.getElementById('box').scrollTop"), 0);
    assert_eq!(h.eval_main("window.scrollY"), 0);
    h.press_scroll_key("ArrowDown", false);
    let box_scroll_1 = h
        .eval_main("document.getElementById('box').scrollTop")
        .as_f64()
        .unwrap();
    assert!(
        box_scroll_1 > 0.0,
        "enclosing overflow:auto container must scroll first: {box_scroll_1}"
    );
    assert_eq!(
        h.eval_main("window.scrollY").as_f64().unwrap(),
        0.0,
        "parent viewport must not scroll while enclosing container still has room"
    );

    // 3. Press End (or PageDown repeatedly) to exhaust `#box`, then Space to scroll parent viewport!
    h.press_scroll_key("End", false);
    h.press_scroll_key(" ", false);
    let win_scroll_1 = h.eval_main("window.scrollY").as_f64().unwrap();
    assert!(
        win_scroll_1 > 0.0,
        "once enclosing container is at bottom, bubbled Space must scroll parent viewport: {win_scroll_1}"
    );

    // Neither A nor B may ever fire DOM `keydown` from bubbled keyboard scroll!
    assert_eq!(h.eval_main("window.parentKeydowns"), 0);
    assert!(
        srv_b.requests().iter().all(|r| r.target != "/b-key"),
        "intermediate ancestor B must not receive DOM keydown on bubbled scroll"
    );

    // 4. Enable `preventDefault()` on `keydown` in C, then press Space: must NOT scroll A!
    //    First scroll parent back to top so C's button `#tog` is back at (40, 75).
    h.eval_main("window.scrollTo(0, 0); document.getElementById('box').scrollTop = 0; 0");
    h.sync_visual_state();
    h.click_tab(40.0, 75.0);
    h.wait_for(|_| srv_c.requests().iter().any(|r| r.target == "/c-block"));
    let y_before = h.eval_main("window.scrollY").as_f64().unwrap();
    let box_before = h
        .eval_main("document.getElementById('box').scrollTop")
        .as_f64()
        .unwrap();
    h.press_scroll_key("ArrowDown", false);
    h.wait_for(|_| srv_c.requests().iter().any(|r| r.target == "/c-prevented"));
    assert_eq!(h.eval_main("window.scrollY").as_f64().unwrap(), y_before);
    assert_eq!(
        h.eval_main("document.getElementById('box').scrollTop")
            .as_f64()
            .unwrap(),
        box_before
    );

    h.shutdown();
}

#[test]
fn oopif_keyboard_scroll_bubbling_three_level_container_and_prevent_default_in_process() {
    run_oopif_keyboard_scroll_bubbling_three_level_container_and_prevent_default(in_process());
}

#[test]
fn oopif_keyboard_scroll_bubbling_three_level_container_and_prevent_default_multi_process() {
    run_oopif_keyboard_scroll_bubbling_three_level_container_and_prevent_default(multi_process());
}

/// Counts pixels in tab-relative CSS rectangle `(x0..x1, y0..y1)` matching `pred`.
fn count_tab_pixels(
    rgba: &[u8],
    img_width: u32,
    web_bounds: gfx::RectF,
    rect: (u32, u32, u32, u32),
    pred: impl Fn([u8; 4]) -> bool,
) -> usize {
    let ox = web_bounds.x as u32;
    let oy = web_bounds.y as u32;
    let (x0, y0, x1, y1) = rect;
    let mut count = 0;
    for y in (oy + y0)..(oy + y1) {
        for x in (ox + x0)..(ox + x1) {
            let idx = ((y * img_width + x) * 4) as usize;
            let px = [rgba[idx], rgba[idx + 1], rgba[idx + 2], rgba[idx + 3]];
            if pred(px) {
                count += 1;
            }
        }
    }
    count
}

fn is_active_selection_blue([r, g, b, _]: [u8; 4]) -> bool {
    // `SystemColors::DEFAULT.highlight` (`rgba(0, 65, 198, 204)`) over white -> ~(51, 103, 209).
    b > 170 && b > r.saturating_add(100) && g < 140
}

fn is_inactive_selection_gray([r, g, b, _]: [u8; 4]) -> bool {
    // `SystemColors::DEFAULT.inactive_highlight` -> `rgb(200, 200, 200)`.
    (190..=210).contains(&r) && (190..=210).contains(&g) && (190..=210).contains(&b)
}

fn is_magenta_caret([r, g, b, _]: [u8; 4]) -> bool {
    // `<input>` styled with `caret-color: rgb(255, 0, 255)` over white.
    r > 200 && g < 40 && b > 200
}

/// End-to-end visual (pixel) verification of Blink's `FrameIsFocusedAndActive`
/// selection colors and single-caret invariant across `A -> B -> A` (two local
/// roots in the same process separated by a cross-site OOPIF):
/// 1. Only the currently focused frame paints active-blue document selection;
///    all other frames (including same-process ancestor `A` when grandchild `A2`
///    is focused) preserve their DOM `Selection` and paint inactive gray.
/// 2. OS window focus loss turns every frame's selection inactive gray; refocus
///    restores active blue ONLY in the focused frame.
/// 3. At most one caret is ever painted across `A`, `B`, and `A2`; focusing
///    another frame, the Omnibox, or navigating away removes the old caret.
fn run_oopif_selection_active_inactive_and_single_caret_across_a_b_a(launcher: RendererLauncher) {
    let make_row_html = |prefix: &str, text: &str, child_iframe: &str| {
        format!(
            "<!doctype html><style>\
             html, body {{ margin: 0; padding: 0; background: white; overflow: hidden; }}\
             button {{ position: absolute; left: 0; top: 10px; width: 70px; height: 36px; }}\
             p {{ position: absolute; left: 80px; top: 10px; width: 190px; height: 40px; margin: 0; \
                  font-size: 24px; line-height: 36px; background: white; color: black; }}\
             input {{ position: absolute; left: 280px; top: 10px; width: 160px; height: 40px; \
                      font-size: 24px; padding: 0 4px; border: 0; outline: none; \
                      background: white; color: black; caret-color: rgb(255, 0, 255); }}\
             </style>\
             <button id='{prefix}_btn'>{prefix}</button>\
             <p id='{prefix}_sel'>{text}</p>\
             <input id='{prefix}_inp' value=''>\
             {child_iframe}\
             <script>\
               const r = document.createRange();\
               r.selectNodeContents(document.getElementById('{prefix}_sel'));\
               const s = window.getSelection();\
               s.removeAllRanges();\
               s.addRange(r);\
             </script>"
        )
    };

    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html,body{margin:0;background:white;}</style><p>c</p>",
        ),
    )]);
    let c_url = srv_c.url_for_host("c.test", "/");

    let srv_a2 = server(&[(
        "/sub",
        Route::ok("text/html", make_row_html("a2", "MMMM", "")),
    )]);
    let a2_url = srv_a2.url_for_host("a.test", "/sub");

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            make_row_html(
                "b",
                "MMMM",
                &format!(
                    "<iframe id='fa2' style='position:absolute;left:0;top:70px;width:540px;height:180px;border:0' src='{a2_url}'></iframe>"
                ),
            ),
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");

    // Shift A's row right by 10px (`left: 10px`) via an inner wrapper so all three
    // rows align vertically with the `left: 10px` iframe column.
    let a_html = format!(
        "<!doctype html><style>\
         html, body {{ margin: 0; padding: 0; background: white; overflow: hidden; }}\
         #a_btn {{ position: absolute; left: 10px; top: 10px; width: 70px; height: 36px; }}\
         #a_sel {{ position: absolute; left: 90px; top: 10px; width: 190px; height: 40px; margin: 0; \
                   font-size: 24px; line-height: 36px; background: white; color: black; }}\
         #a_inp {{ position: absolute; left: 290px; top: 10px; width: 160px; height: 40px; \
                   font-size: 24px; padding: 0 4px; border: 0; outline: none; \
                   background: white; color: black; caret-color: rgb(255, 0, 255); }}\
         #fb {{ position: absolute; left: 10px; top: 70px; width: 560px; height: 290px; border: 0; }}\
         </style>\
         <button id='a_btn'>a</button>\
         <p id='a_sel'>MMMM</p>\
         <input id='a_inp' value=''>\
         <iframe id='fb' src='{b_url}'></iframe>\
         <script>\
           const r = document.createRange();\
           r.selectNodeContents(document.getElementById('a_sel'));\
           const s = window.getSelection();\
           s.removeAllRanges();\
           s.addRange(r);\
         </script>"
    );
    let srv_a = server(&[("/", Route::ok("text/html", a_html))]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let mut h = OopifDisplayHarness::start(launcher, Size::new(600, 480));
    h.view.navigate(&a_url);
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        let children = tree.children(tree.root());
        children.len() == 1
            && tree.url(children[0]) == Some(b_url.as_str())
            && !tree.has_speculative(children[0])
            && tree.children(children[0]).first().is_some_and(|&a2| {
                tree.url(a2) == Some(a2_url.as_str()) && !tree.has_speculative(a2)
            })
            && !view.web_contents().has_pending_subframe_loads()
    });
    let root = h.view.web_contents().frame_tree().root();
    let child_b = h.view.web_contents().frame_tree().children(root)[0];
    let child_a2 = h.view.web_contents().frame_tree().children(child_b)[0];
    assert_eq!(
        h.view.web_contents().frame_tree().renderer_id(root),
        h.view.web_contents().frame_tree().renderer_id(child_a2),
        "A and A2 must share a renderer process (A-B-A)"
    );
    assert_ne!(
        h.view.web_contents().frame_tree().renderer_id(root),
        h.view.web_contents().frame_tree().renderer_id(child_b),
        "B must run in a distinct renderer process"
    );

    let bounds = h.view.web_view_bounds(TabId(0)).expect("web view bounds");
    let sel_a = (90, 10, 280, 50);
    let sel_b = (90, 80, 280, 120);
    let sel_a2 = (90, 150, 280, 190);
    let inp_a = (290, 10, 450, 50);
    let inp_b = (290, 80, 450, 120);
    let inp_a2 = (290, 150, 450, 190);

    let assert_selection_states = |h: &mut OopifDisplayHarness, active: Option<&str>, ctx: &str| {
        let (w, _, rgba) = h.capture_rgba();
        for (name, rect) in [("A", sel_a), ("B", sel_b), ("A2", sel_a2)] {
            let blue = count_tab_pixels(&rgba, w, bounds, rect, is_active_selection_blue);
            let gray = count_tab_pixels(&rgba, w, bounds, rect, is_inactive_selection_gray);
            if active == Some(name) {
                assert!(
                    blue > 50,
                    "{ctx}: expected {name} to paint active blue selection (blue={blue}, gray={gray})"
                );
                assert_eq!(
                    gray, 0,
                    "{ctx}: expected {name} not to paint inactive gray selection"
                );
            } else {
                assert_eq!(
                    blue, 0,
                    "{ctx}: expected {name} not to paint active blue selection (blue={blue}, gray={gray})"
                );
                assert!(
                    gray > 50,
                    "{ctx}: expected {name} to preserve inactive gray selection (blue={blue}, gray={gray})"
                );
            }
        }
    };

    let assert_caret_owner = |h: &mut OopifDisplayHarness, owner: Option<&str>, ctx: &str| {
        let (w, _, rgba) = h.capture_rgba();
        for (name, rect) in [("A", inp_a), ("B", inp_b), ("A2", inp_a2)] {
            let caret = count_tab_pixels(&rgba, w, bounds, rect, is_magenta_caret);
            if owner == Some(name) {
                assert!(
                    caret >= 8,
                    "{ctx}: expected {name} to paint magenta caret (caret={caret})"
                );
            } else {
                assert_eq!(
                    caret, 0,
                    "{ctx}: expected {name} to paint NO caret (caret={caret})"
                );
            }
        }
    };

    h.sync_visual_state();

    // 1. Part 1: Document selection active/inactive transitions across A -> B -> A2 -> OS blur/focus.
    h.click_tab(45.0, 28.0); // Focus A's button
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_selection_states(&mut h, Some("A"), "A focused");

    h.click_tab(45.0, 98.0); // Focus B's button
    assert_eq!(h.view.web_contents().focused_frame(), child_b);
    assert_eq!(
        h.eval_main("window.getSelection().toString()"),
        "MMMM",
        "DOM Selection in A must be preserved when focus moves to B"
    );
    assert_selection_states(&mut h, Some("B"), "B focused");

    h.click_tab(45.0, 168.0); // Focus A2's button (same process as A!)
    assert_eq!(h.view.web_contents().focused_frame(), child_a2);
    assert_eq!(
        h.eval_main("window.getSelection().toString()"),
        "MMMM",
        "DOM Selection in A must remain preserved when grandchild A2 focuses"
    );
    assert_selection_states(&mut h, Some("A2"), "A2 focused (A-B-A)");

    // OS window focus loss turns ALL selections inactive gray.
    h.view.set_window_focused(false);
    assert_selection_states(&mut h, None, "OS window unfocused");

    // OS window refocus restores active blue ONLY in A2.
    h.view.set_window_focused(true);
    assert_selection_states(&mut h, Some("A2"), "OS window refocused");

    // 2. Part 2: Single caret invariant across A -> B -> A2 -> Omnibox -> navigation cleanup.
    h.click_tab(320.0, 28.0); // Focus A's input
    assert_eq!(h.view.web_contents().focused_frame(), root);
    assert_caret_owner(&mut h, Some("A"), "caret in A");

    h.click_tab(320.0, 98.0); // Focus B's input
    assert_eq!(h.view.web_contents().focused_frame(), child_b);
    assert_caret_owner(&mut h, Some("B"), "caret in B");

    h.click_tab(320.0, 168.0); // Focus A2's input (A-B-A same process!)
    assert_eq!(h.view.web_contents().focused_frame(), child_a2);
    assert_caret_owner(&mut h, Some("A2"), "caret in A2 (A-B-A)");

    // Focusing the Omnibox hides the caret in every frame.
    h.view.run(shell::browser_view::Command::FocusLocation);
    assert!(h.view.omnibox().is_focused());
    assert_caret_owner(&mut h, None, "Omnibox focused");

    // Clicking back into A2 restores A2's caret only.
    h.click_tab(320.0, 168.0);
    assert!(!h.view.omnibox().is_focused());
    assert_eq!(h.view.web_contents().focused_frame(), child_a2);
    assert_caret_owner(&mut h, Some("A2"), "caret restored in A2");

    // Navigating B (containing A2) away clears A2's caret cleanly without lingering pixels.
    h.eval_main(&format!("document.getElementById('fb').src = '{c_url}'; 0"));
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        tree.url(child_b) == Some(c_url.as_str())
            && !tree.has_speculative(child_b)
            && !view.web_contents().has_pending_subframe_loads()
    });
    assert_caret_owner(&mut h, None, "after B navigated away");

    h.shutdown();
}

#[test]
fn oopif_selection_active_inactive_and_single_caret_across_a_b_a_in_process() {
    run_oopif_selection_active_inactive_and_single_caret_across_a_b_a(in_process());
}

#[test]
fn oopif_selection_active_inactive_and_single_caret_across_a_b_a_multi_process() {
    run_oopif_selection_active_inactive_and_single_caret_across_a_b_a(multi_process());
}

/// A page's script that reports `expression`'s value once `ready` holds,
/// polled (a frame of another process arrives when the browser says so):
/// a request to `/report?<who>=<value>`, or `<who>=timeout:<value>` if
/// `ready` never held.
fn report_when(who: &str, ready: &str, expression: &str) -> String {
    format!(
        "<script>(() => {{ let tries = 0; const poll = () => {{ \
         let ready = false; try {{ ready = !!({ready}); }} catch (e) {{}} \
         if (!ready && ++tries < 1000) {{ setTimeout(poll, 10); return; }} \
         let value; try {{ value = String({expression}); }} catch (e) {{ value = 'threw ' + e.name; }} \
         new Image().src = '/report?{who}=' + encodeURIComponent((ready ? '' : 'timeout:') + value); \
         }}; poll(); }})()</script>"
    )
}

/// `name` thrown reading `expression`, or `read`.
fn refused(expression: &str) -> String {
    format!("(() => {{ try {{ {expression}; return 'read' }} catch (e) {{ return e.name }} }})()")
}

/// A page of `a.test` with three frames, of `b.test`, `c.test` and
/// `b.test` again: each frame's script reaches the others through its
/// parent's window, those of its own process as any window and those of
/// another through the cross-origin members alone, in the tree's order and
/// by their names; and the page reaches its frames, each window the one it
/// held before the frame's document went to another process.
fn run_oopif_remote_windows(launcher: RendererLauncher) {
    let one = format!(
        "<!doctype html><title>one</title>{}",
        report_when(
            "one",
            "parent.length === 3 && parent[2].document.readyState === 'complete' \
             && parent[2].document.title === 'three'",
            &format!(
                "[parent !== window, top === parent, parent.length, parent[0] === window, \
                 parent.one === window, parent[1].parent === parent, parent.two === parent[1], \
                 parent[1].top === top, parent[1].length, {}, parent[2] === parent.three, \
                 parent[2].document.title, {}, typeof parent.postMessage, parent.closed]",
                refused("parent[1].document"),
                refused("parent.document"),
            ),
        )
    );
    let two = format!(
        "<!doctype html><title>two</title>{}",
        report_when(
            "two",
            "parent.length === 3",
            &format!(
                "[top === parent, parent.length, parent[1] === window, parent.two === window, \
                 parent[0] !== parent[2], parent[0].parent === parent, parent.one === parent[0], \
                 parent.three === parent[2], {}, {}]",
                refused("parent[0].document"),
                refused("parent[2].document"),
            ),
        )
    );
    let three = format!(
        "<!doctype html><title>three</title>{}",
        report_when(
            "three",
            "parent.length === 3 && parent[0].document.title === 'one'",
            "[parent[2] === window, parent.three === window, parent[0].document.title, \
             parent[0].parent === parent]",
        )
    );
    let srv = server(&[
        ("/one", Route::ok("text/html", one)),
        ("/two", Route::ok("text/html", two)),
        ("/three", Route::ok("text/html", three)),
        ("/report", Route::ok("image/png", "")),
    ]);
    let page = format!(
        "<!doctype html><title>top</title>\
         <iframe name=one src='{}'></iframe><iframe name=two src='{}'></iframe>\
         <iframe name=three src='{}'></iframe>\
         <script>const frame = [...document.querySelectorAll('iframe')]; \
         const before = frame.map(f => f.contentWindow);</script>{}",
        srv.url_for_host("b.test", "/one"),
        srv.url_for_host("c.test", "/two"),
        srv.url_for_host("b.test", "/three"),
        report_when(
            "top",
            // Each frame's document is of another process: none is read.
            &format!(
                "frame.every(f => f.contentDocument === null) && {} === 'SecurityError' \
                 && {} === 'SecurityError' && {} === 'SecurityError'",
                refused("frames[0].document"),
                refused("frames[1].document"),
                refused("frames[2].document"),
            ),
            "[length, frame.every((f, i) => f.contentWindow === before[i]), \
             frame.every((f, i) => frames[i] === before[i]), window.one === before[0], \
             window.two === before[1], window.three === before[2], \
             before.every(w => w.parent === window && w.top === window), \
             before.map(w => w.closed).join('/'), before.map(w => w.length).join('/')]",
        ),
    );
    let top_srv = server(&[
        ("/", Route::ok("text/html", page)),
        ("/report", Route::ok("image/png", "")),
    ]);

    let mut h = Harness::start(launcher);
    h.view.navigate(&top_srv.url_for_host("a.test", "/"));
    let reports = |srv: &TestServer| -> Vec<String> {
        srv.requests()
            .into_iter()
            .filter_map(|request| request.target.strip_prefix("/report?").map(str::to_owned))
            .collect()
    };
    h.until(|_| reports(&srv).len() == 3 && reports(&top_srv).len() == 1);
    let mut frames = reports(&srv);
    frames.sort();
    assert_eq!(
        frames,
        [
            "one=true%2Ctrue%2C3%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2C0%2CSecurityError%2Ctrue\
             %2Cthree%2CSecurityError%2Cfunction%2Cfalse",
            "three=true%2Ctrue%2Cone%2Ctrue",
            "two=true%2C3%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2CSecurityError%2CSecurityError",
        ]
    );
    assert_eq!(
        reports(&top_srv),
        ["top=3%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2Ctrue%2Cfalse%2Ffalse%2Ffalse%2C0%2F0%2F0"]
    );
    h.shutdown();
}

#[test]
fn oopif_remote_windows_in_process() {
    run_oopif_remote_windows(in_process());
}

#[test]
fn oopif_remote_windows_multi_process() {
    run_oopif_remote_windows(multi_process());
}

/// A frame's document goes from a process of its own to its sibling's, and
/// then its iframe is removed: the window the sibling held of it is the same
/// object throughout, first reached through the cross-origin members alone,
/// then its own process's, then closed. The sibling tells the page to move
/// on by making a frame of its own, which the page counts through the
/// sibling's remote window (`frames[0].length`: the frames can't message it
/// yet), so the page's renderer has a proxy of a frame made later too.
/// The page moves the frame only once the frame's first document is of
/// another process here too (`contentDocument` is null): a navigation asked
/// of a frame whose document was swapped out meanwhile is dropped, as in
/// Chromium (only an active document starts one), and the sibling has a
/// proxy of the frame from before it commits anywhere.
fn run_oopif_remote_window_comes_to_its_siblings_process(launcher: RendererLauncher) {
    let step = |who: &str, ready: &str, expression: &str, then: &str| {
        format!(
            "const {who} = (tries = 0) => {{ let ready = false; \
             try {{ ready = !!({ready}); }} catch (e) {{}} \
             if (!ready && tries < 1000) {{ setTimeout({who}, 10, tries + 1); return; }} \
             let value; try {{ value = String({expression}); }} catch (e) {{ value = 'threw ' + e.name; }} \
             new Image().src = '/report?{who}=' + encodeURIComponent((ready ? '' : 'timeout:') + value); \
             {then} }};"
        )
    };
    let signal = "document.body.appendChild(document.createElement('iframe'));";
    let one = format!(
        "<!doctype html><title>one</title><body><script>let held; {}{}{} held_();</script>",
        step(
            "held_",
            &format!(
                "parent.length === 2 && {} === 'SecurityError'",
                refused("parent[1].document")
            ),
            "(held = parent[1], [held === parent.two, held.closed])",
            &format!("{signal} moved();"),
        ),
        step(
            "moved",
            "held.document.title === 'two-b' && held.document.readyState === 'complete'",
            "[held === parent[1], held === parent.two, parent.length, held.parent === parent, \
             held.top === top, held.closed]",
            &format!("{signal} dropped();"),
        ),
        step(
            "dropped",
            "parent.length === 1",
            &format!(
                "[held.closed, held.parent === null, parent[0] === window, {}]",
                refused("parent.two")
            ),
            "",
        ),
    );
    let srv = server(&[
        ("/one", Route::ok("text/html", one)),
        (
            "/two",
            Route::ok("text/html", "<!doctype html><title>two-c</title>"),
        ),
        (
            "/two-b",
            Route::ok("text/html", "<!doctype html><title>two-b</title>"),
        ),
        ("/report", Route::ok("image/png", "")),
    ]);
    let page = format!(
        "<!doctype html><title>top</title>\
         <iframe name=one src='{}'></iframe><iframe name=two src='{}'></iframe>\
         <script>const two = document.querySelector('[name=two]'); \
         const when = (count, act) => {{ let ready = false; \
         try {{ ready = frames[0].length === count; }} catch (e) {{}} \
         if (ready) act(); else setTimeout(when, 10, count, act); }}; \
         when(1, () => {{ two.src = '{}'; when(2, () => two.remove()); }});</script>",
        srv.url_for_host("b.test", "/one"),
        srv.url_for_host("c.test", "/two"),
        srv.url_for_host("b.test", "/two-b"),
    );
    let top_srv = server(&[("/", Route::ok("text/html", page))]);

    let mut h = Harness::start(launcher);
    h.view.navigate(&top_srv.url_for_host("a.test", "/"));
    let report = |name: &str| -> Option<String> {
        srv.requests().into_iter().find_map(|request| {
            request
                .target
                .strip_prefix(&format!("/report?{name}="))
                .map(str::to_owned)
        })
    };
    h.until(|_| report("dropped").is_some());
    assert_eq!(report("held_").as_deref(), Some("true%2Cfalse"));
    assert_eq!(
        report("moved").as_deref(),
        Some("true%2Ctrue%2C2%2Ctrue%2Ctrue%2Cfalse")
    );
    assert_eq!(
        report("dropped").as_deref(),
        Some("true%2Ctrue%2Ctrue%2CSecurityError")
    );
    h.shutdown();
}

#[test]
fn oopif_remote_window_comes_to_its_siblings_process_in_process() {
    run_oopif_remote_window_comes_to_its_siblings_process(in_process());
}

#[test]
fn oopif_remote_window_comes_to_its_siblings_process_multi_process() {
    run_oopif_remote_window_comes_to_its_siblings_process(multi_process());
}

/// A page's `load` waits for its frames of other processes, and each such
/// frame's `<iframe>` fires `load` before it: a frame with a slow script and
/// a frame of a third process inside, a frame whose load fails (an error
/// page is a load), and a frame of the page's own process among them. The
/// frame in the middle waits for its own in the same way.
fn run_oopif_load_is_relayed(launcher: RendererLauncher) {
    let gone = net::test_server::refused_port();
    let report_load = |who: &str, frames: &str| {
        format!(
            "<script>const log = []; \
             for (const f of document.querySelectorAll('iframe')) \
             f.addEventListener('load', () => log.push('iframe ' + f.name)); \
             addEventListener('load', () => {{ log.push('window'); \
             new Image().src = '/report?{who}=' + encodeURIComponent(\
             log.join() + ';' + document.readyState + ';' + {frames}); }});</script>"
        )
    };
    let inner_srv = server(&[(
        "/inner",
        Route::ok("text/html", "<!doctype html><title>inner</title>")
            .with_delay(Duration::from_millis(200)),
    )]);
    let middle = format!(
        "<!doctype html><title>middle</title><iframe name=inner src='{}'></iframe>\
         <script async src='/slow.js'></script>{}",
        inner_srv.url_for_host("c.test", "/inner"),
        report_load("middle", "window.slow"),
    );
    let srv = server(&[
        ("/middle", Route::ok("text/html", middle)),
        (
            "/slow.js",
            Route::ok("application/javascript", "window.slow = 'slow ran';")
                .with_delay(Duration::from_millis(250)),
        ),
        ("/report", Route::ok("image/png", "")),
    ]);
    let page = format!(
        "<!doctype html><title>top</title>\
         <iframe name=middle src='{}'></iframe>\
         <iframe name=failed src='http://d.test:{}/'></iframe>\
         <iframe name=own src='/own'></iframe>{}",
        srv.url_for_host("b.test", "/middle"),
        gone.port(),
        report_load("top", "frames.length"),
    );
    let top_srv = server(&[
        ("/", Route::ok("text/html", page)),
        (
            "/own",
            Route::ok("text/html", "<!doctype html><title>own</title>"),
        ),
        ("/report", Route::ok("image/png", "")),
    ]);

    let mut h = Harness::start(launcher);
    h.view.navigate(&top_srv.url_for_host("a.test", "/"));
    let reports = |srv: &TestServer| -> Vec<String> {
        srv.requests()
            .into_iter()
            .filter_map(|request| request.target.strip_prefix("/report?").map(str::to_owned))
            .collect()
    };
    // Both reports: the frame's is made first, by another process, to
    // another server, and may reach it after the page's reaches its own.
    h.until(|_| !reports(&top_srv).is_empty() && !reports(&srv).is_empty());
    // The frame in the middle fired `load` after its own frame's iframe did
    // and its slow script ran.
    assert_eq!(
        reports(&srv),
        ["middle=iframe%20inner%2Cwindow%3Bcomplete%3Bslow%20ran"]
    );
    // The page's: each iframe's `load` once, in the order they loaded, then
    // the window's.
    let top = reports(&top_srv);
    assert_eq!(top.len(), 1);
    let top = top[0].strip_prefix("top=").expect("the page's report");
    let (log, rest) = top.split_once("%3B").expect("its log");
    let mut events: Vec<&str> = log.split("%2C").collect();
    assert_eq!(
        events.pop(),
        Some("window"),
        "the window's load is last: {log}"
    );
    events.sort_unstable();
    assert_eq!(
        events,
        ["iframe%20failed", "iframe%20middle", "iframe%20own"],
        "each iframe's load, once: {log}"
    );
    assert_eq!(rest, "complete%3B3");
    h.shutdown();
}

#[test]
fn oopif_load_is_relayed_in_process() {
    run_oopif_load_is_relayed(in_process());
}

#[test]
fn oopif_load_is_relayed_multi_process() {
    run_oopif_load_is_relayed(multi_process());
}

/// Frames of three processes message each other: a frame to its parent,
/// the parent back through the event's `source` with a buffer transferred,
/// a frame to its sibling through `parent[1]` and the sibling back. Each
/// event's `source` is the window the receiver knows the poster by, its
/// `origin` the poster's; a message for another origin than the receiver's
/// isn't delivered. One server answers for both frames' hosts, so a frame
/// knows the other's origin by its own; the page's it is told in its URL.
fn run_oopif_post_message(launcher: RendererLauncher) {
    let common = "const report = (who, log) => { new Image().src = '/report?' + who + '=' + \
                  encodeURIComponent(log.join(';')); }; \
                  const origin_of = host => location.origin.replace(location.hostname, host); \
                  const log = [];";
    let one = format!(
        "<!doctype html><title>one</title><script>{common} \
         addEventListener('message', e => {{ \
         if (e.data.reply) {{ \
           log.push(['reply', e.source === parent, e.source === top, e.origin === new URLSearchParams(location.search).get('top'), \
             new Uint8Array(e.data.buffer).join('/')].join()); \
           parent[1].postMessage('for two', '*'); \
         }} else if (e.data === 'back from two') {{ \
           log.push(['two', e.source === parent[1], e.source === parent, \
             e.origin === origin_of('c.test')].join()); \
           report('one', log); \
         }} else log.push('unexpected ' + JSON.stringify(e.data)); }}); \
         parent.postMessage({{hello: 'one'}}, '*');</script>"
    );
    let two = format!(
        "<!doctype html><title>two</title><script>{common} \
         addEventListener('message', e => {{ \
         log.push([e.data, e.source === parent[0], e.source === parent, \
           e.origin === origin_of('b.test')].join()); \
         e.source.postMessage('back from two', e.origin); report('two', log); }}); \
         parent.postMessage({{hello: 'two'}}, '*');</script>"
    );
    let srv = server(&[
        ("/one", Route::ok("text/html", one)),
        ("/two", Route::ok("text/html", two)),
        ("/report", Route::ok("image/png", "")),
    ]);
    // The page answers a frame's hello once both said theirs: first with a
    // message for another origin (lost), then one for the frame's own, a
    // buffer transferred with it.
    let page = format!(
        "<!doctype html><title>top</title><script>{common} const hello = new Set(); \
         addEventListener('message', e => {{ \
         const index = [0, 1].findIndex(i => frames[i] === e.source); \
         log.push([e.data.hello, index, e.origin === new URL(document.querySelectorAll('iframe')[index].src).origin, \
           e.ports.length].join()); \
         hello.add(e.data.hello); \
         if (hello.size < 2) return; \
         frames[0].postMessage({{reply: 'wrong origin'}}, 'https://wrong.test'); \
         const buffer = new Uint8Array([1, 2, 3]).buffer; \
         frames[0].postMessage({{reply: true, buffer}}, new URL(document.querySelector('iframe').src).origin, [buffer]); \
         log.push('sent ' + buffer.byteLength); report('top', log); }}); \
         for (const [name, src] of [['one', '{}'], ['two', '{}']]) {{ \
         const f = document.createElement('iframe'); f.name = name; \
         f.src = src + '?top=' + encodeURIComponent(location.origin); \
         document.documentElement.appendChild(f); }}</script>",
        srv.url_for_host("b.test", "/one"),
        srv.url_for_host("c.test", "/two"),
    );
    let top_srv = server(&[
        ("/", Route::ok("text/html", page)),
        ("/report", Route::ok("image/png", "")),
    ]);

    let mut h = Harness::start(launcher);
    h.view.navigate(&top_srv.url_for_host("a.test", "/"));
    let reports = |srv: &TestServer| -> Vec<String> {
        srv.requests()
            .into_iter()
            .filter_map(|request| request.target.strip_prefix("/report?").map(str::to_owned))
            .collect()
    };
    h.until(|_| reports(&srv).len() == 2 && reports(&top_srv).len() == 1);
    let mut frames = reports(&srv);
    frames.sort();
    assert_eq!(
        frames,
        [
            // The page's reply (not the one for another origin), then the
            // sibling's answer.
            "one=reply%2Ctrue%2Ctrue%2Ctrue%2C1%2F2%2F3%3Btwo%2Ctrue%2Cfalse%2Ctrue",
            "two=for%20two%2Ctrue%2Cfalse%2Ctrue",
        ]
    );
    // The two hellos, in either order, each from the frame it says and of
    // that frame's origin; the buffer detached as it was sent.
    let top = reports(&top_srv);
    let top = top[0].strip_prefix("top=").expect("the page's report");
    let mut events: Vec<&str> = top.split("%3B").collect();
    assert_eq!(events.pop(), Some("sent%200"));
    events.sort_unstable();
    assert_eq!(events, ["one%2C0%2Ctrue%2C0", "two%2C1%2Ctrue%2C0"]);
    h.shutdown();
}

#[test]
fn oopif_post_message_in_process() {
    run_oopif_post_message(in_process());
}

#[test]
fn oopif_post_message_multi_process() {
    run_oopif_post_message(multi_process());
}

/// A frame navigates its sibling of another process by setting its
/// window's `location` (the sibling's document comes to the frame's own
/// process, as it is of its site, and the window the frame held is that
/// document's), then the top-level frame by `window.open` with `_top`
/// (once each report it makes has been answered: a request made as its
/// page is navigated away may never leave).
fn run_oopif_remote_navigation(launcher: RendererLauncher) {
    let one = "<!doctype html><title>one</title><script>\
               const step = (ready, act) => { let ok = false; try { ok = !!ready(); } catch (e) {} \
               if (ok) act(); else setTimeout(step, 10, ready, act); }; \
               step(() => parent.length === 2, () => { \
                 const held = parent[1]; held.location = location.origin + '/landed'; \
                 step(() => held.document.title === 'landed', () => { \
                   const told = (what, then) => { const image = new Image(); \
                     image.onload = image.onerror = then; image.src = '/report?' + what; }; \
                   told('one=' + encodeURIComponent([held === parent[1], \
                     held === parent.two, held.location.pathname, parent.length].join()), \
                     () => told('opened=' + (open('', '_top') === top), \
                       () => open(location.origin + '/final', '_top'))); }); });</script>";
    let srv = server(&[
        ("/one", Route::ok("text/html", one)),
        (
            "/two",
            Route::ok("text/html", "<!doctype html><title>two</title>"),
        ),
        (
            "/landed",
            Route::ok("text/html", "<!doctype html><title>landed</title>"),
        ),
        (
            "/final",
            Route::ok(
                "text/html",
                "<!doctype html><title>final</title><script>\
                 new Image().src = '/report?final=' + (top === self) + ',' + length;</script>",
            ),
        ),
        ("/report", Route::ok("image/png", "")),
    ]);
    let page = format!(
        "<!doctype html><title>top</title>\
         <iframe name=one src='{}'></iframe><iframe name=two src='{}'></iframe>",
        srv.url_for_host("b.test", "/one"),
        srv.url_for_host("c.test", "/two"),
    );
    let top_srv = server(&[("/", Route::ok("text/html", page))]);
    let final_url = srv.url_for_host("b.test", "/final");

    let mut h = Harness::start(launcher);
    h.view.navigate(&top_srv.url_for_host("a.test", "/"));
    let report = |name: &str| -> Option<String> {
        srv.requests().into_iter().find_map(|request| {
            request
                .target
                .strip_prefix(&format!("/report?{name}="))
                .map(str::to_owned)
        })
    };
    h.until(|_| report("final").is_some());
    assert_eq!(
        report("one").as_deref(),
        Some("true%2Ctrue%2C%2Flanded%2C2")
    );
    assert_eq!(report("opened").as_deref(), Some("true"));
    // The page the frame sent the tab to: the top-level one, with no frames.
    assert_eq!(report("final").as_deref(), Some("true,0"));
    h.until(|view| view.web_contents().visible_url() == Some(final_url.as_str()));
    h.shutdown();
}

#[test]
fn oopif_remote_navigation_in_process() {
    run_oopif_remote_navigation(in_process());
}

#[test]
fn oopif_remote_navigation_multi_process() {
    run_oopif_remote_navigation(multi_process());
}

/// A page opens a window of its own site, which then goes to another site:
/// the window's document is in another process, and each still has the
/// other. The opener's `w` is the window it opened (not closed, of another
/// origin now); the popup's `opener` is the page's window; a message goes
/// each way with the other as its source; and the page navigates the
/// popup back to its own site, where `w` is read as any window again.
fn run_oopif_popup_keeps_its_opener(launcher: RendererLauncher) {
    let page = "<!doctype html><title>top</title><script>\
         const say = (who, what) => { new Image().src = '/report?' + who + '=' + encodeURIComponent(what); }; \
         const refused = f => { try { f(); return 'read'; } catch (e) { return e.name; } }; \
         const w = open('/popup', 'pop'); \
         const step = (ready, act) => { let ok = false; try { ok = !!ready(); } catch (e) {} \
           if (ok) act(); else setTimeout(step, 10, ready, act); }; \
         step(() => w.mark === 1, () => w.postMessage(location.origin.replace('a.test', 'b.test') + '/landed', '*')); \
         addEventListener('message', e => { \
           if (e.data === 'ping') { \
             say('ping', [e.source === w, e.origin === location.origin.replace('a.test', 'b.test'), \
               w.closed, refused(() => w.mark), w.opener === window, w.length].join()); \
             e.source.postMessage('pong', '*'); \
           } else if (e.data === 'back') { \
             w.location = location.origin + '/home'; \
             step(() => w.mark === 2, () => say('home', [w.closed, w.document.title, \
               w.opener === window].join())); \
           } });</script>";
    let srv = server(&[
        ("/", Route::ok("text/html", page)),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                "<!doctype html><title>popup</title><script>\
                 window.mark = 1; \
                 addEventListener('message', e => { location = e.data; });</script>",
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                "<!doctype html><title>landed</title><script>\
                 const say = (who, what) => { new Image().src = '/report?' + who + '=' + encodeURIComponent(what); }; \
                 const refused = f => { try { f(); return 'read'; } catch (e) { return e.name; } }; \
                 say('landed', [opener !== null, opener === opener, opener.closed, \
                   refused(() => opener.document), opener.top === opener, opener.length].join()); \
                 addEventListener('message', e => { \
                   say('pong', [e.data, e.source === opener].join()); \
                   e.source.postMessage('back', '*'); }); \
                 opener.postMessage('ping', '*');</script>",
            ),
        ),
        (
            "/home",
            Route::ok(
                "text/html",
                "<!doctype html><title>home</title><script>window.mark = 2;</script>",
            ),
        ),
    ]);
    let landed = srv.url_for_host("b.test", "/landed");

    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    let report = |name: &str| -> Option<String> {
        srv.requests().into_iter().find_map(|request| {
            request
                .target
                .strip_prefix(&format!("/report?{name}="))
                .map(str::to_owned)
        })
    };
    // The popup's document is of another process than the page's while it
    // is at the other site: seen between the browser's events, as the
    // pages go on to the next step by themselves.
    let apart = std::cell::Cell::new(false);
    h.until(|view| {
        if let (Some(opener), Some(popup)) = (view.contents(TabId(0)), view.contents(TabId(1)))
            && popup.last_committed_url() == Some(landed.as_str())
            && opener.renderer_id() != popup.renderer_id()
        {
            apart.set(true);
        }
        ["landed", "ping", "pong", "home"]
            .iter()
            .all(|who| report(who).is_some())
    });
    assert!(apart.get());
    assert_eq!(
        report("landed").as_deref(),
        Some("true%2Ctrue%2Cfalse%2CSecurityError%2Ctrue%2C0")
    );
    assert_eq!(
        report("ping").as_deref(),
        Some("true%2Ctrue%2Cfalse%2CSecurityError%2Ctrue%2C0")
    );
    assert_eq!(report("pong").as_deref(), Some("pong%2Ctrue"));
    // Back to the page's own site: its process's again, the same window.
    assert_eq!(report("home").as_deref(), Some("false%2Chome%2Ctrue"));
    h.until(|view| {
        view.contents(TabId(0)).map(|c| c.renderer_id())
            == view.contents(TabId(1)).map(|c| c.renderer_id())
    });
    h.shutdown();
}

#[test]
fn oopif_popup_keeps_its_opener_in_process() {
    run_oopif_popup_keeps_its_opener(in_process());
}

#[test]
fn oopif_popup_keeps_its_opener_multi_process() {
    run_oopif_popup_keeps_its_opener(multi_process());
}

/// What a page's script reports: a request to `/report?<who>=<what>`.
const SAY: &str = "const say = (who, what) => { new Image().src = '/report?' + who + '=' + \
                   encodeURIComponent(what); }; \
                   const refused = f => { try { f(); return 'read'; } catch (e) { return e.name; } }; \
                   const step = (ready, act) => { let ok = false; try { ok = !!ready(); } catch (e) {} \
                   if (ok) act(); else setTimeout(step, 10, ready, act); }; \
                   const other = host => location.origin.replace(location.hostname, host);";

/// The first report `who` made to `srv`.
fn reported(srv: &TestServer, who: &str) -> Option<String> {
    srv.requests().into_iter().find_map(|request| {
        request
            .target
            .strip_prefix(&format!("/report?{who}="))
            .map(str::to_owned)
    })
}

/// The page that opened a window goes to another site: to the window it is
/// the same `opener`, of another origin now, and a message to it reaches
/// the page it went to, which answers the popup as the message's source.
fn run_oopif_opener_that_leaves_stays_the_opener(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} open('/popup', 'pop'); \
                     addEventListener('message', () => {{ location = other('b.test') + '/away'; }});\
                     </script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} const held = opener; \
                     held.postMessage('ready', '*'); \
                     let heard = false; \
                     addEventListener('message', e => {{ if (heard) return; heard = true; \
                       say('popup', [e.data, held === opener, opener.closed, \
                         refused(() => opener.document), opener.length].join()); }}); \
                     const knock = () => {{ if (!heard) {{ held.postMessage('knock', '*'); \
                       setTimeout(knock, 20); }} }}; \
                     step(() => refused(() => held.document) === 'SecurityError', knock);</script>"
                ),
            ),
        ),
        (
            "/away",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>away</title><script>{SAY} \
                     let said = false; \
                     addEventListener('message', e => {{ if (said) return; said = true; \
                       say('away', [e.data, String(opener), e.source !== null, e.source.closed, \
                         refused(() => e.source.document)].join()); \
                       e.source.postMessage('in', '*'); }});</script>"
                ),
            ),
        ),
    ]);
    let away = srv.url_for_host("b.test", "/away");
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "away").is_some() && reported(&srv, "popup").is_some());
    // The page it went to never heard of the popup: its process is told of
    // it as the popup's message comes, and answers its source.
    assert_eq!(
        reported(&srv, "away").as_deref(),
        Some("knock%2Cnull%2Ctrue%2Cfalse%2CSecurityError")
    );
    assert_eq!(
        reported(&srv, "popup").as_deref(),
        Some("in%2Ctrue%2Cfalse%2CSecurityError%2C0")
    );
    {
        let opener = h.view.contents(TabId(0)).unwrap();
        let popup = h.view.contents(TabId(1)).unwrap();
        assert_eq!(opener.last_committed_url(), Some(away.as_str()));
        assert_ne!(opener.renderer_id(), popup.renderer_id());
        // The page's main frame is a proxy in the renderer it left.
        assert!(
            opener
                .frame_tree()
                .proxy_token_in(opener.frame_tree().root(), popup.renderer_id())
                .is_some()
        );
    }
    h.shutdown();
}

#[test]
fn oopif_opener_that_leaves_stays_the_opener_in_process() {
    run_oopif_opener_that_leaves_stays_the_opener(in_process());
}

#[test]
fn oopif_opener_that_leaves_stays_the_opener_multi_process() {
    run_oopif_opener_that_leaves_stays_the_opener(multi_process());
}

/// A window that went to another site is closed, then the page that opened
/// another is: the page sees `closed`, and the other window has no opener.
fn run_oopif_popup_and_opener_close(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const one = open('/popup?one', 'one'); const two = open('/popup?two', 'two'); \
                     step(() => refused(() => one.document) === 'SecurityError', () => {{ \
                       say('before', one.closed); \
                       step(() => one.closed, () => say('after', [one.closed, String(one.opener), \
                         two.closed].join())); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed' + location.search;</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} const held = opener; \
                     say('landed' + location.search.slice(1), held !== null); \
                     if (location.search === '?two') step(() => opener === null, \
                       () => say('orphan', [String(opener), held.closed].join()));</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|view| {
        reported(&srv, "before").is_some()
            && reported(&srv, "landedone").is_some()
            && reported(&srv, "landedtwo").is_some()
            && view.tab_count() == 3
    });
    assert_eq!(reported(&srv, "before").as_deref(), Some("false"));
    assert!(h.view.close(TabId(1)));
    h.until(|_| reported(&srv, "after").is_some());
    assert_eq!(
        reported(&srv, "after").as_deref(),
        Some("true%2Cnull%2Cfalse")
    );
    assert!(h.view.close(TabId(0)));
    h.until(|_| reported(&srv, "orphan").is_some());
    assert_eq!(reported(&srv, "orphan").as_deref(), Some("null%2Ctrue"));
    h.shutdown();
}

#[test]
fn oopif_popup_and_opener_close_in_process() {
    run_oopif_popup_and_opener_close(in_process());
}

#[test]
fn oopif_popup_and_opener_close_multi_process() {
    run_oopif_popup_and_opener_close(multi_process());
}

/// A frame of another site in a window a page opened reaches that page
/// through `top.opener`: its process mirrors the opener's tree too.
fn run_oopif_frame_in_a_popup_reaches_the_opener(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><iframe name=inner src='/inner'></iframe>\
                     <script>{SAY} open('/popup', 'pop'); \
                     addEventListener('message', e => say('top', [e.data, \
                       e.origin === other('c.test')].join()));</script>"
                ),
            ),
        ),
        (
            "/inner",
            Route::ok("text/html", "<!doctype html><title>inner</title>"),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('c.test') + '/frame'; \
                     document.documentElement.appendChild(frame);</script>"
                ),
            ),
        ),
        (
            "/frame",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>frame</title><script>{SAY} \
                     say('frame', [top.opener !== null, top.opener === top.opener, \
                       top.opener.closed, top.opener.length, top.opener.inner === top.opener[0], \
                       refused(() => top.opener.document), parent.opener === top.opener].join()); \
                     top.opener.postMessage('from the frame', '*');</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "top").is_some() && reported(&srv, "frame").is_some());
    assert_eq!(
        reported(&srv, "frame").as_deref(),
        Some("true%2Ctrue%2Cfalse%2C1%2Ctrue%2CSecurityError%2Ctrue")
    );
    assert_eq!(
        reported(&srv, "top").as_deref(),
        Some("from%20the%20frame%2Ctrue")
    );
    h.shutdown();
}

#[test]
fn oopif_frame_in_a_popup_reaches_the_opener_in_process() {
    run_oopif_frame_in_a_popup_reaches_the_opener(in_process());
}

#[test]
fn oopif_frame_in_a_popup_reaches_the_opener_multi_process() {
    run_oopif_frame_in_a_popup_reaches_the_opener(multi_process());
}

/// A window of another site posts its opener two buffers no region has
/// room for (each stays with it, to be pulled after its message), then
/// closes itself at once: its renderer, asked to end, waits till both are
/// pulled, and the opener has them whole, in order.
#[test]
fn a_popup_that_closes_as_it_posts_what_no_region_holds_has_it_come_whole_multi_process() {
    const MIB: usize = 80;
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const got = []; \
                     addEventListener('messageerror', () => got.push('error')); \
                     addEventListener('message', e => {{ const bytes = new Uint8Array(e.data.buffer); \
                       let whole = bytes.length === e.data.mib << 20; \
                       for (let i = 0; whole && i < bytes.length; i += 4096) \
                         whole = bytes[i] === ((i >> 12) + e.data.n) % 251; \
                       got.push([e.data.n, whole].join(':')); \
                       if (got.length === 2) say('got', got.join()); }}); \
                     open('/popup', 'pop');</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script> \
                    for (const n of [1, 2]) {{ const bytes = new Uint8Array({MIB} << 20); \
                       for (let i = 0; i < bytes.length; i += 4096) bytes[i] = ((i >> 12) + n) % 251; \
                       opener.postMessage({{n, mib: {MIB}, buffer: bytes.buffer}}, '*', [bytes.buffer]); }} \
                     close();</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(multi_process());
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|view| reported(&srv, "got").is_some() && view.tab_count() == 1);
    assert_eq!(
        reported(&srv, "got").as_deref(),
        Some("1%3Atrue%2C2%3Atrue")
    );
    h.shutdown();
}

/// What a frame of another site does with the messages its parent posts
/// it, `ready` once it listens: each buffer's `n` and whether it is all
/// there (`mib` long, every 4096th byte `(i / 4096 + n) % 251`), or `error`
/// for a `messageerror`, till `end`, then all of it said as `got`.
const RECEIVER: &str = "<!doctype html><title>frame</title><script>\
    const got = []; const say = what => { new Image().src = '/report?got=' + encodeURIComponent(what); }; \
    addEventListener('messageerror', () => got.push('error')); \
    addEventListener('message', e => { if (e.data === 'end') { got.push('end'); say(got.join()); return; } \
      const bytes = new Uint8Array(e.data.buffer); let whole = bytes.length === e.data.mib * 1048576; \
      for (let i = 0; whole && i < bytes.length; i += 4096) whole = bytes[i] === ((i >> 12) + e.data.n) % 251; \
      got.push([e.data.n, whole].join(':')); }); \
    parent.postMessage('ready', '*');</script>";

/// A page of `a.test` whose frame of `b.test` is [`RECEIVER`]: once the
/// frame is ready, `post` runs (with `frame`, the frame's window, and
/// `buffer(n, mib)`, which makes one as the frame checks it), then `end`
/// is posted. What the frame said.
fn post_to_a_frame_of_another_site(post: &str) -> String {
    let srv = server(&[
        ("/frame", Route::ok("text/html", RECEIVER)),
        ("/report", Route::ok("image/png", "")),
    ]);
    let page = format!(
        "<!doctype html><title>top</title><iframe src='{}'></iframe><script>\
         const buffer = (n, mib) => {{ const bytes = new Uint8Array(mib * 1048576); \
           for (let i = 0; i < bytes.length; i += 4096) bytes[i] = ((i >> 12) + n) % 251; \
           return bytes.buffer; }}; \
         addEventListener('message', e => {{ if (e.data !== 'ready') return; \
           const frame = e.source; {post} frame.postMessage('end', '*'); }});</script>",
        srv.url_for_host("b.test", "/frame"),
    );
    let top_srv = server(&[("/", Route::ok("text/html", page))]);
    let mut h = Harness::start(multi_process());
    h.view.navigate(&top_srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "got").is_some());
    let got = reported(&srv, "got").expect("what the frame got");
    h.shutdown();
    got.replace("%3A", ":").replace("%2C", ",")
}

/// Six buffers no region has room for at once, posted in one task, then a
/// small message: each comes whole, and in order, the small one last.
#[test]
fn posts_more_than_the_regions_hold_come_whole_and_in_order_multi_process() {
    assert_eq!(
        post_to_a_frame_of_another_site(
            "for (let n = 1; n <= 6; n++) { const b = buffer(n, 60); \
             frame.postMessage({n, mib: 60, buffer: b}, '*', [b]); }"
        ),
        "1:true,2:true,3:true,4:true,5:true,6:true,end"
    );
}

/// A buffer of a byte past what one message may carry is `messageerror`
/// at the frame, and what comes after it comes.
#[test]
fn a_post_past_what_a_message_may_carry_is_messageerror_multi_process() {
    assert_eq!(
        post_to_a_frame_of_another_site(
            "const b = new ArrayBuffer(1073741825); \
             frame.postMessage({n: 1, mib: 1024, buffer: b}, '*', [b]);"
        ),
        "error,end"
    );
}

/// Buffers each a byte shorter than a region, which go in the message
/// itself: as many as 64 MiB of them come; one more, and the message is
/// `messageerror`, though it is far from what a message may carry.
#[test]
fn a_post_of_more_short_buffers_than_a_message_holds_is_messageerror_multi_process() {
    assert_eq!(
        post_to_a_frame_of_another_site(
            "const mib = 65535 / 1048576; \
             const many = (n, count) => Array.from({length: count}, () => buffer(n, mib)); \
             for (const [n, count] of [[1, 1024], [2, 1025]]) { const bs = many(n, count); \
               frame.postMessage({n, mib, buffer: bs[0]}, '*', bs); }"
        ),
        "1:true,error,end"
    );
}

/// A post for an origin longer than a URL may be is for no window: it
/// goes nowhere, the port it ships with it, and what comes after comes.
#[test]
fn a_post_for_an_origin_longer_than_a_url_goes_nowhere_multi_process() {
    assert_eq!(
        post_to_a_frame_of_another_site(
            "const { port1, port2 } = new MessageChannel(); \
             frame.postMessage({n: 1, mib: 0, buffer: new ArrayBuffer(0)}, \
               'https://' + 'a'.repeat(3 << 20), [port2]); \
             frame.postMessage({n: 2, mib: 0, buffer: new ArrayBuffer(0)}, '*');"
        ),
        "2:true,end"
    );
}

/// Sends `signal` (`STOP`, `CONT`) to process `pid`, as the `kill` command
/// does (the tests have no `unsafe` for `libc::kill`).
#[cfg(unix)]
fn signal(pid: u32, signal: &str) {
    let status = Command::new("kill")
        .args([&format!("-{signal}"), &pid.to_string()])
        .status()
        .expect("kill runs");
    assert!(status.success(), "kill -{signal} {pid}");
}

/// A process stopped (`STOP`) till this is dropped: then it goes on, even
/// as a test fails (or its browser would wait for it for good).
#[cfg(unix)]
struct Stopped(u32);

#[cfg(unix)]
impl Stopped {
    fn new(pid: u32) -> Self {
        signal(pid, "STOP");
        Self(pid)
    }
}

#[cfg(unix)]
impl Drop for Stopped {
    fn drop(&mut self) {
        signal(self.0, "CONT");
    }
}

/// Whether process `pid` is gone: not there, or a zombie its parent hasn't
/// waited for.
#[cfg(unix)]
fn process_gone(pid: u32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .expect("ps runs");
    let stat = String::from_utf8_lossy(&out.stdout);
    stat.trim().is_empty() || stat.trim_start().starts_with('Z')
}

/// A window of another site posts its opener two buffers no region holds
/// and closes itself while the opener reads nothing (its renderer
/// stopped): the window's renderer, asked to end, waits for them to be
/// pulled, and is there still a while after (were it not to wait, it
/// would be gone in that while, and they would come short); once the
/// opener goes on, it has them whole.
#[cfg(unix)]
#[test]
fn a_popup_that_closes_waits_for_what_it_posted_to_be_pulled_multi_process() {
    a_popup_that_goes_waits_for_what_it_posted("close();", |view, _| view.tab_count() == 1);
}

/// As [`a_popup_that_closes_waits_for_what_it_posted_to_be_pulled_multi_process`],
/// the window going to another site instead: its renderer, told to
/// unload, is given longer than an unload's while it holds them.
#[cfg(unix)]
#[test]
fn a_popup_that_goes_to_another_site_waits_for_what_it_posted_to_be_pulled_multi_process() {
    a_popup_that_goes_waits_for_what_it_posted(
        "location = other('c.test') + '/away';",
        |_, srv| reported(srv, "away").is_some(),
    );
}

/// The window posts, then does `goes`; its renderer was asked to end once
/// `asked`.
#[cfg(unix)]
fn a_popup_that_goes_waits_for_what_it_posted(
    goes: &str,
    asked: impl Fn(&BrowserView, &TestServer) -> bool,
) {
    let go = net::test_server::Gate::new();
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const got = []; \
                     const done = () => {{ if (got.length === 2) say('got', got.join()); }}; \
                     addEventListener('messageerror', () => {{ got.push('error'); done(); }}); \
                     addEventListener('message', e => {{ const bytes = new Uint8Array(e.data.b); \
                       let whole = bytes.length === 80 * 1048576; \
                       for (let i = 0; whole && i < bytes.length; i += 4096) \
                         whole = bytes[i] === ((i >> 12) + e.data.n) % 251; \
                       got.push([e.data.n, whole].join(':')); done(); }}); \
                     open('/popup', 'pop');</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} say('ready', 1); \
                     fetch('/go').then(() => {{ \
                       for (const n of [1, 2]) {{ const bytes = new Uint8Array(80 * 1048576); \
                         for (let i = 0; i < bytes.length; i += 4096) bytes[i] = ((i >> 12) + n) % 251; \
                         opener.postMessage({{n, b: bytes.buffer}}, '*', [bytes.buffer]); }} \
                       {goes} }});</script>"
                ),
            ),
        ),
        (
            "/away",
            Route::ok(
                "text/html",
                format!("<!doctype html><title>away</title><script>{SAY} say('away', 1);</script>"),
            ),
        ),
        ("/go", Route::ok("text/plain", "go").held(&go)),
    ]);
    let mut h = Harness::start(multi_process());
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|view| reported(&srv, "ready").is_some() && view.tab_count() == 2);
    let opener = h
        .view
        .contents(TabId(0))
        .and_then(|contents| contents.renderer_pid(h.view.hosts()))
        .expect("the opener's process");
    let popup = h
        .view
        .tabs()
        .map(WebContents::tab)
        .find(|&tab| tab != TabId(0))
        .expect("the popup");
    let sender = h
        .view
        .contents(popup)
        .and_then(|contents| contents.renderer_pid(h.view.hosts()))
        .expect("the popup's process");
    let stopped = Stopped::new(opener);
    go.open();
    h.until(|view| asked(view, &srv));
    let since = Instant::now();
    while since.elapsed() < Duration::from_secs(1) {
        assert!(
            !process_gone(sender),
            "the popup's renderer went with what it posted not pulled"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    drop(stopped);
    h.until(|_| reported(&srv, "got").is_some());
    assert_eq!(
        reported(&srv, "got").as_deref(),
        Some("1%3Atrue%2C2%3Atrue")
    );
    h.until(|_| process_gone(sender));
    // As they were let go, not as its wait ran out (5 seconds).
    assert!(
        since.elapsed() < Duration::from_secs(4),
        "the popup's renderer went {:?} after it was asked",
        since.elapsed()
    );
    h.shutdown();
}

/// A window of another site posts its opener four buffers no region holds,
/// and crashes before the opener read any of them (its renderer stopped
/// meanwhile): the two being pulled come short, the two queued as none,
/// and the opener has `messageerror` for each, in order, none held for
/// good.
#[cfg(unix)]
#[test]
fn what_a_popup_crashed_before_it_was_pulled_is_messageerror_multi_process() {
    let go = net::test_server::Gate::new();
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const got = []; \
                     const done = () => {{ if (got.length === 4) say('got', got.join()); }}; \
                     addEventListener('messageerror', () => {{ got.push('error'); done(); }}); \
                     addEventListener('message', e => {{ got.push(e.data.n); done(); }}); \
                     open('/popup', 'pop');</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        // Posts once the test says go, then a message to its frame of a
        // third site, which the browser hands on after the four.
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('c.test') + '/witness'; \
                     frame.onload = () => {{ say('ready', 1); fetch('/go').then(() => {{ \
                       for (let n = 1; n <= 4; n++) {{ const b = new ArrayBuffer(80 * 1048576); \
                         opener.postMessage({{n, b}}, '*', [b]); }} \
                       frame.contentWindow.postMessage(4, '*'); }}); }}; \
                     document.documentElement.appendChild(frame);</script>"
                ),
            ),
        ),
        ("/go", Route::ok("text/plain", "go").held(&go)),
        (
            "/witness",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>witness</title><script>{SAY} \
                     addEventListener('message', e => say('handed', e.data));</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(multi_process());
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "ready").is_some());
    let opener = h
        .view
        .contents(TabId(0))
        .and_then(|contents| contents.renderer_pid(h.view.hosts()))
        .expect("the opener's process");
    let popup = h
        .view
        .tabs()
        .map(WebContents::tab)
        .find(|&tab| tab != TabId(0))
        .expect("the popup");
    let sender = h
        .view
        .contents(popup)
        .and_then(|contents| contents.renderer_pid(h.view.hosts()))
        .expect("the popup's process");
    // The opener reads nothing till the sender is gone.
    let stopped = Stopped::new(opener);
    go.open();
    h.until(|_| reported(&srv, "handed").is_some());
    h.view
        .update_contents(popup, |contents, hosts| {
            contents.navigate(hosts, "about:crash")
        })
        .expect("the popup's contents");
    h.until(|_| process_gone(sender));
    drop(stopped);
    h.until(|_| reported(&srv, "got").is_some());
    assert_eq!(
        reported(&srv, "got").as_deref(),
        Some("error%2Cerror%2Cerror%2Cerror")
    );
    h.shutdown();
}

/// A window that went to another site goes on to a third: the page that
/// opened it still has it (its proxy in the page's process stays as the
/// window changes process again), and a message still reaches it.
fn run_oopif_popup_goes_on_to_a_third_site(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const w = open('/popup', 'pop'); \
                     addEventListener('message', e => {{ \
                       say(e.data, [e.source === w, w.closed, e.origin === other(e.data + '.test')]\
                         .join()); \
                       if (e.data === 'b') w.location = other('c.test') + '/landed?c'; }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed?b';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                "<!doctype html><title>landed</title><script>\
                 opener.postMessage(location.search.slice(1), '*');</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "b").is_some() && reported(&srv, "c").is_some());
    assert_eq!(reported(&srv, "b").as_deref(), Some("true%2Cfalse%2Ctrue"));
    assert_eq!(reported(&srv, "c").as_deref(), Some("true%2Cfalse%2Ctrue"));
    assert_eq!(h.view.hosts().len(), 2);
    h.shutdown();
}

#[test]
fn oopif_popup_goes_on_to_a_third_site_in_process() {
    run_oopif_popup_goes_on_to_a_third_site(in_process());
}

#[test]
fn oopif_popup_goes_on_to_a_third_site_multi_process() {
    run_oopif_popup_goes_on_to_a_third_site(multi_process());
}

/// A window the browser takes to another site (the address bar) leaves its
/// browsing instance: the page that opened it sees it closed, and it has
/// no opener.
fn run_oopif_popup_the_browser_navigates_leaves_its_opener(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const w = open('/popup', 'pop'); \
                     step(() => w.mark === 1, () => {{ say('open', w.closed); \
                       step(() => w.closed, () => say('closed', w.closed)); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                "<!doctype html><title>popup</title><script>window.mark = 1;</script>",
            ),
        ),
        (
            "/typed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>typed</title><script>{SAY} \
                     say('typed', String(opener));</script>"
                ),
            ),
        ),
    ]);
    let typed = srv.url_for_host("b.test", "/typed");
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "open").is_some());
    h.view
        .update_contents(TabId(1), |contents, hosts| contents.navigate(hosts, &typed))
        .expect("the popup's tab");
    h.until(|_| reported(&srv, "closed").is_some() && reported(&srv, "typed").is_some());
    assert_eq!(reported(&srv, "closed").as_deref(), Some("true"));
    assert_eq!(reported(&srv, "typed").as_deref(), Some("null"));
    h.shutdown();
}

#[test]
fn oopif_popup_the_browser_navigates_leaves_its_opener_in_process() {
    run_oopif_popup_the_browser_navigates_leaves_its_opener(in_process());
}

#[test]
fn oopif_popup_the_browser_navigates_leaves_its_opener_multi_process() {
    run_oopif_popup_the_browser_navigates_leaves_its_opener(multi_process());
}

/// A page opens a window, which opens another, which goes to another site:
/// its process mirrors both pages above it, each knowing its own opener
/// (`opener.opener` is the first page's window). That process is one
/// already running (a frame of the first page is of that site): the
/// proxies it is told of come with their openers to an engine that is up.
fn run_oopif_popup_of_a_popup_reaches_up_the_chain(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('b.test') + '/inner'; \
                     frame.onload = () => open('/middle', 'middle'); \
                     document.documentElement.appendChild(frame); \
                     addEventListener('message', e => say('top', e.data));</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/inner",
            Route::ok("text/html", "<!doctype html><title>inner</title>"),
        ),
        (
            "/middle",
            Route::ok(
                "text/html",
                "<!doctype html><title>middle</title><script>open('/last', 'last');</script>",
            ),
        ),
        (
            "/last",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>last</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} \
                     say('landed', [opener !== null, opener.opener !== null, \
                       opener.opener !== opener, opener.opener === opener.opener, \
                       opener.opener.closed, String(opener.opener.opener)].join()); \
                     opener.opener.postMessage('from the last', '*');</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "landed").is_some() && reported(&srv, "top").is_some());
    assert_eq!(
        reported(&srv, "landed").as_deref(),
        Some("true%2Ctrue%2Ctrue%2Ctrue%2Cfalse%2Cnull")
    );
    assert_eq!(reported(&srv, "top").as_deref(), Some("from%20the%20last"));
    h.shutdown();
}

#[test]
fn oopif_popup_of_a_popup_reaches_up_the_chain_in_process() {
    run_oopif_popup_of_a_popup_reaches_up_the_chain(in_process());
}

#[test]
fn oopif_popup_of_a_popup_reaches_up_the_chain_multi_process() {
    run_oopif_popup_of_a_popup_reaches_up_the_chain(multi_process());
}

/// A page takes a window it opened, at another site, to `about:blank`: the
/// document commits at once, as the browser hears of it, in the page's
/// process, and the page is still its opener. (The page reports what it
/// sees of the window again and again: it can't tell when the document
/// committed, as that document isn't of its origin to it.)
fn run_oopif_popup_taken_to_about_blank_keeps_its_opener(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const w = open('/popup', 'pop'); \
                     let count = 0; \
                     addEventListener('message', () => {{ w.location = 'about:blank'; \
                       setInterval(() => say('seen' + count++, [w.opener === window, w.closed]\
                         .join()), 30); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                "<!doctype html><title>landed</title><script>\
                 opener.postMessage('landed', '*');</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|view| {
        view.contents(TabId(1)).is_some_and(|popup| {
            popup.last_committed_url() == Some("about:blank")
                && Some(popup.renderer_id()) == view.contents(TabId(0)).map(|c| c.renderer_id())
        })
    });
    // A report made after the document committed.
    let seen = |srv: &TestServer| {
        srv.requests()
            .iter()
            .filter(|request| request.target.starts_with("/report?seen"))
            .count()
    };
    let after = seen(&srv) + 3;
    h.until(|_| reported(&srv, &format!("seen{after}")).is_some());
    assert_eq!(
        reported(&srv, &format!("seen{after}")).as_deref(),
        Some("true%2Cfalse")
    );
    h.shutdown();
}

#[test]
fn oopif_popup_taken_to_about_blank_keeps_its_opener_in_process() {
    run_oopif_popup_taken_to_about_blank_keeps_its_opener(in_process());
}

#[test]
fn oopif_popup_taken_to_about_blank_keeps_its_opener_multi_process() {
    run_oopif_popup_taken_to_about_blank_keeps_its_opener(multi_process());
}

/// A window that went to another site posts to a frame of a third site
/// inside the page that opened it: that frame's process, which never had
/// the window, has it as the message's source (and the page as the
/// window's opener), and answers it.
fn run_oopif_popup_posts_to_a_frame_of_its_opener(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('c.test') + '/inner'; \
                     frame.onload = () => open('/popup', 'pop'); \
                     document.documentElement.appendChild(frame);</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/inner",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>inner</title><script>{SAY} \
                     addEventListener('message', e => {{ \
                       say('inner', [e.data, e.source !== null, e.source.closed, \
                         e.source.opener === parent, e.origin === other('b.test')].join()); \
                       e.source.postMessage('answer', '*'); }});</script>"
                ),
            ),
        ),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} \
                     addEventListener('message', e => say('landed', [e.data, \
                       e.source === opener[0], e.origin === other('c.test')].join())); \
                     opener[0].postMessage('question', '*');</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "inner").is_some() && reported(&srv, "landed").is_some());
    assert_eq!(
        reported(&srv, "inner").as_deref(),
        Some("question%2Ctrue%2Cfalse%2Ctrue%2Ctrue")
    );
    assert_eq!(
        reported(&srv, "landed").as_deref(),
        Some("answer%2Ctrue%2Ctrue")
    );
    h.shutdown();
}

#[test]
fn oopif_popup_posts_to_a_frame_of_its_opener_in_process() {
    run_oopif_popup_posts_to_a_frame_of_its_opener(in_process());
}

#[test]
fn oopif_popup_posts_to_a_frame_of_its_opener_multi_process() {
    run_oopif_popup_posts_to_a_frame_of_its_opener(multi_process());
}

/// A window at another site may not close the page that opened it once
/// that page has more than one entry of history (which its process hears
/// of as the page makes the entry, the window's proxy long made); the page
/// closes the window it opened, whatever that window's history, sees it
/// closed at once, and its tab goes.
fn run_oopif_script_closes_a_window_of_another_process(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const w = open('/popup', 'pop'); \
                     addEventListener('message', e => {{ \
                       if (e.data === 'landed') {{ history.pushState(0, '', '#two'); \
                         w.postMessage('try', '*'); }} \
                       else {{ say('refused', e.data); w.close(); say('closing', w.closed); }} \
                     }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} \
                     history.pushState(0, '', '#more'); history.pushState(0, '', '#still'); \
                     addEventListener('message', () => {{ \
                       opener.close(); opener.postMessage(String(opener.closed), '*'); }}); \
                     opener.postMessage('landed', '*');</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|view| {
        reported(&srv, "refused").is_some()
            && reported(&srv, "closing").is_some()
            && view.tab_count() == 1
    });
    assert_eq!(reported(&srv, "refused").as_deref(), Some("false"));
    assert_eq!(reported(&srv, "closing").as_deref(), Some("true"));
    assert!(h.view.contents(TabId(0)).is_some());
    h.shutdown();
}

#[test]
fn oopif_script_closes_a_window_of_another_process_in_process() {
    run_oopif_script_closes_a_window_of_another_process(in_process());
}

#[test]
fn oopif_script_closes_a_window_of_another_process_multi_process() {
    run_oopif_script_closes_a_window_of_another_process(multi_process());
}

/// A window script opened closes itself at another site, whatever its
/// history (each goes on to another document there first, a new entry the
/// browser tells its process of): its new process is told script opened
/// it. Two of them, one after the other: the first starts that process
/// and stays, the second comes to it running and closes itself.
fn run_oopif_popup_at_another_site_closes_itself(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><iframe name=keeper></iframe><script>{SAY} \
                     const one = open('/popup?one', 'one'); \
                     addEventListener('message', e => {{ \
                       open('/popup?two', 'two'); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     addEventListener('load', () => setTimeout(() => {{ \
                       location = other('b.test') + '/landed' + location.search; }}));</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} \
                     const who = location.search.slice(1, 4); \
                     if (!location.search.endsWith('again')) {{ \
                       addEventListener('load', () => setTimeout(() => {{ \
                         location = location.href + '&again'; }})); \
                     }} else {{ \
                       if (who === 'one') {{ say('landedone', history.length > 1); \
                         opener.postMessage('next', '*'); \
                       }} else if (history.length > 1) close(); }}</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    // The second is seen open, at the other site, then gone (it reports
    // nothing: a request made as its page closes may never leave).
    let landed_two = srv.url_for_host("b.test", "/landed?two&again");
    let seen = std::cell::Cell::new(false);
    h.until(|view| {
        if view
            .contents(TabId(2))
            .is_some_and(|two| two.last_committed_url() == Some(landed_two.as_str()))
        {
            seen.set(true);
        }
        seen.get() && view.tab_count() == 2
    });
    assert_eq!(reported(&srv, "landedone").as_deref(), Some("true"));
    // The first stays (it keeps the process running for the second).
    assert!(h.view.contents(TabId(1)).is_some());
    assert!(h.view.contents(TabId(2)).is_none());
    h.shutdown();
}

#[test]
fn oopif_popup_at_another_site_closes_itself_in_process() {
    run_oopif_popup_at_another_site_closes_itself(in_process());
}

#[test]
fn oopif_popup_at_another_site_closes_itself_multi_process() {
    run_oopif_popup_at_another_site_closes_itself(multi_process());
}

/// A window at another site disowns its opener: the page that opened it
/// reads null of its `opener` too, and the window's next document, at a
/// third site, has none.
fn run_oopif_popup_disowns_its_opener(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const w = open('/popup', 'pop'); \
                     addEventListener('message', () => {{ say('before', w.opener === window); \
                       step(() => w.opener === null, () => say('after', [String(w.opener), \
                         w.closed].join())); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} \
                     opener.postMessage('landed', '*'); \
                     setTimeout(() => {{ opener = null; \
                       setTimeout(() => {{ location = other('c.test') + '/third'; }}, 100); }}, 100);\
                     </script>"
                ),
            ),
        ),
        (
            "/third",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>third</title><script>{SAY} \
                     say('third', String(opener));</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| {
        ["before", "after", "third"]
            .iter()
            .all(|who| reported(&srv, who).is_some())
    });
    assert_eq!(reported(&srv, "before").as_deref(), Some("true"));
    assert_eq!(reported(&srv, "after").as_deref(), Some("null%2Cfalse"));
    assert_eq!(reported(&srv, "third").as_deref(), Some("null"));
    h.shutdown();
}

#[test]
fn oopif_popup_disowns_its_opener_in_process() {
    run_oopif_popup_disowns_its_opener(in_process());
}

#[test]
fn oopif_popup_disowns_its_opener_multi_process() {
    run_oopif_popup_disowns_its_opener(multi_process());
}

/// A window at another site can't bring the page that opened it to the
/// front; the page brings the window it opened to the front.
fn run_oopif_opener_brings_its_popup_to_the_front(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><title>top</title><script>const w = open('/popup', 'pop'); \
                 document.addEventListener('visibilitychange', () => { \
                   if (!document.hidden) w.focus(); });</script>",
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>landed</title><script>{SAY} let count = 0; \
                     setInterval(() => {{ opener.focus(); say('tick' + count++, 1); }}, 20);\
                     </script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    // The popup shows, and stays shown as it asks for its opener's focus.
    h.until(|_| reported(&srv, "tick5").is_some());
    let popup = h.view.active_tab_index();
    assert_eq!(h.view.web_contents().tab(), TabId(1));
    // The page shown again asks for its popup's.
    assert!(h.view.activate(TabId(0)));
    assert_ne!(h.view.active_tab_index(), popup);
    h.until(|view| view.active_tab_index() == popup);
    assert_eq!(h.view.web_contents().tab(), TabId(1));
    h.shutdown();
}

#[test]
fn oopif_opener_brings_its_popup_to_the_front_in_process() {
    run_oopif_opener_brings_its_popup_to_the_front(in_process());
}

#[test]
fn oopif_opener_brings_its_popup_to_the_front_multi_process() {
    run_oopif_opener_brings_its_popup_to_the_front(multi_process());
}

/// The page that opened a window, now at another site, finds it again by
/// its name: no new window opens, and a URL given navigates it.
fn run_oopif_popup_at_another_site_is_found_by_its_name(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const w = open('/popup', 'pop'); \
                     addEventListener('message', e => {{ \
                       if (e.data === 'landed') {{ \
                         say('found', [open('', 'pop') === w, \
                           open(other('c.test') + '/third', 'pop') === w].join()); \
                       }} else say('third', [e.source === w, w.closed].join()); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                "<!doctype html><title>landed</title><script>\
                 opener.postMessage('landed', '*');</script>",
            ),
        ),
        (
            "/third",
            Route::ok(
                "text/html",
                "<!doctype html><title>third</title><script>\
                 opener.postMessage('third', '*');</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "found").is_some() && reported(&srv, "third").is_some());
    assert_eq!(reported(&srv, "found").as_deref(), Some("true%2Ctrue"));
    assert_eq!(reported(&srv, "third").as_deref(), Some("true%2Cfalse"));
    assert_eq!(h.view.tab_count(), 2);
    h.shutdown();
}

#[test]
fn oopif_popup_at_another_site_is_found_by_its_name_in_process() {
    run_oopif_popup_at_another_site_is_found_by_its_name(in_process());
}

#[test]
fn oopif_popup_at_another_site_is_found_by_its_name_multi_process() {
    run_oopif_popup_at_another_site_is_found_by_its_name(multi_process());
}

/// A frame of another site renames itself 4,000 times in one task, then
/// tells the page, whose renderer has its last name by then (the names go
/// the same way through the browser as the message, before it): the page
/// finds it by that name (the browser keeps only a frame's newest name
/// while the one before is on its way to its UI thread, and sets that).
fn run_oopif_frame_that_renames_itself_is_found_by_its_last_name(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><body><script>{SAY} \
                     addEventListener('message', () => {{ \
                       const frame = document.querySelector('iframe').contentWindow; \
                       say('found', open('', 'last') === frame); \
                     }}); \
                     const iframe = document.createElement('iframe'); \
                     iframe.src = other('b.test') + '/renamer'; \
                     document.body.append(iframe);</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/renamer",
            Route::ok(
                "text/html",
                "<!doctype html><title>renamer</title><script>\
                 const pad = 'x'.repeat(1024);\
                 for (let i = 0; i < 4000; i++) window.name = 'n' + i + pad;\
                 window.name = 'last';\
                 parent.postMessage('renamed', '*');</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "found").is_some());
    assert_eq!(reported(&srv, "found").as_deref(), Some("true"));
    assert_eq!(h.view.tab_count(), 1);
    h.shutdown();
}

#[test]
fn oopif_frame_that_renames_itself_is_found_by_its_last_name_in_process() {
    run_oopif_frame_that_renames_itself_is_found_by_its_last_name(in_process());
}

#[test]
fn oopif_frame_that_renames_itself_is_found_by_its_last_name_multi_process() {
    run_oopif_frame_that_renames_itself_is_found_by_its_last_name(multi_process());
}

/// The same of a window that stays at the page's own site, in its process:
/// it can't bring the page that opened it to the front, and the page
/// brings it.
fn run_opener_brings_its_same_site_popup_to_the_front(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><title>top</title><script>const w = open('/popup', 'pop'); \
                 document.addEventListener('visibilitychange', () => { \
                   if (!document.hidden) w.focus(); });</script>",
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} let count = 0; \
                     setInterval(() => {{ opener.focus(); say('tick' + count++, 1); }}, 20);\
                     </script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "tick5").is_some());
    let popup = h.view.active_tab_index();
    assert_eq!(h.view.web_contents().tab(), TabId(1));
    assert_eq!(h.view.hosts().len(), 1);
    assert!(h.view.activate(TabId(0)));
    assert_ne!(h.view.active_tab_index(), popup);
    h.until(|view| view.active_tab_index() == popup);
    assert_eq!(h.view.web_contents().tab(), TabId(1));
    h.shutdown();
}

#[test]
fn opener_brings_its_same_site_popup_to_the_front_in_process() {
    run_opener_brings_its_same_site_popup_to_the_front(in_process());
}

#[test]
fn opener_brings_its_same_site_popup_to_the_front_multi_process() {
    run_opener_brings_its_same_site_popup_to_the_front(multi_process());
}

/// A page gives a frame of another site one end of a `MessageChannel`: the
/// two ports talk across processes, each way, in order, what was posted
/// before the port left included.
fn run_oopif_message_channel(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('b.test') + '/inner'; \
                     frame.onload = () => {{ \
                       const {{ port1, port2 }} = new MessageChannel(); const got = []; \
                       port1.onmessage = e => {{ got.push(e.data); \
                         if (e.data === 'hello') {{ port1.postMessage('one'); port1.postMessage('two'); }} \
                         if (got.length === 4) say('page', got.join()); }}; \
                       port1.postMessage('early'); \
                       frame.contentWindow.postMessage('take', '*', [port2]); }}; \
                     document.documentElement.appendChild(frame);</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/inner",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>inner</title><script>{SAY} \
                     addEventListener('message', e => {{ const port = e.ports[0]; const got = []; \
                       say('inner', [e.data, e.ports.length, port instanceof MessagePort].join()); \
                       port.onmessage = ev => {{ got.push(ev.data); \
                         if (ev.data === 'early') port.postMessage('hello'); \
                         else port.postMessage('echo ' + ev.data); \
                         if (got.length === 3) port.postMessage(got.join('+')); }}; }});</script>"
                ),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "page").is_some() && reported(&srv, "inner").is_some());
    assert_eq!(reported(&srv, "inner").as_deref(), Some("take%2C1%2Ctrue"));
    assert_eq!(
        reported(&srv, "page").as_deref(),
        Some("hello%2Cecho%20one%2Cecho%20two%2Cearly%2Bone%2Btwo")
    );
    h.shutdown();
}

#[test]
fn oopif_message_channel_in_process() {
    run_oopif_message_channel(in_process());
}

#[test]
fn oopif_message_channel_multi_process() {
    run_oopif_message_channel(multi_process());
}

/// A function of a document whose frame went to another process still
/// finds that document's elements by name (HTML's: a `Window`'s named
/// objects are its associated `Document`'s), in a child frame and in a
/// window opened; the window the frame has now gives its names to nobody
/// of another origin.
fn run_oopif_a_function_of_a_document_that_left_finds_its_own_named_elements(
    launcher: RendererLauncher,
) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const frame = document.createElement('iframe'); frame.src = '/named'; \
                     frame.onload = () => {{ const f = frame.contentWindow.f, was = f(); \
                       frame.onload = () => say('frame', [f() === was, was.localName, \
                         refused(() => frame.contentWindow.abc)].join()); \
                       frame.src = other('b.test') + '/else'; }}; \
                     document.documentElement.appendChild(frame); \
                     const w = open('/named', 'pop'); \
                     w.onload = () => {{ const g = w.f, had = g(); \
                       addEventListener('message', e => {{ if (e.data === 'popup') \
                         say('popup', [g() === had, had.localName].join()); }}); \
                       w.location = other('b.test') + '/else'; }};</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/named",
            Route::ok(
                "text/html",
                "<!doctype html><script>function f() { return abc }</script><div id=abc></div>",
            ),
        ),
        (
            "/else",
            Route::ok(
                "text/html",
                "<!doctype html><span id=abc></span><script>\
                 if (opener) opener.postMessage('popup', '*');</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "frame").is_some() && reported(&srv, "popup").is_some());
    assert_eq!(
        reported(&srv, "frame").as_deref(),
        Some("true%2Cdiv%2CSecurityError")
    );
    assert_eq!(reported(&srv, "popup").as_deref(), Some("true%2Cdiv"));
    h.shutdown();
}

#[test]
fn oopif_a_function_of_a_document_that_left_finds_its_own_named_elements_in_process() {
    run_oopif_a_function_of_a_document_that_left_finds_its_own_named_elements(in_process());
}

#[test]
fn oopif_a_function_of_a_document_that_left_finds_its_own_named_elements_multi_process() {
    run_oopif_a_function_of_a_document_that_left_finds_its_own_named_elements(multi_process());
}

/// A select in a frame of another site opens its dropdown over the page
/// where the select is drawn (its box is in its own frame's viewport, which
/// the tab's isn't), the option picked reaches that frame's select, and the
/// dropdown goes with the frame.
fn run_oopif_select_dropdown_opens_where_its_frame_is(launcher: RendererLauncher) {
    use gfx::PointF;
    use protocol::input::MouseButton;

    let srv_b = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<!doctype html><style>html,body{margin:0}\
                 select{position:absolute;left:20px;top:10px;width:100px;height:24px}</style>\
                 <select id=s><option>one<option>two<option>three</select>\
                 <script>const s = document.getElementById('s'); \
                 s.onchange = () => fetch('/chose?v=' + s.value);</script>",
            ),
        ),
        ("/chose", Route::ok("text/plain", "ok")),
    ]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html,body{{margin:0}}\
                 #fb{{position:absolute;left:40px;top:70px;width:200px;height:120px;border:0}}\
                 </style><iframe id=fb src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let mut h = OopifDisplayHarness::start(launcher, Size::new(500, 380));
    h.view.navigate(&srv_a.url_for_host("a.test", "/"));
    h.wait_for(|view| {
        let tree = view.web_contents().frame_tree();
        let children = tree.children(tree.root());
        children.len() == 1
            && tree.url(children[0]) == Some(b_url.as_str())
            && !tree.has_speculative(children[0])
            && !view.web_contents().has_pending_subframe_loads()
    });
    h.sync_visual_state();
    let web_view = h.view.web_view_bounds(TabId(0)).expect("web view bounds");

    // On the select: the frame is at (40, 70), the select at (20, 10) in it.
    h.click_tab(70.0, 90.0);
    h.wait_for(|view| view.popup_menu().is_some());
    let (rect, row) = {
        let popup = h.view.popup_menu().unwrap();
        (popup.rect(), popup.row_height_px())
    };
    // Below the select's box as the tab has it: (60, 80), 100 by 24.
    assert!(
        (rect.x - (web_view.x + 60.0)).abs() < 1.0 && (rect.y - (web_view.y + 104.0)).abs() < 1.0,
        "the dropdown is at {rect:?}, the web view at {web_view:?}"
    );
    // The second row.
    let second = PointF::new(rect.x + 10.0, rect.y + row * 1.5);
    h.view.pointer_moved(second);
    h.view.mouse_input(MouseButton::Left, true);
    h.view.mouse_input(MouseButton::Left, false);
    h.wait_for(|view| view.popup_menu().is_none());
    h.wait_for(|_| srv_b.requests().iter().any(|r| r.target == "/chose?v=two"));
    assert_eq!(
        srv_b
            .requests()
            .iter()
            .filter(|r| r.target.starts_with("/chose"))
            .count(),
        1
    );

    // Open again, and the frame goes: so does its dropdown.
    h.click_tab(70.0, 90.0);
    h.wait_for(|view| view.popup_menu().is_some());
    h.eval_main("document.getElementById('fb').remove(); 0");
    h.wait_for(|view| view.popup_menu().is_none());
    h.shutdown();
}

#[test]
fn oopif_select_dropdown_opens_where_its_frame_is_in_process() {
    run_oopif_select_dropdown_opens_where_its_frame_is(in_process());
}

#[test]
fn oopif_select_dropdown_opens_where_its_frame_is_multi_process() {
    run_oopif_select_dropdown_opens_where_its_frame_is(multi_process());
}

/// Script that makes `make(n, salt)` bytes and `sum`s bytes, as
/// `bytes_sum` does here.
const BYTES: &str = "const make = (n, salt) => { const b = new Uint8Array(n); \
                     for (let i = 0; i < n; i++) b[i] = (i * 7 + salt) & 255; return b; }; \
                     const sum = b => { let s = 0; \
                     for (let i = 0; i < b.length; i++) s = (s * 31 + b[i]) >>> 0; return s; };";

/// `n:sum` of `make(n, salt)`, each byte xored with `xor`.
fn bytes_sum(n: u32, salt: u32, xor: u8) -> String {
    let sum = (0..n).fold(0u32, |sum, i| {
        let byte = (i.wrapping_mul(7).wrapping_add(salt) & 255) as u8 ^ xor;
        sum.wrapping_mul(31).wrapping_add(u32::from(byte))
    });
    format!("{n}:{sum}")
}

/// Messages too large for a channel's message itself cross a port between
/// two sites, both ways, as what was posted: cloned bytes one way,
/// transferred buffers back. Between two renderer processes, all but the
/// first each way cross in memory the two share, which the browser hands
/// on without copying.
fn run_oopif_message_port_carries_large_messages(launcher: RendererLauncher, lanes: bool) {
    const ROUNDS: u32 = 6;
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} {BYTES} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('b.test') + '/inner'; \
                     frame.onload = () => {{ \
                       const {{ port1, port2 }} = new MessageChannel(); const got = []; let i = 0; \
                       port1.onmessage = e => {{ \
                         got.push(e.data.byteLength + ':' + sum(new Uint8Array(e.data))); \
                         if (++i < {ROUNDS}) port1.postMessage(make(300000 + i, i)); \
                         else say('page', got.join()); }}; \
                       frame.contentWindow.postMessage('take', '*', [port2]); \
                       port1.postMessage(make(300000, 0)); }}; \
                     document.documentElement.appendChild(frame);</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/inner",
            Route::ok(
                "text/html",
                "<!doctype html><title>inner</title><script>\
                 addEventListener('message', e => { const port = e.ports[0]; \
                   port.onmessage = ev => { const back = new Uint8Array(ev.data.length); \
                     for (let i = 0; i < back.length; i++) back[i] = ev.data[i] ^ 255; \
                     port.postMessage(back.buffer, [back.buffer]); }; });</script>",
            ),
        ),
    ]);
    let relayed = ipc::endpoint::relayed();
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "page").is_some());
    let expected: Vec<String> = (0..ROUNDS)
        .map(|i| bytes_sum(300_000 + i, i, 255).replace(':', "%3A"))
        .collect();
    assert_eq!(reported(&srv, "page").unwrap(), expected.join("%2C"));
    if lanes {
        // Each way, one finds no shared memory yet and asks for it, and
        // the one before it may have been posted before the renderer
        // heard where the port's other end is (the page posts its first
        // as the port leaves).
        let relayed = ipc::endpoint::relayed() - relayed;
        assert!(
            relayed >= u64::from(2 * (ROUNDS - 2)),
            "{relayed} messages crossed without a copy by the browser"
        );
    }
    h.shutdown();
}

#[test]
fn oopif_message_port_carries_large_messages_in_process() {
    run_oopif_message_port_carries_large_messages(in_process(), false);
}

#[test]
fn oopif_message_port_carries_large_messages_multi_process() {
    run_oopif_message_port_carries_large_messages(multi_process(), true);
}

/// A port with large messages posted to it goes on to a frame of a third
/// site before the frame it was given to took any: each reaches the third
/// frame as it was posted, in order, with what is posted after the port
/// arrived there.
fn run_oopif_message_port_moves_on_with_large_messages(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} {BYTES} \
                     const add = (host, path, then) => {{ \
                       const frame = document.createElement('iframe'); \
                       frame.src = other(host) + path; frame.onload = then; \
                       document.documentElement.appendChild(frame); return frame; }}; \
                     add('c.test', '/sums', () => {{ const relay = add('b.test', '/relay', () => {{ \
                       const {{ port1, port2 }} = new MessageChannel(); const got = []; \
                       port1.onmessage = e => {{ got.push(e.data); \
                         if (e.data === 'ready') port1.postMessage(make(200003, 3)); \
                         if (got.length === 4) {{ port1.postMessage(make(200004, 4)); \
                           port1.postMessage(make(200005, 5)); }} \
                         if (got.length === 6) say('page', got.join()); }}; \
                       relay.contentWindow.postMessage('pass it on', '*', [port2]); \
                       port1.postMessage(make(200001, 1)); \
                       port1.postMessage(make(200002, 2)); }}); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/sums",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>sums</title><script>{BYTES} \
                     addEventListener('message', e => {{ const port = e.ports[0]; \
                       port.onmessage = ev => port.postMessage(ev.data.length + ':' + sum(ev.data)); \
                       port.postMessage('ready'); }});</script>"
                ),
            ),
        ),
        (
            "/relay",
            Route::ok(
                "text/html",
                "<!doctype html><title>relay</title><script>\
                 addEventListener('message', e => { \
                   setTimeout(() => parent[0].postMessage(e.data, '*', [e.ports[0]]), 50); });</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "page").is_some());
    let page = reported(&srv, "page").unwrap();
    let mut got: Vec<&str> = page.split("%2C").collect();
    assert_eq!(
        got.remove(got.iter().position(|&m| m == "ready").unwrap()),
        "ready"
    );
    let expected: Vec<String> = (1..=5)
        .map(|i| bytes_sum(200_000 + i, i, 0).replace(':', "%3A"))
        .collect();
    assert_eq!(got, expected);
    h.shutdown();
}

#[test]
fn oopif_message_port_moves_on_with_large_messages_in_process() {
    run_oopif_message_port_moves_on_with_large_messages(in_process());
}

#[test]
fn oopif_message_port_moves_on_with_large_messages_multi_process() {
    run_oopif_message_port_moves_on_with_large_messages(multi_process());
}

/// A frame of another site that answers each message of the port it is
/// given, on that port (`echo <data>`), and says it has the port.
const ECHO_FRAME: &str = "<!doctype html><title>echo</title><script>\
    addEventListener('message', e => { const port = e.ports[0]; \
      port.onmessage = ev => port.postMessage('echo ' + ev.data); \
      port.postMessage('ready'); });</script>";

/// A port a frame was given goes on to a frame of a third site, before the
/// first frame took anything from it: what the page posted meanwhile
/// reaches the third frame, in order, and the two talk from then on.
fn run_oopif_message_port_moves_on(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const add = (host, path, then) => {{ \
                       const frame = document.createElement('iframe'); \
                       frame.src = other(host) + path; frame.onload = then; \
                       document.documentElement.appendChild(frame); return frame; }}; \
                     add('c.test', '/echo', () => {{ const relay = add('b.test', '/relay', () => {{ \
                       const {{ port1, port2 }} = new MessageChannel(); const got = []; \
                       port1.onmessage = e => {{ got.push(e.data); \
                         if (e.data === 'ready') port1.postMessage('three'); \
                         if (got.length === 4) say('page', got.join()); }}; \
                       relay.contentWindow.postMessage('pass it on', '*', [port2]); \
                       port1.postMessage('one'); port1.postMessage('two'); }}); }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        ("/echo", Route::ok("text/html", ECHO_FRAME)),
        (
            "/relay",
            Route::ok(
                "text/html",
                "<!doctype html><title>relay</title><script>\
                 addEventListener('message', e => { \
                   setTimeout(() => parent[0].postMessage(e.data, '*', [e.ports[0]]), 50); });</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "page").is_some());
    // `ready` is posted as the port arrives, before its first message is
    // dispatched there: the order each side posted is the order received.
    let page = reported(&srv, "page").unwrap();
    let mut got: Vec<&str> = page.split("%2C").collect();
    assert_eq!(
        got.remove(got.iter().position(|&m| m == "ready").unwrap()),
        "ready"
    );
    assert_eq!(got, ["echo%20one", "echo%20two", "echo%20three"]);
    h.shutdown();
}

#[test]
fn oopif_message_port_moves_on_in_process() {
    run_oopif_message_port_moves_on(in_process());
}

#[test]
fn oopif_message_port_moves_on_multi_process() {
    run_oopif_message_port_moves_on(multi_process());
}

/// A frame gives the port it was given to a worker of its own: the worker
/// talks with the page of another process.
fn run_oopif_message_port_goes_to_a_worker(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('b.test') + '/inner'; \
                     frame.onload = () => {{ \
                       const {{ port1, port2 }} = new MessageChannel(); const got = []; \
                       port1.onmessage = e => {{ got.push(e.data); \
                         if (e.data === 'worker ready') port1.postMessage('ping'); \
                         if (got.length === 2) say('page', got.join()); }}; \
                       frame.contentWindow.postMessage('take', '*', [port2]); }}; \
                     document.documentElement.appendChild(frame);</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/inner",
            Route::ok(
                "text/html",
                "<!doctype html><title>inner</title><script>\
                 const worker = new Worker('/worker.js'); \
                 addEventListener('message', e => worker.postMessage('take', [e.ports[0]]));</script>",
            ),
        ),
        (
            "/worker.js",
            Route::ok(
                "text/javascript",
                "onmessage = e => { const port = e.ports[0]; \
                   port.onmessage = ev => port.postMessage('worker ' + ev.data); \
                   port.postMessage('worker ready'); };",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "page").is_some());
    assert_eq!(
        reported(&srv, "page").as_deref(),
        Some("worker%20ready%2Cworker%20ping")
    );
    h.shutdown();
}

#[test]
fn oopif_message_port_goes_to_a_worker_in_process() {
    run_oopif_message_port_goes_to_a_worker(in_process());
}

#[test]
fn oopif_message_port_goes_to_a_worker_multi_process() {
    run_oopif_message_port_goes_to_a_worker(multi_process());
}

/// A port shipped through a port across processes, and a large buffer
/// transferred through that one: its bytes arrive, and it is detached
/// where it came from.
fn run_oopif_message_port_ships_a_port_and_a_buffer(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} \
                     const frame = document.createElement('iframe'); \
                     frame.src = other('b.test') + '/inner'; \
                     frame.onload = () => {{ \
                       const first = new MessageChannel(), second = new MessageChannel(); \
                       frame.contentWindow.postMessage('take', '*', [first.port2]); \
                       first.port1.postMessage('another', [second.port2]); \
                       const bytes = new Uint8Array(300000); bytes[0] = 7; bytes[299999] = 9; \
                       second.port1.onmessage = e => say('page', [e.data, bytes.byteLength].join()); \
                       second.port1.postMessage(bytes.buffer, [bytes.buffer]); }}; \
                     document.documentElement.appendChild(frame);</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/inner",
            Route::ok(
                "text/html",
                "<!doctype html><title>inner</title><script>\
                 addEventListener('message', e => { e.ports[0].onmessage = ev => { \
                   const port = ev.ports[0]; \
                   port.onmessage = last => { const bytes = new Uint8Array(last.data); \
                     port.postMessage([ev.data, bytes.length, bytes[0], bytes[299999]].join('/')); }; \
                 }; });</script>",
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "page").is_some());
    assert_eq!(
        reported(&srv, "page").as_deref(),
        Some("another%2F300000%2F7%2F9%2C0")
    );
    h.shutdown();
}

#[test]
fn oopif_message_port_ships_a_port_and_a_buffer_in_process() {
    run_oopif_message_port_ships_a_port_and_a_buffer(in_process());
}

#[test]
fn oopif_message_port_ships_a_port_and_a_buffer_multi_process() {
    run_oopif_message_port_ships_a_port_and_a_buffer(multi_process());
}

/// A page and the window it opened, at another site, talk through a
/// `MessageChannel` the page made.
fn run_oopif_message_channel_with_a_popup(launcher: RendererLauncher) {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>top</title><script>{SAY} const w = open('/popup', 'pop'); \
                     addEventListener('message', () => {{ \
                       const {{ port1, port2 }} = new MessageChannel(); const got = []; \
                       port1.onmessage = e => {{ got.push(e.data); \
                         if (e.data === 'ready') port1.postMessage('hi'); \
                         if (got.length === 2) say('page', got.join()); }}; \
                       w.postMessage('take', '*', [port2]); }}, {{ once: true }});</script>"
                ),
            ),
        ),
        ("/report", Route::ok("image/png", "")),
        (
            "/popup",
            Route::ok(
                "text/html",
                format!(
                    "<!doctype html><title>popup</title><script>{SAY} \
                     location = other('b.test') + '/landed';</script>"
                ),
            ),
        ),
        (
            "/landed",
            Route::ok(
                "text/html",
                format!("{ECHO_FRAME}<script>opener.postMessage('landed', '*');</script>"),
            ),
        ),
    ]);
    let mut h = Harness::start(launcher);
    h.view.navigate(&srv.url_for_host("a.test", "/"));
    h.until(|_| reported(&srv, "page").is_some());
    assert_eq!(reported(&srv, "page").as_deref(), Some("ready%2Cecho%20hi"));
    h.shutdown();
}

#[test]
fn oopif_message_channel_with_a_popup_in_process() {
    run_oopif_message_channel_with_a_popup(in_process());
}

#[test]
fn oopif_message_channel_with_a_popup_multi_process() {
    run_oopif_message_channel_with_a_popup(multi_process());
}

/// End-to-end GPU pixel verification of parent-allocated OOPIF resize sync:
/// 1. Grow and shrink synchronize atomically in Frame #1 (parent carries
///    `activation_dependencies` + 4-frame deadline; zero intermediate gutter
///    while child renders, and atomic activation when child arrives).
/// 2. Rapid continuous resize converges monotonically to the final size.
/// 3. On 4-frame timeout, Viz emits non-overlapping right/bottom gutter quads
///    colored by the child's CSS canvas `gutter_color` (opaque green, single-
///    pass translucent purple with zero double-blending inside `child_rect`,
///    and transparent pass-through showing the parent background).
fn run_oopif_resize_sync_grow_shrink_rapid_and_gutter_timeout(launcher: RendererLauncher) {
    use protocol::viz::{
        CompositorFrame, CompositorFrameSinkMsg, CopyOutputRequest,
        DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES, FrameSinkId, LocalSurfaceId,
    };
    use shell::browser_view::BROWSER_FRAME_SINK;
    use viz::{Display, GpuSharedImages, WgpuRenderer};

    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 200, 0); }</style>",
        ),
    )]);
    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgba(0, 0, 255, 0.5); }</style>",
        ),
    )]);
    let srv_d = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; }</style>\
             <div style='width: 40px; height: 40px; background: rgb(0, 200, 0)'></div>",
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let c_url = srv_c.url_for_host("c.test", "/");
    let d_url = srv_d.url_for_host("d.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 255, 255); }}</style>\
                 <iframe id='f' style='position: absolute; left: 20px; top: 20px; width: 100px; height: 80px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let size = Size::new(400, 320);
    let images = GpuSharedImages::new();
    let mut display = Display::new(
        WgpuRenderer::offscreen(size, images.clone()).expect("GPU adapter"),
        BROWSER_FRAME_SINK,
    );
    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx) = unbounded();
    let partition = StoragePartition::new(&Profile::in_memory(), site_network()).expect("storage");
    let mut hosts = RenderProcessHosts::new();
    let mut factory = OopifTabs {
        launcher,
        flags: RendererFlags {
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
            parser_budget: Default::default(),
            new_content_rendering_delay: Duration::ZERO,
        },
        viz: viz_tx.clone(),
        host: host_tx,
        partition,
    };
    let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
    let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClipboard));
    view.set_tab_factory(Box::new(factory));
    view.resize(size, 1.0);
    view.contents_mut(TabId(0)).unwrap().devtools_attach("s1");

    let mut begin_frames = BeginFrameSource::new();
    let mut clients: HashMap<FrameSinkId, protocol::viz::BeginFrameObserver> = HashMap::new();
    let mut first_frames = std::collections::HashSet::new();
    let mut frame_time = 0.0;
    let mut hold_sink: Option<FrameSinkId> = None;
    let mut held_frames: Vec<(FrameSinkId, LocalSurfaceId, CompositorFrame)> = Vec::new();
    let mut last_parent_deps: Vec<(Vec<protocol::viz::SurfaceId>, u32)> = Vec::new();
    let mut latest_seq: HashMap<FrameSinkId, u32> = HashMap::new();
    let mut eval_id = 0u64;

    let notify_activated = |clients: &HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
                            first_frames: &mut std::collections::HashSet<FrameSinkId>,
                            activated: Vec<viz::ActivatedSurface>| {
        for item in activated {
            if let Some(client) = clients.get(&item.sink) {
                if first_frames.insert(item.sink) {
                    client.on_first_frame();
                }
                client.on_frame_token(item.frame_token, item.local_surface_id);
            }
        }
    };

    let pump_viz = |display: &mut Display<WgpuRenderer>,
                    begin_frames: &mut BeginFrameSource,
                    clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
                    first_frames: &mut std::collections::HashSet<FrameSinkId>,
                    frame_time: &mut f64,
                    hold_sink: Option<FrameSinkId>,
                    held_frames: &mut Vec<(FrameSinkId, LocalSurfaceId, CompositorFrame)>,
                    watch_parent: Option<FrameSinkId>,
                    last_parent_deps: &mut Vec<(Vec<protocol::viz::SurfaceId>, u32)>,
                    latest_seq: &mut HashMap<FrameSinkId, u32>| {
        while let Ok(msg) = viz_rx.try_recv() {
            if let VizMsg::FrameSink(sink, ref sink_msg) = msg {
                begin_frames.did_receive(sink, sink_msg);
            }
            match msg {
                VizMsg::RegisterFrameSinkId(sink, process, observer) => {
                    let bf = observer.clone();
                    display.add_frame_sink(sink, process);
                    begin_frames.add_client(sink, Box::new(move |args| bf.on_begin_frame(args)));
                    clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                    first_frames.remove(&sink);
                    let activated = display.remove_frame_sink(sink);
                    notify_activated(clients, first_frames, activated);
                }
                VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                    display.register_frame_sink_hierarchy(parent, child);
                }
                VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                    let activated = display.unregister_frame_sink_hierarchy(parent, child);
                    notify_activated(clients, first_frames, activated);
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::CreateSharedImage {
                        mailbox,
                        size,
                        pixels,
                    },
                ) => {
                    display.create_shared_image(sink, mailbox, size, &pixels);
                    display.flush_shared_images();
                    drop(pixels);
                    if let Some(client) = clients.get(&sink) {
                        client.on_pixels_returned(mailbox);
                    }
                }
                VizMsg::FrameSink(sink, CompositorFrameSinkMsg::DestroySharedImage { mailbox }) => {
                    display.destroy_shared_image(sink, mailbox);
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::SubmitCompositorFrame {
                        local_surface_id,
                        frame,
                    },
                ) => {
                    latest_seq.insert(sink, local_surface_id.parent_sequence_number);
                    if hold_sink == Some(sink) {
                        held_frames.push((sink, local_surface_id, frame));
                    } else {
                        if watch_parent == Some(sink) {
                            last_parent_deps.push((
                                frame.metadata.activation_dependencies.clone(),
                                frame.metadata.deadline_in_frames,
                            ));
                        }
                        let activated =
                            display.submit_compositor_frame(sink, local_surface_id, frame);
                        notify_activated(clients, first_frames, activated);
                    }
                }
                _ => {}
            }
        }
        if begin_frames.wants_begin_frame() {
            begin_frames.issue(*frame_time);
            *frame_time += 1000.0 / 60.0;
        }
        if display.needs_draw() {
            display.draw_and_swap();
        }
    };

    let readback = |display: &mut Display<WgpuRenderer>| -> protocol::viz::CopyOutputResult {
        let copy = Arc::new(std::sync::Mutex::new(None));
        let into = copy.clone();
        display.request_copy_of_output(CopyOutputRequest::new(move |res| {
            *into.lock().unwrap() = res;
        }));
        assert!(display.draw_and_swap(), "display draws composite frame");
        copy.lock().unwrap().take().expect("copy output result")
    };

    let px_of = |copy: &protocol::viz::CopyOutputResult, x: u32, y: u32| -> [u8; 4] {
        let i = ((y * copy.size.width + x) * 4) as usize;
        copy.pixels[i..i + 4].try_into().unwrap()
    };

    let eval_js = |view: &mut BrowserView, eval_id: &mut u64, expr: &str| {
        *eval_id += 1;
        let msg = serde_json::json!({
            "id": *eval_id,
            "method": "Runtime.evaluate",
            "params": { "expression": format!("(() => {{ {expr} }})()"), "returnByValue": true }
        })
        .to_string();
        let tab = view.web_contents().tab();
        view.contents_mut(tab)
            .unwrap()
            .devtools_message("s1", msg, false)
            .expect("the command is sent");
    };

    // Load a.test + b.test (100x80 green).
    view.navigate(&a_url);
    let main_nav_id = view.web_contents().latest_navigation_id();
    let deadline = Instant::now() + TIMEOUT;
    let mut main_loaded = false;
    while !main_loaded || view.web_contents().has_pending_subframe_loads() {
        assert!(Instant::now() < deadline, "initial OOPIF load finishes");
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            hold_sink,
            &mut held_frames,
            None,
            &mut last_parent_deps,
            &mut latest_seq,
        );
        if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
            for (delivered_tab, msg) in view.on_contents_event(tab, event) {
                if delivered_tab == TabId(0)
                    && matches!(
                        msg,
                        RendererHostMsg::DidFinishLoad { navigation_id, .. }
                            if navigation_id == main_nav_id
                    )
                {
                    main_loaded = true;
                }
            }
        }
    }

    let sync_state = |view: &mut BrowserView,
                      display: &mut Display<WgpuRenderer>,
                      begin_frames: &mut BeginFrameSource,
                      clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
                      first_frames: &mut std::collections::HashSet<FrameSinkId>,
                      frame_time: &mut f64,
                      latest_seq: &mut HashMap<FrameSinkId, u32>,
                      state_id: u64| {
        view.contents_mut(TabId(0))
            .unwrap()
            .request_visual_state(state_id);
        let deadline = Instant::now() + TIMEOUT;
        let mut ready = false;
        let mut dummy_held = Vec::new();
        let mut dummy_deps = Vec::new();
        while !ready {
            assert!(Instant::now() < deadline, "visual state {state_id} settles");
            pump_viz(
                display,
                begin_frames,
                clients,
                first_frames,
                frame_time,
                None,
                &mut dummy_held,
                None,
                &mut dummy_deps,
                latest_seq,
            );
            if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
                for (_, msg) in view.on_contents_event(tab, event) {
                    if matches!(msg, RendererHostMsg::VisualStateReady { request_id, .. } if request_id == state_id)
                    {
                        ready = true;
                    }
                }
            }
        }
        pump_viz(
            display,
            begin_frames,
            clients,
            first_frames,
            frame_time,
            None,
            &mut dummy_held,
            None,
            &mut dummy_deps,
            latest_seq,
        );
    };

    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        &mut latest_seq,
        1,
    );
    let top = view
        .web_view_bounds(TabId(0))
        .expect("web view bounds")
        .y
        .round() as u32;
    let initial = readback(&mut display);
    assert_eq!(
        px_of(&initial, 50, top + 50),
        [0, 200, 0, 255],
        "initial child green"
    );
    assert_eq!(
        px_of(&initial, 150, top + 100),
        [255, 255, 255, 255],
        "outside white"
    );

    let parent_sink = view.web_contents().frame_sink_id();
    let child_sink_of = |view: &BrowserView| -> FrameSinkId {
        let tree = view.web_contents().frame_tree();
        let child = tree.children(tree.root())[0];
        tree.frame_sink_id(child).expect("child frame sink")
    };

    // 1. Atomic grow sync (100x80 -> 200x140): hold child frame, verify parent
    //    Frame #1 declares activation dependency on child(seq+1) with deadline 4,
    //    Display keeps old synced frame until child arrives (zero gutter), then
    //    both activate atomically on child submission.
    let b_sink = child_sink_of(&view);
    let seq_before_grow = *latest_seq
        .get(&b_sink)
        .expect("child submitted initial frame");
    hold_sink = Some(b_sink);
    last_parent_deps.clear();
    eval_js(
        &mut view,
        &mut eval_id,
        "const f = document.getElementById('f'); f.style.width = '200px'; f.style.height = '140px';",
    );
    let deadline = Instant::now() + TIMEOUT;
    while !display.has_pending_surfaces() || held_frames.is_empty() {
        assert!(
            Instant::now() < deadline,
            "parent submits pending Frame #1 and child produces resized frame"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            hold_sink,
            &mut held_frames,
            Some(parent_sink),
            &mut last_parent_deps,
            &mut latest_seq,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let expected_grow_seq = seq_before_grow + 1;
    assert!(
        last_parent_deps.iter().any(|(deps, dl)| {
            *dl == DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES
                && deps.iter().any(|dep| {
                    dep.frame_sink_id == b_sink
                        && dep.local_surface_id.parent_sequence_number == expected_grow_seq
                })
        }),
        "parent Frame #1 must depend on child seq={expected_grow_seq} with deadline 4: {last_parent_deps:?}"
    );
    // While parent is pending, Display still shows pre-resize synced pixels (zero gutter).
    let while_pending = readback(&mut display);
    assert_eq!(
        px_of(&while_pending, 150, top + 100),
        [255, 255, 255, 255],
        "no premature gutter while parent Frame #1 waits on child"
    );

    // Release child's held resized frame: child and parent activate atomically together.
    let mut cascade_activated = Vec::new();
    for (sink, lsid, frame) in held_frames.drain(..) {
        let act = display.submit_compositor_frame(sink, lsid, frame);
        cascade_activated.extend_from_slice(&act);
        notify_activated(&clients, &mut first_frames, act);
    }
    assert!(
        cascade_activated.iter().any(|a| a.sink == b_sink)
            && cascade_activated.iter().any(|a| a.sink == parent_sink),
        "releasing child must cascade-activate parent atomically: {cascade_activated:?}"
    );
    assert!(!display.has_pending_surfaces());
    let after_grow = readback(&mut display);
    assert_eq!(
        px_of(&after_grow, 50, top + 50),
        [0, 200, 0, 255],
        "grown child top-left"
    );
    assert_eq!(
        px_of(&after_grow, 150, top + 100),
        [0, 200, 0, 255],
        "grown child expanded region green immediately with zero gutter"
    );
    assert_eq!(
        px_of(&after_grow, 240, top + 100),
        [255, 255, 255, 255],
        "outside grown child still white"
    );

    // 2. Shrink sync (200x140 -> 80x60) + rapid continuous resize convergence.
    for (w, h) in [(120, 90), (150, 110), (180, 130), (140, 100), (80, 60)] {
        eval_js(
            &mut view,
            &mut eval_id,
            &format!(
                "const f = document.getElementById('f'); f.style.width = '{w}px'; f.style.height = '{h}px';"
            ),
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            None,
            &mut held_frames,
            None,
            &mut last_parent_deps,
            &mut latest_seq,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
    }
    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        &mut latest_seq,
        2,
    );
    let after_shrink = readback(&mut display);
    assert_eq!(
        px_of(&after_shrink, 50, top + 50),
        [0, 200, 0, 255],
        "shrunk child green"
    );
    assert_eq!(
        px_of(&after_shrink, 150, top + 100),
        [255, 255, 255, 255],
        "shrunk area restored to parent white"
    );

    // 3. 4-frame deadline timeout with opaque green OOPIF: right & bottom
    //    gutter strips filled with child's CSS canvas `gutter_color` (green).
    hold_sink = Some(b_sink);
    eval_js(
        &mut view,
        &mut eval_id,
        "const f = document.getElementById('f'); f.style.width = '180px'; f.style.height = '120px';",
    );
    let deadline = Instant::now() + TIMEOUT;
    while !display.has_pending_surfaces() {
        assert!(
            Instant::now() < deadline,
            "parent enters pending for opaque gutter test"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            hold_sink,
            &mut held_frames,
            None,
            &mut last_parent_deps,
            &mut latest_seq,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    for tick in 1..DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES {
        assert!(
            display.tick_deadlines().is_empty(),
            "parent stays pending on tick {tick}"
        );
    }
    let expired = display.tick_deadlines();
    assert!(
        expired.iter().any(|a| a.sink == parent_sink),
        "4th tick force-activates parent"
    );
    notify_activated(&clients, &mut first_frames, expired);
    let opaque_gutter = readback(&mut display);
    assert_eq!(
        px_of(&opaque_gutter, 50, top + 50),
        [0, 200, 0, 255],
        "old child rect green"
    );
    assert_eq!(
        px_of(&opaque_gutter, 150, top + 50),
        [0, 200, 0, 255],
        "right gutter filled with opaque child CSS background"
    );
    assert_eq!(
        px_of(&opaque_gutter, 50, top + 100),
        [0, 200, 0, 255],
        "bottom gutter filled with opaque child CSS background"
    );
    assert_eq!(
        px_of(&opaque_gutter, 220, top + 50),
        [255, 255, 255, 255],
        "outside iframe stays parent white"
    );
    for (sink, lsid, frame) in held_frames.drain(..) {
        let act = display.submit_compositor_frame(sink, lsid, frame);
        notify_activated(&clients, &mut first_frames, act);
    }

    // 4. Translucent OOPIF (`rgba(0, 0, 255, 0.5)`) on red parent: timeout
    //    fills single-pass blended gutter with zero double-blending inside child_rect.
    eval_js(
        &mut view,
        &mut eval_id,
        &format!(
            "document.documentElement.style.background = 'rgb(255, 0, 0)';\
             document.body.style.background = 'rgb(255, 0, 0)';\
             const f = document.getElementById('f');\
             f.style.width = '80px'; f.style.height = '60px'; f.src = '{c_url}';"
        ),
    );
    let deadline = Instant::now() + TIMEOUT;
    while {
        let tree = view.web_contents().frame_tree();
        let child = tree.children(tree.root())[0];
        tree.url(child) != Some(c_url.as_str()) || view.web_contents().has_pending_subframe_loads()
    } {
        assert!(
            Instant::now() < deadline,
            "c.test translucent child commits"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            None,
            &mut held_frames,
            None,
            &mut last_parent_deps,
            &mut latest_seq,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        &mut latest_seq,
        3,
    );
    let c_sink = child_sink_of(&view);
    hold_sink = Some(c_sink);
    eval_js(
        &mut view,
        &mut eval_id,
        "const f = document.getElementById('f'); f.style.width = '180px'; f.style.height = '120px';",
    );
    let deadline = Instant::now() + TIMEOUT;
    while !display.has_pending_surfaces() {
        assert!(
            Instant::now() < deadline,
            "parent enters pending for translucent gutter test"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            hold_sink,
            &mut held_frames,
            None,
            &mut last_parent_deps,
            &mut latest_seq,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    for _ in 0..DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES {
        let act = display.tick_deadlines();
        notify_activated(&clients, &mut first_frames, act);
    }
    let translucent_gutter = readback(&mut display);
    // 50% blue over opaque red = ~[128, 0, 128, 255]; double-blending would be ~[64, 0, 191, 255].
    assert_rgba_near(
        px_of(&translucent_gutter, 50, top + 50),
        [128, 0, 128, 255],
        4,
        "translucent child_rect must not double-blend",
    );
    assert_rgba_near(
        px_of(&translucent_gutter, 150, top + 50),
        [128, 0, 128, 255],
        4,
        "translucent right gutter single-pass blend",
    );
    assert_rgba_near(
        px_of(&translucent_gutter, 50, top + 100),
        [128, 0, 128, 255],
        4,
        "translucent bottom gutter single-pass blend",
    );
    for (sink, lsid, frame) in held_frames.drain(..) {
        let act = display.submit_compositor_frame(sink, lsid, frame);
        notify_activated(&clients, &mut first_frames, act);
    }

    // 5. Transparent OOPIF (unset canvas background) on red parent: timeout
    //    skips gutter quads so the parent's red shows through cleanly.
    eval_js(
        &mut view,
        &mut eval_id,
        &format!(
            "const f = document.getElementById('f');\
             f.style.width = '80px'; f.style.height = '60px'; f.src = '{d_url}';"
        ),
    );
    let deadline = Instant::now() + TIMEOUT;
    while {
        let tree = view.web_contents().frame_tree();
        let child = tree.children(tree.root())[0];
        tree.url(child) != Some(d_url.as_str()) || view.web_contents().has_pending_subframe_loads()
    } {
        assert!(
            Instant::now() < deadline,
            "d.test transparent child commits"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            None,
            &mut held_frames,
            None,
            &mut last_parent_deps,
            &mut latest_seq,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        &mut latest_seq,
        4,
    );
    let d_sink = child_sink_of(&view);
    hold_sink = Some(d_sink);
    eval_js(
        &mut view,
        &mut eval_id,
        "const f = document.getElementById('f'); f.style.width = '180px'; f.style.height = '120px';",
    );
    let deadline = Instant::now() + TIMEOUT;
    while !display.has_pending_surfaces() {
        assert!(
            Instant::now() < deadline,
            "parent enters pending for transparent gutter test"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            hold_sink,
            &mut held_frames,
            None,
            &mut last_parent_deps,
            &mut latest_seq,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    for _ in 0..DEFAULT_ACTIVATION_DEADLINE_IN_FRAMES {
        let act = display.tick_deadlines();
        notify_activated(&clients, &mut first_frames, act);
    }
    let transparent_gutter = readback(&mut display);
    assert_eq!(
        px_of(&transparent_gutter, 35, top + 35),
        [0, 200, 0, 255],
        "transparent child inner div green"
    );
    assert_eq!(
        px_of(&transparent_gutter, 150, top + 50),
        [255, 0, 0, 255],
        "transparent child gutter shows parent red"
    );

    view.shutdown();
}

#[test]
fn oopif_pixel_resize_sync_grow_shrink_rapid_and_gutter_timeout_in_process() {
    run_oopif_resize_sync_grow_shrink_rapid_and_gutter_timeout(in_process());
}

#[test]
fn oopif_pixel_resize_sync_grow_shrink_rapid_and_gutter_timeout_multi_process() {
    run_oopif_resize_sync_grow_shrink_rapid_and_gutter_timeout(multi_process());
}

/// Dual-mode GPU pixel test verifying nested `A -> B -> A` dynamic resize
/// propagation and immediate early-unblock (zero deadline ticks) plus Sad Frame
/// recovery when a child crashes while its parent is pending on a resize.
fn run_oopif_nested_aba_resize_and_crash_early_unblock(launcher: RendererLauncher) {
    use protocol::viz::{
        CompositorFrame, CompositorFrameSinkMsg, CopyOutputRequest, FrameSinkId, LocalSurfaceId,
    };
    use shell::browser_view::BROWSER_FRAME_SINK;
    use viz::{Display, GpuSharedImages, WgpuRenderer};

    let srv_c = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(0, 0, 255); }</style>",
        ),
    )]);
    let c_url = srv_c.url_for_host("c.test", "/");
    let srv_a_inner = server(&[(
        "/inner",
        Route::ok(
            "text/html",
            "<!doctype html><style>html, body { margin: 0; background: rgb(255, 255, 0); }</style>",
        ),
    )]);
    let a_inner_url = srv_a_inner.url_for_host("a.test", "/inner");
    let srv_b = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(0, 200, 0); }}</style>\
                 <iframe style='position: absolute; left: 25%; top: 25%; width: 50%; height: 50%; border: 0' src='{a_inner_url}'></iframe>"
            ),
        ),
    )]);
    let b_url = srv_b.url_for_host("b.test", "/");
    let srv_a = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                "<!doctype html><style>html, body {{ margin: 0; background: rgb(255, 0, 0); }}</style>\
                 <iframe id='f' style='position: absolute; left: 20px; top: 20px; width: 120px; height: 80px; border: 0' src='{b_url}'></iframe>"
            ),
        ),
    )]);
    let a_url = srv_a.url_for_host("a.test", "/");

    let size = Size::new(400, 320);
    let images = GpuSharedImages::new();
    let mut display = Display::new(
        WgpuRenderer::offscreen(size, images.clone()).expect("GPU adapter"),
        BROWSER_FRAME_SINK,
    );
    let (viz_tx, viz_rx) = unbounded::<VizMsg>();
    let (host_tx, host_rx) = unbounded();
    let partition = StoragePartition::new(&Profile::in_memory(), site_network()).expect("storage");
    let mut hosts = RenderProcessHosts::new();
    let mut factory = OopifTabs {
        launcher,
        flags: RendererFlags {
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
            parser_budget: Default::default(),
            new_content_rendering_delay: Duration::ZERO,
        },
        viz: viz_tx.clone(),
        host: host_tx,
        partition,
    };
    let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
    let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClipboard));
    view.set_tab_factory(Box::new(factory));
    view.resize(size, 1.0);
    view.contents_mut(TabId(0)).unwrap().devtools_attach("s1");

    let mut begin_frames = BeginFrameSource::new();
    let mut clients: HashMap<FrameSinkId, protocol::viz::BeginFrameObserver> = HashMap::new();
    let mut first_frames = std::collections::HashSet::new();
    let mut frame_time = 0.0;
    let mut held_frames: Vec<(FrameSinkId, LocalSurfaceId, CompositorFrame)> = Vec::new();
    let mut eval_id = 0u64;

    let notify_activated = |clients: &HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
                            first_frames: &mut std::collections::HashSet<FrameSinkId>,
                            activated: Vec<viz::ActivatedSurface>| {
        for item in activated {
            if let Some(client) = clients.get(&item.sink) {
                if first_frames.insert(item.sink) {
                    client.on_first_frame();
                }
                client.on_frame_token(item.frame_token, item.local_surface_id);
            }
        }
    };

    let pump_viz =
        |display: &mut Display<WgpuRenderer>,
         begin_frames: &mut BeginFrameSource,
         clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
         first_frames: &mut std::collections::HashSet<FrameSinkId>,
         frame_time: &mut f64,
         hold_sink: Option<FrameSinkId>,
         held_frames: &mut Vec<(FrameSinkId, LocalSurfaceId, CompositorFrame)>| {
            while let Ok(msg) = viz_rx.try_recv() {
                if let VizMsg::FrameSink(sink, ref sink_msg) = msg {
                    begin_frames.did_receive(sink, sink_msg);
                }
                match msg {
                    VizMsg::RegisterFrameSinkId(sink, process, observer) => {
                        let bf = observer.clone();
                        display.add_frame_sink(sink, process);
                        begin_frames
                            .add_client(sink, Box::new(move |args| bf.on_begin_frame(args)));
                        clients.insert(sink, observer);
                    }
                    VizMsg::InvalidateFrameSinkId(sink) => {
                        begin_frames.remove_client(sink);
                        clients.remove(&sink);
                        first_frames.remove(&sink);
                        let activated = display.remove_frame_sink(sink);
                        notify_activated(clients, first_frames, activated);
                    }
                    VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                        display.register_frame_sink_hierarchy(parent, child);
                    }
                    VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                        let activated = display.unregister_frame_sink_hierarchy(parent, child);
                        notify_activated(clients, first_frames, activated);
                    }
                    VizMsg::FrameSink(
                        sink,
                        CompositorFrameSinkMsg::CreateSharedImage {
                            mailbox,
                            size,
                            pixels,
                        },
                    ) => {
                        display.create_shared_image(sink, mailbox, size, &pixels);
                        display.flush_shared_images();
                        drop(pixels);
                        if let Some(client) = clients.get(&sink) {
                            client.on_pixels_returned(mailbox);
                        }
                    }
                    VizMsg::FrameSink(
                        sink,
                        CompositorFrameSinkMsg::DestroySharedImage { mailbox },
                    ) => {
                        display.destroy_shared_image(sink, mailbox);
                    }
                    VizMsg::FrameSink(
                        sink,
                        CompositorFrameSinkMsg::SubmitCompositorFrame {
                            local_surface_id,
                            frame,
                        },
                    ) => {
                        if hold_sink == Some(sink) {
                            held_frames.push((sink, local_surface_id, frame));
                        } else {
                            let activated =
                                display.submit_compositor_frame(sink, local_surface_id, frame);
                            notify_activated(clients, first_frames, activated);
                        }
                    }
                    _ => {}
                }
            }
            if begin_frames.wants_begin_frame() {
                begin_frames.issue(*frame_time);
                *frame_time += 1000.0 / 60.0;
            }
            if display.needs_draw() {
                display.draw_and_swap();
            }
        };

    let readback = |display: &mut Display<WgpuRenderer>| -> protocol::viz::CopyOutputResult {
        let copy = Arc::new(std::sync::Mutex::new(None));
        let into = copy.clone();
        display.request_copy_of_output(CopyOutputRequest::new(move |res| {
            *into.lock().unwrap() = res;
        }));
        assert!(display.draw_and_swap(), "display draws composite frame");
        copy.lock().unwrap().take().expect("copy output result")
    };

    let px_of = |copy: &protocol::viz::CopyOutputResult, x: u32, y: u32| -> [u8; 4] {
        let i = ((y * copy.size.width + x) * 4) as usize;
        copy.pixels[i..i + 4].try_into().unwrap()
    };

    let sync_state = |view: &mut BrowserView,
                      display: &mut Display<WgpuRenderer>,
                      begin_frames: &mut BeginFrameSource,
                      clients: &mut HashMap<FrameSinkId, protocol::viz::BeginFrameObserver>,
                      first_frames: &mut std::collections::HashSet<FrameSinkId>,
                      frame_time: &mut f64,
                      state_id: u64| {
        view.contents_mut(TabId(0))
            .unwrap()
            .request_visual_state(state_id);
        let deadline = Instant::now() + TIMEOUT;
        let mut ready = false;
        let mut dummy_held = Vec::new();
        while !ready {
            assert!(Instant::now() < deadline, "visual state {state_id} settles");
            pump_viz(
                display,
                begin_frames,
                clients,
                first_frames,
                frame_time,
                None,
                &mut dummy_held,
            );
            if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
                for (_, msg) in view.on_contents_event(tab, event) {
                    if matches!(msg, RendererHostMsg::VisualStateReady { request_id, .. } if request_id == state_id)
                    {
                        ready = true;
                    }
                }
            }
        }
        pump_viz(
            display,
            begin_frames,
            clients,
            first_frames,
            frame_time,
            None,
            &mut dummy_held,
        );
    };

    let eval_js = |view: &mut BrowserView, eval_id: &mut u64, expr: &str| {
        *eval_id += 1;
        let msg = serde_json::json!({
            "id": *eval_id,
            "method": "Runtime.evaluate",
            "params": { "expression": format!("(() => {{ {expr} }})()"), "returnByValue": true }
        })
        .to_string();
        let tab = view.web_contents().tab();
        view.contents_mut(tab)
            .unwrap()
            .devtools_message("s1", msg, false)
            .expect("the command is sent");
    };

    view.navigate(&a_url);
    let main_nav_id = view.web_contents().latest_navigation_id();
    let deadline = Instant::now() + TIMEOUT;
    let mut main_loaded = false;
    while !main_loaded || view.web_contents().has_pending_subframe_loads() {
        assert!(Instant::now() < deadline, "A -> B -> A loads");
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            None,
            &mut held_frames,
        );
        if let Ok((tab, event)) = host_rx.recv_timeout(Duration::from_millis(10)) {
            for (delivered_tab, msg) in view.on_contents_event(tab, event) {
                if delivered_tab == TabId(0)
                    && matches!(
                        msg,
                        RendererHostMsg::DidFinishLoad { navigation_id, .. }
                            if navigation_id == main_nav_id
                    )
                {
                    main_loaded = true;
                }
            }
        }
    }
    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        1,
    );
    let top = view
        .web_view_bounds(TabId(0))
        .expect("web view bounds")
        .y
        .round() as u32;

    // 1. Nested A -> B -> A resize (B grows from 120x80 to 240x160; inner A is
    //    50%x50% centered inside B, so inner A moves/grows from (50..110, 40..80)
    //    to (80..200, 60..140) in document coordinates).
    let before = readback(&mut display);
    assert_eq!(
        px_of(&before, 10, top + 10),
        [255, 0, 0, 255],
        "outer A red"
    );
    assert_eq!(
        px_of(&before, 30, top + 30),
        [0, 200, 0, 255],
        "middle B green"
    );
    assert_eq!(
        px_of(&before, 80, top + 60),
        [255, 255, 0, 255],
        "inner A yellow"
    );
    assert_eq!(
        px_of(&before, 160, top + 110),
        [255, 0, 0, 255],
        "outside B red"
    );

    eval_js(
        &mut view,
        &mut eval_id,
        "const f = document.getElementById('f'); f.style.width = '240px'; f.style.height = '160px';",
    );
    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        2,
    );
    let after_aba = readback(&mut display);
    assert_eq!(
        px_of(&after_aba, 10, top + 10),
        [255, 0, 0, 255],
        "outer A red after resize"
    );
    assert_eq!(
        px_of(&after_aba, 240, top + 160),
        [0, 200, 0, 255],
        "expanded B green"
    );
    assert_eq!(
        px_of(&after_aba, 160, top + 110),
        [255, 255, 0, 255],
        "responsive inner A (in Process A) resized inside B"
    );

    // 2. Crash B while outer A is pending on a grow resize: Viz immediately
    //    early-unblocks outer A without waiting 4 deadline ticks, draws the
    //    Sad Frame, and recovers cleanly when navigated to c.test (blue).
    let (child, r_b, b_sink) = {
        let tree = view.web_contents().frame_tree();
        let child = tree.children(tree.root())[0];
        (
            child,
            tree.renderer_id(child).unwrap(),
            tree.frame_sink_id(child).unwrap(),
        )
    };
    let hold_sink = Some(b_sink);
    eval_js(
        &mut view,
        &mut eval_id,
        "const f = document.getElementById('f'); f.style.width = '300px'; f.style.height = '180px';",
    );
    let deadline = Instant::now() + TIMEOUT;
    while !display.has_pending_surfaces() {
        assert!(
            Instant::now() < deadline,
            "outer A enters pending before child crash"
        );
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            hold_sink,
            &mut held_frames,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    // Crash B without calling tick_deadlines(): InvalidateFrameSinkId /
    // UnregisterFrameSinkHierarchy must unblock outer A immediately.
    held_frames.clear();
    view.update_contents(TabId(0), |contents, hosts| {
        contents.received_bad_message_from(hosts, r_b, browser::BadMessageReason::Channel);
    });
    assert!(view.web_contents().frame_tree().is_crashed(child));
    pump_viz(
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        None,
        &mut held_frames,
    );
    assert!(
        !display.has_pending_surfaces(),
        "child crash must early-unblock pending parent immediately without 4 deadline ticks"
    );

    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        3,
    );
    let crashed = readback(&mut display);
    assert_rgba_near(
        px_of(&crashed, 35, top + 35),
        [248, 249, 250, 255],
        2,
        "sad frame gray after crash",
    );

    // Recover by navigating `#f` to c.test (blue).
    eval_js(
        &mut view,
        &mut eval_id,
        &format!("document.getElementById('f').src = '{c_url}';"),
    );
    let deadline = Instant::now() + TIMEOUT;
    while {
        let tree = view.web_contents().frame_tree();
        let child = tree.children(tree.root())[0];
        tree.is_crashed(child)
            || tree.url(child) != Some(c_url.as_str())
            || view.web_contents().has_pending_subframe_loads()
    } {
        assert!(Instant::now() < deadline, "c.test recovers crashed iframe");
        pump_viz(
            &mut display,
            &mut begin_frames,
            &mut clients,
            &mut first_frames,
            &mut frame_time,
            None,
            &mut held_frames,
        );
        while let Ok((tab, event)) = host_rx.try_recv() {
            let _ = view.on_contents_event(tab, event);
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    sync_state(
        &mut view,
        &mut display,
        &mut begin_frames,
        &mut clients,
        &mut first_frames,
        &mut frame_time,
        4,
    );
    let recovered = readback(&mut display);
    assert_eq!(
        px_of(&recovered, 150, top + 100),
        [0, 0, 255, 255],
        "recovered blue OOPIF"
    );

    view.shutdown();
}

#[test]
fn oopif_pixel_nested_aba_resize_and_crash_early_unblock_in_process() {
    run_oopif_nested_aba_resize_and_crash_early_unblock(in_process());
}

#[test]
fn oopif_pixel_nested_aba_resize_and_crash_early_unblock_multi_process() {
    run_oopif_nested_aba_resize_and_crash_early_unblock(multi_process());
}

/// Cross-site OOPIF (`a.test` -> `b.test`) Permissions Policy end-to-end:
/// verifies HTTP `Permissions-Policy` header parsing, `<iframe allow>`
/// cross-process delegation, monotonic non-escalation (`screen-wake-lock=()`
/// cannot be re-enabled by `allow="screen-wake-lock *"`), and `sync-xhr`
/// enforcement across separate renderer processes.
fn run_oopif_permissions_policy(launcher: RendererLauncher) {
    let b_srv = server(&[
        ("/ping", Route::ok("text/plain", "pong")),
        (
            "/check",
            Route::ok(
                "text/html",
                r#"<!doctype html><script>
                const id = new URLSearchParams(location.search).get('id');
                const pp = document.permissionsPolicy;
                let syncXhr = 'ok';
                try {
                    const x = new XMLHttpRequest();
                    x.open('GET', '/ping', false);
                    x.send();
                    syncXhr = 'status:' + x.status;
                } catch (e) {
                    syncXhr = e.name;
                }
                parent.postMessage({
                    id,
                    geo: pp.allowsFeature('geolocation'),
                    wl: pp.allowsFeature('screen-wake-lock'),
                    sx: pp.allowsFeature('sync-xhr'),
                    syncXhr,
                }, '*');
                </script>"#,
            ),
        ),
    ]);
    let b_origin = b_srv.url_for_host("b.test", "");
    let b_origin = b_origin.trim_end_matches('/');
    let b_check_1 = b_srv.url_for_host("b.test", "/check?id=f1");
    let b_check_2 = b_srv.url_for_host("b.test", "/check?id=f2");

    let top_html = format!(
        r#"<!doctype html>
        <iframe id="f1" src="{b_check_1}" allow="geolocation; screen-wake-lock *; sync-xhr 'none'"></iframe>
        <iframe id="f2" src="{b_check_2}"></iframe>
        <script>
        const got = {{}};
        window.addEventListener('message', (e) => {{
            got[e.data.id] = `${{e.data.geo}},${{e.data.wl}},${{e.data.sx}},${{e.data.syncXhr}}`;
            if (got.f1 && got.f2) {{
                document.title = `DONE:${{got.f1}}|${{got.f2}}`;
            }}
        }});
        </script>"#
    );
    let a_srv = server(&[(
        "/",
        Route::ok("text/html", top_html).with_header(
            "Permissions-Policy",
            &format!(r#"geolocation=(self "{b_origin}"), screen-wake-lock=()"#),
        ),
    )]);
    let a_url = a_srv.url_for_host("a.test", "/");

    let mut h = Harness::start(launcher);
    h.view.navigate(&a_url);
    h.until(|view| view.web_contents().title().starts_with("DONE:"));

    assert_eq!(
        h.view.web_contents().title(),
        "DONE:true,false,false,NetworkError|false,false,true,status:200"
    );

    // Confirm both `b.test` iframes live out-of-process from `a.test`.
    assert_eq!(h.view.hosts().len(), 2);
    let tree = h.view.web_contents().frame_tree();
    let root = tree.root();
    let root_r = tree.renderer_id(root).expect("root renderer");
    let children = tree.children(root);
    assert_eq!(children.len(), 2);
    let child0_r = tree.renderer_id(children[0]).expect("child 0 renderer");
    let child1_r = tree.renderer_id(children[1]).expect("child 1 renderer");
    assert_ne!(child0_r, root_r, "b.test child 0 must run out-of-process");
    assert_eq!(
        child0_r, child1_r,
        "same-site b.test children share Process B"
    );

    h.shutdown();
}

#[test]
fn oopif_permissions_policy_in_process() {
    run_oopif_permissions_policy(in_process());
}

#[test]
fn oopif_permissions_policy_multi_process() {
    run_oopif_permissions_policy(multi_process());
}

/// Cross-site OOPIF (`http://localhost` -> `http://127.0.0.1`, both distinct
/// sites and potentially trustworthy secure contexts) end-to-end verification
/// of UA Client Hints delegation, `Accept-Language`, `navigator.userAgentData`
/// gated by `ch-ua-high-entropy-values`, and cross-process HTTP `204` iframe
/// load completion.
fn run_oopif_client_hints_user_agent_data_and_204(launcher: RendererLauncher) {
    let b_srv = server(&[
        (
            "/sub",
            Route::ok("text/plain", "sub").with_header("Access-Control-Allow-Origin", "*"),
        ),
        (
            "/frame-allow",
            Route::ok(
                "text/html",
                r#"<!doctype html><script>
                (async () => {
                    const ua = navigator.userAgentData;
                    const vals = await ua.getHighEntropyValues(['architecture', 'bitness']);
                    parent.postMessage({
                        id: 'allow',
                        secure: isSecureContext,
                        frozen: Object.isFrozen(ua.brands),
                        sameBrands: ua.brands === ua.brands,
                        hasArch: 'architecture' in vals,
                        hasBitness: 'bitness' in vals,
                        mobile: vals.mobile,
                    }, '*');
                })();
                </script>"#,
            ),
        ),
        (
            "/frame-plain",
            Route::ok(
                "text/html",
                r#"<!doctype html><script>
                parent.postMessage({ id: 'plain', ok: true }, '*');
                </script>"#,
            ),
        ),
        ("/204", Route::new(204, b"")),
    ]);
    let b_sub = b_srv.url("/sub");
    let b_allow = b_srv.url("/frame-allow");
    let b_plain = b_srv.url("/frame-plain");
    let b_204 = b_srv.url("/204");

    let top_html = format!(
        r#"<!doctype html>
        <iframe id="f-allow" src="{b_allow}" allow="ch-ua-arch"></iframe>
        <iframe id="f-plain" src="{b_plain}"></iframe>
        <iframe id="f-204" src="{b_204}" onload="window.__bad204 = true"></iframe>
        <script>
        let fetched = false;
        let loaded = false;
        let allowMsg = null;
        let plainOk = false;
        let selfArch = false;
        const maybeDone = () => {{
            if (fetched && loaded && allowMsg && plainOk && selfArch) {{
                document.title = `DONE:${{allowMsg}}|bad204=${{!!window.__bad204}}`;
            }}
        }};
        navigator.userAgentData.getHighEntropyValues(['architecture']).then(v => {{
            selfArch = typeof v.architecture === 'string' && v.architecture.length > 0;
            maybeDone();
        }});
        fetch("{b_sub}").then(() => {{ fetched = true; maybeDone(); }});
        window.addEventListener('load', () => {{ loaded = true; maybeDone(); }});
        window.addEventListener('message', (e) => {{
            if (e.data && e.data.id === 'allow') {{
                allowMsg = `${{e.data.secure}},${{e.data.frozen}},${{e.data.sameBrands}},${{e.data.hasArch}},${{e.data.hasBitness}},${{e.data.mobile}}`;
            }} else if (e.data && e.data.id === 'plain') {{
                plainOk = true;
            }}
            maybeDone();
        }});
        </script>"#
    );
    let a_srv = server(&[(
        "/",
        Route::ok("text/html", top_html)
            .with_header("Accept-CH", "Sec-CH-UA-Arch, Sec-CH-UA-Platform-Version")
            .with_header(
                "Permissions-Policy",
                "ch-ua-platform-version=*, ch-ua-high-entropy-values=(self)",
            ),
    )]);
    let a_url = a_srv.url_for_host("localhost", "/");

    let mut h = Harness::start(launcher);
    h.view.navigate(&a_url);
    h.until(|view| view.web_contents().title().starts_with("DONE:"));

    assert_eq!(
        h.view.web_contents().title(),
        "DONE:true,true,true,false,false,false|bad204=false"
    );

    // Confirm `localhost` and `127.0.0.1` run in separate renderer processes.
    assert_eq!(h.view.hosts().len(), 2);
    let tree = h.view.web_contents().frame_tree();
    let root = tree.root();
    let root_r = tree.renderer_id(root).expect("root renderer");
    let b_children: Vec<_> = tree
        .children(root)
        .iter()
        .copied()
        .filter(|&c| {
            tree.url(c)
                .is_some_and(|u| u.starts_with("http://127.0.0.1:"))
        })
        .collect();
    assert_eq!(b_children.len(), 2);
    for child in b_children {
        assert_ne!(
            tree.renderer_id(child),
            Some(root_r),
            "127.0.0.1 child must run out-of-process from localhost parent"
        );
    }

    // Verify HTTP headers received by cross-site `127.0.0.1`.
    let reqs = b_srv.requests();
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

    let frame_204 = find("/204");
    assert!(frame_204.header("sec-ch-ua").is_some());

    h.shutdown();
}

#[test]
fn oopif_client_hints_user_agent_data_and_204_in_process() {
    run_oopif_client_hints_user_agent_data_and_204(in_process());
}

#[test]
fn oopif_client_hints_user_agent_data_and_204_multi_process() {
    run_oopif_client_hints_user_agent_data_and_204(multi_process());
}
