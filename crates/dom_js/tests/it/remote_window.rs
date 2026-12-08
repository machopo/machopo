//! The windows of frames in other processes (`dom::RemoteWindow`, Blink's
//! `RemoteDOMWindow`), as script of a frame of this process sees them:
//! `parent`, `top`, `frames`, `length` and the named children of a window
//! whose document isn't here, through HTML's cross-origin properties.

use std::time::Instant;

use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FrameId, FrameReplicationState, FrameToken,
    PageId, RemoteFrameInit, RemoteFrameToken, ReplicatedOrigin, SandboxFlags, ScriptEngine,
};
use dom_js::V8Engine;

fn eval(engine: &mut V8Engine, frame: FrameId, expr: &str) -> String {
    let source = format!(
        "testRunner.reportHarnessResults((() => {{ try {{ return String({expr}) }} catch (e) {{ return 'threw ' + e.name }} }})())"
    );
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source: &source,
            url: "https://b.test/frame",
            base_url: None,
            line: 1,
            muted: false,
            use_credentials: false,
            referrer_policy: dom::ReferrerPolicy::Default,
        },
    );
    engine.perform_microtask_checkpoint();
    engine.take_harness_results().expect("reported")
}

fn replication(name: &str, host: &str) -> FrameReplicationState {
    FrameReplicationState {
        name: name.to_owned(),
        origin: ReplicatedOrigin::Tuple {
            scheme: "https".to_owned(),
            host: host.to_owned(),
            port: 443,
        },
        sandbox: SandboxFlags::NONE,
    }
}

fn remote(
    engine: &mut V8Engine,
    page: PageId,
    token: RemoteFrameToken,
    parent: Option<RemoteFrameToken>,
    previous: Option<RemoteFrameToken>,
    name: &str,
) {
    engine.create_remote_frame(RemoteFrameInit {
        token,
        devtools_token: DevToolsFrameToken(token.0),
        page,
        parent: parent.map(FrameToken::Remote),
        previous_sibling: previous.map(FrameToken::Remote),
        is_main_frame: parent.is_none(),
        replication: replication(name, "a.test"),
    });
}

const TOP: RemoteFrameToken = RemoteFrameToken([0x10; 16]);
const SIBLING: RemoteFrameToken = RemoteFrameToken([0x20; 16]);
const NEPHEW: RemoteFrameToken = RemoteFrameToken([0x30; 16]);

/// A frame of this process under a top-level page of another, with a
/// sibling before it there (which has a child): the engine and the frame's
/// local root, its document committed.
fn subframe() -> (V8Engine, FrameId) {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    remote(&mut engine, page, TOP, None, None, "");
    remote(&mut engine, page, SIBLING, Some(TOP), None, "sibling");
    remote(&mut engine, page, NEPHEW, Some(SIBLING), None, "nephew");
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, false, Some(TOP), replication("me", "b.test"), None);
    engine
        .create_window(root, "https://b.test/frame", Instant::now())
        .expect("a window");
    (engine, root)
}

#[test]
fn a_frame_under_a_parent_of_another_process_has_a_parent_and_a_top() {
    let (mut engine, root) = subframe();
    assert_eq!(eval(&mut engine, root, "parent !== window"), "true");
    assert_eq!(eval(&mut engine, root, "top === parent"), "true");
    assert_eq!(eval(&mut engine, root, "typeof parent"), "object");
    // The same object each time.
    assert_eq!(eval(&mut engine, root, "parent === parent"), "true");
    // A top-level window's parent and top are itself.
    assert_eq!(eval(&mut engine, root, "parent.parent === parent"), "true");
    assert_eq!(eval(&mut engine, root, "parent.top === parent"), "true");
    assert_eq!(eval(&mut engine, root, "parent.window === parent"), "true");
    assert_eq!(eval(&mut engine, root, "parent.self === parent"), "true");
    assert_eq!(eval(&mut engine, root, "parent.frames === parent"), "true");
    assert_eq!(eval(&mut engine, root, "parent.closed"), "false");
    assert_eq!(eval(&mut engine, root, "parent.opener"), "null");
}

#[test]
fn a_remote_windows_children_are_in_the_browsers_order_this_frame_among_them() {
    let (mut engine, root) = subframe();
    assert_eq!(eval(&mut engine, root, "parent.length"), "2");
    assert_eq!(eval(&mut engine, root, "parent[1] === window"), "true");
    assert_eq!(eval(&mut engine, root, "parent[0] !== window"), "true");
    assert_eq!(eval(&mut engine, root, "parent[0] === parent[0]"), "true");
    assert_eq!(eval(&mut engine, root, "parent[2]"), "threw SecurityError");
    // The sibling is in another process too, and so is its child.
    assert_eq!(
        eval(&mut engine, root, "parent[0].parent === parent"),
        "true"
    );
    assert_eq!(eval(&mut engine, root, "parent[0].top === top"), "true");
    assert_eq!(eval(&mut engine, root, "parent[0].length"), "1");
    assert_eq!(
        eval(&mut engine, root, "parent[0][0].parent === parent[0]"),
        "true"
    );
    assert_eq!(eval(&mut engine, root, "parent[0][0].top === top"), "true");
    assert_eq!(eval(&mut engine, root, "parent[0][0].length"), "0");
}

#[test]
fn a_remote_windows_children_are_found_by_their_names() {
    let (mut engine, root) = subframe();
    assert_eq!(
        eval(&mut engine, root, "parent.sibling === parent[0]"),
        "true"
    );
    assert_eq!(eval(&mut engine, root, "parent.me === window"), "true");
    assert_eq!(
        eval(&mut engine, root, "parent[0].nephew === parent[0][0]"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.nobody"),
        "threw SecurityError"
    );
    // The browser tells of a new name.
    assert!(engine.update_replication_state(SIBLING, replication("renamed", "a.test")));
    assert_eq!(
        eval(&mut engine, root, "parent.renamed === parent[0]"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.sibling"),
        "threw SecurityError"
    );
}

#[test]
fn a_remote_window_gives_only_the_cross_origin_members() {
    let (mut engine, root) = subframe();
    assert_eq!(
        eval(&mut engine, root, "parent.document"),
        "threw SecurityError"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.name"),
        "threw SecurityError"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.foo = 1"),
        "threw SecurityError"
    );
    assert_eq!(
        eval(&mut engine, root, "typeof parent.postMessage"),
        "function"
    );
    assert_eq!(eval(&mut engine, root, "typeof parent.close"), "function");
    assert_eq!(eval(&mut engine, root, "typeof parent.focus"), "function");
    assert_eq!(eval(&mut engine, root, "typeof parent.blur"), "function");
    // A promise can be resolved with one.
    assert_eq!(eval(&mut engine, root, "parent.then"), "undefined");
    assert_eq!(
        eval(&mut engine, root, "Object.prototype.toString.call(parent)"),
        "[object Object]"
    );
    // The accessors are functions of this realm that take a remote window.
    assert_eq!(
        eval(
            &mut engine,
            root,
            "Object.getOwnPropertyDescriptor(parent, 'length').get.call(parent)"
        ),
        "2"
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "Object.getOwnPropertyDescriptor(parent, 'top').get.call(parent[0]) === top"
        ),
        "true"
    );
}

#[test]
fn a_frame_that_navigates_keeps_its_place_under_its_remote_parent() {
    let (mut engine, root) = subframe();
    engine
        .create_window(root, "https://b.test/next", Instant::now())
        .expect("a window");
    assert_eq!(eval(&mut engine, root, "top === parent"), "true");
    assert_eq!(eval(&mut engine, root, "parent.length"), "2");
    assert_eq!(eval(&mut engine, root, "parent[1] === window"), "true");
    assert_eq!(eval(&mut engine, root, "parent.me === window"), "true");
}

#[test]
fn a_remote_window_whose_frame_is_gone_is_closed() {
    let (mut engine, root) = subframe();
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(globalThis.gone = parent[0], globalThis.under = gone[0], gone.closed)"
        ),
        "false"
    );
    assert!(engine.delete_remote_frame(SIBLING));
    assert_eq!(eval(&mut engine, root, "parent.length"), "1");
    assert_eq!(eval(&mut engine, root, "parent[0] === window"), "true");
    assert_eq!(eval(&mut engine, root, "gone.closed"), "true");
    assert_eq!(eval(&mut engine, root, "gone.parent"), "null");
    assert_eq!(eval(&mut engine, root, "gone.top"), "null");
    assert_eq!(eval(&mut engine, root, "gone.length"), "0");
    // Its child went with it.
    assert_eq!(eval(&mut engine, root, "under.closed"), "true");
    assert_eq!(eval(&mut engine, root, "under.parent"), "null");
}

/// A page of this process with one `<iframe name=sub>`: the engine, the
/// page's local root, and the iframe's frame's token.
fn page_with_child() -> (V8Engine, FrameId, dom_api::LocalFrameToken) {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    let child = add_child(&mut engine, root).0;
    (engine, root, child)
}

/// `page_with_child`, in an engine whose tasks the test runs
/// (`TestEngine::run_due_tasks`), and the page's document.
fn page_with_child_and_tasks() -> (
    crate::TestEngine,
    FrameId,
    dom_api::LocalFrameToken,
    dom::NodeRoot,
) {
    let mut engine = crate::TestEngine::new(EngineSettings { web_tests: true });
    let root = engine.top_frame();
    let (child, document) = add_child(&mut engine, root);
    (engine, root, child, document)
}

/// `root`'s document committed, with an `<iframe id=f name=sub>` whose
/// window script holds as `before`: the iframe's frame's token, and the
/// document.
fn add_child(engine: &mut V8Engine, root: FrameId) -> (dom_api::LocalFrameToken, dom::NodeRoot) {
    let document = engine
        .create_window(root, "https://a.test/", Instant::now())
        .expect("a window");
    engine.dom_mut().mutate(|cx| {
        let document = document.get(cx.gc);
        let html = cx.create_element(document, dom::QualName::html("html"));
        let body = cx.create_element(document, dom::QualName::html("body"));
        cx.append_child(html, body).unwrap();
        cx.append_child(document, html).unwrap();
    });
    eval(
        engine,
        root,
        "(() => { const f = document.createElement('iframe'); f.id = 'f'; f.name = 'sub'; \
         document.body.appendChild(f); globalThis.before = f.contentWindow; \
         before.mark = 1; return 0 })()",
    );
    let child = engine.child_frames(root)[0];
    let child_token = engine.frame_token(child).expect("the child's token");
    (child_token, document)
}

const CHILD: RemoteFrameToken = RemoteFrameToken([0x40; 16]);

#[test]
fn an_iframe_whose_document_goes_to_another_process_keeps_its_window() {
    let (mut engine, root, child) = page_with_child();
    assert_eq!(eval(&mut engine, root, "before.mark"), "1");
    engine
        .swap_local_to_remote(child, CHILD, replication("sub", "b.test"))
        .expect("swapped");
    // The window script held is the iframe's still, with no realm behind
    // it: what the old document's script left on it is gone, and only the
    // cross-origin members answer.
    assert_eq!(
        eval(&mut engine, root, "f.contentWindow === before"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "before.mark"),
        "threw SecurityError"
    );
    assert_eq!(eval(&mut engine, root, "f.contentDocument"), "null");
    assert_eq!(eval(&mut engine, root, "before.parent === window"), "true");
    assert_eq!(eval(&mut engine, root, "before.top === window"), "true");
    assert_eq!(eval(&mut engine, root, "before.closed"), "false");
    // The page counts it among its frames, by index and by name.
    assert_eq!(eval(&mut engine, root, "length"), "1");
    assert_eq!(eval(&mut engine, root, "frames[0] === before"), "true");
    assert_eq!(eval(&mut engine, root, "window.sub === before"), "true");
}

#[test]
fn an_iframe_whose_document_comes_back_keeps_its_window() {
    let (mut engine, root, child) = page_with_child();
    engine
        .swap_local_to_remote(child, CHILD, replication("sub", "b.test"))
        .expect("swapped");
    let local = dom_api::new_frame_token();
    engine
        .swap_remote_to_local(
            CHILD,
            local,
            DevToolsFrameToken(local.0),
            SandboxFlags::NONE,
        )
        .expect("swapped back");
    assert_eq!(
        eval(&mut engine, root, "f.contentWindow === before"),
        "true"
    );
    // A new realm of the page's origin: its global is read again, empty.
    assert_eq!(eval(&mut engine, root, "before.mark"), "undefined");
    assert_eq!(
        eval(&mut engine, root, "before.document === f.contentDocument"),
        "true"
    );
    assert_eq!(eval(&mut engine, root, "before.parent === window"), "true");
    assert_eq!(eval(&mut engine, root, "length"), "1");
    // And to another process once more.
    let again = RemoteFrameToken([0x41; 16]);
    engine
        .swap_local_to_remote(local, again, replication("sub", "b.test"))
        .expect("swapped again");
    assert_eq!(
        eval(&mut engine, root, "f.contentWindow === before"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "before.document"),
        "threw SecurityError"
    );
}

#[test]
fn an_iframe_removed_closes_its_remote_window() {
    let (mut engine, root, child) = page_with_child();
    engine
        .swap_local_to_remote(child, CHILD, replication("sub", "b.test"))
        .expect("swapped");
    // The element, held: removed, its id names it no more.
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(globalThis.el = f, el.remove(), before.closed)"
        ),
        "true"
    );
    assert_eq!(eval(&mut engine, root, "before.parent"), "null");
    assert_eq!(eval(&mut engine, root, "length"), "0");
    assert_eq!(eval(&mut engine, root, "el.contentWindow"), "null");
}

#[test]
fn remote_siblings_are_in_the_order_the_browser_told_of_them() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    remote(&mut engine, page, TOP, None, None, "");
    // Told of out of order: each names the sibling before it.
    remote(&mut engine, page, NEPHEW, Some(TOP), None, "second");
    remote(&mut engine, page, SIBLING, Some(TOP), None, "first");
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, false, Some(TOP), replication("me", "b.test"), None);
    engine
        .create_window(root, "https://b.test/frame", Instant::now())
        .expect("a window");
    assert_eq!(eval(&mut engine, root, "parent.length"), "3");
    assert_eq!(
        eval(&mut engine, root, "parent.first === parent[0]"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.second === parent[1]"),
        "true"
    );
    assert_eq!(eval(&mut engine, root, "parent[2] === window"), "true");
    // Told of one again, the browser gives what it says of it now: its
    // window is the same, under its new name.
    assert_eq!(
        eval(&mut engine, root, "(globalThis.held = parent[0], 0)"),
        "0"
    );
    remote(&mut engine, page, SIBLING, Some(TOP), None, "again");
    assert_eq!(eval(&mut engine, root, "parent.length"), "3");
    assert_eq!(eval(&mut engine, root, "parent.again === held"), "true");
    assert_eq!(
        eval(&mut engine, root, "parent.first"),
        "threw SecurityError"
    );
}

#[test]
fn a_frame_that_comes_to_this_process_takes_its_proxys_place_and_window() {
    let (mut engine, root) = subframe();
    let page = engine.page_of(root).expect("the root's page");
    // A third child of the top-level page, of another process for now,
    // after this frame, and a fourth after it.
    let third = RemoteFrameToken([0x50; 16]);
    let fourth = RemoteFrameToken([0x60; 16]);
    let me = engine.frame_token(root).expect("the root's token");
    engine.create_remote_frame(RemoteFrameInit {
        token: third,
        devtools_token: DevToolsFrameToken(third.0),
        page,
        parent: Some(FrameToken::Remote(TOP)),
        previous_sibling: Some(FrameToken::Local(me)),
        is_main_frame: false,
        replication: replication("third", "c.test"),
    });
    remote(&mut engine, page, fourth, Some(TOP), Some(third), "fourth");
    assert_eq!(eval(&mut engine, root, "parent.length"), "4");
    assert_eq!(eval(&mut engine, root, "parent[1] === window"), "true");
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(globalThis.held = parent.third, held === parent[2])"
        ),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "parent.fourth === parent[3]"),
        "true"
    );
    assert_eq!(
        eval(&mut engine, root, "held.document"),
        "threw SecurityError"
    );

    // Its document comes to this process: a local root that replaces the
    // proxy. Until it commits, the proxy stands.
    let token = dom_api::new_frame_token();
    let local = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(
        local,
        false,
        Some(TOP),
        replication("third", "b.test"),
        Some(third),
    );
    assert!(engine.remote_frame_info(third).is_some());
    assert_eq!(
        eval(&mut engine, root, "held.document"),
        "threw SecurityError"
    );
    engine
        .create_window(local, "https://b.test/third", Instant::now())
        .expect("a window");
    assert!(engine.remote_frame_info(third).is_none());
    // The window the other frame held is the new document's, in the same
    // place; of its origin now, it is read as any window.
    assert_eq!(eval(&mut engine, local, "(window.mark = 7, 0)"), "0");
    assert_eq!(eval(&mut engine, root, "held === parent[2]"), "true");
    assert_eq!(eval(&mut engine, root, "held.mark"), "7");
    assert_eq!(eval(&mut engine, root, "parent.length"), "4");
    assert_eq!(eval(&mut engine, root, "parent.third === held"), "true");
    assert_eq!(
        eval(&mut engine, root, "parent.fourth === parent[3]"),
        "true"
    );
    assert_eq!(eval(&mut engine, local, "parent === top"), "true");
    assert_eq!(eval(&mut engine, local, "parent[2] === window"), "true");
    assert_eq!(eval(&mut engine, local, "parent[1].mark"), "undefined");
}

#[test]
fn a_local_root_destroyed_leaves_its_remote_parents_children() {
    let (mut engine, root) = subframe();
    let page = engine.page_of(root).expect("the root's page");
    let token = dom_api::new_frame_token();
    let other = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(
        other,
        false,
        Some(TOP),
        replication("other", "b.test"),
        None,
    );
    engine
        .create_window(other, "https://b.test/other", Instant::now())
        .expect("a window");
    assert_eq!(eval(&mut engine, root, "parent.length"), "3");
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(globalThis.held = parent.other, held === parent[2])"
        ),
        "true"
    );
    drop(engine.destroy_local_root(other));
    assert_eq!(eval(&mut engine, root, "parent.length"), "2");
    assert_eq!(
        eval(&mut engine, root, "parent.other"),
        "threw SecurityError"
    );
    assert_eq!(eval(&mut engine, root, "held.closed"), "true");
    assert_eq!(eval(&mut engine, root, "held.parent"), "null");
}

#[test]
fn a_page_waits_for_its_frame_of_another_process_to_load() {
    let (mut engine, root, child, document) = page_with_child_and_tasks();
    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('load', () => log.push('window')), \
         f.addEventListener('load', () => { log.push('iframe'); Promise.reject('lost') }), 0)",
    );
    engine
        .swap_local_to_remote(child, CHILD, replication("sub", "b.test"))
        .expect("swapped");
    // Parsed, with nothing of its own to wait for: the frame, loading in
    // its process, delays its `load`.
    let waits = engine.dom_mut().mutate(|cx| {
        let document = document.get(cx.gc);
        cx.set_content_loaded(document);
        dom_api::check_completed(cx, None, document)
    });
    assert_eq!(waits, dom_api::LoadCheck::Waits);
    assert!(!engine.run_due_tasks());
    assert_eq!(eval(&mut engine, root, "log.join()"), "");
    // The browser says so again: nothing changes.
    assert!(engine.set_remote_frame_loading(CHILD, true));
    assert!(!engine.run_due_tasks());
    // The frame's window fired `load` there: its iframe does here, and the
    // page still waits for the browser to say the frame stopped loading.
    let unhandled: std::rc::Rc<std::cell::RefCell<Vec<String>>> = std::rc::Rc::default();
    let sink = unhandled.clone();
    engine.set_console_sink(Box::new(move |message| {
        sink.borrow_mut().push(message.text)
    }));
    assert!(engine.dispatch_remote_frame_load(CHILD));
    // The event is a task's: a promise its listener left rejected is
    // reported as the task ends.
    assert_eq!(*unhandled.borrow(), ["(in promise) lost"]);
    assert_eq!(eval(&mut engine, root, "log.join()"), "iframe");
    assert!(!engine.run_due_tasks());
    assert!(engine.set_remote_frame_loading(CHILD, false));
    assert!(engine.run_due_tasks());
    assert_eq!(eval(&mut engine, root, "log.join()"), "iframe,window");
    // A frame the engine doesn't know.
    let unknown = RemoteFrameToken([0x77; 16]);
    assert!(!engine.set_remote_frame_loading(unknown, false));
    assert!(!engine.dispatch_remote_frame_load(unknown));
}

#[test]
fn a_page_waits_no_more_for_a_frame_that_is_gone() {
    let (mut engine, root, child, document) = page_with_child_and_tasks();
    eval(
        &mut engine,
        root,
        "(globalThis.log = [], addEventListener('load', () => log.push('window')), 0)",
    );
    engine
        .swap_local_to_remote(child, CHILD, replication("sub", "b.test"))
        .expect("swapped");
    engine.dom_mut().mutate(|cx| {
        let document = document.get(cx.gc);
        cx.set_content_loaded(document);
        assert_eq!(
            dom_api::check_completed(cx, None, document),
            dom_api::LoadCheck::Waits
        );
    });
    // Its iframe removed, loading still: the page has nothing to wait for.
    eval(&mut engine, root, "(f.remove(), 0)");
    assert!(engine.run_due_tasks());
    assert_eq!(eval(&mut engine, root, "log.join()"), "window");
}
