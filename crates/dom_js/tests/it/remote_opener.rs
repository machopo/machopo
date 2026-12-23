//! A window's `opener` across processes: the proxy of the frame that opened
//! a popup whose document is here, the proxy a main frame leaves behind as
//! its document goes to another process, and the one it takes the place of
//! as its document comes to this one.

use std::time::Instant;

use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FrameId, FrameReplicationState, FrameToken,
    LocalFrameToken, PageId, RemoteFrameInit, RemoteFrameToken, ScriptEngine,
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
            nonce: "",
            parser_inserted: false,
        },
    );
    engine.perform_microtask_checkpoint();
    engine.take_harness_results().expect("reported")
}

fn replication(name: &str, _host: &str) -> FrameReplicationState {
    FrameReplicationState {
        name: dom_api::bounded_frame_name(name),
        ..Default::default()
    }
}

fn init(page: PageId, token: RemoteFrameToken, name: &str) -> RemoteFrameInit {
    RemoteFrameInit {
        token,
        devtools_token: DevToolsFrameToken(token.0),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: replication(name, "a.test"),
    }
}

/// A main frame of a page of its own, its document at `url` committed:
/// its local root and its token.
fn main_frame(
    engine: &mut V8Engine,
    url: &str,
    opener: Option<FrameToken>,
    replaces: Option<RemoteFrameToken>,
) -> (FrameId, LocalFrameToken, PageId) {
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, true, None, replication("", "b.test"), replaces);
    if opener.is_some() {
        engine.set_frame_opener(FrameToken::Local(token), opener);
    }
    engine
        .create_window(root, url, Instant::now())
        .expect("a window");
    (root, token, page)
}

const OPENER: RemoteFrameToken = RemoteFrameToken([0x40; 16]);
const GRAND: RemoteFrameToken = RemoteFrameToken([0x50; 16]);

#[test]
fn a_popups_opener_is_the_proxy_of_the_frame_that_opened_it() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    engine.create_remote_frame(init(page, OPENER, "opener"));
    let (popup, token, _) = main_frame(
        &mut engine,
        "https://b.test/popup",
        Some(FrameToken::Remote(OPENER)),
        None,
    );
    assert_eq!(eval(&mut engine, popup, "opener !== null"), "true");
    assert_eq!(eval(&mut engine, popup, "opener === opener"), "true");
    assert_eq!(eval(&mut engine, popup, "opener !== window"), "true");
    assert_eq!(eval(&mut engine, popup, "opener.closed"), "false");
    assert_eq!(eval(&mut engine, popup, "opener.top === opener"), "true");
    assert_eq!(
        eval(&mut engine, popup, "opener.document"),
        "threw SecurityError"
    );
    // The proxy's own opener, as the browser tells of it.
    assert_eq!(eval(&mut engine, popup, "opener.opener"), "null");
    engine.create_remote_frame(init(page, GRAND, "grand"));
    engine.set_frame_opener(FrameToken::Remote(OPENER), Some(FrameToken::Remote(GRAND)));
    assert_eq!(
        eval(
            &mut engine,
            popup,
            "opener.opener !== null && opener.opener !== opener && opener.opener === opener.opener"
        ),
        "true"
    );
    // A frame of this process that opened it: its own window.
    engine.set_frame_opener(FrameToken::Remote(OPENER), Some(FrameToken::Local(token)));
    assert_eq!(eval(&mut engine, popup, "opener.opener === window"), "true");
    engine.set_frame_opener(FrameToken::Remote(OPENER), None);
    assert_eq!(eval(&mut engine, popup, "opener.opener"), "null");
    // Disowned by the browser's word, once the document has committed.
    assert_eq!(
        eval(&mut engine, popup, "(globalThis.held = opener, 0)"),
        "0"
    );
    engine.set_frame_opener(FrameToken::Local(token), None);
    assert_eq!(eval(&mut engine, popup, "opener"), "null");
    engine.set_frame_opener(FrameToken::Local(token), Some(FrameToken::Remote(OPENER)));
    assert_eq!(eval(&mut engine, popup, "opener === held"), "true");
    // The opener's frame is no more.
    engine.delete_remote_frame(OPENER);
    assert_eq!(eval(&mut engine, popup, "opener"), "null");
    assert_eq!(eval(&mut engine, popup, "held.closed"), "true");
}

#[test]
fn a_main_frame_whose_document_leaves_is_the_same_window_to_what_it_opened() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let (opener, opener_token, opener_page) =
        main_frame(&mut engine, "https://b.test/opener", None, None);
    let (popup, popup_token, _) = main_frame(
        &mut engine,
        "https://b.test/popup",
        Some(FrameToken::Local(opener_token)),
        None,
    );
    assert_eq!(eval(&mut engine, opener, "(window.mark = 3, 0)"), "0");
    assert_eq!(
        eval(&mut engine, popup, "(globalThis.held = opener, held.mark)"),
        "3"
    );
    // The opener's document goes to another process: its window, to the
    // popup, is the same object, now another origin's.
    drop(engine.swap_local_root_to_remote(opener, init(opener_page, OPENER, "")));
    assert!(!engine.has_local_root(opener));
    assert!(engine.remote_frame_info(OPENER).is_some());
    assert_eq!(eval(&mut engine, popup, "opener === held"), "true");
    assert_eq!(eval(&mut engine, popup, "held.closed"), "false");
    assert_eq!(eval(&mut engine, popup, "held.mark"), "threw SecurityError");
    assert_eq!(
        eval(&mut engine, popup, "held.document"),
        "threw SecurityError"
    );
    assert_eq!(eval(&mut engine, popup, "held.top === held"), "true");
    // And comes back: a local root that takes the proxy's place.
    let (back, ..) = main_frame(&mut engine, "https://b.test/back", None, Some(OPENER));
    assert!(engine.remote_frame_info(OPENER).is_none());
    assert_eq!(eval(&mut engine, back, "(window.mark = 9, 0)"), "0");
    assert_eq!(eval(&mut engine, popup, "opener === held"), "true");
    assert_eq!(eval(&mut engine, popup, "held.mark"), "9");
    assert_eq!(eval(&mut engine, popup, "held.closed"), "false");
    let _ = popup_token;
}

#[test]
fn a_popup_whose_document_leaves_is_the_same_window_to_its_opener() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let (opener, opener_token, _) = main_frame(&mut engine, "https://b.test/opener", None, None);
    let (popup, popup_token, popup_page) = main_frame(
        &mut engine,
        "https://b.test/popup",
        Some(FrameToken::Local(opener_token)),
        None,
    );
    // The opener holds the popup's window (as `window.open` gives it).
    assert_eq!(
        eval(
            &mut engine,
            popup,
            "(opener.popup = window, window.mark = 5, 0)"
        ),
        "0"
    );
    assert_eq!(eval(&mut engine, opener, "popup.mark"), "5");
    let mut gone = init(popup_page, GRAND, "");
    gone.replication = replication("named", "c.test");
    drop(engine.swap_local_root_to_remote(popup, gone));
    engine.set_frame_opener(
        FrameToken::Remote(GRAND),
        Some(FrameToken::Local(opener_token)),
    );
    assert_eq!(eval(&mut engine, opener, "popup.closed"), "false");
    assert_eq!(
        eval(&mut engine, opener, "popup.mark"),
        "threw SecurityError"
    );
    assert_eq!(eval(&mut engine, opener, "popup.opener === window"), "true");
    assert_eq!(eval(&mut engine, opener, "popup.length"), "0");
    // The popup closes: the browser deletes its proxy.
    engine.delete_remote_frame(GRAND);
    assert_eq!(eval(&mut engine, opener, "popup.closed"), "true");
    assert_eq!(eval(&mut engine, opener, "popup.opener"), "null");
    let _ = popup_token;
}

/// What a local root's script asked the browser of other windows, and of
/// its own opener.
#[derive(Clone, Default)]
struct Asks(std::rc::Rc<std::cell::RefCell<Vec<String>>>);

impl Asks {
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.0.borrow_mut())
    }
}

impl dom_api::FrameClient for Asks {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, _: FrameToken) {}
    fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        match asked.navigation {
            dom::FrameNavigation::Disown => self.0.borrow_mut().push("disown".to_owned()),
            dom::FrameNavigation::Focus => self.0.borrow_mut().push("focus".to_owned()),
            _ => {}
        }
        None
    }
    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }
    fn route_close_event(&mut self, target: RemoteFrameToken) {
        self.0
            .borrow_mut()
            .push(format!("close {:02x}", target.0[0]));
    }
    fn focus_page(&mut self, target: RemoteFrameToken) {
        self.0
            .borrow_mut()
            .push(format!("focus {:02x}", target.0[0]));
    }
}

/// A main frame of a page of its own whose window the proxies `OPENER`
/// (which opened it) and `GRAND` (which it holds as `other`: a window it
/// didn't open, nor that opened it) stand beside, and what it asks.
fn between_two_windows() -> (V8Engine, FrameId, LocalFrameToken, Asks) {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    // Each top-level window has its own page.
    let page = engine.create_page();
    engine.create_remote_frame(init(page, OPENER, "opener"));
    let other = engine.create_page();
    engine.create_remote_frame(init(other, GRAND, "other"));
    let own = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(own, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, true, None, replication("", "b.test"), None);
    engine.set_frame_opener(FrameToken::Local(token), Some(FrameToken::Remote(OPENER)));
    let asks = Asks::default();
    engine
        .local_root(root)
        .expect("the local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(asks.clone())),
            ..Default::default()
        });
    engine
        .create_window(root, "https://b.test/popup", Instant::now())
        .expect("a window");
    // `GRAND` as a window this one opened.
    engine.set_frame_opener(FrameToken::Remote(GRAND), Some(FrameToken::Local(token)));
    assert_eq!(
        eval(&mut engine, root, "(globalThis.mine = opener, 0)"),
        "0"
    );
    (engine, root, token, asks)
}

#[test]
fn script_closes_a_remote_window_it_may_and_sees_it_closed_at_once() {
    let (mut engine, root, _, asks) = between_two_windows();
    // Not opened by script, with a session history of two entries: not
    // script-closable.
    engine.set_remote_page_state(OPENER, false, 2);
    assert_eq!(
        eval(&mut engine, root, "(opener.close(), opener.closed)"),
        "false"
    );
    assert!(asks.take().is_empty());
    // One entry: closable. `closed` at once, the browser asked once.
    engine.set_remote_page_state(OPENER, false, 1);
    assert_eq!(
        eval(&mut engine, root, "(opener.close(), opener.closed)"),
        "true"
    );
    assert_eq!(asks.take(), ["close 40"]);
    assert_eq!(
        eval(&mut engine, root, "(mine.close(), mine.closed)"),
        "true"
    );
    assert!(asks.take().is_empty());
}

#[test]
fn script_closes_a_remote_window_script_opened_whatever_its_history() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    engine.create_remote_frame(init(page, OPENER, "opener"));
    let mut child = init(page, GRAND, "child");
    child.parent = Some(FrameToken::Remote(OPENER));
    child.is_main_frame = false;
    engine.create_remote_frame(child);
    let own = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(own, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, true, None, replication("", "b.test"), None);
    engine.set_frame_opener(FrameToken::Local(token), Some(FrameToken::Remote(OPENER)));
    let asks = Asks::default();
    engine
        .local_root(root)
        .expect("the local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(asks.clone())),
            ..Default::default()
        });
    engine
        .create_window(root, "https://b.test/popup", Instant::now())
        .expect("a window");
    engine.set_remote_page_state(OPENER, true, 7);
    // A child browsing context is never closed by script.
    assert_eq!(
        eval(&mut engine, root, "(opener[0].close(), opener[0].closed)"),
        "false"
    );
    assert!(asks.take().is_empty());
    assert_eq!(
        eval(&mut engine, root, "(opener.close(), opener.closed)"),
        "true"
    );
    assert_eq!(asks.take(), ["close 40"]);
}

#[test]
fn only_what_opened_a_remote_window_brings_it_to_the_front() {
    let (mut engine, root, _, asks) = between_two_windows();
    // The window that opened this one isn't one this one opened.
    assert_eq!(eval(&mut engine, root, "(opener.focus(), 0)"), "0");
    assert!(asks.take().is_empty());
    // `GRAND`'s opener is this window: reached through a name it has here.
    engine.set_frame_opener(FrameToken::Remote(OPENER), Some(FrameToken::Remote(GRAND)));
    assert_eq!(
        eval(
            &mut engine,
            root,
            "(opener.opener.focus(), opener.opener.blur(), 0)"
        ),
        "0"
    );
    assert_eq!(asks.take(), ["focus 50"]);
}

#[test]
fn a_window_that_disowns_its_opener_tells_the_browser_once() {
    let (mut engine, root, token, asks) = between_two_windows();
    assert_eq!(eval(&mut engine, root, "(opener = null, opener)"), "null");
    assert_eq!(asks.take(), ["disown"]);
    assert_eq!(eval(&mut engine, root, "(opener = null, opener)"), "null");
    assert!(asks.take().is_empty());
    // The window it held is still that window.
    assert_eq!(eval(&mut engine, root, "mine.closed"), "false");
    // The browser tells the other processes' proxies: here, one's.
    engine.set_frame_opener(FrameToken::Remote(GRAND), None);
    let _ = token;
}

#[test]
fn a_name_finds_a_top_level_window_of_another_process() {
    let (mut engine, root, _, asks) = between_two_windows();
    // By the name the browser told of it: the window, with no navigation.
    assert_eq!(
        eval(&mut engine, root, "open('', 'opener') === mine"),
        "true"
    );
    assert_eq!(
        eval(
            &mut engine,
            root,
            "open('', 'other') !== mine && open('', 'other') === open('', 'other')"
        ),
        "true"
    );
    assert!(asks.take().is_empty());
    // Not one that is gone, nor one script here closed.
    engine.delete_remote_frame(GRAND);
    assert_eq!(eval(&mut engine, root, "open('', 'other')"), "null");
    engine.set_remote_page_state(OPENER, true, 3);
    assert_eq!(
        eval(&mut engine, root, "(mine.close(), open('', 'opener'))"),
        "null"
    );
}

/// A main frame with a client that keeps what it asks, its document at
/// `url` committed.
fn asking_main_frame(
    engine: &mut V8Engine,
    url: &str,
    opener: Option<FrameToken>,
) -> (FrameId, LocalFrameToken, Asks) {
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, true, None, replication("", "b.test"), None);
    if opener.is_some() {
        engine.set_frame_opener(FrameToken::Local(token), opener);
    }
    let asks = Asks::default();
    engine
        .local_root(root)
        .expect("the local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(asks.clone())),
            ..Default::default()
        });
    engine
        .create_window(root, url, Instant::now())
        .expect("a window");
    (root, token, asks)
}

#[test]
fn only_what_opened_a_window_of_this_process_brings_it_to_the_front() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let (opener, opener_token, opener_asks) =
        asking_main_frame(&mut engine, "https://b.test/opener", None);
    let (popup, popup_token, popup_asks) = asking_main_frame(
        &mut engine,
        "https://b.test/popup",
        Some(FrameToken::Local(opener_token)),
    );
    assert_eq!(eval(&mut engine, popup, "(opener.popup = window, 0)"), "0");
    // A window the popup opened holds it too, and isn't what opened it.
    let (third, _, third_asks) = asking_main_frame(
        &mut engine,
        "https://b.test/third",
        Some(FrameToken::Local(popup_token)),
    );
    assert_eq!(eval(&mut engine, third, "(opener.focus(), 0)"), "0");
    assert!(popup_asks.take().is_empty());
    assert!(third_asks.take().is_empty());
    assert_eq!(eval(&mut engine, opener, "popup.focus.length"), "0");
    // The window that opened it: its tab is to come to the front.
    assert_eq!(eval(&mut engine, opener, "(popup.focus(), 0)"), "0");
    assert_eq!(popup_asks.take(), ["focus"]);
    assert!(opener_asks.take().is_empty());
    // Itself, or the window it opened asking of its opener: nothing.
    assert_eq!(
        eval(&mut engine, popup, "(focus(), opener.focus(), 0)"),
        "0"
    );
    assert_eq!(eval(&mut engine, opener, "(focus(), 0)"), "0");
    assert!(popup_asks.take().is_empty());
    assert!(opener_asks.take().is_empty());
    // An argument is no argument of its: ignored.
    assert_eq!(eval(&mut engine, opener, "(popup.focus({}), 0)"), "0");
    assert_eq!(popup_asks.take(), ["focus"]);
    // Disowned: no longer its opener.
    assert_eq!(eval(&mut engine, popup, "(opener = null, 0)"), "0");
    assert_eq!(popup_asks.take(), ["disown"]);
    assert_eq!(eval(&mut engine, opener, "(popup.focus(), 0)"), "0");
    assert!(popup_asks.take().is_empty());
}
