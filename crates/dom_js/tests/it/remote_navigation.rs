//! Script navigating a frame of another process: its window's `location`
//! set, its `Location`'s `href` set and `replace()` called. The engine asks
//! its host (the frame, who asked, the URL resolved, whether it replaces)
//! as the call ends; a `javascript:` URL and what the asker's sandbox
//! forbids are refused.

use dom_api::{RemoteFrameToken, SandboxFlags, ScriptEngine};

use crate::remote_message::{SIBLING, TOP, eval, subframe};

#[test]
fn setting_a_remote_windows_location_asks_the_host_to_navigate_its_frame() {
    let (mut engine, root, token, router) = subframe();
    assert_eq!(
        eval(&mut engine, root, "(parent.location = '/next', 'set')"),
        "set"
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(parent.location.href = 'https://x.test/a?b#c', 'set')"
        ),
        "set"
    );
    assert_eq!(
        eval(&mut engine, root, "parent[0].location.replace('other')"),
        "undefined"
    );
    assert_eq!(
        std::mem::take(&mut *router.1.borrow_mut()),
        [
            // Resolved against the asking realm's document's URL.
            (TOP, token, "https://b.test/next".to_owned(), false),
            (TOP, token, "https://x.test/a?b#c".to_owned(), false),
            (SIBLING, token, "https://b.test/other".to_owned(), true),
        ]
    );
}

#[test]
fn a_remote_windows_location_gives_only_what_another_origin_may_have() {
    let (mut engine, root, _, router) = subframe();
    assert_eq!(eval(&mut engine, root, "typeof parent.location"), "object");
    assert_eq!(
        eval(&mut engine, root, "parent.location === parent.location"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.location !== parent[0].location"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.location !== location"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "typeof parent.location.replace"),
        "function"
    );
    for refused in [
        "parent.location.href",
        "parent.location.assign",
        "parent.location.reload",
        "parent.location.hash = 'x'",
        "parent.location.foo = 1",
        "String(parent.location)",
    ] {
        assert_eq!(
            eval(&mut engine, root, refused),
            "threw SecurityError",
            "{refused}"
        );
    }
    assert_eq!(eval(&mut engine, root, "parent.location.then"), "undefined");
    assert_eq!(
        eval(&mut engine, root, "parent.location.replace()"),
        "threw TypeError"
    );
    assert!(router.1.borrow().is_empty());
}

#[test]
fn a_remote_frame_isnt_navigated_to_what_may_not_be() {
    let (mut engine, root, _, router) = subframe();
    for (script, thrown) in [
        ("parent.location = 'javascript:1'", "threw SecurityError"),
        (
            "parent.location.href = 'JavaScript:alert(1)'",
            "threw SecurityError",
        ),
        (
            "parent.location.replace('javascript:void 0')",
            "threw SecurityError",
        ),
        ("parent.location = 'http://['", "threw SyntaxError"),
        ("parent.location.replace('http://[')", "threw SyntaxError"),
    ] {
        assert_eq!(eval(&mut engine, root, script), thrown, "{script}");
    }
    assert!(router.1.borrow().is_empty());
    // One whose frame is gone: nothing, and no error.
    assert_eq!(
        eval(&mut engine, root, "(globalThis.gone = parent[0], 0)"),
        "0"
    );
    assert!(engine.delete_remote_frame(SIBLING));
    assert_eq!(
        eval(&mut engine, root, "(gone.location = '/x', 'set')"),
        "set"
    );
    assert!(router.1.borrow().is_empty());
}

const CHILD: RemoteFrameToken = RemoteFrameToken([0x70; 16]);

/// The frame's document sandboxed by `flags`, with an iframe of its own
/// whose document went to another process (`CHILD`).
fn sandboxed(
    flags: SandboxFlags,
) -> (
    crate::TestEngine,
    dom_api::FrameId,
    crate::remote_message::Router,
) {
    let (mut engine, root, _, router) = subframe();
    eval(
        &mut engine,
        root,
        "((document.documentElement || document.appendChild(document.createElement('html'))) \
         .appendChild(document.createElement('iframe')), 0)",
    );
    let child = engine.child_frames(root)[0];
    let child = engine.frame_token(child).expect("the child's token");
    engine
        .swap_local_to_remote(child, CHILD, dom_api::FrameReplicationState::default())
        .expect("swapped");
    let document = engine
        .local_root(root)
        .expect("the local root")
        .document()
        .expect("the frame's document");
    engine
        .dom_mut()
        .mutate(|cx| dom_api::set_document_sandbox(cx, document.get(cx.gc), flags));
    (engine, root, router)
}

#[test]
fn a_sandboxed_frame_navigates_only_the_frames_below_it() {
    let (mut engine, root, router) =
        sandboxed(SandboxFlags::NAVIGATION | SandboxFlags::TOP_NAVIGATION);
    // Its ancestor (the top-level frame, with no `allow-top-navigation`)
    // and its sibling: refused. The frame in its own iframe: its to navigate.
    assert_eq!(
        eval(&mut engine, root, "parent.location = '/x'"),
        "threw SecurityError"
    );
    assert_eq!(
        eval(&mut engine, root, "parent[0].location.replace('/x')"),
        "threw SecurityError"
    );
    assert!(router.1.borrow().is_empty());
    assert_eq!(
        eval(&mut engine, root, "(frames[0].location = '/below', 'set')"),
        "set"
    );
    let asked = std::mem::take(&mut *router.1.borrow_mut());
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (asked[0].0, asked[0].2.as_str()),
        (CHILD, "https://b.test/below")
    );
}

#[test]
fn a_sandboxed_frame_with_allow_top_navigation_navigates_the_top_frame() {
    let (mut engine, root, router) = sandboxed(SandboxFlags::NAVIGATION);
    assert_eq!(
        eval(&mut engine, root, "(parent.location = '/top', 'set')"),
        "set"
    );
    assert_eq!(
        eval(&mut engine, root, "parent[0].location = '/sibling'"),
        "threw SecurityError"
    );
    let asked = std::mem::take(&mut *router.1.borrow_mut());
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (asked[0].0, asked[0].2.as_str()),
        (TOP, "https://b.test/top")
    );
}

#[test]
fn window_open_with_a_target_of_another_process_navigates_that_frame() {
    let (mut engine, root, token, router) = subframe();
    assert_eq!(
        eval(&mut engine, root, "open('/a', '_parent') === parent"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "open('/b', '_top') === top"),
        "true"
    );
    // By the name the browser told of it.
    assert_eq!(
        eval(&mut engine, root, "open('/c', 'sibling') === parent[0]"),
        "true"
    );
    assert_eq!(
        std::mem::take(&mut *router.1.borrow_mut()),
        [
            (TOP, token, "https://b.test/a".to_owned(), false),
            (TOP, token, "https://b.test/b".to_owned(), false),
            (SIBLING, token, "https://b.test/c".to_owned(), false),
        ]
    );
    // No URL: the window, with no navigation. With `noopener`: no window,
    // the navigation all the same.
    assert_eq!(
        eval(&mut engine, root, "open('', 'sibling') === parent[0]"),
        "true"
    );
    assert!(router.1.borrow().is_empty());
    assert_eq!(
        eval(&mut engine, root, "open('/d', 'sibling', 'noopener')"),
        "null"
    );
    assert_eq!(
        std::mem::take(&mut *router.1.borrow_mut()),
        [(SIBLING, token, "https://b.test/d".to_owned(), false)]
    );
    // A `javascript:` URL does nothing to a frame of another process.
    assert_eq!(
        eval(
            &mut engine,
            root,
            "open('javascript:1', 'sibling') === parent[0]"
        ),
        "true"
    );
    assert!(router.1.borrow().is_empty());
}

#[test]
fn a_link_whose_target_is_of_another_process_navigates_that_frame() {
    let (mut engine, root, token, router) = subframe();
    let click = |target: &str, href: &str| {
        format!(
            "(() => {{ const a = document.createElement('a'); a.href = '{href}'; \
             a.target = '{target}'; \
             (document.documentElement || document.appendChild(document.createElement('html'))) \
             .appendChild(a); a.click(); return 'clicked'; }})()"
        )
    };
    assert_eq!(eval(&mut engine, root, &click("sibling", "/l")), "clicked");
    assert_eq!(
        eval(&mut engine, root, &click("_top", "https://x.test/t")),
        "clicked"
    );
    assert_eq!(eval(&mut engine, root, &click("_parent", "/p")), "clicked");
    assert_eq!(
        std::mem::take(&mut *router.1.borrow_mut()),
        [
            (SIBLING, token, "https://b.test/l".to_owned(), false),
            (TOP, token, "https://x.test/t".to_owned(), false),
            (TOP, token, "https://b.test/p".to_owned(), false),
        ]
    );
}

#[test]
fn a_sandboxed_frames_link_to_a_frame_it_may_not_navigate_does_nothing() {
    let (mut engine, root, router) =
        sandboxed(SandboxFlags::NAVIGATION | SandboxFlags::TOP_NAVIGATION);
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(() => { const a = document.createElement('a'); a.href = '/l'; a.target = '_top'; \
             document.documentElement.appendChild(a); a.click(); return 'clicked'; })()"
        ),
        "clicked"
    );
    assert_eq!(
        eval(&mut engine, root, "open('/o', 'sibling') === parent[0]"),
        "true"
    );
    assert!(router.1.borrow().is_empty());
}

/// A frame whose document goes to another process takes the frames in it
/// along: neither the engine nor the DOM keeps anything by their numbers.
#[test]
fn a_frame_swapped_out_takes_the_frames_in_it() {
    let (mut engine, root, _, _router) = subframe();
    eval(
        &mut engine,
        root,
        "((document.documentElement || document.appendChild(document.createElement('html'))) \
         .appendChild(document.createElement('iframe')), \
         frames[0].document.documentElement.appendChild( \
           frames[0].document.createElement('iframe')), 0)",
    );
    let child = engine.child_frames(root)[0];
    let inner = engine.child_frames(child)[0];
    let attached = |engine: &mut crate::TestEngine| {
        engine
            .dom_mut()
            .read(|cx| [child, inner].map(|frame| cx.frame(frame.0).is_some()))
    };
    assert_eq!(attached(&mut engine), [true, true]);
    assert!(engine.frame_token(inner).is_some());
    let token = engine.frame_token(child).expect("the child's token");
    engine
        .swap_local_to_remote(token, CHILD, dom_api::FrameReplicationState::default())
        .expect("swapped");
    assert_eq!(attached(&mut engine), [false, false]);
    assert!(engine.frame_token(child).is_none() && engine.frame_token(inner).is_none());
    assert!(engine.child_frames(child).is_empty() && engine.child_frames(root).is_empty());
}

/// A sandboxed frame with `allow-top-navigation` may navigate its OWN remote
/// top-level ancestor, never another tab's remote top-level window — unless
/// the frame is that remote window's one permitted sandboxed navigator, which
/// allows navigation and `close()` even without `allow-top-navigation` and
/// even after `opener` is cleared.
#[test]
fn sandboxed_remote_navigation_honors_permitted_navigator_and_rejects_other_top_level() {
    let (mut engine, root, router) = sandboxed(SandboxFlags::NAVIGATION);
    let source_token = engine.frame_token(root).expect("local frame token");
    let other_page = engine.create_page();
    let other_top = RemoteFrameToken([0x44; 16]);
    engine.create_remote_frame(dom_api::RemoteFrameInit {
        token: other_top,
        devtools_token: dom_api::DevToolsFrameToken([0x45; 16]),
        page: other_page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: dom_api::FrameReplicationState {
            name: protocol::bounded_frame_name("other_top"),
            ..Default::default()
        },
    });
    engine.set_remote_page_state(other_top, true, 1);

    // 1. Even with `allow-top-navigation` (`TOP_NAVIGATION` not set), `root`
    //    must NOT navigate or close `other_top` (not its own top-level frame).
    assert_eq!(
        eval(&mut engine, root, "open('/bad', 'other_top') === null"),
        "false"
    );
    assert!(
        router.1.borrow().is_empty(),
        "must not navigate another tab's top-level window: {:?}",
        router.1.borrow()
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "open('', 'other_top').location = '/bad2'"
        ),
        "threw SecurityError"
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(() => { const w = open('', 'other_top'); w.close(); return w.closed; })()"
        ),
        "false"
    );

    // 2. Marking `root` as `other_top`'s one permitted sandboxed navigator
    //    allows navigating AND closing `other_top`, even with `TOP_NAVIGATION`
    //    restricted and no `opener` link.
    let document = engine
        .local_root(root)
        .expect("local root")
        .document()
        .expect("doc");
    engine.dom_mut().mutate(|cx| {
        dom_api::set_document_sandbox(
            cx,
            document.get(cx.gc),
            SandboxFlags::NAVIGATION
                | SandboxFlags::TOP_NAVIGATION
                | SandboxFlags::TOP_NAVIGATION_BY_USER_ACTIVATION,
        );
    });
    engine.set_frame_opener(dom_api::FrameToken::Remote(other_top), None);
    engine.set_frame_permitted_sandboxed_navigator(
        dom_api::FrameToken::Remote(other_top),
        Some(dom_api::FrameToken::Local(source_token)),
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(open('', 'other_top').location = '/ok', 'set')"
        ),
        "set"
    );
    let asked = std::mem::take(&mut *router.1.borrow_mut());
    assert_eq!(asked.len(), 1);
    assert_eq!(
        (asked[0].0, asked[0].2.as_str()),
        (other_top, "https://b.test/ok")
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(() => { const w = open('', 'other_top'); w.close(); return w.closed; })()"
        ),
        "true"
    );
}
