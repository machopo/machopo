//! Browser-side fullscreen coordinator (`WebContents` + `FrameTree`) tests:
//! - `Permissions-Policy: fullscreen=()` and hidden-tab rejection without
//!   killing the renderer.
//! - Forged/unknown frame token termination (`BadMessageReason::InvalidFullscreenRequest`)
//!   vs harmless late messages for retired child frame tokens.
//! - Same-process child iframe ancestor chain (`FullscreenEnterTarget::ChildFrame(Local)`),
//!   same-frame nested enter/exit, ancestor exit, stale `DidExitFullscreenLocal`
//!   rejection, `was_hidden` / `exit_fullscreen`, cross-document navigation vs
//!   same-document navigation, and `DidDetachFrame` teardown.

use net::test_server::Route;
use protocol::permissions_policy::WireContainerPolicy;
use protocol::renderer::{FullscreenEnterTarget, RendererHostMsg, RendererMsg};
use protocol::sandbox::SandboxFlags;
use protocol::{FrameToken, LocalFrameToken};

use crate::fake_renderer::FakeRenderer;
use crate::navigation::{TIMEOUT, in_memory, server};

#[test]
fn fullscreen_policy_and_visibility_reject_without_bad_message() {
    let srv = server(&[
        (
            "/denied",
            Route::ok("text/html", "<p>no fs</p>")
                .with_header("Permissions-Policy", "fullscreen=()"),
        ),
        ("/allowed", Route::ok("text/html", "<p>fs ok</p>")),
    ]);

    // 1. Permissions-Policy: fullscreen=() replies FullscreenRejected cleanly.
    let mut r = FakeRenderer::new(in_memory());
    let denied = r.commit(&srv.url("/denied"), TIMEOUT).expect("commits");
    let from = r.heard.len();
    r.send(RendererHostMsg::RequestFullscreen {
        request_id: 7,
        frame: denied.frame,
    });
    assert!(r.refused.is_empty());
    assert!(!r.web_contents.is_crashed());
    assert!(!r.web_contents.is_fullscreen());
    assert!(r.fullscreen_events.is_empty());
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::FullscreenRejected {
            request_id: 7,
            frame,
        } if *frame == denied.frame
    )));
    r.shutdown();

    // 2. Background (hidden) tab rejects cleanly and does not enter fullscreen.
    let mut r = FakeRenderer::new(in_memory());
    let allowed = r.commit(&srv.url("/allowed"), TIMEOUT).expect("commits");
    r.web_contents.was_hidden();
    let from = r.heard.len();
    r.send(RendererHostMsg::RequestFullscreen {
        request_id: 9,
        frame: allowed.frame,
    });
    assert!(r.refused.is_empty());
    assert!(!r.web_contents.is_fullscreen());
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::FullscreenRejected {
            request_id: 9,
            frame,
        } if *frame == allowed.frame
    )));
    r.shutdown();
}

#[test]
fn retired_frame_token_fullscreen_messages_are_ignored_not_bad_messages() {
    use crate::site_per_process::{OopifTab, in_process_launcher};

    let srv = server(&[("/cross", Route::ok("text/html", "<title>cross</title>"))]);
    let cross_url = srv.url_for_host("b.test", "/cross");
    let top_srv = server(&[(
        "/",
        Route::ok(
            "text/html",
            "<title>top</title><iframe name=child></iframe>",
        ),
    )]);

    let mut tab = OopifTab::start(in_process_launcher());
    tab.navigate(top_srv.url_for_host("a.test", "/"));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.children(tree.root()).len() == 1
    });

    let root = tab.contents.frame_tree().root();
    let child = tab.contents.frame_tree().children(root)[0];
    let r_a = tab.contents.frame_tree().renderer_id(root).unwrap();
    let old_local_child = tab.contents.frame_tree().local_token(child).unwrap();
    assert_eq!(tab.contents.frame_tree().renderer_id(child), Some(r_a));

    // Navigate the child frame cross-site so `old_local_child` becomes retired
    // in Process A via `SwapLocalToRemote`. Hold lifecycle acks so the late
    // fullscreen IPCs arrive within the pre-ack in-flight window.
    let prev_ack = tab.acked_lifecycle_epoch(r_a);
    tab.set_hold_lifecycle_acks(true);
    tab.eval_main(&format!(
        "document.querySelector('[name=child]').src = '{cross_url}'; 0"
    ));
    tab.wait_for(|tab| {
        let tree = tab.contents.frame_tree();
        tree.url(child) == Some(cross_url.as_str())
            && !tree.has_speculative(child)
            && !tab.contents.has_pending_subframe_loads()
            && tree.renderer_id(child).is_some_and(|r| r != r_a)
    });

    // Late fullscreen IPCs from Process A naming the retired token must be
    // ignored cleanly without terminating Process A.
    for msg in [
        RendererHostMsg::RequestFullscreen {
            request_id: 1,
            frame: old_local_child,
        },
        RendererHostMsg::ExitFullscreen {
            request_id: 2,
            frame: old_local_child,
            exits_document: true,
        },
        RendererHostMsg::DidExitFullscreenLocal {
            frame: old_local_child,
            generation: 1,
        },
    ] {
        tab.contents
            .on_renderer_message_from(&mut tab.hosts, r_a, &msg);
    }
    assert!(
        !tab.contents.is_crashed(),
        "retired token must not trigger bad message"
    );
    assert!(!tab.contents.is_fullscreen());

    // Once Process A acknowledges the retirement epoch, `old_local_child` is
    // reclaimed and a subsequent fullscreen message naming it must terminate Process A.
    tab.flush_lifecycle_acks();
    tab.wait_for(|tab| tab.acked_lifecycle_epoch(r_a) > prev_ack);
    tab.contents.on_renderer_message_from(
        &mut tab.hosts,
        r_a,
        &RendererHostMsg::RequestFullscreen {
            request_id: 3,
            frame: old_local_child,
        },
    );
    assert!(
        tab.contents.is_crashed(),
        "reusing a retired token after its epoch ack must terminate the renderer"
    );
    tab.contents.shutdown(&mut tab.hosts);
}

#[test]
fn fullscreen_chain_generation_navigation_detach_and_hide() {
    let srv = server(&[
        ("/a", Route::ok("text/html", "<p>a</p>")),
        ("/b", Route::ok("text/html", "<p>b</p>")),
    ]);
    let mut r = FakeRenderer::new(in_memory());
    let top = r.commit(&srv.url("/a"), TIMEOUT).expect("commits /a");

    // Create two same-process child frames under `top`.
    let child_b = LocalFrameToken([0xB1; 16]);
    let child_c = LocalFrameToken([0xC2; 16]);
    for child in [child_b, child_c] {
        r.send(RendererHostMsg::DidCreateChildFrame {
            parent: top.frame,
            frame: child,
            name: protocol::BoundedFrameName::new(),
            created_by_script: true,
            sandbox: SandboxFlags::NONE,
            container_policy: WireContainerPolicy::empty(),
        });
    }

    // 1. Child B requests fullscreen -> top gets ChildFrame(Local(B)), B gets PendingRequest.
    let from = r.heard.len();
    r.send(RendererHostMsg::RequestFullscreen {
        request_id: 10,
        frame: child_b,
    });
    assert!(r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true]);
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::EnterFullscreen {
            generation: 1,
            frame,
            target: FullscreenEnterTarget::ChildFrame(FrameToken::Local(child)),
        } if *frame == top.frame && *child == child_b
    )));
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::EnterFullscreen {
            generation: 1,
            frame,
            target: FullscreenEnterTarget::PendingRequest { request_id: 10 },
        } if *frame == child_b
    )));

    // 2. Sibling C takes over -> B & top exit old gen 1, top & C enter gen 2, NO FullscreenChanged(false) flicker.
    let from = r.heard.len();
    r.send(RendererHostMsg::RequestFullscreen {
        request_id: 11,
        frame: child_c,
    });
    assert!(r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true]);
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::ExitFullscreen {
            request_id: None,
            generation: 1,
            frame,
            clear_all: true,
        } if *frame == child_b
    )));
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::EnterFullscreen {
            generation: 2,
            frame,
            target: FullscreenEnterTarget::ChildFrame(FrameToken::Local(child)),
        } if *frame == top.frame && *child == child_c
    )));
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::EnterFullscreen {
            generation: 2,
            frame,
            target: FullscreenEnterTarget::PendingRequest { request_id: 11 },
        } if *frame == child_c
    )));

    // 3. Stale DidExitFullscreenLocal from old gen 1 must be ignored.
    r.send(RendererHostMsg::DidExitFullscreenLocal {
        frame: child_b,
        generation: 1,
    });
    r.send(RendererHostMsg::DidExitFullscreenLocal {
        frame: top.frame,
        generation: 1,
    });
    assert!(r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true]);

    // 4. Same-document navigation on top preserves fullscreen!
    r.send(RendererHostMsg::DidCommitSameDocumentNavigation {
        frame: top.frame,
        url: protocol::BoundedUrl::try_new(srv.url("/a#frag")).unwrap(),
        replace: false,
        state: None,
        blobs: protocol::BoundedHistoryBlobs::new(),
        resolved_blobs_token: None,
        navigation_id: None,
    });
    assert!(r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true]);

    // 5. Detaching child_c unwinds fullscreen on top and emits FullscreenChanged(false).
    let from = r.heard.len();
    r.send(RendererHostMsg::DidDetachFrame {
        frame: FrameToken::Local(child_c),
    });
    assert!(!r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true, false]);
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::ExitFullscreen {
            request_id: None,
            frame,
            clear_all: true,
            ..
        } if *frame == top.frame
    )));

    // 6. Re-enter on top, then was_hidden() exits fullscreen.
    r.send(RendererHostMsg::RequestFullscreen {
        request_id: 12,
        frame: top.frame,
    });
    assert!(r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true, false, true]);
    let from = r.heard.len();
    r.web_contents.was_hidden();
    r.settle();
    assert!(!r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true, false, true, false]);
    assert!(r.heard[from..].iter().any(|m| matches!(
        m,
        RendererMsg::ExitFullscreen {
            request_id: None,
            frame,
            clear_all: true,
            ..
        } if *frame == top.frame
    )));

    // 7. Re-show, enter fullscreen on top, then cross-document navigation exits fullscreen.
    r.web_contents.was_shown();
    r.send(RendererHostMsg::RequestFullscreen {
        request_id: 13,
        frame: top.frame,
    });
    assert!(r.web_contents.is_fullscreen());
    assert_eq!(r.fullscreen_events, vec![true, false, true, false, true]);
    let _b = r.commit(&srv.url("/b"), TIMEOUT).expect("commits /b");
    assert!(!r.web_contents.is_fullscreen());
    assert_eq!(
        r.fullscreen_events,
        vec![true, false, true, false, true, false]
    );
    assert!(r.refused.is_empty());
    r.shutdown();
}
