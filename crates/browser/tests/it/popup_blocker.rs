//! Browser-side popup blocker state, URL sanitization, per-document lifecycle,
//! `ContentSettings` disk persistence, and OOPIF top-level origin checks.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use browser::{
    ContentsEvent, HostMappingRules, MAX_BLOCKED_POPUPS, NetworkContextParams, Profile,
    RenderProcessHosts, RendererFlags, RendererLauncher, Route as HostRoute, StoragePartition,
    WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use net::test_server::Route;
use protocol::TabId;
use protocol::renderer::{RendererHostMsg, WindowOpenDisposition};
use protocol::sandbox::SandboxFlags;
use protocol::viz::VizMsg;

use crate::navigation::{SCRIPT_ENGINES, TIMEOUT, TestTab, in_memory, server, tab_launched};

fn scratch(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join("browser-popup-blocker")
        .join(name);
    let _ = std::fs::remove_dir_all(&dir);
    dir
}

fn flags(automation: bool) -> RendererFlags {
    RendererFlags {
        test_fonts: true,
        web_tests: false,
        hide_scrollbars: false,
        autoplay_without_gesture: false,
        wait_for_all_pipeline_stages_before_draw: true,
        automation,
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
            } => match tab.hosts.route(renderer, local_root, &msg) {
                HostRoute::LocalRoot {
                    local_root: routed_root,
                    ..
                } => {
                    let is_main = tab.frame_tree().root_local_token() == routed_root;
                    tab.contents.on_renderer_message_for_root(
                        &mut tab.hosts,
                        renderer,
                        Some(routed_root),
                        &msg,
                    );
                    if is_main && matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                        return;
                    }
                }
                HostRoute::Renderer(_) | HostRoute::EveryTab => {
                    tab.contents
                        .on_renderer_message_from(&mut tab.hosts, renderer, &msg);
                    if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                        return;
                    }
                }
                _ => {}
            },
            ev => tab.on_navigation_event(ev),
        }
    }
}

fn wait_until(
    tab: &mut TestTab,
    rx: &Receiver<ContentsEvent>,
    mut done: impl FnMut(&TestTab) -> bool,
) {
    let deadline = Instant::now() + TIMEOUT;
    while !done(tab) {
        let ev = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("condition met before timeout");
        match ev {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => match tab.hosts.route(renderer, local_root, &msg) {
                HostRoute::LocalRoot {
                    local_root: routed_root,
                    ..
                } => {
                    tab.contents.on_renderer_message_for_root(
                        &mut tab.hosts,
                        renderer,
                        Some(routed_root),
                        &msg,
                    );
                }
                HostRoute::Renderer(_) | HostRoute::EveryTab => {
                    tab.contents
                        .on_renderer_message_from(&mut tab.hosts, renderer, &msg);
                }
                _ => {}
            },
            ev => tab.on_navigation_event(ev),
        }
    }
}

fn make_tab(
    tab_id: TabId,
    hosts: &mut RenderProcessHosts,
    partition: StoragePartition,
    automation: bool,
) -> (WebContents, Receiver<ContentsEvent>) {
    let (viz_tx, _viz_rx) = unbounded::<VizMsg>();
    let (event_tx, event_rx) = unbounded::<ContentsEvent>();
    let mut tab = WebContents::new(
        tab_id,
        hosts,
        flags(automation),
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        viz_tx,
        partition,
        Box::new(move |_, ev| {
            let _ = event_tx.send(ev);
        }),
    )
    .expect("tab starts");
    tab.set_opens_windows(true);
    tab.was_hidden();
    (tab, event_rx)
}

fn wait_tab_loaded(
    tab: &mut WebContents,
    hosts: &mut RenderProcessHosts,
    rx: &Receiver<ContentsEvent>,
) {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let ev = rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("tab loads before timeout");
        match ev {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => match hosts.route(renderer, local_root, &msg) {
                HostRoute::LocalRoot {
                    tab: routed_tab,
                    local_root: routed_root,
                    ..
                } if routed_tab == tab.tab() => {
                    let is_main = tab.frame_tree().root_local_token() == routed_root;
                    tab.on_renderer_message_for_root(hosts, renderer, Some(routed_root), &msg);
                    if is_main && matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                        return;
                    }
                }
                HostRoute::Renderer(tabs) if tabs.contains(&tab.tab()) => {
                    tab.on_renderer_message_from(hosts, renderer, &msg);
                    if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                        return;
                    }
                }
                HostRoute::EveryTab => tab.on_renderer_message_from(hosts, renderer, &msg),
                _ => {}
            },
            ev => tab.on_navigation_event(hosts, ev),
        }
    }
}

/// Unprompted `window.open` and script `<a target="_blank">.click()` are
/// blocked and recorded in order, capped at `MAX_BLOCKED_POPUPS` while
/// `blocked_popup_total` keeps counting; taking one produces a foreground
/// `OpenUrlParams` whose navigation carries `Sec-Fetch-User: ?1`.
#[test]
fn blocked_popups_record_cap_and_reopen_with_user_activation() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<a id='lnk' target='_blank' href='/from-link'>go</a>\
                 <script>\
                   window.open('/from-open');\
                   document.getElementById('lnk').click();\
                 </script>",
            ),
        ),
        (
            "/from-open",
            Route::ok("text/html", "<title>reopened</title>"),
        ),
        ("/from-link", Route::ok("text/html", "<title>link</title>")),
    ]);

    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.set_opens_windows(true);
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);

    assert!(tab.take_new_windows().is_empty());
    assert_eq!(tab.blocked_popups().len(), 2);
    assert_eq!(tab.blocked_popup_total(), 2);
    assert!(!tab.popup_allowed_on_page());
    assert_eq!(tab.blocked_popups()[0].display_url, srv.url("/from-open"));
    assert_eq!(tab.blocked_popups()[1].display_url, srv.url("/from-link"));

    // Push past `MAX_BLOCKED_POPUPS` to verify the cap and total counter.
    let opener = tab.frame_tree().root_local_token();
    for i in 2..30usize {
        tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
            request_id: 100 + i as u64,
            opener,
            url: protocol::BoundedUrl::try_new(srv.url(&format!("/p{i}"))).unwrap(),
            name: protocol::BoundedFrameName::new(),
            user_gesture: false,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        });
    }
    assert_eq!(tab.blocked_popups().len(), MAX_BLOCKED_POPUPS);
    assert_eq!(tab.blocked_popup_total(), 30);
    assert_eq!(
        tab.blocked_popups()[MAX_BLOCKED_POPUPS - 1].display_url,
        srv.url(&format!("/p{}", MAX_BLOCKED_POPUPS - 1))
    );

    // Out-of-bounds index is a no-op.
    assert!(
        tab.contents
            .take_blocked_popup(&tab.hosts, MAX_BLOCKED_POPUPS)
            .is_none()
    );
    assert_eq!(tab.blocked_popups().len(), MAX_BLOCKED_POPUPS);
    assert_eq!(tab.blocked_popup_total(), 30);

    // Taking index 0 removes it, decrements total, and yields foreground params.
    let params = tab
        .contents
        .take_blocked_popup(&tab.hosts, 0)
        .expect("first blocked popup");
    assert_eq!(params.url, srv.url("/from-open"));
    assert_eq!(params.disposition, WindowOpenDisposition::NewForegroundTab);
    assert_eq!(tab.blocked_popups().len(), MAX_BLOCKED_POPUPS - 1);
    assert_eq!(tab.blocked_popup_total(), 29);

    // Reopening via `navigate_opened` in another tab sends `Sec-Fetch-User: ?1`.
    let (mut popped, pop_rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    popped.navigate_opened(&params);
    wait_loaded(&mut popped, &pop_rx);
    assert_eq!(popped.title(), "reopened");
    let requests = srv.requests();
    let reopened_req = requests
        .iter()
        .find(|r| r.target == "/from-open")
        .expect("server saw /from-open");
    assert_eq!(reopened_req.header("sec-fetch-user"), Some("?1"));

    // `set_block_popups_override(Some(false))` lets unprompted popups through
    // even when `automation == false`.
    tab.set_block_popups_override(Some(false));
    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 200,
        opener,
        url: protocol::BoundedUrl::try_new(srv.url("/override-allow")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: false,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    let [allowed] = <[_; 1]>::try_from(tab.take_new_windows()).expect("override allows");
    assert_eq!(allowed.url, srv.url("/override-allow"));
    tab.window_not_opened(&allowed);

    popped.shutdown();
    tab.shutdown();

    // `set_block_popups_override(Some(true))` enforces blocking under `automation == true`.
    let mut hosts = RenderProcessHosts::new();
    let (mut auto_tab, auto_rx) = make_tab(TabId(10), &mut hosts, in_memory(), true);
    auto_tab.set_block_popups_override(Some(true));
    auto_tab.navigate(&mut hosts, srv.url("/"));
    wait_tab_loaded(&mut auto_tab, &mut hosts, &auto_rx);
    assert!(auto_tab.take_new_windows().is_empty());
    assert_eq!(auto_tab.blocked_popups().len(), 2);
    assert_eq!(auto_tab.blocked_popup_total(), 2);
    auto_tab.shutdown(&mut hosts);
}

/// Disallowed and empty URLs are normalized to `"about:blank"` before entering
/// `blocked_popups`, and `!opens_windows` silently blocks without recording.
#[test]
fn blocked_popup_sanitizes_disallowed_urls_and_ignores_non_window_embedders() {
    let srv = server(&[("/", Route::ok("text/html", "<p>hi</p>"))]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);
    let opener = tab.frame_tree().root_local_token();

    // With `opens_windows == false`, nothing is recorded in `blocked_popups`.
    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 1,
        opener,
        url: protocol::BoundedUrl::try_new(srv.url("/silent")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: false,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    assert!(tab.blocked_popups().is_empty());
    assert_eq!(tab.blocked_popup_total(), 0);

    tab.set_opens_windows(true);
    let urls = [
        "",
        "about:crash",
        "about:gpucrash",
        "about:gpuhang",
        "about:gpulost",
        "data:text/html,<script>alert(1)</script>",
        "file:///etc/passwd",
        "javascript:alert(1)",
        &srv.url("/safe"),
    ];
    for (idx, url) in urls.iter().enumerate() {
        tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
            request_id: 10 + idx as u64,
            opener,
            url: protocol::BoundedUrl::try_new(*url).unwrap(),
            name: protocol::BoundedFrameName::new(),
            user_gesture: false,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        });
    }

    assert_eq!(tab.blocked_popups().len(), urls.len());
    for entry in &tab.blocked_popups()[..urls.len() - 1] {
        assert_eq!(entry.display_url, "about:blank");
        assert_eq!(entry.open_params.url, "about:blank");
    }
    let last = tab.blocked_popups().last().unwrap();
    assert_eq!(last.display_url, srv.url("/safe"));
    assert_eq!(last.open_params.url, srv.url("/safe"));

    tab.shutdown();
}

/// Blocked popups survive same-document navigations and subframe navigations,
/// and are cleared on main-frame reload, cross-document navigation, and crash.
#[test]
fn blocked_popups_lifecycle_across_navigation_reload_subframe_and_crash() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<iframe id='f' src='/child1'></iframe>\
                 <script>\
                   window.open('/p1');\
                   window.goSameDoc = () => {\
                     history.pushState({}, '', '/#sec');\
                     document.title = 'same-doc';\
                   };\
                   window.navChild = () => {\
                     document.getElementById('f').src = '/child2';\
                   };\
                 </script>",
            ),
        ),
        ("/child1", Route::ok("text/html", "<p>c1</p>")),
        (
            "/child2",
            Route::ok(
                "text/html",
                "<script>parent.document.title = 'child2-loaded';</script>",
            ),
        ),
        ("/page2", Route::ok("text/html", "<title>page2</title>")),
    ]);

    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.set_opens_windows(true);
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);
    assert_eq!(tab.blocked_popups().len(), 1);
    assert_eq!(tab.blocked_popup_total(), 1);

    // Same-document navigation preserves `blocked_popups`.
    let opener = tab.frame_tree().root_local_token();
    tab.on_renderer_message(&RendererHostMsg::DidCommitSameDocumentNavigation {
        frame: opener,
        url: protocol::BoundedUrl::try_new(srv.url("/#sec")).unwrap(),
        replace: false,
        state: None,
        blobs: protocol::BoundedHistoryBlobs::new(),
        resolved_blobs_token: None,
        navigation_id: None,
    });
    assert_eq!(tab.blocked_popups().len(), 1);
    assert_eq!(tab.blocked_popup_total(), 1);

    // Subframe navigation preserves `blocked_popups`.
    tab.devtools_attach("s1");
    tab.devtools_message(
        "s1",
        r#"{"id":1,"method":"Runtime.evaluate","params":{"expression":"window.navChild()"}}"#
            .to_owned(),
        false,
    )
    .expect("the command is sent");
    wait_until(&mut tab, &rx, |t| t.title() == "child2-loaded");
    assert_eq!(tab.blocked_popups().len(), 1);
    assert_eq!(tab.blocked_popup_total(), 1);

    // Main-frame different-document navigation clears `blocked_popups`.
    tab.navigate(srv.url("/page2"));
    wait_loaded(&mut tab, &rx);
    assert!(tab.blocked_popups().is_empty());
    assert_eq!(tab.blocked_popup_total(), 0);
    assert!(!tab.popup_allowed_on_page());

    // Block again on `/page2`, then reload: reload clears `blocked_popups`.
    let opener2 = tab.frame_tree().root_local_token();
    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 50,
        opener: opener2,
        url: protocol::BoundedUrl::try_new(srv.url("/p2")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: false,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    assert_eq!(tab.blocked_popups().len(), 1);
    tab.reload();
    wait_loaded(&mut tab, &rx);
    assert!(tab.blocked_popups().is_empty());
    assert_eq!(tab.blocked_popup_total(), 0);

    // Block again on `/page2`, then `about:crash`: `renderer_gone` clears state.
    let opener3 = tab.frame_tree().root_local_token();
    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 51,
        opener: opener3,
        url: protocol::BoundedUrl::try_new(srv.url("/p3")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: false,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    assert_eq!(tab.blocked_popups().len(), 1);
    tab.navigate("about:crash");
    assert!(tab.is_crashed());
    assert!(tab.blocked_popups().is_empty());
    assert_eq!(tab.blocked_popup_total(), 0);
    assert!(!tab.popup_allowed_on_page());
    assert_eq!(tab.top_popup_permission_origin(), None);

    tab.shutdown();
}

/// Allowing popups for a tuple origin takes effect immediately across tabs
/// sharing a `StoragePartition`, persists across closing and reopening a disk
/// `Profile`, can be revoked, and is refused for opaque origins.
#[test]
fn content_settings_allows_across_tabs_persists_to_disk_and_rejects_opaque() {
    let dir = scratch("disk-persist");
    let srv = server(&[("/", Route::ok("text/html", "<p>site</p>"))]);
    let expected_origin = url::Url::parse(&srv.url("/"))
        .unwrap()
        .origin()
        .ascii_serialization();

    // Session 1: block -> allow -> verify tab 2 allows -> revoke -> verify blocks -> allow & close.
    {
        let profile = Profile::open(&dir).expect("profile opens");
        let partition = StoragePartition::new(
            &profile,
            NetworkContextParams {
                user_agent: browser::user_agent(),
                ..Default::default()
            },
        )
        .expect("partition starts");
        let mut hosts = RenderProcessHosts::new();
        let (mut tab1, rx1) = make_tab(TabId(0), &mut hosts, partition.clone(), false);
        let (mut tab2, rx2) = make_tab(TabId(1), &mut hosts, partition.clone(), false);

        tab1.navigate(&mut hosts, srv.url("/"));
        wait_tab_loaded(&mut tab1, &mut hosts, &rx1);
        tab2.navigate(&mut hosts, srv.url("/"));
        wait_tab_loaded(&mut tab2, &mut hosts, &rx2);

        assert_eq!(
            tab1.top_popup_permission_origin().as_deref(),
            Some(expected_origin.as_str())
        );
        assert!(!tab1.is_popup_allowed_for_top_origin());

        let opener1 = tab1.frame_tree().root_local_token();
        tab1.on_renderer_message(
            &mut hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: 1,
                opener: opener1,
                url: protocol::BoundedUrl::try_new(srv.url("/first")).unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: false,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
        );
        assert!(tab1.take_new_windows().is_empty());
        assert_eq!(tab1.blocked_popups().len(), 1);
        assert!(!tab1.popup_allowed_on_page());

        // Enable "always allow" on tab 1: tab 2 shares `StoragePartition` and immediately allows.
        assert!(tab1.set_popup_allowed_for_top_origin(true));
        assert!(tab1.popup_allowed_on_page());
        assert!(tab1.is_popup_allowed_for_top_origin());
        assert!(tab2.is_popup_allowed_for_top_origin());

        let opener2 = tab2.frame_tree().root_local_token();
        tab2.on_renderer_message(
            &mut hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: 2,
                opener: opener2,
                url: protocol::BoundedUrl::try_new(srv.url("/from-tab2")).unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: false,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
        );
        let [allowed] = <[_; 1]>::try_from(tab2.take_new_windows()).expect("tab2 allowed");
        assert_eq!(allowed.url, srv.url("/from-tab2"));
        assert!(tab2.popup_allowed_on_page());
        assert!(tab2.blocked_popups().is_empty());
        tab2.window_not_opened(&allowed);

        // Revoking on tab 1 blocks tab 2 again immediately.
        assert!(tab1.set_popup_allowed_for_top_origin(false));
        assert!(!tab1.popup_allowed_on_page());
        assert!(!tab2.is_popup_allowed_for_top_origin());
        tab2.on_renderer_message(
            &mut hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: 3,
                opener: opener2,
                url: protocol::BoundedUrl::try_new(srv.url("/blocked-after-revoke")).unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: false,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
        );
        assert!(tab2.take_new_windows().is_empty());
        assert_eq!(tab2.blocked_popups().len(), 1);

        // Re-allow before shutdown so Session 2 observes disk persistence.
        assert!(tab1.set_popup_allowed_for_top_origin(true));

        // Keep an extra `StoragePartition` clone alive across `close()` to
        // prove `StoragePartition::close()` itself flushes and terminates the
        // `ContentSettings` writer thread (rather than relying on `Drop`).
        let lingering = partition.clone();
        tab2.shutdown(&mut hosts);
        tab1.shutdown(&mut hosts);
        partition.close();
        assert!(
            lingering.content_settings().closed_by(Instant::now()),
            "StoragePartition::close must wait for ContentSettings writer to exit"
        );
        drop(lingering);
    }

    // Session 2: fresh Profile + StoragePartition loads the persisted allow.
    {
        let profile = Profile::open(&dir).expect("profile reopens");
        let partition = StoragePartition::new(
            &profile,
            NetworkContextParams {
                user_agent: browser::user_agent(),
                ..Default::default()
            },
        )
        .expect("partition restarts");
        let mut hosts = RenderProcessHosts::new();
        let (mut tab, rx) = make_tab(TabId(2), &mut hosts, partition.clone(), false);

        tab.navigate(&mut hosts, srv.url("/"));
        wait_tab_loaded(&mut tab, &mut hosts, &rx);
        assert!(tab.is_popup_allowed_for_top_origin());
        assert!(!tab.popup_allowed_on_page());

        // A user-gesture popup does not mark `popup_allowed_on_page`.
        let opener = tab.frame_tree().root_local_token();
        tab.on_renderer_message(
            &mut hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: 39,
                opener,
                url: protocol::BoundedUrl::try_new(srv.url("/with-gesture")).unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: true,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
        );
        let [gestured] = <[_; 1]>::try_from(tab.take_new_windows()).expect("gesture allowed");
        assert!(!tab.popup_allowed_on_page());
        tab.window_not_opened(&gestured);

        tab.on_renderer_message(
            &mut hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: 4,
                opener,
                url: protocol::BoundedUrl::try_new(srv.url("/persisted")).unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: false,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
        );
        let [allowed] = <[_; 1]>::try_from(tab.take_new_windows()).expect("persisted allow works");
        assert_eq!(allowed.url, srv.url("/persisted"));
        assert!(tab.popup_allowed_on_page());
        assert!(tab.blocked_popups().is_empty());
        tab.window_not_opened(&allowed);

        // Opaque origin (`data:`): cannot persist allow and stays blocked.
        tab.navigate(&mut hosts, "data:text/html,<p>opaque</p>");
        wait_tab_loaded(&mut tab, &mut hosts, &rx);
        assert_eq!(tab.top_popup_permission_origin(), None);
        assert!(!tab.is_popup_allowed_for_top_origin());
        assert!(!tab.set_popup_allowed_for_top_origin(true));
        assert!(!tab.popup_allowed_on_page());

        let opaque_opener = tab.frame_tree().root_local_token();
        tab.on_renderer_message(
            &mut hosts,
            &RendererHostMsg::CreateNewWindow {
                request_id: 5,
                opener: opaque_opener,
                url: protocol::BoundedUrl::try_new(srv.url("/from-opaque")).unwrap(),
                name: protocol::BoundedFrameName::new(),
                user_gesture: false,
                noopener: false,
                noreferrer: false,
                referrer_policy: Default::default(),
                post_data: None,
                form_submission: false,
            },
        );
        assert!(tab.take_new_windows().is_empty());
        assert_eq!(tab.blocked_popups().len(), 1);

        tab.shutdown(&mut hosts);
        partition.close();
    }
}

/// An unprompted popup from a cross-site OOPIF is
/// recorded on the top-level `WebContents` and checked against the top-level
/// document's origin rather than the iframe's origin.
#[test]
fn oopif_unprompted_popup_checks_top_level_origin_permission() {
    let child_srv = server(&[
        ("/child", Route::ok("text/html", "<p>oopif</p>")),
        ("/pop", Route::ok("text/html", "<p>pop</p>")),
    ]);
    let child_port = url::Url::parse(&child_srv.url("/child"))
        .unwrap()
        .port()
        .unwrap();
    let child_url = format!("http://b.test:{child_port}/child");
    let pop_url = format!("http://b.test:{child_port}/pop");
    let top_srv = server(&[(
        "/",
        Route::ok("text/html", format!("<iframe src='{child_url}'></iframe>")),
    )]);
    let top_port = url::Url::parse(&top_srv.url("/")).unwrap().port().unwrap();
    let top_url = format!("http://a.test:{top_port}/");

    let partition = StoragePartition::new(
        &Profile::in_memory(),
        NetworkContextParams {
            user_agent: browser::user_agent(),
            host_resolver_rules: HostMappingRules::parse("MAP *.test 127.0.0.1")
                .expect("host mapping parses"),
            ..Default::default()
        },
    )
    .expect("partition starts");

    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        partition.clone(),
    );
    tab.set_opens_windows(true);
    tab.navigate(top_url.clone());

    // Wait until the cross-site child frame commits in a separate renderer.
    wait_until(&mut tab, &rx, |t| {
        let root = t.frame_tree().root();
        let children = t.frame_tree().children(root);
        let Some(&child) = children.first() else {
            return false;
        };
        t.frame_tree().url(child) == Some(child_url.as_str())
            && t.frame_tree().renderer_id(child) != Some(t.renderer_id())
    });

    let root = tab.frame_tree().root();
    let child_node = tab.frame_tree().children(root)[0];
    let child_renderer = tab
        .frame_tree()
        .renderer_id(child_node)
        .expect("child renderer");
    let child_token = tab
        .frame_tree()
        .local_token(child_node)
        .expect("child local token");
    let child_local_root = child_token;
    assert_ne!(child_renderer, tab.renderer_id());

    // Allowing the iframe's own origin (`b.test`) must NOT allow popups when
    // the top-level document (`a.test`) is not allowed.
    let child_origin = url::Url::parse(&child_url).unwrap().origin();
    assert!(
        partition
            .content_settings()
            .set_popup_allowed(&child_origin, true)
    );
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        child_renderer,
        Some(child_local_root),
        &RendererHostMsg::CreateNewWindow {
            request_id: 1,
            opener: child_token,
            url: protocol::BoundedUrl::try_new(pop_url.clone()).unwrap(),
            name: protocol::BoundedFrameName::new(),
            user_gesture: false,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        },
    );
    assert!(tab.take_new_windows().is_empty());
    assert_eq!(tab.blocked_popups().len(), 1);
    assert_eq!(tab.blocked_popups()[0].display_url, pop_url);
    assert!(!tab.popup_allowed_on_page());

    // Allowing the top-level origin (`a.test`) permits the OOPIF's popup.
    assert!(tab.set_popup_allowed_for_top_origin(true));
    tab.contents.on_renderer_message_for_root(
        &mut tab.hosts,
        child_renderer,
        Some(child_local_root),
        &RendererHostMsg::CreateNewWindow {
            request_id: 2,
            opener: child_token,
            url: protocol::BoundedUrl::try_new(pop_url.clone()).unwrap(),
            name: protocol::BoundedFrameName::new(),
            user_gesture: false,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        },
    );
    let [allowed] =
        <[_; 1]>::try_from(tab.take_new_windows()).expect("top-level allow permits OOPIF");
    assert_eq!(allowed.url, pop_url);
    assert!(tab.popup_allowed_on_page());
    tab.window_not_opened(&allowed);

    tab.shutdown();
}

/// Reopening a blocked popup originally requested by a sandboxed iframe without
/// `allow-popups-to-escape-sandbox` preserves its propagated sandbox flags.
#[test]
fn sandboxed_blocked_popup_preserves_sandbox_flags_on_reopen() {
    let srv = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<iframe sandbox='allow-scripts allow-popups' src='/sand'></iframe>",
            ),
        ),
        ("/sand", Route::ok("text/html", "<p>sandboxed</p>")),
        ("/target", Route::ok("text/html", "<title>target</title>")),
    ]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.set_opens_windows(true);
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);

    let root = tab.frame_tree().root();
    let child_node = tab.frame_tree().children(root)[0];
    let child = tab
        .frame_tree()
        .local_token(child_node)
        .expect("child token");
    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 1,
        opener: child,
        url: protocol::BoundedUrl::try_new(srv.url("/target")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: false,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    assert!(tab.take_new_windows().is_empty());
    let params = tab
        .contents
        .take_blocked_popup(&tab.hosts, 0)
        .expect("sandboxed popup recorded");

    let (mut reopened, pop_rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    reopened.navigate_opened(&params);
    wait_loaded(&mut reopened, &pop_rx);
    assert_eq!(reopened.title(), "target");
    assert!(
        reopened
            .frame_tree()
            .sandbox(reopened.frame_tree().root())
            .contains(SandboxFlags::ORIGIN),
        "reopened popup must retain propagated sandbox flags"
    );

    reopened.shutdown();
    tab.shutdown();
}

#[test]
fn blocked_popup_truncates_display_url_while_preserving_open_params() {
    let srv = server(&[("/", Route::ok("text/html", "<p>opener</p>"))]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.set_opens_windows(true);
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);

    let long_url = srv.url(&format!("/popup?q={}", "a".repeat(8000)));
    let main = tab.frame_tree().root_local_token();
    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 1,
        opener: main,
        url: protocol::BoundedUrl::try_new(&long_url).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: false,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    assert_eq!(tab.blocked_popups().len(), 1);
    let blocked = &tab.blocked_popups()[0];
    assert_eq!(
        blocked.display_url.encode_utf16().count(),
        4096,
        "BlockedPopup.display_url must be truncated to 4,096 UTF-16 code units"
    );
    assert_eq!(
        blocked.open_params.url, long_url,
        "open_params.url preserves the full bounded URL for reopening"
    );

    tab.shutdown();
}

/// Blocked popups never retain `POST` bodies: even when `CreateNewWindow`
/// carried valid `PostData`, reopening the blocked popup sends a plain `GET`
/// request with an empty body.
#[test]
fn blocked_popup_strips_post_data_and_reopens_as_get() {
    let srv = server(&[
        ("/", Route::ok("text/html", "<p>opener</p>")),
        (
            "/post-target",
            Route::ok("text/html", "<title>reopened-get</title>"),
        ),
    ]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.set_opens_windows(true);
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);

    let main = tab.frame_tree().root_local_token();
    let post_data = protocol::network::PostData::inline(
        "text/plain".to_owned(),
        protocol::BigBuffer::copy_from_slice(b"secret=payload\r\n"),
    );
    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 1,
        opener: main,
        url: protocol::BoundedUrl::try_new(srv.url("/post-target")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: false,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: Some(post_data),
        form_submission: false,
    });
    assert!(
        !tab.is_crashed(),
        "valid PostData must not trigger bad message"
    );
    assert!(tab.take_new_windows().is_empty());
    let params = tab
        .contents
        .take_blocked_popup(&tab.hosts, 0)
        .expect("blocked popup recorded");

    let (mut popped, pop_rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    popped.navigate_opened(&params);
    wait_loaded(&mut popped, &pop_rx);
    assert_eq!(popped.title(), "reopened-get");

    let requests = srv.requests();
    let req = requests
        .iter()
        .find(|r| r.target == "/post-target")
        .expect("server saw /post-target");
    assert_eq!(
        req.method, "GET",
        "reopened blocked popup must use GET, not POST"
    );
    assert!(
        req.body.is_empty(),
        "reopened blocked popup must have empty body"
    );

    popped.shutdown();
    tab.shutdown();
}
