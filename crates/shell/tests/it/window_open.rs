//! End-to-end `window.open()`, `window.opener`, `window.name`, `initial_loader`
//! (`fetch()` / `document.cookie` / `blob:` / `document.title` on initial
//! `about:blank`), `sessionStorage` cloning, `noopener` isolation, cross-site
//! process swaps, and `BrowserView` cross-tab `BeginNavigation` initiator checks,
//! exercised in both in-process and real multi-process modes.

use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::site_per_process::{begin_frames_to, viz_tells_the_browser};
use browser::{
    ChildProcess, ContentsEvent, NetworkContextParams, NewWindowParams, Profile,
    RenderProcessHosts, RendererFlags, RendererLauncher, StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::Size;
use net::test_server::{Route, TestServer};
use protocol::renderer::{BeginNavigationKind, RendererHostMsg};
use protocol::viz::VizHostMsg;
use protocol::viz::VizMsg;
use protocol::{LocalFrameToken, TabId};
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

fn flags(automation: bool) -> RendererFlags {
    RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        wait_for_all_pipeline_stages_before_draw: true,
        automation,
        user_agent: browser::user_agent(),
        system_colors: gfx::SystemColors::DEFAULT,
        num_raster_threads: None,
        num_style_threads: None,
        num_image_decode_threads: None,
        tile_memory_limit: None,
        caret_blink_interval: None,
        parser_budget: Default::default(),
        new_content_rendering_delay: Duration::ZERO,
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

struct WindowOpenTabs {
    launcher: RendererLauncher,
    flags: RendererFlags,
    viz: Sender<VizMsg>,
    host: Sender<(Option<TabId>, ContentsEvent)>,
    partition: StoragePartition,
}

impl TabFactory for WindowOpenTabs {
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
        let _ = self.viz.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.frame_sink_process(),
            contents.frame_sink_client(),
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
            contents.frame_sink_client(),
        ));
        Ok((contents, initial_loader))
    }

    fn destroy(&mut self, hosts: &mut RenderProcessHosts, mut contents: WebContents) {
        let sink = contents.frame_sink_id();
        contents.shutdown(hosts);
        let _ = self.viz.send(VizMsg::InvalidateFrameSinkId(sink));
    }
}

struct Harness {
    view: BrowserView,
    host: Receiver<(Option<TabId>, ContentsEvent)>,
    viz: crate::site_per_process::CheckedByViz,
    begin_frames: BeginFrameSource,
    clients: HashMap<protocol::viz::FrameSinkId, protocol::viz::FrameSinkClient>,
    /// Where what Viz tells the browser reaches the tabs\' events.
    viz_host: Sender<(Option<TabId>, ContentsEvent)>,
    frame_time: f64,
    loads: HashMap<TabId, u64>,
    /// The next visual state `wait_drawn` asks for.
    next_visual_state: u64,
}

impl Harness {
    fn start(launcher: RendererLauncher, automation: bool) -> Self {
        let (viz_tx, viz) = unbounded::<VizMsg>();
        let (host_tx, host) = unbounded();
        let viz_host = host_tx.clone();
        let viz = crate::site_per_process::CheckedByViz::new(viz, viz_host.clone());
        let partition = StoragePartition::new(
            &Profile::in_memory(),
            NetworkContextParams {
                user_agent: browser::user_agent(),
                ..Default::default()
            },
        )
        .expect("storage starts");
        let mut hosts = RenderProcessHosts::new();
        let mut factory = WindowOpenTabs {
            launcher,
            flags: flags(automation),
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
            viz_host,
            frame_time: 0.0,
            loads: HashMap::new(),
            next_visual_state: 1,
        }
    }

    fn drain_viz(&mut self) {
        while let Ok(msg) = self.viz.try_recv() {
            match msg {
                VizMsg::RegisterFrameSinkId(sink, _, observer) => {
                    let begin_frame = observer.clone();
                    self.begin_frames
                        .add_client(sink, begin_frames_to(begin_frame));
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
                        && self.clients.contains_key(&sink)
                    {
                        viz_tells_the_browser(
                            &self.viz_host,
                            [VizHostMsg::FrameTokenChanged(
                                sink,
                                frame.metadata.frame_token,
                                *local_surface_id,
                            )],
                        );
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
                "timed out waiting for BrowserView state (tabs={}, active={}, title={:?}, url={:?})",
                self.view.tab_count(),
                self.view.active_tab_index(),
                self.view.web_contents().title(),
                self.view.web_contents().visible_url(),
            );
            match self
                .host
                .recv_timeout(remaining.min(Duration::from_millis(20)))
            {
                Ok((tab, event)) => {
                    for (delivered_tab, msg) in self.view.on_contents_event(tab, event) {
                        if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                            *self.loads.entry(delivered_tab).or_default() += 1;
                        }
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    panic!("host channel closed before condition was met");
                }
            }
        }
    }

    fn wait_loaded(&mut self, tab: TabId, before: u64) -> u64 {
        let deadline = Instant::now() + TIMEOUT;
        while self.loads.get(&tab).copied().unwrap_or(0) <= before {
            self.drain_viz();
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for DidFinishLoad on {tab:?} (title={:?}, url={:?})",
                self.view.contents(tab).map(WebContents::title),
                self.view.contents(tab).and_then(WebContents::visible_url),
            );
            match self
                .host
                .recv_timeout(remaining.min(Duration::from_millis(20)))
            {
                Ok((t, event)) => {
                    for (delivered_tab, msg) in self.view.on_contents_event(t, event) {
                        if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                            *self.loads.entry(delivered_tab).or_default() += 1;
                        }
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    panic!("host channel closed before DidFinishLoad");
                }
            }
        }
        // The tab shown is clicked next: drawn first (a person's click
        // before the page is drawn is aimed at the one before it, and
        // dropped). One behind draws nothing.
        if self.view.web_contents().tab() == tab {
            self.wait_drawn(tab);
        }
        self.loads[&tab]
    }

    /// Until `tab` has drawn what it has changed so far: a visual state's
    /// frame, which went to Viz before the renderer answers
    /// (`DidFinishLoad` waits for none).
    fn wait_drawn(&mut self, tab: TabId) {
        let id = self.next_visual_state;
        self.next_visual_state += 1;
        self.view
            .contents_mut(tab)
            .unwrap()
            .request_visual_state(id);
        let deadline = Instant::now() + TIMEOUT;
        let mut drawn = false;
        while !drawn {
            self.drain_viz();
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "timed out waiting for {tab:?} to be drawn"
            );
            match self
                .host
                .recv_timeout(remaining.min(Duration::from_millis(20)))
            {
                Ok((t, event)) => {
                    for (delivered_tab, msg) in self.view.on_contents_event(t, event) {
                        match msg {
                            RendererHostMsg::DidFinishLoad { .. } => {
                                *self.loads.entry(delivered_tab).or_default() += 1;
                            }
                            RendererHostMsg::VisualStateReady { request_id, .. }
                                if delivered_tab == tab && request_id == id =>
                            {
                                drawn = true;
                            }
                            _ => {}
                        }
                    }
                }
                Err(crossbeam_channel::RecvTimeoutError::Timeout) => {}
                Err(crossbeam_channel::RecvTimeoutError::Disconnected) => {
                    panic!("host channel closed before the frame");
                }
            }
        }
        self.drain_viz();
    }

    fn shutdown(mut self) {
        self.view.shutdown();
    }
}

fn run_same_site_open_and_cross_tab_navigation(launcher: RendererLauncher) {
    let opener1 = r#"<!DOCTYPE html>
<title>opener1</title>
<script>
window.marker = 'from-opener-1';
window.pop = window.open('/popup1', 'pop1');
window.step2 = () => { window.pop.location = '/popup2'; };
</script>"#;
    let popup1 = r#"<!DOCTYPE html>
<title>popup1</title>
<script>
const ok = window.opener !== null
  && window.opener.marker === 'from-opener-1'
  && window.name === 'pop1';
document.title = ok ? 'popup1-ok' : 'popup1-bad';
if (ok) window.opener.step2();
</script>"#;
    let popup2 = r#"<!DOCTYPE html>
<title>popup2</title>
<script>
const ok = window.opener !== null
  && window.opener.marker === 'from-opener-1'
  && window.name === 'pop1';
if (ok) {
  window.opener.location = '/opener2';
}
document.title = ok ? 'popup2-waiting' : 'popup2-bad';
window.openerReady = () => {
  document.title = 'done:' + window.opener.marker + ':' + window.name;
};
</script>"#;
    let opener2 = r#"<!DOCTYPE html>
<title>opener2</title>
<script>
window.marker = 'from-opener-2';
// Tell the popup tab once opener2 has committed by scanning no global — popup polls `window.opener.marker`.
</script>"#;
    let popup2_poll = popup2.replace(
        "window.openerReady = () => {\n  document.title = 'done:' + window.opener.marker + ':' + window.name;\n};",
        "const t = setInterval(() => {\n\
           if (window.opener && window.opener.marker === 'from-opener-2') {\n\
             clearInterval(t);\n\
             document.title = 'done:' + window.opener.marker + ':' + window.name;\n\
           }\n\
         }, 10);",
    );

    let server = server(&[
        ("/opener1", Route::ok("text/html", opener1)),
        ("/popup1", Route::ok("text/html", popup1)),
        ("/popup2", Route::ok("text/html", popup2_poll)),
        ("/opener2", Route::ok("text/html", opener2)),
    ]);

    let mut h = Harness::start(launcher, true);
    h.view.navigate(&server.url("/opener1"));
    h.until(|view| {
        view.tab_count() == 2
            && view
                .tabs()
                .nth(1)
                .is_some_and(|t| t.title() == "done:from-opener-2:pop1")
    });

    let tabs: Vec<_> = h.view.tabs().collect();
    assert_eq!(tabs.len(), 2);
    assert_eq!(tabs[0].renderer_id(), tabs[1].renderer_id());
    assert_eq!(tabs[0].title(), "opener2");
    assert_eq!(tabs[1].title(), "done:from-opener-2:pop1");
    h.shutdown();
}

#[test]
fn same_site_window_open_shares_renderer_opener_and_navigates_cross_tab_in_process() {
    run_same_site_open_and_cross_tab_navigation(in_process());
}

#[test]
fn same_site_window_open_shares_renderer_opener_and_navigates_cross_tab_multi_process() {
    run_same_site_open_and_cross_tab_navigation(multi_process());
}

fn run_initial_about_blank_capabilities(launcher: RendererLauncher) {
    let opener = r#"<!DOCTYPE html>
<title>opener</title>
<script>
document.cookie = 'tok=hello';
const w = window.open('');
w.document.title = 'Initial Blank Title';
w.document.body.textContent = 'sync-written';
w.document.cookie = 'blank=yes';
const cookieSeen = w.document.cookie;
const blobUrl = w.URL.createObjectURL(new w.Blob(['blob-ok']));
Promise.all([
  w.fetch(location.origin + '/api').then(r => r.text()),
  w.fetch(blobUrl).then(r => r.text()),
]).then(([api, blob]) => {
  document.title = `${cookieSeen}|${api}|${blob}|${w.document.body.textContent}`;
}).catch(e => {
  document.title = 'err:' + e;
});
</script>"#;
    let server = server(&[
        ("/", Route::ok("text/html", opener)),
        ("/api", Route::ok("text/plain", "api-ok")),
    ]);

    let mut h = Harness::start(launcher, true);
    h.view.navigate(&server.url("/"));
    h.until(|view| {
        if let Some(t) = view.tabs().next() {
            assert!(
                !t.title().starts_with("err:"),
                "script failed: {}",
                t.title()
            );
        }
        view.tab_count() == 2
            && view
                .tabs()
                .next()
                .is_some_and(|t| t.title() == "tok=hello; blank=yes|api-ok|blob-ok|sync-written")
            && view
                .tabs()
                .nth(1)
                .is_some_and(|t| t.title() == "Initial Blank Title")
    });

    let tabs: Vec<_> = h.view.tabs().collect();
    assert!(!tabs[0].is_crashed());
    assert!(!tabs[1].is_crashed());
    assert_eq!(tabs[0].renderer_id(), tabs[1].renderer_id());
    h.shutdown();
}

#[test]
fn initial_about_blank_supports_fetch_cookie_blob_and_title_in_process() {
    run_initial_about_blank_capabilities(in_process());
}

#[test]
fn initial_about_blank_supports_fetch_cookie_blob_and_title_multi_process() {
    run_initial_about_blank_capabilities(multi_process());
}

fn run_session_storage_clone_and_noopener_isolation(launcher: RendererLauncher) {
    let opener = r#"<!DOCTYPE html>
<title>opener</title>
<script>
sessionStorage.setItem('k', 'v1');
const w = window.open('/same');
const n = window.open('/no', '', 'noopener');
window.nWasNull = (n === null);
window.checkOpener = () => {
  document.title = 'opener:' + sessionStorage.getItem('k') + ':' + window.nWasNull;
};
</script>"#;
    let same = r#"<!DOCTYPE html>
<title>same</title>
<script>
const before = sessionStorage.getItem('k');
sessionStorage.setItem('k', 'v2');
document.title = 'same:' + before + ':' + sessionStorage.getItem('k');
window.opener.checkOpener();
</script>"#;
    let no = r#"<!DOCTYPE html>
<title>no</title>
<script>
document.title = 'no:' + (window.opener === null) + ':' + sessionStorage.getItem('k');
</script>"#;

    let server = server(&[
        ("/", Route::ok("text/html", opener)),
        ("/same", Route::ok("text/html", same)),
        ("/no", Route::ok("text/html", no)),
    ]);

    let mut h = Harness::start(launcher, true);
    h.view.navigate(&server.url("/"));
    h.until(|view| {
        view.tab_count() == 3
            && view
                .tabs()
                .next()
                .is_some_and(|t| t.title() == "opener:v1:true")
            && view
                .tabs()
                .nth(1)
                .is_some_and(|t| t.title() == "same:v1:v2")
            && view
                .tabs()
                .nth(2)
                .is_some_and(|t| t.title() == "no:true:null")
    });

    let tabs: Vec<_> = h.view.tabs().collect();
    assert_eq!(tabs[0].renderer_id(), tabs[1].renderer_id());
    assert_ne!(
        tabs[0].renderer_id(),
        tabs[2].renderer_id(),
        "noopener window must run in an independent renderer process"
    );
    h.shutdown();
}

#[test]
fn window_open_clones_session_storage_and_isolates_noopener_in_process() {
    run_session_storage_clone_and_noopener_isolation(in_process());
}

#[test]
fn window_open_clones_session_storage_and_isolates_noopener_multi_process() {
    run_session_storage_clone_and_noopener_isolation(multi_process());
}

#[test]
fn window_name_persists_across_cross_site_process_swap() {
    let b_server = server(&[(
        "/dest",
        Route::ok(
            "text/html",
            "<script>document.title = 'swapped:' + window.name;</script>",
        ),
    )]);
    let b_url = b_server.url("/dest").replace("127.0.0.1", "localhost");
    let a_server = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!("<script>window.open('{b_url}', 'carry-me');</script>"),
        ),
    )]);

    let mut h = Harness::start(multi_process(), true);
    h.view.navigate(&a_server.url("/"));
    h.until(|view| {
        view.tab_count() == 2
            && view
                .tabs()
                .nth(1)
                .is_some_and(|t| t.title() == "swapped:carry-me")
    });

    let tabs: Vec<_> = h.view.tabs().collect();
    assert_ne!(
        tabs[0].renderer_id(),
        tabs[1].renderer_id(),
        "cross-site window.open destination swapped to a fresh renderer process"
    );
    h.shutdown();
}

#[test]
fn browser_view_kills_cross_renderer_forged_initiator_and_drops_gone_initiator() {
    let a_server = server(&[
        ("/", Route::ok("text/html", "<title>site-a</title>")),
        ("/after", Route::ok("text/html", "<title>after</title>")),
    ]);
    let b_server = server(&[("/", Route::ok("text/html", "<title>site-b</title>"))]);
    let b_url = b_server.url("/").replace("127.0.0.1", "localhost");

    let mut h = Harness::start(in_process(), true);
    h.view.navigate(&a_server.url("/"));
    h.until(|view| view.tabs().next().is_some_and(|t| t.title() == "site-a"));

    let tab_b = h.view.open_tab(&b_url, false).expect("tab b opens");
    h.until(|view| view.contents(tab_b).is_some_and(|t| t.title() == "site-b"));

    let tab_a = TabId(0);
    let a_renderer = h.view.contents(tab_a).unwrap().renderer_id();
    let b_renderer = h.view.contents(tab_b).unwrap().renderer_id();
    assert_ne!(a_renderer, b_renderer);

    let a_frame = h
        .view
        .contents(tab_a)
        .unwrap()
        .frame_tree()
        .root_local_token();
    let b_frame = h
        .view
        .contents(tab_b)
        .unwrap()
        .frame_tree()
        .root_local_token();

    // Unknown initiator not in any tab (e.g. a closed opener) drops gracefully without crashing.
    h.view.on_renderer_message(
        tab_b,
        &RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Local(b_frame),
            initiator: LocalFrameToken([0xDE; 16]),
            id: 1,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(a_server.url("/after")).unwrap(),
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
    assert!(!h.view.contents(tab_b).unwrap().is_crashed());

    // Forging an initiator owned by a DIFFERENT renderer kills Tab A's renderer alone.
    h.view.on_renderer_message(
        tab_a,
        &RendererHostMsg::BeginNavigation {
            frame: protocol::FrameToken::Local(a_frame),
            initiator: b_frame,
            id: 2,
            kind: BeginNavigationKind::To {
                url: protocol::BoundedUrl::try_new(a_server.url("/after")).unwrap(),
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
    assert!(
        h.view.contents(tab_a).unwrap().is_crashed(),
        "forged cross-renderer initiator must kill the offending renderer"
    );
    assert!(
        !h.view.contents(tab_b).unwrap().is_crashed(),
        "victim tab's renderer stays alive"
    );
    h.shutdown();
}

fn run_window_close_and_link_targets(launcher: RendererLauncher) {
    let opener_html = r#"<!DOCTYPE html>
<style>html, body { margin: 0; } a { display: block; width: 200px; height: 40px; }</style>
<title>opener</title>
<a id="blank" href="/blank" target="_blank">blank</a>
<a id="rel-opener" href="/rel-opener" target="_blank" rel="opener">rel-opener</a>
<a id="named1" href="/named1" target="named-win">named1</a>
<a id="named2" href="/named2" target="named-win">named2</a>
<script>
window.marker = 'opener-alive';
window.openPop = () => {
  window.pop = window.open('/child', 'panel');
  const poll = setInterval(() => {
    if (window.pop && window.pop.closed) {
      document.title = 'opener-saw-closed';
      clearInterval(poll);
    }
  }, 10);
};
</script>"#;
    let child_html = r#"<!DOCTYPE html>
<style>html, body { margin: 0; } button { display: block; width: 200px; height: 40px; border: 0; }</style>
<title>child</title>
<button id="close" onclick="window.close()">close</button>
<script>
document.title = `child:${window.opener && window.opener.marker}:${window.name}`;
</script>"#;
    let blank_html = r#"<!DOCTYPE html>
<script>document.title = `blank:${window.opener === null}`;</script>"#;
    let rel_opener_html = r#"<!DOCTYPE html>
<script>document.title = `rel:${window.opener && window.opener.marker}`;</script>"#;
    let named1_html = r#"<!DOCTYPE html>
<script>document.title = `named1:${window.name}:${window.opener && window.opener.marker}`;</script>"#;
    let named2_html = r#"<!DOCTYPE html>
<script>document.title = `named2:${window.name}:${window.opener && window.opener.marker}`;</script>"#;

    let srv = server(&[
        ("/", Route::ok("text/html", opener_html)),
        ("/child", Route::ok("text/html", child_html)),
        ("/blank", Route::ok("text/html", blank_html)),
        ("/rel-opener", Route::ok("text/html", rel_opener_html)),
        ("/named1", Route::ok("text/html", named1_html)),
        ("/named2", Route::ok("text/html", named2_html)),
    ]);

    let click_active = |h: &mut Harness, x: f32, y: f32| {
        use protocol::input::{InputEvent, Modifiers, MouseButton};
        let tab = h.view.web_contents().tab();
        for ev in [
            InputEvent::mouse_down(x, y, MouseButton::Left, Modifiers::NONE),
            InputEvent::mouse_up(x, y, MouseButton::Left, Modifiers::NONE),
        ] {
            h.view.contents_mut(tab).unwrap().forward_input_event(ev);
        }
    };

    let mut h = Harness::start(launcher, false);
    let opener_tab = h.view.web_contents().tab();
    h.view.navigate(&srv.url("/"));
    let opener_loads = h.wait_loaded(opener_tab, 0);
    assert_eq!(h.view.web_contents().title(), "opener");
    let opener_renderer = h.view.web_contents().renderer_id();

    // 1. `<a target="_blank">` opens in an independent renderer with opener === null.
    click_active(&mut h, 20.0, 20.0);
    h.until(|v| v.tab_count() == 2 && v.web_contents().title() == "blank:true");
    let blank_tab = h.view.web_contents().tab();
    assert_ne!(
        h.view.web_contents().renderer_id(),
        opener_renderer,
        "_blank without rel=opener must isolate renderer"
    );
    assert!(h.view.close(blank_tab));
    assert_eq!(h.view.tab_count(), 1);
    assert_eq!(h.view.web_contents().tab(), opener_tab);

    // 2. `<a target="_blank" rel="opener">` opens in the opener's renderer with opener set.
    click_active(&mut h, 20.0, 60.0);
    h.until(|v| v.tab_count() == 2 && v.web_contents().title() == "rel:opener-alive");
    let rel_tab = h.view.web_contents().tab();
    assert_eq!(h.view.web_contents().renderer_id(), opener_renderer);
    assert!(h.view.close(rel_tab));
    assert_eq!(h.view.tab_count(), 1);

    // 3. `<a target="named-win">` opens a named tab, and a second click reuses it.
    click_active(&mut h, 20.0, 100.0);
    h.until(|v| v.tab_count() == 2 && v.web_contents().title() == "named1:named-win:opener-alive");
    let named_tab = h.view.web_contents().tab();
    assert_eq!(h.view.web_contents().renderer_id(), opener_renderer);
    assert!(h.view.activate(opener_tab));
    click_active(&mut h, 20.0, 140.0);
    h.until(|v| {
        v.contents(named_tab)
            .is_some_and(|c| c.title() == "named2:named-win:opener-alive")
    });
    assert_eq!(h.view.tab_count(), 2, "second named click must reuse tab");
    assert!(h.view.close(named_tab));
    assert_eq!(h.view.tab_count(), 1);

    // 4. `window.close()` from a button closes the popup, activates opener, and sets `w.closed`.
    // Trigger `openPop()` via a user click (mouse_down activates, then script runs via href=javascript: or button).
    let pop_server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html>
<style>html, body { margin: 0; } button { display: block; width: 200px; height: 40px; border: 0; }</style>
<title>opener2</title>
<button id="go" onclick="
  window.marker = 'opener-alive';
  window.pop = window.open('/child', 'panel');
  const poll = setInterval(() => {
    if (window.pop && window.pop.closed) {
      document.title = 'opener-saw-closed';
      clearInterval(poll);
    }
  }, 10);
">open</button>"#,
            ),
        ),
        ("/child", Route::ok("text/html", child_html)),
    ]);
    h.view.navigate(&pop_server.url("/"));
    let opener_loads = h.wait_loaded(opener_tab, opener_loads);
    assert_eq!(h.view.web_contents().title(), "opener2");
    click_active(&mut h, 20.0, 20.0);
    h.until(|v| v.tab_count() == 2 && v.web_contents().title() == "child:opener-alive:panel");
    let child_tab = h.view.web_contents().tab();
    h.wait_loaded(child_tab, 0);

    // Click the popup's Close button (`window.close()`).
    click_active(&mut h, 20.0, 20.0);
    h.until(|v| v.tab_count() == 1 && v.web_contents().title() == "opener-saw-closed");
    assert_eq!(h.view.active_tab_index(), 0);

    // 5. Closing the opener tab clears `window.opener` on the surviving popup.
    let close_opener_srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html>
<style>html, body { margin: 0; } button { display: block; width: 200px; height: 40px; border: 0; }</style>
<title>opener3</title>
<button onclick="window.open('/watch', 'watcher')">open</button>"#,
            ),
        ),
        (
            "/watch",
            Route::ok(
                "text/html",
                r#"<!DOCTYPE html>
<title>watching</title>
<script>
const poll = setInterval(() => {
  if (window.opener === null) {
    document.title = 'opener-gone';
    clearInterval(poll);
  }
}, 10);
</script>"#,
            ),
        ),
    ]);
    h.view.navigate(&close_opener_srv.url("/"));
    let _ = h.wait_loaded(opener_tab, opener_loads);
    assert_eq!(h.view.web_contents().title(), "opener3");
    let opener3_tab = h.view.web_contents().tab();
    click_active(&mut h, 20.0, 20.0);
    h.until(|v| v.tab_count() == 2 && v.web_contents().title() == "watching");
    assert!(h.view.close(opener3_tab));
    assert_eq!(h.view.tab_count(), 1);
    h.until(|v| v.web_contents().title() == "opener-gone");
    h.shutdown();
}

#[test]
fn window_close_and_link_targets_in_process() {
    run_window_close_and_link_targets(in_process());
}

#[test]
fn window_close_and_link_targets_multi_process() {
    run_window_close_and_link_targets(multi_process());
}
