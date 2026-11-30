//! Cross-process `FrameTree`, sender `RendererId` validation, and
//! `--site-per-process` per-frame `ProcessLock` integration tests.

use std::time::Instant;

use browser::{ContentsEvent, RendererLauncher, Route as HostRoute};
use crossbeam_channel::Receiver;
use net::test_server::Route;
use protocol::renderer::{
    BeginNavigationKind, RendererHostMsg, StorageKind, WindowOpenDisposition,
};
use protocol::sandbox::SandboxFlags;
use protocol::{FrameToken, LocalFrameToken};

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
                    HostRoute::LocalRoot { .. } | HostRoute::Renderer(_)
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
        &RendererHostMsg::UpdateTitle("spoofed".into()),
    );
    assert_eq!(tab.title(), "safe");
    tab.contents
        .on_renderer_message_from(&mut tab.hosts, rogue, &RendererHostMsg::RequestClose);
    assert!(!tab.take_close_requested());

    // Spoofing main or child tokens from `rogue` is rejected without harming main.
    for msg in [
        RendererHostMsg::DidChangeName {
            frame: main_token,
            name: "pwned".into(),
        },
        RendererHostMsg::UpdateState {
            frame: main_token,
            manual_scroll_restoration: true,
        },
        RendererHostMsg::DidCommitSameDocumentNavigation {
            frame: main_token,
            url: format!("{}#spoof", srv.url("/")),
            replace: false,
            state: None,
            navigation_id: None,
        },
        RendererHostMsg::BeginNavigation {
            frame: FrameToken::Local(main_token),
            initiator: main_token,
            id: 99,
            kind: BeginNavigationKind::To {
                url: srv.url("/other"),
                replace: false,
            },
            devtools_initiator: None,
            history_in_new_child_frame: false,
            load_flags: Default::default(),
            has_user_activation: false,
        },
        RendererHostMsg::OpenUrl {
            initiator: main_token,
            url: srv.url("/other"),
            disposition: WindowOpenDisposition::NewForegroundTab,
            new_window: true,
            has_user_activation: true,
        },
        RendererHostMsg::CreateNewWindow {
            request_id: 42,
            opener: main_token,
            url: srv.url("/other"),
            name: "popup".into(),
            user_gesture: true,
            noopener: false,
        },
        RendererHostMsg::OpenStorageArea {
            frame: main_token,
            kind: StorageKind::Local,
            request_id: 7,
        },
        RendererHostMsg::DidCreateChildFrame {
            parent: main_token,
            frame: LocalFrameToken([0xFA; 16]),
            name: "evil".into(),
            created_by_script: true,
            sandbox: SandboxFlags::NONE,
        },
        RendererHostMsg::DidChangeFramePolicy {
            frame: FrameToken::Local(child_token),
            sandbox: SandboxFlags::ALL,
        },
        RendererHostMsg::DidChangeSrcDoc {
            frame: FrameToken::Local(child_token),
            srcdoc: "<b>evil</b>".into(),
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

/// Under `--site-per-process` (per-frame `ProcessLock`), a cross-site iframe
/// cannot obtain a loader inside its parent's site-locked process (`allows_origin`
/// rejects `localhost` in a `127.0.0.1`-locked host), whereas with the flag off
/// (default) it continues to commit under `top_frame_site`.
#[test]
fn site_per_process_flag_switches_loader_process_lock_to_frame_origin() {
    let child_srv = server(&[("/child", Route::ok("text/html", "<title>child</title>"))]);
    let cross_site_child = child_srv.url_for_host("localhost", "/child");
    let page_html = format!("<title>top</title><iframe src=\"{cross_site_child}\"></iframe>");
    let srv = server(&[("/", Route::ok("text/html", page_html))]);

    // Default (`site_per_process == false`): cross-site iframe commits cleanly in parent process.
    let (mut default_tab, default_rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    assert!(!default_tab.contents.site_per_process());
    default_tab.navigate(srv.url("/"));
    wait_loaded(&mut default_tab, &default_rx);
    assert!(!default_tab.is_crashed());
    let default_child = default_tab
        .frame_tree()
        .children(default_tab.frame_tree().root())[0];
    assert_eq!(
        default_tab.frame_tree().url(default_child),
        Some(cross_site_child.as_str())
    );
    default_tab.shutdown();

    // Enabled (`site_per_process == true`): attempting to commit a cross-site iframe
    // loader inside the parent's `127.0.0.1` process trips `ProcessLockMismatch`.
    let (mut isolated_tab, isolated_rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    isolated_tab.contents.set_site_per_process(true);
    assert!(isolated_tab.contents.site_per_process());
    isolated_tab.navigate(srv.url("/"));
    let deadline = Instant::now() + TIMEOUT;
    while !isolated_tab.is_crashed() {
        let ev = isolated_rx
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("process lock refusal before timeout");
        match ev {
            ContentsEvent::Renderer {
                renderer,
                local_root,
                msg,
            } => {
                if matches!(
                    isolated_tab.hosts.route(renderer, local_root, &msg),
                    HostRoute::LocalRoot { .. } | HostRoute::Renderer(_)
                ) {
                    isolated_tab.contents.on_renderer_message_from(
                        &mut isolated_tab.hosts,
                        renderer,
                        &msg,
                    );
                }
            }
            ev => isolated_tab.on_navigation_event(ev),
        }
    }
    assert!(isolated_tab.is_crashed());
    assert!(
        !isolated_tab
            .contents
            .has_renderer(isolated_tab.renderer_id())
    );
    isolated_tab.shutdown();
}

/// Under `--site-per-process`, `OpenStorageArea` enforces `allows_origin` against
/// the frame's own origin rather than the tab's `top_frame_site`.
#[test]
fn site_per_process_flag_switches_storage_area_lock_to_frame_origin() {
    let child_srv = server(&[("/child", Route::ok("text/html", "<title>child</title>"))]);
    let cross_site_child = child_srv.url_for_host("localhost", "/child");
    let page_html = format!("<title>top</title><iframe src=\"{cross_site_child}\"></iframe>");
    let srv = server(&[("/", Route::ok("text/html", page_html))]);

    let (mut tab, rx) = tab_launched(
        RendererLauncher::InProcess(SCRIPT_ENGINES),
        false,
        gfx::SystemColors::DEFAULT,
        in_memory(),
    );
    tab.navigate(srv.url("/"));
    wait_loaded(&mut tab, &rx);
    assert!(!tab.is_crashed());

    let main_renderer = tab.renderer_id();
    let root = tab.frame_tree().root();
    let child = tab.frame_tree().children(root)[0];
    let child_token = tab.frame_tree().local_token(child).unwrap();

    // Default (`site_per_process == false`): top_frame_site matches `127.0.0.1`,
    // so the cross-site iframe's `OpenStorageArea` succeeds without crashing.
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        main_renderer,
        &RendererHostMsg::OpenStorageArea {
            frame: child_token,
            kind: StorageKind::Local,
            request_id: 1,
        },
    );
    assert!(!tab.is_crashed());

    // Enabled (`site_per_process == true`): the frame's own origin (`localhost`)
    // conflicts with the host's `127.0.0.1` lock -> `ProcessLockMismatch`.
    tab.contents.set_site_per_process(true);
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        main_renderer,
        &RendererHostMsg::OpenStorageArea {
            frame: child_token,
            kind: StorageKind::Local,
            request_id: 2,
        },
    );
    assert!(tab.is_crashed());
    tab.shutdown();
}
