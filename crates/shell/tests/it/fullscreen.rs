//! Dual-mode (in-process + real multi-process OS PID) Stage 2 Fullscreen API
//! end-to-end tests:
//! - `BeginMainFrame` timing (`promise.catch` -> `fullscreenerror` -> same-frame
//!   `rAF` before `setTimeout(0)`; `fullscreenchange` -> same-frame `rAF` before
//!   `setTimeout(0)`) and disconnect-before-grant rollback (`DidExitFullscreenLocal`).
//! - Cross-origin OOPIF (`a.test` -> `b.test` / `c.test` / `d.test`):
//!   `<iframe allowfullscreen>` / `Permissions-Policy: fullscreen`, cross-process
//!   ancestor `<iframe>` fullscreen sync, cross-process user activation
//!   consumption, parent-initiated `exitFullscreen()`, stacked parent + OOPIF
//!   child restoration without tab-fullscreen flicker, Browser-initiated
//!   `exit_fullscreen()`, and child OOPIF crash recovery.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::site_per_process::{begin_frames_to, viz_tells_the_browser};
use browser::{
    BadMessageReason, ChildProcess, ContentsEvent, HostMappingRules, NetworkContextParams,
    NewWindowParams, Profile, RenderProcessHosts, RendererFlags, RendererLauncher,
    StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::{PointF, RectF, Size};
use net::test_server::{Route, TestServer};
use protocol::TabId;
use protocol::input::MouseButton;
use protocol::renderer::{CursorType, RendererHostMsg};
use protocol::viz::{CompositorFrameSinkMsg, CopyOutputRequestId, FrameSinkId, VizMsg};
use shell::browser_view::{BROWSER_FRAME_SINK, BrowserView, Command as BrowserCommand, TabFactory};
use shell::chrome::UiLayout;
use shell::keyboard::KeyInput;
use shell::omnibox::Clipboard;
use viz::{BeginFrameSource, Display, GpuSharedImages, WgpuRenderer};
use winit::keyboard::{Key, NamedKey};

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
    fn write(&mut self, _: &str) -> bool {
        false
    }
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
            ChildProcess::new(command)
        }),
        wasm_engine: false,
    }
}

struct FullscreenTabs {
    launcher: RendererLauncher,
    flags: RendererFlags,
    viz: Sender<VizMsg>,
    host: Sender<(Option<TabId>, ContentsEvent)>,
    partition: StoragePartition,
}

impl TabFactory for FullscreenTabs {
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
            self.partition.clone(),
            Box::new(move |tab, ev| {
                let _ = host.send((tab, ev));
            }),
        )
        .map_err(|e| format!("failed to start renderer: {e}"))?;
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

struct FullscreenHarness {
    view: BrowserView,
    display: Display<WgpuRenderer>,
    viz_rx: crate::site_per_process::CheckedByViz,
    host_rx: Receiver<(Option<TabId>, ContentsEvent)>,
    begin_frames: BeginFrameSource,
    clients: HashMap<FrameSinkId, protocol::viz::FrameSinkClient>,
    /// Where what Viz tells the browser reaches the tabs\' events.
    viz_host: Sender<(Option<TabId>, ContentsEvent)>,
    frame_time: f64,
    next_state_id: u64,
    fullscreen_events: Vec<bool>,
}

impl FullscreenHarness {
    fn start(launcher: RendererLauncher, size: Size) -> Self {
        let images = GpuSharedImages::new();
        let display = Display::new(
            WgpuRenderer::offscreen(size, images.clone()).expect("GPU adapter"),
            BROWSER_FRAME_SINK,
        );
        let (viz_tx, viz_rx) = unbounded::<VizMsg>();
        let (host_tx, host_rx) = unbounded();
        let viz_host = host_tx.clone();
        let viz_rx = crate::site_per_process::CheckedByViz::new(viz_rx, viz_host.clone());
        let partition = StoragePartition::new(
            &Profile::in_memory(),
            NetworkContextParams {
                user_agent: browser::user_agent(),
                host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
                    .expect("host mapping parses"),
                ..Default::default()
            },
        )
        .expect("storage");
        let mut hosts = RenderProcessHosts::new();
        let mut factory = FullscreenTabs {
            launcher,
            flags: RendererFlags {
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
            viz: viz_tx.clone(),
            host: host_tx,
            partition,
        };
        let first = factory.create(&mut hosts, TabId(0)).expect("tab starts");
        let mut view = BrowserView::new(first, hosts, viz_tx, true, Box::new(NoClipboard));
        view.set_tab_factory(Box::new(factory));
        view.resize(size, 1.0);
        Self {
            view,
            display,
            viz_rx,
            host_rx,
            begin_frames: BeginFrameSource::new(),
            clients: HashMap::new(),
            viz_host,
            frame_time: 0.0,
            next_state_id: 1,
            fullscreen_events: Vec::new(),
        }
    }

    fn pump_viz(&mut self) {
        while let Ok(msg) = self.viz_rx.try_recv() {
            if let VizMsg::FrameSink(sink, ref sink_msg) = msg {
                self.begin_frames.did_receive(sink, sink_msg);
            }
            match msg {
                VizMsg::RegisterFrameSinkId(sink, process, observer) => {
                    let bf = observer.clone();
                    self.display.add_frame_sink(sink, process);
                    self.begin_frames.add_client(sink, begin_frames_to(bf));
                    self.clients.insert(sink, observer);
                }
                VizMsg::InvalidateFrameSinkId(sink) => {
                    self.begin_frames.remove_client(sink);
                    self.clients.remove(&sink);
                    viz_tells_the_browser(&self.viz_host, self.display.remove_frame_sink(sink));
                }
                VizMsg::RegisterFrameSinkHierarchy { parent, child } => {
                    self.display.register_frame_sink_hierarchy(parent, child);
                }
                VizMsg::UnregisterFrameSinkHierarchy { parent, child } => {
                    viz_tells_the_browser(
                        &self.viz_host,
                        self.display.unregister_frame_sink_hierarchy(parent, child),
                    );
                }
                VizMsg::FrameSink(
                    sink,
                    CompositorFrameSinkMsg::CreateSharedImage {
                        mailbox,
                        size,
                        pixels,
                        ..
                    },
                ) => {
                    self.display
                        .create_shared_image(sink, mailbox, size, &pixels);
                    self.display.flush_shared_images();
                    drop(pixels);
                    if let Some(client) = self.clients.get(&sink) {
                        client.send(
                            protocol::viz::CompositorFrameSinkClientMsg::SharedImagePixelsReturned(
                                mailbox,
                            ),
                        );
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
                    viz_tells_the_browser(
                        &self.viz_host,
                        self.display
                            .submit_compositor_frame(sink, local_surface_id, frame),
                    );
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
            if let ContentsEvent::FullscreenChanged(active) = event {
                self.fullscreen_events.push(active);
            }
            self.view.on_contents_event(tab, event)
        } else {
            Vec::new()
        }
    }

    fn wait_for(&mut self, mut pred: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !pred(self) {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for FullscreenHarness condition (title={:?}, is_fs={}, events={:?})",
                self.view.web_contents().title(),
                self.view.web_contents().is_fullscreen(),
                self.fullscreen_events,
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

    fn capture_pixel(&mut self, x: u32, y: u32) -> [u8; 4] {
        self.pump_viz();
        self.display.request_copy_of_output(CopyOutputRequestId(1));
        assert!(self.display.draw_and_swap(), "display drew copy frame");
        let copy = self
            .display
            .take_copy_results()
            .pop()
            .expect("copy result delivered")
            .1
            .expect("offscreen renderer supports readback");
        let idx = ((y as usize) * (copy.size.width as usize) + (x as usize)) * 4;
        [
            copy.pixels[idx],
            copy.pixels[idx + 1],
            copy.pixels[idx + 2],
            copy.pixels[idx + 3],
        ]
    }

    fn click_tab(&mut self, x: f32, y: f32) {
        let bounds = self
            .view
            .web_view_bounds(TabId(0))
            .expect("web view bounds");
        self.view
            .pointer_moved(PointF::new(bounds.x + x, bounds.y + y));
        self.view.mouse_input(MouseButton::Left, true);
        self.view.mouse_input(MouseButton::Left, false);
        self.wait_for(|h| h.view.web_contents().input_in_flight() == 0);
    }

    fn shutdown(mut self) {
        self.view.shutdown();
        assert!(
            self.view.hosts().is_empty(),
            "BrowserView::shutdown must release every renderer host (remaining: {})",
            self.view.hosts().len()
        );
    }
}

/// Verifies WHATWG Fullscreen / HTML §8.1.7.3 step 12 `BeginMainFrame` timing:
/// 1. Rejected `requestFullscreen()` settles `.catch()` before `fullscreenerror`,
///    and a `rAF` scheduled inside `fullscreenerror` runs in that same frame
///    before `setTimeout(0)`.
/// 2. Granted `requestFullscreen()` fires `fullscreenchange` with updated
///    `fullscreenElement` / `:fullscreen` / `:modal`, and a `rAF` scheduled
///    inside `fullscreenchange` runs in that same frame before `setTimeout(0)`.
/// 3. Removing the target element immediately after `requestFullscreen()` before
///    browser authorization settles rejects the promise, fires `fullscreenerror`,
///    and rolls back browser fullscreen state via `DidExitFullscreenLocal`.
#[test]
fn begin_main_frame_timing_and_disconnect_before_grant_rollback() {
    let html = r#"<!DOCTYPE html>
<style>
  html, body { margin: 0; padding: 0; }
  #enter { position: fixed; left: 0; top: 0; width: 150px; height: 150px; background: #246; }
  #inner { position: fixed; left: 0; top: 0; width: 80px; height: 80px; background: #264; }
  #race { position: fixed; left: 160px; top: 0; width: 150px; height: 150px; background: #642; }
</style>
<div id="enter"><div id="inner">inner</div></div>
<div id="race">race</div>
<script>
const log = [];
function publish() { document.title = log.join('|'); }

// Phase 1: fullscreenerror timing (disconnected element inside rAF).
requestAnimationFrame(() => {
  let rejected = false;
  document.createElement('a').requestFullscreen().catch(() => {
    rejected = true;
    log.push('err-catch');
  });
  document.addEventListener('fullscreenerror', () => {
    log.push('err-event:' + rejected);
    let sawRaf = false;
    setTimeout(() => {
      log.push('err-timeout-after-raf:' + sawRaf);
      publish();
      // Phase 1b: once the frame is idle (no DOM/scroll/observer changes),
      // queue a bare `fullscreenerror` from a timer and verify that
      // `request_next_frame_if_dom_changed` still schedules BeginMainFrame.
      setTimeout(() => {
        document.addEventListener('fullscreenerror', () => {
          log.push('idle-err-fired');
          publish();
        }, { once: true });
        enter.requestFullscreen().catch(() => {});
      }, 80);
    }, 0);
    requestAnimationFrame(() => {
      sawRaf = true;
      log.push('err-raf');
      publish();
    });
  }, { once: true });
});

// Phase 2: fullscreenchange timing + same-frame nested fullscreen on click.
const enter = document.getElementById('enter');
const inner = document.getElementById('inner');
let phase2Step = 0;
enter.addEventListener('click', () => {
  if (phase2Step === 0) {
    phase2Step = 1;
    document.addEventListener('fullscreenchange', () => {
      const ok = document.fullscreenElement === enter
        && enter.matches(':fullscreen')
        && enter.matches(':modal');
      log.push('fs-change:' + ok);
      let sawRaf = false;
      setTimeout(() => {
        log.push('fs-timeout-after-raf:' + sawRaf);
        publish();
      }, 0);
      requestAnimationFrame(() => {
        sawRaf = true;
        log.push('fs-raf');
        publish();
      });
    }, { once: true });
    enter.requestFullscreen().then(() => {
      log.push('enter-resolved');
      publish();
    });
  } else if (phase2Step === 1) {
    phase2Step = 2;
    inner.requestFullscreen().then(() => {
      log.push('nested-entered:' + (document.fullscreenElement === inner));
      return document.exitFullscreen();
    }).then(() => {
      log.push('nested-popped-to-enter:' + (document.fullscreenElement === enter));
      return document.exitFullscreen();
    }).then(() => {
      log.push('exit-resolved:' + (document.fullscreenElement === null));
      publish();
    });
  }
});

// Phase 3: disconnect before browser EnterFullscreen arrives -> rollback!
const race = document.getElementById('race');
race.addEventListener('click', () => {
  document.addEventListener('fullscreenerror', (e) => {
    log.push('race-error-target-doc:' + (e.target === document));
    publish();
  }, { once: true });
  const p = race.requestFullscreen();
  race.remove();
  p.catch((err) => {
    log.push('race-rejected:' + err.name);
    publish();
  });
});
</script>"#;

    let srv = server(&[("/", Route::ok("text/html", html))]);
    let mut h = FullscreenHarness::start(in_process(), Size::new(640, 480));
    h.view.navigate(&srv.url("/"));

    // Wait for Phase 1 + Phase 1b (idle fullscreenerror with zero DOM mutations).
    h.wait_for(|h| h.view.web_contents().title().contains("idle-err-fired"));
    let title = h.view.web_contents().title().to_owned();
    assert!(
        title
            .contains("err-catch|err-event:true|err-raf|err-timeout-after-raf:true|idle-err-fired"),
        "unexpected fullscreenerror timing log: {title}"
    );
    assert!(!h.view.web_contents().is_fullscreen());
    assert!(h.fullscreen_events.is_empty());

    // Phase 2: click #enter -> fullscreenchange -> same-frame rAF -> click again for nested #inner -> exit -> exit.
    h.sync_visual_state();
    h.click_tab(100.0, 100.0);
    h.wait_for(|h| {
        h.view
            .web_contents()
            .title()
            .contains("fs-timeout-after-raf:")
            && h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 1
    });
    let title = h.view.web_contents().title().to_owned();
    assert!(
        title.contains("enter-resolved|fs-change:true|fs-raf"),
        "unexpected fullscreenchange timing log: {title}"
    );
    assert!(
        title.contains("fs-timeout-after-raf:true"),
        "rAF inside fullscreenchange must run before setTimeout(0): {title}"
    );
    assert_eq!(h.fullscreen_events, vec![true]);

    // Click again to nest #inner inside #enter, pop #inner (keeping #enter & tab fullscreen), then exit #enter.
    h.sync_visual_state();
    h.click_tab(40.0, 40.0);
    h.wait_for(|h| {
        h.view.web_contents().title().contains("exit-resolved:true")
            && !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 2
    });
    let title = h.view.web_contents().title().to_owned();
    assert!(
        title.contains("nested-entered:true|nested-popped-to-enter:true|exit-resolved:true"),
        "same-frame nested exit must preserve outer fullscreen element: {title}"
    );
    assert_eq!(h.fullscreen_events, vec![true, false]);

    // Phase 3: click #race -> remove() before browser reply -> rollback to !is_fullscreen().
    h.sync_visual_state();
    h.click_tab(220.0, 60.0);
    h.wait_for(|h| {
        h.view
            .web_contents()
            .title()
            .contains("race-rejected:TypeError")
            && h.view
                .web_contents()
                .title()
                .contains("race-error-target-doc:true")
            && !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 4
    });
    // Browser granted then rolled back via DidExitFullscreenLocal.
    assert_eq!(h.fullscreen_events, vec![true, false, true, false]);
    h.shutdown();
}

/// Runs the full cross-origin OOPIF fullscreen suite in either in-process or
/// real multi-process mode.
fn run_oopif_fullscreen_lifecycle(launcher: RendererLauncher, multi_process: bool) {
    let b_html = r#"<!DOCTYPE html>
<style>html, body, #vid { margin: 0; padding: 0; width: 100%; height: 100%; background: #173; }</style>
<div id="vid">b-video</div>
<script>
const vid = document.getElementById('vid');
function report(tag) {
  parent.postMessage({
    from: 'b',
    tag,
    enabled: document.fullscreenEnabled,
    fs: document.fullscreenElement ? document.fullscreenElement.id : null,
    pseudo: vid.matches(':fullscreen') && vid.matches(':modal'),
    active: navigator.userActivation.isActive,
  }, '*');
}
document.addEventListener('fullscreenchange', () => report('fschange'));
vid.addEventListener('click', () => {
  vid.requestFullscreen().then(() => report('entered'), (e) => report('err:' + e.name));
});
window.addEventListener('message', (e) => {
  if (e.data === 'exit-b') {
    document.exitFullscreen().then(() => report('exited-b'));
  }
});
report('ready');
</script>"#;

    let d_html = r#"<!DOCTYPE html>
<script>
parent.postMessage({ from: 'd', tag: 'ready', enabled: document.fullscreenEnabled }, '*');
</script>"#;

    let srv = server(&[
        ("/b", Route::ok("text/html", b_html)),
        ("/d", Route::ok("text/html", d_html)),
    ]);
    let b_url = srv.url_for_host("b.test", "/b");
    let d_url = srv.url_for_host("d.test", "/d");

    let a_html = format!(
        r#"<!DOCTYPE html>
<style>
  html, body {{ margin: 0; padding: 0; }}
  #outer {{ position: fixed; left: 0; top: 0; width: 420px; height: 240px; background: #224; }}
  #fb {{ position: absolute; left: 0; top: 0; width: 200px; height: 200px; border: 0; }}
  #enter-outer {{ position: absolute; left: 220px; top: 20px; width: 160px; height: 160px; background: #448; }}
  #fdenied {{ position: fixed; left: 0; top: 250px; width: 120px; height: 60px; border: 0; }}
  #removable {{ position: fixed; left: 440px; top: 0; width: 120px; height: 120px; background: #626; }}
  #removable:fullscreen, #removable::backdrop {{ pointer-events: none; }}
</style>
<div id="outer">
  <iframe id="fb" allowfullscreen src="{b_url}"></iframe>
  <div id="enter-outer">outer</div>
</div>
<iframe id="fdenied" src="{d_url}"></iframe>
<div id="removable">removable</div>
<script>
const state = {{
  bReady: false,
  dReady: false,
  bEnabled: null,
  dEnabled: null,
  aEnabled: document.fullscreenEnabled,
  aFs: null,
  aPseudo: false,
  aChanges: 0,
  aActiveAfterB: null,
  bFs: null,
  bPseudo: false,
  bChanges: 0,
  lastTag: '',
}};
function sync() {{
  document.title = JSON.stringify(state);
}}
const outer = document.getElementById('outer');
const fb = document.getElementById('fb');
const removable = document.getElementById('removable');
removable.addEventListener('click', () => {{
  removable.requestFullscreen().then(() => {{
    state.lastTag = 'removable-entered';
    sync();
  }});
}});
document.addEventListener('fullscreenchange', () => {{
  state.aChanges += 1;
  state.aFs = document.fullscreenElement ? document.fullscreenElement.id : null;
  state.aPseudo = document.fullscreenElement
    ? (document.fullscreenElement.matches(':fullscreen') && document.fullscreenElement.matches(':modal'))
    : false;
  sync();
}});
document.getElementById('enter-outer').addEventListener('click', () => {{
  outer.requestFullscreen().then(() => {{
    state.lastTag = 'outer-entered';
    sync();
  }});
}});
window.addEventListener('message', (e) => {{
  const m = e.data;
  if (!m || !m.from) return;
  if (m.from === 'd') {{
    state.dReady = true;
    state.dEnabled = m.enabled;
  }} else if (m.from === 'b') {{
    if (m.tag === 'ready') {{
      state.bReady = true;
      state.bEnabled = m.enabled;
    }} else if (m.tag === 'fschange') {{
      state.bChanges += 1;
      state.bFs = m.fs;
      state.bPseudo = m.pseudo;
    }} else if (m.tag === 'entered') {{
      state.aActiveAfterB = navigator.userActivation.isActive;
      state.lastTag = 'b-entered';
    }} else {{
      state.lastTag = m.tag;
    }}
  }}
  sync();
}});
window.__parentExit = () => document.exitFullscreen();
window.__childExit = () => fb.contentWindow.postMessage('exit-b', '*');
window.__removeUnderneath = () => removable.remove();
sync();
</script>"#
    );

    let top_srv = server(&[("/", Route::ok("text/html", a_html))]);
    let a_url = top_srv.url_for_host("a.test", "/");

    let mut h = FullscreenHarness::start(launcher, Size::new(640, 480));
    h.view.navigate(&a_url);
    h.wait_for(|h| {
        let t = h.view.web_contents().title();
        t.contains("\"bReady\":true") && t.contains("\"dReady\":true")
    });

    // Verify OOPIF process isolation (distinct RendererIds and OS PIDs).
    let (r_a, r_b, r_d, child_b) = {
        let tab = h.view.contents(TabId(0)).unwrap();
        let root = tab.frame_tree().root();
        let children = tab.frame_tree().children(root);
        assert_eq!(children.len(), 2);
        let cb = children[0];
        let cd = children[1];
        let ra = tab.frame_tree().renderer_id(root).unwrap();
        let rb = tab.frame_tree().renderer_id(cb).unwrap();
        let rd = tab.frame_tree().renderer_id(cd).unwrap();
        assert_ne!(ra, rb);
        assert_ne!(ra, rd);
        assert_ne!(rb, rd);
        if multi_process {
            let pid_a = tab.frame_pid(h.view.hosts(), root).unwrap();
            let pid_b = tab.frame_pid(h.view.hosts(), cb).unwrap();
            let pid_d = tab.frame_pid(h.view.hosts(), cd).unwrap();
            assert_ne!(pid_a, pid_b);
            assert_ne!(pid_a, pid_d);
            assert_ne!(pid_b, pid_d);
        }
        (ra, rb, rd, cb)
    };
    let _ = (r_a, r_d);

    let state: serde_json::Value = serde_json::from_str(h.view.web_contents().title()).unwrap();
    assert_eq!(state["aEnabled"], true);
    assert_eq!(
        state["bEnabled"], true,
        "<iframe allowfullscreen> enables fullscreen"
    );
    assert_eq!(
        state["dEnabled"], false,
        "cross-origin iframe without allowfullscreen/allow must have fullscreenEnabled === false"
    );

    // Phase 1: click inside b.test OOPIF -> both b.test and ancestor a.test enter fullscreen.
    h.sync_visual_state();
    h.click_tab(80.0, 80.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 1
            && v["aFs"] == "fb"
            && v["aPseudo"] == true
            && v["bFs"] == "vid"
            && v["bPseudo"] == true
            && v["lastTag"] == "b-entered"
    });
    let state: serde_json::Value = serde_json::from_str(h.view.web_contents().title()).unwrap();
    assert_eq!(
        state["aActiveAfterB"], false,
        "requestFullscreen() in cross-origin OOPIF must consume transient activation across processes"
    );
    assert_eq!(h.fullscreen_events, vec![true]);

    // Phase 2: parent a.test exits fullscreen -> unwinds BOTH b.test and a.test.
    h.view
        .contents_mut(TabId(0))
        .unwrap()
        .devtools_attach("fs-test");
    assert!(
        h.view
            .contents_mut(TabId(0))
            .unwrap()
            .devtools_message(
                "fs-test",
                r#"{"id":1,"method":"Runtime.evaluate","params":{"expression":"window.__parentExit()"}}"#
                    .to_owned(),
                false,
            )
            .is_ok()
    );
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 2
            && v["aFs"].is_null()
            && v["bFs"].is_null()
    });
    assert_eq!(h.fullscreen_events, vec![true, false]);

    // Phase 3: stacked parent #outer -> child OOPIF b.test -> child exits -> parent #outer restored!
    h.sync_visual_state();
    h.click_tab(280.0, 80.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 3
            && v["aFs"] == "outer"
    });
    assert_eq!(h.fullscreen_events, vec![true, false, true]);

    // Now click inside b.test (which is positioned inside #outer at 0..200, 0..200).
    h.sync_visual_state();
    h.click_tab(80.0, 80.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.web_contents().is_fullscreen() && v["aFs"] == "fb" && v["bFs"] == "vid"
    });
    // Still NO FullscreenChanged(false) flicker!
    assert_eq!(h.fullscreen_events, vec![true, false, true]);

    // Ask b.test to call document.exitFullscreen() -> a.test restores #outer, tab stays fullscreen!
    assert!(
        h.view
            .contents_mut(TabId(0))
            .unwrap()
            .devtools_message(
                "fs-test",
                r#"{"id":2,"method":"Runtime.evaluate","params":{"expression":"window.__childExit()"}}"#
                    .to_owned(),
                false,
            )
            .is_ok()
    );
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        v["bFs"].is_null() && v["aFs"] == "outer" && v["lastTag"] == "exited-b"
    });
    assert!(h.view.web_contents().is_fullscreen());
    assert_eq!(h.fullscreen_events, vec![true, false, true]);

    // Browser-initiated exit_fullscreen() exits #outer cleanly.
    h.view.contents_mut(TabId(0)).unwrap().exit_fullscreen();
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 4
            && v["aFs"].is_null()
    });
    assert_eq!(h.fullscreen_events, vec![true, false, true, false]);

    // Phase 3b: enter #removable (pointer-events:none in :fullscreen), then click b.test
    // underneath, remove #removable while b.test is fullscreen, then exit b.test ->
    // parent pops fb, discovers empty stack, sends DidExitFullscreenLocal -> tab exits!
    h.sync_visual_state();
    h.click_tab(480.0, 50.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 5
            && v["aFs"] == "removable"
    });
    assert_eq!(h.fullscreen_events, vec![true, false, true, false, true]);

    h.sync_visual_state();
    h.click_tab(80.0, 80.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.web_contents().is_fullscreen() && v["aFs"] == "fb" && v["bFs"] == "vid"
    });
    assert!(
        h.view
            .contents_mut(TabId(0))
            .unwrap()
            .devtools_message(
                "fs-test",
                r#"{"id":3,"method":"Runtime.evaluate","params":{"expression":"window.__removeUnderneath(); window.__childExit()"}}"#
                    .to_owned(),
                false,
            )
            .is_ok()
    );
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 6
            && v["aFs"].is_null()
            && v["bFs"].is_null()
    });
    assert_eq!(
        h.fullscreen_events,
        vec![true, false, true, false, true, false]
    );

    // Phase 4: enter fullscreen in b.test, then crash b.test OOPIF -> a.test stays alive and exits fullscreen!
    h.sync_visual_state();
    h.click_tab(80.0, 80.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 7
            && v["aFs"] == "fb"
            && v["bFs"] == "vid"
    });
    assert_eq!(
        h.fullscreen_events,
        vec![true, false, true, false, true, false, true]
    );

    let _ = h.view.on_contents_event(
        Some(TabId(0)),
        ContentsEvent::BadMessage {
            renderer: r_b,
            reason: BadMessageReason::Channel,
        },
    );
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 8
            && v["aFs"].is_null()
    });
    assert!(
        !h.view.web_contents().is_crashed(),
        "main tab must remain alive"
    );
    assert!(h.view.web_contents().frame_tree().is_crashed(child_b));
    assert_eq!(
        h.fullscreen_events,
        vec![true, false, true, false, true, false, true, false]
    );

    h.shutdown();
}

#[test]
fn oopif_fullscreen_lifecycle_in_process() {
    run_oopif_fullscreen_lifecycle(in_process(), false);
}

#[test]
fn oopif_fullscreen_lifecycle_multi_process() {
    run_oopif_fullscreen_lifecycle(multi_process(), true);
}

/// Verifies Stage 3 Shell UI / Chrome / ExclusiveAccessBubble / Browser Escape
/// behavior end-to-end:
/// - Chrome hiding and full-window `WebViewSlot` expansion (`radius = 0`) in
///   both Horizontal and Sidebar layouts (including collapsed sidebar).
/// - `ExclusiveAccessBubble` display when enabled, pointer pass-through to the
///   underlying fullscreen page, 3-second deadline expiry, and suppression when
///   disabled (automation / screenshot mode).
/// - Browser-level forced `Escape` interception (page `keydown` `preventDefault()`
///   never receives `Escape`, repeat `Escape` is ignored).
/// - `Command::FocusLocation` does not focus the hidden omnibox in fullscreen.
/// - Independent `browser_fullscreen` + `tab_fullscreen` stack and external
///   `on_os_exited_fullscreen()` synchronization.
/// - Tab switch and tab close cleanly restore chrome.
#[test]
fn fullscreen_chrome_hiding_escape_interception_bubble_and_os_exit() {
    let html = r#"<!DOCTYPE html>
<style>
  html, body { margin: 0; padding: 0; width: 100%; height: 100%; }
  #stage { position: fixed; inset: 0; background: #e02020; }
</style>
<div id="stage">stage</div>
<script>
const state = {
  fs: null,
  w: window.innerWidth,
  h: window.innerHeight,
  escKeydowns: 0,
  escKeyups: 0,
  otherKeys: 0,
  clicks: [],
};
function sync() {
  state.fs = document.fullscreenElement ? document.fullscreenElement.id : null;
  state.w = window.innerWidth;
  state.h = window.innerHeight;
  document.title = JSON.stringify(state);
}
const stage = document.getElementById('stage');
stage.addEventListener('click', (e) => {
  state.clicks.push([Math.round(e.clientX), Math.round(e.clientY)]);
  if (!document.fullscreenElement) {
    stage.requestFullscreen().then(sync);
  } else {
    sync();
  }
});
window.addEventListener('keydown', (e) => {
  if (e.key === 'Escape') {
    e.preventDefault();
    state.escKeydowns += 1;
  } else {
    state.otherKeys += 1;
  }
  sync();
});
window.addEventListener('keyup', (e) => {
  if (e.key === 'Escape') {
    state.escKeyups += 1;
    sync();
  }
});
document.addEventListener('fullscreenchange', sync);
window.addEventListener('resize', sync);
sync();
</script>"#;

    let srv = server(&[("/", Route::ok("text/html", html))]);
    let mut h = FullscreenHarness::start(in_process(), Size::new(800, 600));
    h.view.set_show_fullscreen_bubble(true);
    h.view.navigate(&srv.url("/"));
    h.wait_for(|h| h.view.web_contents().title().contains("\"w\":800"));

    // 1. Horizontal layout reserves tab strip + toolbar before fullscreen.
    let normal_horizontal = h.view.web_view_bounds(TabId(0)).unwrap();
    assert!(normal_horizontal.y > 0.0 && normal_horizontal.height < 600.0);
    assert!(!h.view.is_tab_fullscreen());
    assert!(!h.view.wants_window_fullscreen());

    // Enter fullscreen by clicking the stage.
    h.sync_visual_state();
    h.click_tab(100.0, 100.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.is_tab_fullscreen()
            && h.fullscreen_events.len() == 1
            && v["fs"] == "stage"
            && v["w"] == 800
            && v["h"] == 600
    });
    assert!(h.view.wants_window_fullscreen());
    assert_eq!(
        h.view.web_view_bounds(TabId(0)),
        Some(RectF::new(0.0, 0.0, 800.0, 600.0))
    );

    // 2. ExclusiveAccessBubble is mounted, centered near top, composites ABOVE
    // the fullscreen SurfaceLayer, and passes clicks straight through.
    assert!(h.view.is_fullscreen_bubble_visible());
    let bubble_rect = h
        .view
        .fullscreen_bubble_rect()
        .expect("fullscreen bubble visible when enabled");
    assert_eq!(bubble_rect.y, shell::fullscreen_bubble::TOP_MARGIN);
    let bx = bubble_rect.x + bubble_rect.width / 2.0;
    let by = bubble_rect.y + bubble_rect.height / 2.0;
    assert!((bx - 400.0).abs() <= 1.0);

    // Sample a pill background pixel (inside left pill padding, clear of text)
    // to confirm the dark semi-transparent bubble composites over the red page.
    h.sync_visual_state();
    let sample_x = (bubble_rect.x + 8.0).round() as u32;
    let sample_y = by.round() as u32;
    let over_pill = h.capture_pixel(sample_x, sample_y);
    assert!(
        over_pill[0] < 120,
        "fullscreen bubble layer must composite above SurfaceLayer (sample pixel={over_pill:?})"
    );

    let clicks_before = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title())
        .unwrap()["clicks"]
        .as_array()
        .unwrap()
        .len();
    h.view.pointer_moved(PointF::new(bx, by));
    h.view.mouse_input(MouseButton::Left, true);
    h.view.mouse_input(MouseButton::Left, false);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        v["clicks"]
            .as_array()
            .is_some_and(|a| a.len() > clicks_before)
    });

    // 3. FocusLocation (Cmd/Ctrl+L) must not steal keyboard focus to the hidden omnibox.
    h.view.run(BrowserCommand::FocusLocation);
    let key_a = KeyInput::press(Key::Character("a".into()), Some("a".into()));
    h.view.key(&key_a);
    h.view.key(&key_a.release());
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        v["otherKeys"] == 1
    });

    // 4. 3-second ExclusiveAccessBubble deadline auto-hides the pill without exiting fullscreen.
    let deadline = h
        .view
        .next_deadline()
        .expect("fullscreen bubble deadline scheduled");
    assert!(
        !h.view
            .tick_fullscreen_bubble(deadline - Duration::from_millis(1))
    );
    assert!(h.view.is_fullscreen_bubble_visible());
    assert!(h.view.tick_fullscreen_bubble(deadline));
    assert!(!h.view.is_fullscreen_bubble_visible());
    assert!(h.view.fullscreen_bubble_rect().is_none());
    assert!(h.view.is_tab_fullscreen());
    // Once hidden, the sampled pixel reveals the bright red fullscreen stage underneath.
    let after_hide = h.capture_pixel(sample_x, sample_y);
    assert!(
        after_hide[0] > 200 && after_hide[1] < 50 && after_hide[2] < 50,
        "fullscreen stage must show cleanly after bubble auto-hides (pixel={after_hide:?})"
    );

    // 5. Repeat Escape is ignored; fresh Escape forcibly exits fullscreen without reaching page JS.
    let mut repeat_esc = KeyInput::press(Key::Named(NamedKey::Escape), None);
    repeat_esc.repeat = true;
    h.view.key(&repeat_esc);
    assert!(h.view.is_tab_fullscreen());

    let esc = KeyInput::press(Key::Named(NamedKey::Escape), None);
    h.view.key(&esc);
    h.view.key(&esc.release());
    assert!(!h.view.is_tab_fullscreen());
    assert_eq!(h.view.web_view_bounds(TabId(0)), Some(normal_horizontal));
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 2
            && v["fs"].is_null()
            && v["h"].as_i64().is_some_and(|height| height < 600)
    });
    let state: serde_json::Value = serde_json::from_str(h.view.web_contents().title()).unwrap();
    assert_eq!(
        state["escKeydowns"], 0,
        "Escape keydown must never reach page"
    );
    assert_eq!(state["escKeyups"], 0, "Escape keyup must never reach page");

    // 6. Sidebar layout (collapsed + pointer at left edge) + bubble suppressed (automation mode).
    h.view.set_show_fullscreen_bubble(false);
    h.view.set_ui_layout(UiLayout::Sidebar);
    h.view.run(BrowserCommand::ToggleSidebarCollapsed);
    h.view.pointer_moved(PointF::new(1.0, 100.0));
    let normal_sidebar = h.view.web_view_bounds(TabId(0)).unwrap();
    assert!(normal_sidebar.x > 0.0 && normal_sidebar.width < 800.0);

    h.sync_visual_state();
    h.click_tab(400.0, 300.0);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        h.view.is_tab_fullscreen()
            && h.fullscreen_events.len() == 3
            && v["fs"] == "stage"
            && v["w"] == 800
            && v["h"] == 600
    });
    assert!(!h.view.is_fullscreen_bubble_visible());
    assert!(h.view.fullscreen_bubble_rect().is_none());
    assert_eq!(
        h.view.web_view_bounds(TabId(0)),
        Some(RectF::new(0.0, 0.0, 800.0, 600.0))
    );
    // Moving pointer to left edge in fullscreen must NOT float the collapsed sidebar
    // (a click at x=1 lands on the fullscreen web page rather than chrome), and
    // moving away from the edge (x=100) before exiting fullscreen must NOT leave
    // `sidebar_floating` latched so the sidebar pops out upon exiting fullscreen.
    let edge_clicks_before =
        serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()).unwrap()["clicks"]
            .as_array()
            .unwrap()
            .len();
    h.view.pointer_moved(PointF::new(1.0, 100.0));
    h.view.mouse_input(MouseButton::Left, true);
    h.view.mouse_input(MouseButton::Left, false);
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        v["clicks"]
            .as_array()
            .is_some_and(|a| a.len() > edge_clicks_before)
    });
    h.view.pointer_moved(PointF::new(100.0, 60.0));

    // 7. Dual-flag stacking: browser_fullscreen + tab_fullscreen.
    // Escape exits tab_fullscreen (restoring chrome) while keeping browser_fullscreen!
    h.view.set_browser_fullscreen(true);
    assert!(h.view.wants_window_fullscreen());
    h.view.key(&esc);
    h.view.key(&esc.release());
    assert!(!h.view.is_tab_fullscreen());
    assert!(h.view.is_browser_fullscreen());
    assert!(h.view.wants_window_fullscreen());
    assert_eq!(h.view.web_view_bounds(TabId(0)), Some(normal_sidebar));
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 4
            && v["fs"].is_null()
    });
    // Because `sidebar_floating` did not latch while fullscreen, hovering at
    // (100, 60) (where the sidebar's omnibox would sit if popped out) remains
    // over the web page (`Pointer`, not `IBeam`) and clicking re-enters fullscreen.
    h.sync_visual_state();
    h.view.pointer_moved(PointF::new(100.0, 60.0));
    assert_eq!(
        h.view.cursor(),
        CursorType::Pointer,
        "collapsed sidebar must not pop out after exiting fullscreen"
    );
    h.view.mouse_input(MouseButton::Left, true);
    h.view.mouse_input(MouseButton::Left, false);
    h.wait_for(|h| h.view.is_tab_fullscreen() && h.fullscreen_events.len() == 5);

    // Simulate OS-initiated fullscreen exit:
    // clears BOTH browser_fullscreen and tab_fullscreen and exits DOM fullscreen!
    h.view.on_os_exited_fullscreen();
    assert!(!h.view.is_tab_fullscreen());
    assert!(!h.view.is_browser_fullscreen());
    assert!(!h.view.wants_window_fullscreen());
    assert_eq!(h.view.web_view_bounds(TabId(0)), Some(normal_sidebar));
    h.wait_for(|h| {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(h.view.web_contents().title()) else {
            return false;
        };
        !h.view.web_contents().is_fullscreen()
            && h.fullscreen_events.len() == 6
            && v["fs"].is_null()
    });

    // 8. Tab switch and tab close during tab_fullscreen restore chrome immediately.
    h.sync_visual_state();
    h.click_tab(400.0, 300.0);
    h.wait_for(|h| h.view.is_tab_fullscreen() && h.fullscreen_events.len() == 7);
    let tab1 = h.view.open_tab("about:blank", false).expect("tab 1 opens");
    assert!(!h.view.is_tab_fullscreen());
    assert_eq!(h.view.web_view_bounds(tab1), Some(normal_sidebar));
    h.wait_for(|h| h.fullscreen_events.len() == 8);

    // Activate tab 0 again, enter fullscreen, then close tab 0 -> tab 1 has chrome restored.
    assert!(h.view.activate(TabId(0)));
    h.sync_visual_state();
    h.click_tab(400.0, 300.0);
    h.wait_for(|h| h.view.is_tab_fullscreen() && h.fullscreen_events.len() == 9);
    assert!(h.view.close(TabId(0)));
    assert!(!h.view.is_tab_fullscreen());
    assert_eq!(h.view.web_view_bounds(tab1), Some(normal_sidebar));

    h.shutdown();
}

/// What was clicked to fill the screen is where it was in the window once
/// that is back, as in Chrome: the text before it takes fewer lines on the
/// wide screen, and the window comes back to its size only after the element
/// has left fullscreen.
#[test]
fn the_page_is_where_it_was_once_the_window_is_back() {
    // With so much after it that the page on the screen can be scrolled as
    // far too, where something else is, and with nothing, where it can't.
    for paragraphs_after in [90, 0] {
        let text = "<p>Words that go on to another line in a narrow window, and to fewer on a \
                    wide screen, so that what comes after them is higher up there.</p>";
        let html = format!(
            r#"<!DOCTYPE html>
<style>#target {{ height: 100px; background: #174ea6; }}</style>
{before}<div id="target"></div>{after}
<script>
const target = document.getElementById('target');
target.scrollIntoView({{ block: 'center' }});
target.addEventListener('click', () => target.requestFullscreen());
(function sync() {{
  const title = JSON.stringify({{
    fs: document.fullscreenElement !== null,
    w: innerWidth,
    h: innerHeight,
    top: Math.round(target.getBoundingClientRect().top),
    y: Math.round(scrollY),
  }});
  if (document.title !== title) document.title = title;
  requestAnimationFrame(sync);
}})();
</script>"#,
            before = text.repeat(30),
            after = text.repeat(paragraphs_after),
        );
        let srv = server(&[("/", Route::ok("text/html", html))]);
        let mut h = FullscreenHarness::start(in_process(), Size::new(800, 600));
        let state = |h: &FullscreenHarness| {
            serde_json::from_str::<serde_json::Value>(h.view.web_contents().title())
                .unwrap_or_default()
        };
        h.view.navigate(&srv.url("/"));
        h.wait_for(|h| state(h)["w"] == 800 && state(h)["y"] != 0);
        h.sync_visual_state();
        let before = state(&h);

        let top = before["top"].as_f64().expect("the target's top") as f32;
        h.click_tab(100.0, top + 50.0);
        h.wait_for(|h| state(h)["fs"] == true);
        h.view.resize(Size::new(1400, 900), 1.0);
        h.wait_for(|h| state(h)["w"] == 1400 && state(h)["h"] == 900);

        let escape = KeyInput::press(Key::Named(NamedKey::Escape), None);
        h.view.key(&escape);
        h.view.key(&escape.release());
        h.wait_for(|h| state(h)["fs"] == false && state(h)["h"] != 900);
        h.view.resize(Size::new(800, 600), 1.0);
        h.wait_for(|h| state(h)["w"] == 800);
        h.sync_visual_state();
        assert_eq!(state(&h), before, "{paragraphs_after} paragraphs after it");
        h.shutdown();
    }
}
