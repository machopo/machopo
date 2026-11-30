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
    clients: HashMap<protocol::viz::FrameSinkId, protocol::viz::BeginFrameObserver>,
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
            clients: HashMap::new(),
            frame_time: 0.0,
            delivered: Vec::new(),
        }
    }

    fn drain_viz(&mut self) {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, observer) => {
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
                        frame,
                        ..
                    } = &msg
                        && let Some(client) = self.clients.get(&sink)
                    {
                        client.on_frame_token(frame.metadata.frame_token);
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
        let frame = shell::headless::render_site_per_process(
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

/// Headless `--site-per-process` waits for slow cross-process subframes to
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
    let frame = shell::headless::render_site_per_process(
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
    let frame = shell::headless::render_site_per_process(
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
    let frame = shell::headless::render_site_per_process(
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
    let frame = shell::headless::render_site_per_process_after_input(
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
    let frame = shell::headless::render_site_per_process_after_input(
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
    let frame = shell::headless::render_site_per_process(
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
    let frame = shell::headless::render_site_per_process(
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

    let frame = shell::headless::render_site_per_process(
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
    let abc = shell::headless::render_site_per_process(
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
    let aba = shell::headless::render_site_per_process(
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
    let mut view = BrowserView::new(
        first,
        hosts,
        viz_tx,
        Some(images),
        true,
        Box::new(NoClipboard),
    );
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
                VizMsg::RegisterFrameSinkId(sink, observer) => {
                    let bf = observer.clone();
                    display.add_frame_sink(sink);
                    begin_frames.add_client(sink, Box::new(move |args| bf.on_begin_frame(args)));
                    clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    begin_frames.remove_client(sink);
                    clients.remove(&sink);
                    first_frames.remove(&sink);
                    display.remove_frame_sink(sink);
                }
                VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                    display.register_frame_sink_hierarchy(parent, child);
                }
                VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                    display.unregister_frame_sink_hierarchy(parent, child);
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
                    let token = frame.metadata.frame_token;
                    display.submit_compositor_frame(sink, local_surface_id, frame);
                    if let Some(client) = clients.get(&sink) {
                        if first_frames.insert(sink) {
                            client.on_first_frame();
                        }
                        client.on_frame_token(token);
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
    view.web_contents().devtools_message("s1", eval, false);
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

/// Real `machopo --remote-debugging-pipe --headless --site-per-process`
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
            "--site-per-process",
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
