//! Browser-side `CreateNewWindow`, `WebContents::new_window_in`,
//! cross-site iframe `ProcessLock` enforcement, `DidChangeName`, and
//! `InitiatedElsewhere` cross-tab initiator lookup.

use std::time::{Duration, Instant};

use browser::{
    ContentsEvent, RenderProcessHosts, RendererFlags, RendererLauncher, Route as HostRoute,
    WebContents,
};
use crossbeam_channel::{Receiver, unbounded};
use net::test_server::Route;
use protocol::renderer::{BeginNavigationKind, RendererHostMsg};
use protocol::sandbox::SandboxFlags;
use protocol::viz::VizMsg;
use protocol::{LocalFrameToken, TabId};

use crate::navigation::{SCRIPT_ENGINES, TIMEOUT, TestTab, in_memory, server, tab_launched};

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
                    // Of whichever renderer of the tab's: a frame of
                    // another site is in one of its own.
                    let TestTab {
                        contents, hosts, ..
                    } = tab;
                    contents.on_renderer_message_for_root(hosts, renderer, local_root, &msg);
                    if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                        return;
                    }
                }
            }
            ev => tab.on_navigation_event(ev),
        }
    }
}

pub(crate) fn flags(automation: bool) -> RendererFlags {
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

/// `CreateNewWindow` respects `opens_windows`, `user_gesture`, and `automation`.
#[test]
fn create_new_window_enforces_opens_windows_popup_blocker_and_automation() {
    let server = server(&[("/", Route::ok("text/html", "<p>hi</p>"))]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.navigate(server.url("/"));
    wait_loaded(&mut tab, &rx);
    let opener = tab.frame_tree().root_local_token();

    let ask = |request_id, user_gesture| RendererHostMsg::CreateNewWindow {
        request_id,
        opener,
        url: protocol::BoundedUrl::try_new(server.url("/next")).unwrap(),
        name: protocol::bounded_frame_name("pop"),
        user_gesture,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    };

    // With `opens_windows == false`, even a user-gesture open is blocked.
    tab.on_renderer_message(&ask(1, true));
    assert!(tab.take_new_windows().is_empty());

    // With `opens_windows == true` and `automation == false`, user_gesture is required.
    tab.set_opens_windows(true);
    tab.on_renderer_message(&ask(2, false));
    assert!(tab.take_new_windows().is_empty());

    tab.on_renderer_message(&ask(3, true));
    let [params] = <[_; 1]>::try_from(tab.take_new_windows()).expect("one new window");
    assert_eq!(params.url, server.url("/next"));
    assert_eq!(params.name, "pop");
    assert!(!params.noopener);
    tab.window_not_opened(&params);
    tab.shutdown();

    // With `automation == true`, non-gesture opens are permitted.
    let (viz_tx, _viz_rx) = unbounded::<VizMsg>();
    let (event_tx, event_rx) = unbounded::<ContentsEvent>();
    let mut hosts = RenderProcessHosts::new();
    let mut auto_tab = WebContents::new(
        TabId(0),
        &mut hosts,
        flags(true),
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        viz_tx,
        in_memory(),
        Box::new(move |_, ev| {
            let _ = event_tx.send(ev);
        }),
    )
    .expect("tab starts");
    auto_tab.set_opens_windows(true);
    auto_tab.was_hidden();
    auto_tab.navigate(&mut hosts, server.url("/"));
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let ev = event_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("loads");
        match ev {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                if matches!(
                    hosts.route(renderer, local_root, &msg),
                    HostRoute::LocalRoot { .. } | HostRoute::Renderer(_) | HostRoute::EveryTab
                ) {
                    auto_tab.on_renderer_message(&mut hosts, &msg);
                    if matches!(msg, RendererHostMsg::DidFinishLoad { .. }) {
                        break;
                    }
                }
            }
            ev => auto_tab.on_navigation_event(&mut hosts, ev),
        }
    }
    let opener = auto_tab.frame_tree().root_local_token();
    auto_tab.on_renderer_message(
        &mut hosts,
        &RendererHostMsg::CreateNewWindow {
            request_id: 4,
            opener,
            url: protocol::BoundedUrl::try_new(server.url("/auto")).unwrap(),
            name: protocol::BoundedFrameName::new(),
            user_gesture: false,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        },
    );
    let [params] = <[_; 1]>::try_from(auto_tab.take_new_windows()).expect("automation allows");
    assert_eq!(params.url, server.url("/auto"));
    auto_tab.window_not_opened(&params);
    auto_tab.shutdown(&mut hosts);
}

/// The answer to a window opened as its opener's renderer went doesn't get
/// there, and the embedder is told so: it closes the window, which no page
/// has.
#[test]
fn a_window_whose_opener_went_is_told_unanswered() {
    let server = server(&[("/", Route::ok("text/html", "<!DOCTYPE html>"))]);
    let (mut tab, host_rx) = crate::visible_url::tab();
    crate::visible_url::load(&mut tab, &host_rx, &server.url("/"));
    tab.set_opens_windows(true);
    let opener = tab.frame_tree().root_local_token();
    let ask = |request_id| RendererHostMsg::CreateNewWindow {
        request_id,
        opener,
        url: protocol::BoundedUrl::try_new(server.url("/next")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: true,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    };
    tab.on_renderer_message(&ask(1));
    tab.on_renderer_message(&ask(2));
    let [answered, unanswered] =
        <[_; 2]>::try_from(tab.take_new_windows()).expect("two new windows");
    assert_eq!(tab.window_ignored(&answered), Ok(()));
    // As one whose channel is over.
    tab.deliver_renderer_gone();
    assert!(tab.window_ignored(&unanswered).is_err());
    tab.shutdown();
}

/// A sandboxed iframe without `allow-popups` that sends `CreateNewWindow`
/// anyway is terminated as a compromised renderer.
#[test]
fn create_new_window_without_allow_popups_kills_renderer() {
    let server = server(&[
        (
            "/",
            Route::ok(
                "text/html",
                "<iframe sandbox='allow-scripts' src='/child'></iframe>",
            ),
        ),
        ("/child", Route::ok("text/html", "<p>sand</p>")),
    ]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.set_opens_windows(true);
    tab.navigate(server.url("/"));
    wait_loaded(&mut tab, &rx);
    let root = tab.frame_tree().root();
    let child_node = tab.frame_tree().children(root)[0];
    let child = tab
        .frame_tree()
        .local_token(child_node)
        .expect("child token");
    assert!(
        tab.frame_tree()
            .sandbox(child_node)
            .contains(SandboxFlags::POPUPS)
    );

    tab.on_renderer_message(&RendererHostMsg::CreateNewWindow {
        request_id: 1,
        opener: child,
        url: protocol::BoundedUrl::try_new(server.url("/escaped")).unwrap(),
        name: protocol::BoundedFrameName::new(),
        user_gesture: true,
        noopener: false,
        noreferrer: false,
        referrer_policy: Default::default(),
        post_data: None,
        form_submission: false,
    });
    assert!(tab.is_crashed());
    assert!(tab.take_new_windows().is_empty());
    tab.shutdown();
}

/// A cross-site iframe is in its own site's renderer, so the window it
/// opens keeps its opener: its initial document, of the iframe's origin,
/// goes in the iframe's renderer, whose lock allows it (a frame of another
/// site in its parent's renderer would have had to open it `noopener`).
#[test]
fn a_cross_site_iframes_window_keeps_its_opener() {
    let b_server = server(&[("/child", Route::ok("text/html", "<p>b</p>"))]);
    let b_url = b_server.url("/child").replace("127.0.0.1", "localhost");
    let a_server = server(&[(
        "/",
        Route::ok("text/html", format!("<iframe src='{b_url}'></iframe>")),
    )]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.set_opens_windows(true);
    tab.navigate(a_server.url("/"));
    // Till the child committed in its renderer.
    let committed = |tab: &TestTab| {
        let tree = tab.frame_tree();
        tree.children(tree.root()).first().is_some_and(|&child| {
            tree.url(child) == Some(b_url.as_str()) && !tree.has_speculative(child)
        })
    };
    while !committed(&tab) {
        wait_loaded(&mut tab, &rx);
    }

    let root = tab.frame_tree().root();
    let child_node = tab.frame_tree().children(root)[0];
    let child = tab
        .frame_tree()
        .local_token(child_node)
        .expect("child token");
    let child_renderer = tab.frame_tree().renderer_id(child_node).unwrap();
    assert_ne!(child_renderer, tab.renderer_id());

    let TestTab {
        contents, hosts, ..
    } = &mut tab;
    contents.on_renderer_message_for_root(
        hosts,
        child_renderer,
        Some(child),
        &RendererHostMsg::CreateNewWindow {
            request_id: 11,
            opener: child,
            url: protocol::BoundedUrl::try_new(b_url.clone()).unwrap(),
            name: protocol::bounded_frame_name("cross"),
            user_gesture: true,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        },
    );
    let [params] = <[_; 1]>::try_from(tab.take_new_windows()).expect("one new window");
    assert!(!params.noopener, "the iframe's renderer holds its origin");
    assert_eq!(params.url, b_url);
    tab.window_ignored(&params).unwrap();
    tab.shutdown();
}

/// `WebContents::new_window_in` shares the opener's `RenderProcessHost`, allocates
/// fresh tokens and a dedicated `initial_loader`, sets the frame name, and
/// `DidChangeName` updates `FrameTree::name` (surviving cross-site swaps).
#[test]
fn new_window_in_shares_host_sets_initial_loader_and_carries_name_across_swap() {
    let a_server = server(&[("/", Route::ok("text/html", "<p>a</p>"))]);
    let b_server = server(&[(
        "/dest",
        Route::ok(
            "text/html",
            "<script>document.title = 'name:' + window.name;</script>",
        ),
    )]);
    let b_url = b_server.url("/dest").replace("127.0.0.1", "localhost");

    let (viz_tx, _viz_rx) = unbounded::<VizMsg>();
    let (event_tx, event_rx) = unbounded::<(Option<TabId>, ContentsEvent)>();
    let mut hosts = RenderProcessHosts::new();
    let tx0 = event_tx.clone();
    let mut opener = WebContents::new(
        TabId(0),
        &mut hosts,
        flags(true),
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        viz_tx.clone(),
        in_memory(),
        Box::new(move |tab, ev| {
            let _ = tx0.send((tab, ev));
        }),
    )
    .expect("opener starts");
    opener.set_opens_windows(true);
    opener.navigate(&mut hosts, a_server.url("/"));

    let pump = |tabs: &mut [&mut WebContents],
                hosts: &mut RenderProcessHosts,
                rx: &Receiver<(Option<TabId>, ContentsEvent)>,
                stop: &dyn Fn(&[&mut WebContents]) -> bool| {
        let deadline = Instant::now() + TIMEOUT;
        while !stop(tabs) {
            let (tab, ev) = rx
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| {
                    let shown: Vec<String> = tabs
                        .iter()
                        .map(|c| {
                            format!(
                                "{:?} at {:?} (committed {:?}), renderer {:?}, crashed {}",
                                c.title(),
                                c.visible_url(),
                                c.last_committed_url(),
                                c.renderer_id(),
                                c.is_crashed()
                            )
                        })
                        .collect();
                    panic!("no event before the timeout: the tabs show {shown:?}")
                });
            match ev {
                ContentsEvent::Renderer {
                    renderer,
                    local_root,
                    msg,
                } => match hosts.route(renderer, local_root, &msg) {
                    HostRoute::LocalRoot { tab, .. } => {
                        if let Some(c) = tabs.iter_mut().find(|c| c.tab() == tab)
                            && c.is_current_renderer(renderer)
                        {
                            c.on_renderer_message(hosts, &msg);
                        }
                    }
                    HostRoute::Renderer(ids) => {
                        for id in ids {
                            if let Some(c) = tabs.iter_mut().find(|c| c.tab() == id)
                                && c.is_current_renderer(renderer)
                            {
                                c.on_renderer_message(hosts, &msg);
                            }
                        }
                    }
                    // Every tab, as the shell has it: one may wait on a
                    // renderer it has no frame in.
                    HostRoute::EveryTab => {
                        for c in tabs.iter_mut() {
                            c.on_renderer_message_from(hosts, renderer, &msg);
                        }
                    }
                    _ => {}
                },
                ev => {
                    if let Some(tab) = tab
                        && let Some(c) = tabs.iter_mut().find(|c| c.tab() == tab)
                    {
                        c.on_navigation_event(hosts, ev);
                    }
                }
            }
        }
    };

    // Wait for `opener`'s navigation to actually commit (not merely set
    // `visible_url`, which flips as soon as `navigate` starts) so its renderer
    // holds `a_server`'s process lock before `opened` shares it and navigates
    // cross-site.
    pump(&mut [&mut opener], &mut hosts, &event_rx, &|tabs| {
        tabs[0].last_committed_url() == Some(a_server.url("/").as_str())
    });

    let opener_tok = opener.frame_tree().root_local_token();
    opener.on_renderer_message(
        &mut hosts,
        &RendererHostMsg::CreateNewWindow {
            request_id: 5,
            opener: opener_tok,
            url: protocol::BoundedUrl::new(),
            name: protocol::bounded_frame_name("initial_name"),
            user_gesture: true,
            noopener: false,
            noreferrer: false,
            referrer_policy: Default::default(),
            post_data: None,
            form_submission: false,
        },
    );
    let [params] = <[_; 1]>::try_from(opener.take_new_windows()).expect("one new window");

    let tx1 = event_tx.clone();
    let (mut opened, initial_loader) = WebContents::new_window_in(
        &mut hosts,
        TabId(1),
        &opener,
        &params,
        flags(true),
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        viz_tx,
        Box::new(move |tab, ev| {
            let _ = tx1.send((tab, ev));
        }),
    )
    .expect("new window created");

    assert_eq!(opened.renderer_id(), opener.renderer_id());
    assert_ne!(opened.page_token(), opener.page_token());
    assert_ne!(
        opened.frame_tree().root_local_token(),
        opener.frame_tree().root_local_token()
    );
    assert_ne!(opened.devtools_frame_token(), opener.devtools_frame_token());
    assert_ne!(opened.frame_sink_id(), opener.frame_sink_id());
    assert_ne!(initial_loader, 0);
    assert_eq!(
        opened.frame_tree().name(opened.frame_tree().root()),
        Some("initial_name")
    );

    // Update name via `DidChangeName`, then navigate cross-site to a new renderer
    // process and verify the new document sees the updated `window.name`.
    let opened_tok = opened.frame_tree().root_local_token();
    opened.on_renderer_message(
        &mut hosts,
        &RendererHostMsg::DidChangeName {
            frame: opened_tok,
            name: protocol::bounded_frame_name("renamed_before_swap"),
        },
    );
    assert_eq!(
        opened.frame_tree().name(opened.frame_tree().root()),
        Some("renamed_before_swap")
    );

    opener
        .window_opened(&params, &opened, initial_loader)
        .unwrap();
    let old_renderer = opened.renderer_id();
    opened.navigate(&mut hosts, b_url.clone());

    pump(
        &mut [&mut opener, &mut opened],
        &mut hosts,
        &event_rx,
        &|tabs| tabs[1].title() == "name:renamed_before_swap",
    );
    assert_ne!(
        opened.renderer_id(),
        old_renderer,
        "cross-site navigation swapped renderer process"
    );

    opened.shutdown(&mut hosts);
    opener.shutdown(&mut hosts);
}

/// `BeginNavigation` whose initiator is not in this tab's `FrameTree` is
/// parked in `InitiatedElsewhere` instead of killing the renderer; passing
/// `None` drops it and passing `Some(InitiatorState)` starts it cleanly.
#[test]
fn initiated_elsewhere_parks_unknown_initiator_and_starts_or_drops() {
    let server = server(&[
        ("/", Route::ok("text/html", "<title>start</title>")),
        ("/after", Route::ok("text/html", "<title>after</title>")),
    ]);
    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.navigate(server.url("/"));
    wait_loaded(&mut tab, &rx);
    let main = tab.frame_tree().root_local_token();
    let other = LocalFrameToken([0xAB; 16]);

    // First: park and drop (`None`).
    tab.on_renderer_message(&RendererHostMsg::BeginNavigation {
        frame: protocol::FrameToken::Local(main),
        initiator: other,
        id: 10,
        kind: BeginNavigationKind::To {
            url: protocol::BoundedUrl::try_new(server.url("/after")).unwrap(),
            replace: false,
            post_data: None,
            form_submission: false,
        },
        devtools_initiator: None,
        history_in_new_child_frame: false,
        load_flags: Default::default(),
        has_user_activation: false,
        referrer_policy: Default::default(),
    });
    assert!(!tab.is_crashed());
    let [parked] = <[_; 1]>::try_from(tab.take_initiated_elsewhere()).expect("parked");
    assert_eq!(parked.initiator(), other);
    tab.contents
        .begin_initiated_elsewhere(&mut tab.hosts, parked, None);
    assert!(!tab.is_crashed());
    assert_eq!(tab.title(), "start");

    // Second: park and resume with authoritative `InitiatorState`.
    tab.on_renderer_message(&RendererHostMsg::BeginNavigation {
        frame: protocol::FrameToken::Local(main),
        initiator: other,
        id: 11,
        kind: BeginNavigationKind::To {
            url: protocol::BoundedUrl::try_new(server.url("/after")).unwrap(),
            replace: false,
            post_data: None,
            form_submission: false,
        },
        devtools_initiator: None,
        history_in_new_child_frame: false,
        load_flags: Default::default(),
        has_user_activation: true,
        referrer_policy: Default::default(),
    });
    let [parked] = <[_; 1]>::try_from(tab.take_initiated_elsewhere()).expect("parked");
    let state = tab.initiator_state(main).expect("initiator state");
    tab.contents
        .begin_initiated_elsewhere(&mut tab.hosts, parked, Some(state));
    tab.on_renderer_message(&RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![11] });
    wait_loaded(&mut tab, &rx);
    assert_eq!(tab.title(), "after");
    // The user acted in the one that asked, of the same site.
    let tree = tab.frame_tree();
    assert!(tree.ever_user_activated(tree.root()));
    tab.shutdown();
}

/// `RendererHostMsg::RequestClose` sets `close_requested` and drains once via
/// `take_close_requested()`.
#[test]
fn request_close_sets_and_drains_take_close_requested() {
    let (mut tab, _) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    assert!(!tab.take_close_requested());
    tab.on_renderer_message(&RendererHostMsg::RequestClose);
    assert!(tab.take_close_requested());
    assert!(!tab.take_close_requested());
    assert!(!tab.is_crashed());
    tab.shutdown();
}
