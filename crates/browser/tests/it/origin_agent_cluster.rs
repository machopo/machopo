//! End-to-end Browser + Renderer `Origin-Agent-Cluster` tests:
//!
//! - Three-state per-`BrowsingInstance` decisions (`?1` dedicated origin-keyed
//!   process via `SiteInfo::for_origin`, default logical origin-keyed in
//!   site-keyed process, `?0` site-keyed opt-out).
//! - Dual-mode (in-process + multi-process OS PID) verification that same-site
//!   `?1` iframes run in a distinct OS process while default / `?0` iframes
//!   stay in the parent's process.
//! - Non-potentially-trustworthy HTTP ignores `?1` and stays site-keyed.
//! - Cross-origin isolated browsing context groups override `?0` for both top
//!   frames and cross-origin subframes.
//! - Sticky per-`BrowsingInstance` table across same-site navigations and
//!   `window.open` popups, reset on cross-site / COOP browsing-instance swaps,
//!   and redirect headers ignored.
//! - Special documents (`about:blank`, `about:srcdoc`, `data:`, sandboxed
//!   iframes, `javascript:` URLs).

use std::collections::HashSet;
use std::time::{Duration, Instant};

use browser::{
    ContentsEvent, HostMappingRules, NetworkContextParams, Peers, Profile, RenderProcessHosts,
    RendererFlags, RendererLauncher, Route as HostRoute, StoragePartition, WebContents,
};
use crossbeam_channel::{Receiver, Sender, unbounded};
use gfx::Size;
use net::test_server::Route;
use protocol::TabId;
use protocol::viz::{CompositorFrameSinkMsg, VizMsg};
use serde_json::{Value, json};
use viz::BeginFrameSource;

use crate::navigation::{SCRIPT_ENGINES, TIMEOUT, server};
use crate::renderer_process::as_a_process;

fn oac_partition() -> StoragePartition {
    StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse(
                "MAP *.localhost 127.0.0.1, MAP *.test 127.0.0.1",
            )
            .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("storage partition starts")
}

fn oac_flags() -> RendererFlags {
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
        parser_budget: Default::default(),
        new_content_rendering_delay: Duration::ZERO,
    }
}

struct OacTab {
    contents: WebContents,
    hosts: RenderProcessHosts,
    events_rx: Receiver<(Option<TabId>, ContentsEvent)>,
    viz_tx: Sender<VizMsg>,
    next_cdp_id: i64,
}

impl OacTab {
    fn start(launcher: RendererLauncher) -> Self {
        let (viz_tx, viz_sent) = unbounded::<VizMsg>();
        let (events_tx, events_rx) = unbounded();
        let viz_host = events_tx.clone();
        let viz_rx = {
            let viz_host = viz_host.clone();
            crate::navigation::checked_by_viz(viz_sent, move |msg| {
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
                if begin_frames.wants_begin_frame() {
                    begin_frames.issue(frame_time);
                    frame_time += 1000.0 / 60.0;
                }
                match viz_rx.recv() {
                    Ok(VizMsg::FrameSink(sink, msg)) => {
                        begin_frames.did_receive(sink, &msg);
                        if let CompositorFrameSinkMsg::SubmitCompositorFrame {
                            local_surface_id,
                            frame,
                        } = msg
                            && clients.contains(&sink)
                            && let Some(event) = browser::viz_host_event(
                                protocol::viz::VizHostMsg::FrameTokenChanged(
                                    sink,
                                    frame.metadata.frame_token,
                                    local_surface_id,
                                ),
                            )
                        {
                            let _ = viz_host.send(event);
                        }
                    }
                    Ok(VizMsg::RegisterFrameSinkId(sink, _, client)) => {
                        begin_frames.add_client(
                            sink,
                            Box::new(move |args| {
                                client.send(
                                    protocol::viz::CompositorFrameSinkClientMsg::OnBeginFrame(args),
                                )
                            }),
                        );
                        clients.insert(sink);
                    }
                    Ok(VizMsg::InvalidateFrameSinkId(sink)) => {
                        begin_frames.remove_client(sink);
                        clients.remove(&sink);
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
            oac_flags(),
            launcher,
            viz_tx.clone(),
            oac_partition(),
            Box::new(move |tab, ev| {
                let _ = events_tx.send((tab, ev));
            }),
        )
        .expect("tab starts");
        let _ = viz_tx.send(VizMsg::RegisterFrameSinkId(
            contents.frame_sink_id(),
            contents.frame_sink_process(),
            contents.frame_sink_client(),
        ));
        contents.resize(Size::new(640, 480), 1.0);
        contents.set_opens_windows(true);
        contents.devtools_attach("s1");
        Self {
            contents,
            hosts,
            events_rx,
            viz_tx,
            next_cdp_id: 1,
        }
    }

    fn navigate(&mut self, url: impl Into<String>) {
        self.contents.navigate(&mut self.hosts, url);
    }

    fn step(&mut self, timeout: Duration) {
        let Ok((_, event)) = self.events_rx.recv_timeout(timeout) else {
            return;
        };
        match event {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                if matches!(
                    self.hosts.route(renderer, local_root, &msg),
                    HostRoute::LocalRoot { .. } | HostRoute::Renderer(_) | HostRoute::EveryTab
                ) && self.contents.has_renderer(renderer)
                {
                    self.contents.on_renderer_message_for_root(
                        &mut self.hosts,
                        renderer,
                        local_root,
                        &msg,
                    );
                }
            }
            other => self.contents.on_navigation_event(&mut self.hosts, other),
        }
    }

    fn wait_for(&mut self, mut predicate: impl FnMut(&Self) -> bool) {
        let deadline = Instant::now() + TIMEOUT;
        while !predicate(self) {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "timed out waiting for OAC condition");
            self.step(remaining.min(Duration::from_millis(50)));
        }
    }

    fn wait_title(&mut self, prefix: &str) -> String {
        let prefix = prefix.to_owned();
        self.wait_for(|tab| tab.contents.title().starts_with(&prefix));
        self.contents.title().to_owned()
    }

    fn shutdown(mut self) {
        assert!(self.contents.shutdown(&mut self.hosts).join());
    }
}

fn report_child_script(name: &str) -> String {
    format!(
        "<script>parent.postMessage({{name:'{name}',oac:self.originAgentCluster,domain:document.domain}}, '*');</script>"
    )
}

fn run_explicit_opt_in_process_isolation(launcher: RendererLauncher, multi_process: bool) {
    let srv = server(&[
        (
            "/optin",
            Route::ok("text/html", report_child_script("optin"))
                .with_header("Origin-Agent-Cluster", "?1"),
        ),
        (
            "/optin-second",
            Route::ok("text/html", report_child_script("optin2")),
        ),
        (
            "/default",
            Route::ok("text/html", report_child_script("default")),
        ),
        (
            "/optout",
            Route::ok("text/html", report_child_script("optout"))
                .with_header("Origin-Agent-Cluster", "?0"),
        ),
    ]);
    let optin_url = srv.url_for_host("sub1.a.localhost", "/optin");
    let optin2_url = srv.url_for_host("sub1.a.localhost", "/optin-second");
    let default_url = srv.url_for_host("sub2.a.localhost", "/default");
    let optout_url = srv.url_for_host("sub3.a.localhost", "/optout");

    // Load `optin` first, then insert `optin2` (same origin, no header) AFTER
    // `optin` has reported so BI lock guarantees `optin2` joins `optin`'s
    // origin-keyed process regardless of request scheduling order.
    let top_html = format!(
        r#"<!DOCTYPE html>
<iframe id="f1" src="{optin_url}"></iframe>
<iframe id="f2" src="{default_url}"></iframe>
<iframe id="f3" src="{optout_url}"></iframe>
<script>
const got = {{ self: {{ oac: self.originAgentCluster, domain: document.domain }} }};
let addedSecond = false;
window.addEventListener('message', (e) => {{
  got[e.data.name] = {{ oac: e.data.oac, domain: e.data.domain }};
  if (e.data.name === 'optin' && !addedSecond) {{
    addedSecond = true;
    const f4 = document.createElement('iframe');
    f4.id = 'f4';
    f4.src = '{optin2_url}';
    document.body.appendChild(f4);
  }}
  if (Object.keys(got).length === 5) {{
    document.title = 'DONE:' + JSON.stringify(got);
  }}
}});
</script>"#
    );
    let top_srv = server(&[("/", Route::ok("text/html", top_html))]);
    let top_url = top_srv.url_for_host("a.localhost", "/");

    let mut tab = OacTab::start(launcher);
    tab.navigate(top_url);
    let title = tab.wait_title("DONE:");
    let got: Value = serde_json::from_str(title.strip_prefix("DONE:").unwrap()).unwrap();

    assert_eq!(got["self"], json!({"oac": true, "domain": "a.localhost"}));
    assert_eq!(
        got["optin"],
        json!({"oac": true, "domain": "sub1.a.localhost"})
    );
    assert_eq!(
        got["optin2"],
        json!({"oac": true, "domain": "sub1.a.localhost"})
    );
    assert_eq!(
        got["default"],
        json!({"oac": true, "domain": "sub2.a.localhost"})
    );
    assert_eq!(
        got["optout"],
        json!({"oac": false, "domain": "sub3.a.localhost"})
    );

    let root = tab.contents.frame_tree().root();
    let children = tab.contents.frame_tree().children(root).to_vec();
    assert_eq!(children.len(), 4);
    let find_child = |url: &str| {
        children
            .iter()
            .copied()
            .find(|&c| tab.contents.frame_tree().url(c) == Some(url))
            .expect("child present")
    };
    let c_optin = find_child(&optin_url);
    let c_optin2 = find_child(&optin2_url);
    let c_default = find_child(&default_url);
    let c_optout = find_child(&optout_url);

    let r_top = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_optin = tab.contents.frame_tree().renderer_id(c_optin).unwrap();
    let r_optin2 = tab.contents.frame_tree().renderer_id(c_optin2).unwrap();
    let r_default = tab.contents.frame_tree().renderer_id(c_default).unwrap();
    let r_optout = tab.contents.frame_tree().renderer_id(c_optout).unwrap();

    // Explicit ?1 gets its own process; same-origin follow-up joins it;
    // default no-header and ?0 stay in the parent's site-keyed process.
    assert_ne!(
        r_top, r_optin,
        "explicit ?1 same-site iframe must get an origin-keyed process"
    );
    assert_eq!(
        r_optin, r_optin2,
        "same-origin follow-up iframe without header must share the ?1 process"
    );
    assert_eq!(
        r_top, r_default,
        "default no-header same-site iframe must stay in parent's site-keyed process"
    );
    assert_eq!(
        r_top, r_optout,
        "?0 same-site iframe must stay in parent's site-keyed process"
    );
    assert_eq!(tab.hosts.len(), 2);

    if multi_process {
        let pid_top = tab.contents.frame_pid(&tab.hosts, root).unwrap();
        let pid_optin = tab.contents.frame_pid(&tab.hosts, c_optin).unwrap();
        let pid_optin2 = tab.contents.frame_pid(&tab.hosts, c_optin2).unwrap();
        let pid_default = tab.contents.frame_pid(&tab.hosts, c_default).unwrap();
        assert_ne!(
            pid_top, pid_optin,
            "?1 iframe must run in a distinct OS PID"
        );
        assert_eq!(pid_optin, pid_optin2, "same-origin ?1 iframes share OS PID");
        assert_eq!(
            pid_top, pid_default,
            "default same-site iframe shares OS PID"
        );
    }

    tab.shutdown();
}

#[test]
fn explicit_opt_in_isolates_same_site_iframe_in_process() {
    run_explicit_opt_in_process_isolation(RendererLauncher::InProcess(SCRIPT_ENGINES), false);
}

#[test]
fn explicit_opt_in_isolates_same_site_iframe_multi_process() {
    run_explicit_opt_in_process_isolation(as_a_process(), true);
}

#[test]
fn insecure_http_ignores_opt_in_and_stays_site_keyed_in_same_process() {
    let srv = server(&[(
        "/child",
        Route::ok("text/html", report_child_script("child"))
            .with_header("Origin-Agent-Cluster", "?1"),
    )]);
    let child_url = srv.url_for_host("sub.a.test", "/child");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                r#"<!DOCTYPE html>
<iframe src="{child_url}"></iframe>
<script>
window.addEventListener('message', (e) => {{
  document.title = 'DONE:' + JSON.stringify({{
    top: {{ oac: self.originAgentCluster, domain: document.domain }},
    child: e.data
  }});
}});
</script>"#
            ),
        )
        .with_header("Origin-Agent-Cluster", "?1"),
    )]);
    let top_url = top_srv.url_for_host("a.test", "/");

    let mut tab = OacTab::start(RendererLauncher::InProcess(SCRIPT_ENGINES));
    tab.navigate(top_url);
    let title = tab.wait_title("DONE:");
    let got: Value = serde_json::from_str(title.strip_prefix("DONE:").unwrap()).unwrap();
    assert_eq!(got["top"], json!({"oac": false, "domain": "a.test"}));
    assert_eq!(
        got["child"],
        json!({"name": "child", "oac": false, "domain": "sub.a.test"})
    );

    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    assert_eq!(
        tab.contents.frame_tree().renderer_id(root),
        tab.contents.frame_tree().renderer_id(child),
        "insecure HTTP must not split processes on ?1"
    );
    tab.shutdown();
}

#[test]
fn browsing_instance_stickiness_same_site_preservation_reset_and_redirects() {
    let srv = server(&[
        (
            "/optout",
            Route::ok(
                "text/html",
                "<script>document.title = 'OPT:' + self.originAgentCluster;</script>",
            )
            .with_header("Origin-Agent-Cluster", "?0"),
        ),
        (
            "/optout-return",
            Route::ok(
                "text/html",
                "<script>document.title = 'RET:' + self.originAgentCluster;</script>",
            )
            .with_header("Origin-Agent-Cluster", "?0"),
        ),
        (
            "/optin",
            Route::ok(
                "text/html",
                "<script>document.title = 'IN:' + self.originAgentCluster;</script>",
            )
            .with_header("Origin-Agent-Cluster", "?1"),
        ),
        ("/other", Route::ok("text/html", "<title>OTHER</title>")),
        (
            "/redir",
            Route::redirect(302, "/optin").with_header("Origin-Agent-Cluster", "?0"),
        ),
    ]);

    let a_optout = srv.url_for_host("a.localhost", "/optout");
    let a_optout_return = srv.url_for_host("a.localhost", "/optout-return");
    let a_optin = srv.url_for_host("a.localhost", "/optin");
    let sub_optout = srv.url_for_host("sub.a.localhost", "/optout");
    let other_url = srv.url_for_host("other.localhost", "/other");
    let redir_url = srv.url_for_host("r.localhost", "/redir");

    let mut tab = OacTab::start(RendererLauncher::InProcess(SCRIPT_ENGINES));

    // 1. First load of a.localhost is ?0 -> SiteKeyed (`false`).
    tab.navigate(a_optout.clone());
    assert_eq!(tab.wait_title("OPT:"), "OPT:false");
    let r_before = tab
        .contents
        .frame_tree()
        .renderer_id(tab.contents.frame_tree().root())
        .unwrap();

    // 2. Navigating to a.localhost/optin (?1) in the same BI must stay `false`
    //    and remain in the same renderer.
    tab.navigate(a_optin.clone());
    assert_eq!(tab.wait_title("IN:"), "IN:false");
    let r_after = tab
        .contents
        .frame_tree()
        .renderer_id(tab.contents.frame_tree().root())
        .unwrap();
    assert_eq!(r_before, r_after, "sticky ?0 must not split process on ?1");

    // 3. Browser-initiated cross-site navigation swaps BrowsingInstance;
    //    returning to a.localhost/optin (?1) in a fresh BI honors ?1 (`true`).
    tab.navigate(other_url);
    assert_eq!(tab.wait_title("OTHER"), "OTHER");
    tab.navigate(a_optin);
    assert_eq!(tab.wait_title("IN:"), "IN:true");
    let r_origin_keyed = tab
        .contents
        .frame_tree()
        .renderer_id(tab.contents.frame_tree().root())
        .unwrap();

    // 4. Browser-initiated same-site navigation from ?1 `a.localhost` to
    //    `sub.a.localhost` (?0) must NOT swap BrowsingInstance (`is_same_site`),
    //    though it DOES swap out of `a.localhost`'s origin-keyed process;
    //    returning to `a.localhost/optout` (?0) must still see `true` from the
    //    preserved BI table!
    tab.navigate(sub_optout);
    assert_eq!(tab.wait_title("OPT:"), "OPT:false");
    let r_sub = tab
        .contents
        .frame_tree()
        .renderer_id(tab.contents.frame_tree().root())
        .unwrap();
    assert_ne!(
        r_origin_keyed, r_sub,
        "navigating from ?1 origin to same-site ?0 origin must leave origin-keyed process"
    );
    tab.navigate(a_optout_return);
    assert_eq!(
        tab.wait_title("RET:"),
        "RET:true",
        "same-site navigation from ?1 must preserve BrowsingInstance OAC table"
    );

    // 5. Redirect response's ?0 header is ignored; final response's ?1 wins.
    tab.navigate(redir_url);
    assert_eq!(tab.wait_title("IN:"), "IN:true");

    tab.shutdown();
}

#[test]
fn cross_origin_isolated_group_overrides_opt_out_for_top_and_subframe() {
    let srv = server(&[(
        "/child",
        Route::ok(
            "text/html",
            "<script>parent.postMessage({coi:self.crossOriginIsolated,oac:self.originAgentCluster}, '*');</script>",
        )
        .with_header("Cross-Origin-Embedder-Policy", "require-corp")
        .with_header("Cross-Origin-Resource-Policy", "cross-origin")
        .with_header("Origin-Agent-Cluster", "?0"),
    )]);
    let child_url = srv.url_for_host("sub.a.localhost", "/child");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            format!(
                r#"<!DOCTYPE html>
<iframe src="{child_url}"></iframe>
<script>
window.addEventListener('message', (e) => {{
  document.title = 'COI:' + JSON.stringify({{
    top: {{ coi: self.crossOriginIsolated, oac: self.originAgentCluster }},
    child: e.data
  }});
}});
</script>"#
            ),
        )
        .with_header("Cross-Origin-Opener-Policy", "same-origin")
        .with_header("Cross-Origin-Embedder-Policy", "require-corp")
        .with_header("Origin-Agent-Cluster", "?0"),
    )]);
    let top_url = top_srv.url_for_host("a.localhost", "/");

    let mut tab = OacTab::start(RendererLauncher::InProcess(SCRIPT_ENGINES));
    tab.navigate(top_url);
    let title = tab.wait_title("COI:");
    let got: Value = serde_json::from_str(title.strip_prefix("COI:").unwrap()).unwrap();
    assert_eq!(got["top"], json!({"coi": true, "oac": true}));
    assert_eq!(got["child"], json!({"coi": false, "oac": true}));
    tab.shutdown();
}

#[test]
fn special_documents_and_window_open_share_browsing_instance_oac_table() {
    let top_html = r#"<!DOCTYPE html>
<iframe id="blank"></iframe>
<iframe id="js" src="javascript:void(0)"></iframe>
<iframe id="srcdoc" srcdoc="<script>parent.postMessage({from:'srcdoc',oac:self.originAgentCluster,domain:document.domain}, '*');</script>"></iframe>
<iframe id="data" src="data:text/html,<script>parent.postMessage({from:'data',oac:self.originAgentCluster,domain:document.domain}, '*');</script>"></iframe>
<iframe id="sand" sandbox="allow-scripts" src="/sand"></iframe>
<iframe id="sandSame" sandbox="allow-scripts allow-same-origin" src="/sand-same"></iframe>
<script>
const got = {
  self: { oac: self.originAgentCluster, domain: document.domain },
  blank: { oac: blank.contentWindow.originAgentCluster, domain: blank.contentDocument.domain }
};
const check = () => {
  if (Object.keys(got).length === 7) {
    document.title = 'SPEC:' + JSON.stringify(got);
  }
};
js.onload = () => {
  got.js = { oac: js.contentWindow.originAgentCluster, domain: js.contentDocument.domain };
  check();
};
window.addEventListener('message', (e) => {
  got[e.data.from] = { oac: e.data.oac, domain: e.data.domain };
  check();
});
</script>"#;
    let srv = server(&[
        (
            "/",
            Route::ok("text/html", top_html).with_header("Origin-Agent-Cluster", "?0"),
        ),
        (
            "/sand",
            Route::ok(
                "text/html",
                "<script>parent.postMessage({from:'sand',oac:self.originAgentCluster,domain:document.domain}, '*');</script>",
            )
            .with_header("Origin-Agent-Cluster", "?0"),
        ),
        (
            "/sand-same",
            Route::ok(
                "text/html",
                "<script>parent.postMessage({from:'sandSame',oac:self.originAgentCluster,domain:document.domain}, '*');</script>",
            )
            .with_header("Origin-Agent-Cluster", "?1"),
        ),
        (
            "/popup-optin",
            Route::ok(
                "text/html",
                "<script>document.title = 'POP:' + self.originAgentCluster;</script>",
            )
            .with_header("Origin-Agent-Cluster", "?1"),
        ),
    ]);
    let top_url = srv.url_for_host("a.localhost", "/");
    let popup_optin_url = srv.url_for_host("a.localhost", "/popup-optin");

    let mut tab = OacTab::start(RendererLauncher::InProcess(SCRIPT_ENGINES));
    tab.navigate(top_url);
    let title = tab.wait_title("SPEC:");
    let got: Value = serde_json::from_str(title.strip_prefix("SPEC:").unwrap()).unwrap();
    assert_eq!(got["self"], json!({"oac": false, "domain": "a.localhost"}));
    assert_eq!(got["blank"], json!({"oac": false, "domain": "a.localhost"}));
    assert_eq!(got["js"], json!({"oac": false, "domain": "a.localhost"}));
    assert_eq!(
        got["srcdoc"],
        json!({"oac": false, "domain": "a.localhost"})
    );
    assert_eq!(got["data"], json!({"oac": true, "domain": ""}));
    assert_eq!(got["sand"], json!({"oac": true, "domain": ""}));
    assert_eq!(
        got["sandSame"],
        json!({"oac": false, "domain": "a.localhost"})
    );

    // `window.open` popup shares the same `BrowsingInstance` OAC table:
    // navigating the popup to `a.localhost/popup-optin` (?1) must keep `false`.
    // Send `Runtime.evaluate` without waiting for its reply first, because
    // `window.open` synchronously waits for `window_opened`.
    let id = tab.next_cdp_id;
    tab.next_cdp_id += 1;
    let cmd = json!({
        "id": id,
        "method": "Runtime.evaluate",
        "params": { "expression": format!("window.open('{popup_optin_url}'); 'opened'"), "returnByValue": true }
    })
    .to_string();
    tab.contents
        .devtools_message("s1", cmd, false)
        .expect("the command is sent");
    let mut pending = Vec::new();
    let open_deadline = Instant::now() + TIMEOUT;
    while pending.is_empty() {
        let remaining = open_deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "window.open did not reach browser");
        tab.step(remaining.min(Duration::from_millis(20)));
        pending = tab.contents.take_new_windows();
    }
    let params = pending.remove(0);
    let (popup_events_tx, popup_events_rx) = unbounded();
    let (mut popup, initial_loader) = WebContents::new_window_in(
        &mut tab.hosts,
        TabId(1),
        &tab.contents,
        &params,
        oac_flags(),
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        tab.viz_tx.clone(),
        Box::new(move |t, ev| {
            let _ = popup_events_tx.send((t, ev));
        }),
    )
    .expect("popup tab created");
    tab.contents
        .window_opened(&params, &popup, initial_loader)
        .unwrap();
    let deadline = Instant::now() + TIMEOUT;
    while !popup.title().starts_with("POP:") {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "popup did not finish loading");
        let dispatch = |tab: &mut OacTab, popup: &mut WebContents, ev: ContentsEvent| match ev {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => match tab.hosts.route(renderer, local_root, &msg) {
                HostRoute::LocalRoot { tab: TabId(1), .. } => {
                    let mut peers = Peers::none();
                    popup.on_renderer_message_for_root_with(
                        &mut tab.hosts,
                        &mut peers,
                        renderer,
                        local_root,
                        &msg,
                    );
                }
                HostRoute::LocalRoot { .. } => {
                    tab.contents.on_renderer_message_for_root(
                        &mut tab.hosts,
                        renderer,
                        local_root,
                        &msg,
                    );
                }
                HostRoute::Renderer(tabs) => {
                    for target in tabs {
                        if target == TabId(1) {
                            let mut peers = Peers::none();
                            popup.on_renderer_message_for_root_with(
                                &mut tab.hosts,
                                &mut peers,
                                renderer,
                                local_root,
                                &msg,
                            );
                        } else {
                            tab.contents.on_renderer_message_for_root(
                                &mut tab.hosts,
                                renderer,
                                local_root,
                                &msg,
                            );
                        }
                    }
                }
                HostRoute::EveryTab => {
                    let mut peers = Peers::none();
                    popup.on_renderer_message_for_root_with(
                        &mut tab.hosts,
                        &mut peers,
                        renderer,
                        local_root,
                        &msg,
                    );
                    tab.contents.on_renderer_message_for_root(
                        &mut tab.hosts,
                        renderer,
                        local_root,
                        &msg,
                    );
                }
                HostRoute::Retired | HostRoute::Bad(..) | HostRoute::Gone => {}
            },
            other => {
                let mut peers = Peers::none();
                popup.on_navigation_event_with(&mut tab.hosts, &mut peers, other);
            }
        };
        if let Ok((_, ev)) = tab.events_rx.try_recv() {
            dispatch(&mut tab, &mut popup, ev);
        }
        if let Ok((_, ev)) = popup_events_rx.recv_timeout(Duration::from_millis(10)) {
            dispatch(&mut tab, &mut popup, ev);
        }
        for parked in popup.take_initiated_elsewhere() {
            let state = tab.contents.initiator_state(parked.initiator());
            popup.begin_initiated_elsewhere(&mut tab.hosts, parked, state);
        }
    }
    assert_eq!(
        popup.title(),
        "POP:false",
        "window.open popup must share opener's BrowsingInstance OAC table"
    );

    assert!(popup.shutdown(&mut tab.hosts).join());
    tab.shutdown();
}

#[test]
fn document_domain_wasm_module_and_intersection_observer_root_bounds() {
    let wasm_child_script = |name: &str, relax: bool| {
        let relax_js = if relax {
            r#"
            document.domain = 'a.localhost';
            const obs = new IntersectionObserver((entries) => {
              obs.disconnect();
              parent.postMessage({ name: 'io', hasRootBounds: entries[0].rootBounds !== null }, '*');
            });
            obs.observe(document.getElementById('box'));
            "#
        } else {
            r#"
            document.domain = 'a.localhost';
            parent.postMessage({ name: 'dom_' + NAME, domain: document.domain }, '*');
            "#
        };
        format!(
            r#"<!DOCTYPE html>
<div id="box" style="width:40px;height:40px;background:green">hello-site</div>
<script>
const NAME = '{name}';
window.addEventListener('message', (e) => {{
  if (e.data instanceof WebAssembly.Module) {{
    const inst = new WebAssembly.Instance(e.data);
    parent.postMessage({{ name: 'wasm_' + NAME, res: 'ok:' + inst.exports.add(10, 32) }}, '*');
  }}
}});
window.addEventListener('messageerror', () => {{
  parent.postMessage({{ name: 'wasm_' + NAME, res: 'messageerror' }}, '*');
}});
{relax_js}
parent.postMessage({{ name: 'ready_' + NAME }}, '*');
</script>"#
        )
    };

    let srv = server(&[
        (
            "/site",
            Route::ok("text/html", wasm_child_script("site", true))
                .with_header("Origin-Agent-Cluster", "?0"),
        ),
        (
            "/default",
            Route::ok("text/html", wasm_child_script("default", false)),
        ),
        (
            "/optin",
            Route::ok("text/html", wasm_child_script("optin", false))
                .with_header("Origin-Agent-Cluster", "?1"),
        ),
    ]);
    let site_url = srv.url_for_host("sub1.a.localhost", "/site");
    let default_url = srv.url_for_host("sub2.a.localhost", "/default");
    let optin_url = srv.url_for_host("sub3.a.localhost", "/optin");

    let top_html = format!(
        r#"<!DOCTYPE html>
<iframe id="fSite" src="{site_url}" style="width:100px;height:100px"></iframe>
<iframe id="fDef" src="{default_url}" style="width:100px;height:100px"></iframe>
<iframe id="fOpt" src="{optin_url}" style="width:100px;height:100px"></iframe>
<script>
document.domain = 'a.localhost';
const wasmMod = new WebAssembly.Module(new Uint8Array([
  0x00, 0x61, 0x73, 0x6d, 0x01, 0x00, 0x00, 0x00,
  0x01, 0x07, 0x01, 0x60, 0x02, 0x7f, 0x7f, 0x01, 0x7f,
  0x03, 0x02, 0x01, 0x00,
  0x07, 0x07, 0x01, 0x03, 0x61, 0x64, 0x64, 0x00, 0x00,
  0x0a, 0x09, 0x01, 0x07, 0x00, 0x20, 0x00, 0x20, 0x01, 0x6a, 0x0b,
]));
const got = {{}};
const framesByName = {{ site: fSite, default: fDef, optin: fOpt }};
window.addEventListener('message', (e) => {{
  const d = e.data;
  if (d.name && d.name.startsWith('ready_')) {{
    const key = d.name.slice(6);
    if (key === 'site') {{
      got.siteDom = fSite.contentDocument ? fSite.contentDocument.getElementById('box').textContent : 'DENIED';
    }}
    framesByName[key].contentWindow.postMessage(wasmMod, '*');
    return;
  }}
  if (d.name === 'io') {{
    got.io = d.hasRootBounds;
  }} else if (d.name && d.name.startsWith('wasm_')) {{
    got[d.name] = d.res;
  }} else if (d.name && d.name.startsWith('dom_')) {{
    got[d.name] = d.domain;
  }}
  if ('siteDom' in got && 'io' in got && 'wasm_site' in got && 'wasm_default' in got
      && 'wasm_optin' in got && 'dom_default' in got && 'dom_optin' in got) {{
    document.title = 'STAGE2:' + JSON.stringify(got);
  }}
}});
</script>"#
    );
    let top_srv = server(&[(
        "/",
        Route::ok("text/html", top_html).with_header("Origin-Agent-Cluster", "?0"),
    )]);
    let top_url = top_srv.url_for_host("a.localhost", "/");

    let mut tab = OacTab::start(RendererLauncher::InProcess(SCRIPT_ENGINES));
    tab.navigate(top_url);
    let title = tab.wait_title("STAGE2:");
    let got: Value = serde_json::from_str(title.strip_prefix("STAGE2:").unwrap()).unwrap();

    assert_eq!(got["siteDom"], "hello-site");
    assert_eq!(
        got["io"], true,
        "IntersectionObserver rootBounds must be non-null once same origin-domain"
    );
    assert_eq!(got["wasm_site"], "ok:42");
    assert_eq!(got["wasm_default"], "messageerror");
    assert_eq!(got["wasm_optin"], "messageerror");
    assert_eq!(got["dom_default"], "sub2.a.localhost");
    assert_eq!(got["dom_optin"], "sub3.a.localhost");

    // Verify `sub3.a.localhost` (?1) truly ran in a separate renderer while
    // `sub1` (?0) and `sub2` (default) stayed in top's renderer.
    let root = tab.contents.frame_tree().root();
    let children = tab.contents.frame_tree().children(root).to_vec();
    let r_top = tab.contents.frame_tree().renderer_id(root).unwrap();
    let r_optin = children
        .iter()
        .copied()
        .find(|&c| tab.contents.frame_tree().url(c) == Some(optin_url.as_str()))
        .and_then(|c| tab.contents.frame_tree().renderer_id(c))
        .unwrap();
    assert_ne!(r_optin, r_top, "?1 child must run in a dedicated renderer");

    tab.shutdown();
}
