//! wasmtime as a page's engine (`WasmEngine`): a window's document is the
//! engine's own DOM's, which a script's `start` gets and changes; a script
//! that waits is done for the page at its first wait, and goes on when the
//! engine's timers run past its deadline; one that traps is reported and
//! gone; what a guest prints goes to the console. A guest's listeners are
//! called through its `handle-event`, by the page's dispatch and by the
//! guest's own (a member that dispatches, within its call).

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use dom::{NodeRoot, QualName};
use dom_api::{ConsoleMessage, EngineSettings, ScriptEngine, WasmScript};
use dom_wasm::WasmEngine;

/// The page guest (`tests/guests/page.c`), read once.
pub(crate) fn guest() -> &'static [u8] {
    static PAGE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();
    PAGE.get_or_init(|| {
        std::fs::read(Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/guests/page.wasm")).unwrap()
    })
}

/// An engine with a window, its document `<html data-case=case>`, the time
/// the test's, and the console's messages kept.
struct Page {
    // Before the engine: a root doesn't outlive its heap.
    document: NodeRoot,
    root: dom_api::FrameId,
    engine: WasmEngine,
    time: Arc<AtomicU64>,
    console: Rc<RefCell<Vec<ConsoleMessage>>>,
}

impl Page {
    fn new(case: &str) -> Self {
        let time = Arc::new(AtomicU64::new(1_000_000_000));
        let now = time.clone();
        let mut engine = WasmEngine::with_clock(
            EngineSettings { web_tests: false },
            Arc::new(move || now.load(Ordering::Relaxed)),
        );
        let console = Rc::new(RefCell::new(Vec::new()));
        let sink = console.clone();
        engine.bind_thread_hosts(dom_api::MainThreadHostBundle {
            common: dom_api::CommonThreadHosts {
                console_sink: Some(Box::new(move |message| sink.borrow_mut().push(message))),
                ..Default::default()
            },
            ..Default::default()
        });
        let page_id = engine.create_page();
        let token = dom_api::new_frame_token();
        let top = engine.create_local_root(page_id, token, dom_api::DevToolsFrameToken(token.0));
        let document = engine
            .create_window(top, "https://page.test/", Instant::now())
            .unwrap();
        engine.dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            let html = cx.create_element(document, QualName::local("html"));
            cx.set_attribute(html, "data-case", case);
            cx.append_child(document, html).unwrap();
        });
        Self {
            engine,
            root: top,
            document,
            time,
            console,
        }
    }

    fn run(&mut self, bytes: &[u8]) {
        let top = self.root;
        self.engine.run_wasm_script(
            top,
            &WasmScript {
                bytes,
                url: "https://page.test/page.wasm",
            },
        );
    }

    /// The guests' clock moved on by `nanos`.
    fn advance(&self, nanos: u64) {
        let now = self.time.load(Ordering::Relaxed);
        self.time.store(now + nanos, Ordering::Relaxed);
    }

    /// The text of each child of the document element.
    fn said(&mut self) -> Vec<String> {
        let document = self.document.clone();
        self.engine.dom_mut().read(|cx| {
            let html = cx.first_child(document.get(cx.gc)).unwrap();
            let mut said = Vec::new();
            let mut child = cx.first_child(html);
            while let Some(at) = child {
                said.push(cx.text_content(at).unwrap().to_string());
                child = cx.next_sibling(at);
            }
            said
        })
    }

    /// `said`, without the elements that say nothing (the cases' inputs).
    fn lines(&mut self) -> Vec<String> {
        let mut said = self.said();
        said.retain(|line| !line.is_empty());
        said
    }

    /// A `click` event (a plain one: it doesn't bubble) fired by the page
    /// at the `nth` child of the document element.
    fn fire_click(&mut self, nth: usize) {
        let document = self.document.clone();
        let target = self.engine.dom_mut().read(|cx| {
            let html = cx.first_child(document.get(cx.gc)).unwrap();
            let mut child = cx.first_child(html).unwrap();
            for _ in 0..nth {
                child = cx.next_sibling(child).unwrap();
            }
            cx.root(child)
        });
        self.engine.fire_event(&target, dom::names::event::CLICK);
    }

    /// How many uncaught errors the console got.
    fn uncaught(&self) -> usize {
        self.console
            .borrow()
            .iter()
            .filter(|message| message.uncaught)
            .count()
    }

    fn console(&self) -> Vec<(String, bool)> {
        self.console
            .borrow()
            .iter()
            .map(|message| (message.text.clone(), message.uncaught))
            .collect()
    }
}

#[test]
fn a_script_starts_with_the_pages_document() {
    let mut page = Page::new("hello");
    assert_eq!(page.said(), [""; 0]);
    page.run(guest());
    assert_eq!(page.said(), ["hello from wasm"]);
    assert_eq!(page.console(), []);
    assert_eq!(page.engine.until_next_timer(), None);
    // Each script is its own store: again, on the same document.
    page.run(guest());
    assert_eq!(page.said(), ["hello from wasm", "hello from wasm"]);
    // The page's own work goes on with the DOM after: a full GC keeps it.
    page.engine.dom_mut().collect();
    assert_eq!(page.said(), ["hello from wasm", "hello from wasm"]);
}

#[test]
fn a_script_that_waits_goes_on_when_its_time_comes() {
    let mut page = Page::new("sleep");
    page.run(guest());
    // Done for the page at its first wait.
    assert_eq!(page.said(), ["before the wait"]);
    assert_eq!(
        page.engine.until_next_timer(),
        Some(Duration::from_millis(5))
    );
    // Not due yet: no turn.
    page.advance(4_999_999);
    assert_eq!(
        page.engine.until_next_timer(),
        Some(Duration::from_nanos(1))
    );
    assert!(!page.engine.run_due_guests());
    assert_eq!(page.said(), ["before the wait"]);
    page.advance(1);
    assert_eq!(page.engine.until_next_timer(), Some(Duration::ZERO));
    // The host's loop runs the guests whose waits are over (a task of its
    // own as `until_due_guests` says).
    assert!(page.engine.run_due_guests());
    assert_eq!(page.said(), ["before the wait", "after the wait"]);
    assert_eq!(page.engine.until_next_timer(), None);
    assert!(!page.engine.run_due_guests());
}

#[test]
fn a_script_that_traps_is_reported_and_the_page_goes_on() {
    let mut page = Page::new("trap");
    page.run(guest());
    // What it did before stays.
    assert_eq!(page.said(), ["before the trap"]);
    let console = page.console();
    assert_eq!(console.len(), 1, "{console:?}");
    assert!(console[0].1, "uncaught");
    assert!(console[0].0.contains("unreachable"), "{console:?}");
    assert_eq!(page.console.borrow()[0].url, "https://page.test/page.wasm");
    // The next script runs.
    page.engine.dom_mut().mutate(|cx| {
        let html = cx.first_child(page.document.get(cx.gc)).unwrap();
        cx.set_attribute(html, "data-case", "hello");
    });
    page.run(guest());
    assert_eq!(page.said(), ["before the trap", "hello from wasm"]);
}

#[test]
fn bytes_that_are_no_component_are_reported() {
    let mut page = Page::new("hello");
    page.run(b"not wasm");
    let console = page.console();
    assert_eq!(console.len(), 1, "{console:?}");
    assert!(console[0].1);
    assert_eq!(page.said(), [""; 0]);
}

#[test]
fn what_a_guest_prints_goes_to_the_console() {
    let mut page = Page::new("print");
    page.run(guest());
    assert_eq!(page.console(), [("printed by the guest".to_owned(), false)]);
}

/// A new window's document is another, the scripts of the one before gone
/// (a sleeping one's wait with it).
#[test]
fn a_new_window_drops_the_scripts_of_the_one_before() {
    let mut page = Page::new("sleep");
    page.run(guest());
    assert!(page.engine.until_next_timer().is_some());
    let top = page.root;
    let next = page
        .engine
        .create_window(top, "https://page.test/next", Instant::now())
        .unwrap();
    assert_eq!(page.engine.until_next_timer(), None);
    page.advance(10_000_000);
    assert!(!page.engine.run_due_guests());
    let same = page
        .engine
        .dom_mut()
        .read(|cx| cx.node_id(next.get(cx.gc)) == cx.node_id(page.document.get(cx.gc)));
    assert!(!same);
    assert_eq!(page.said(), ["before the wait"]);
}

/// A guest that yields (its callback asks to be called again) goes on in
/// the same turn: nothing outside would run the store again for it.
#[test]
fn a_script_that_yields_goes_on_in_the_same_turn() {
    let mut page = Page::new("yield");
    page.run(guest());
    assert_eq!(
        page.said(),
        ["before the yields", "after one yield", "after two yields"]
    );
    assert_eq!(page.console(), []);
    assert_eq!(page.engine.until_next_timer(), None);
}

/// A guest reaches the page's window from its document (the same handle
/// each time, and back), and its location: the URL, and the fragment it
/// sets. A window is no node.
#[test]
fn a_guest_reaches_the_window_and_its_location() {
    let mut page = Page::new("window");
    page.run(guest());
    assert_eq!(
        page.said(),
        [
            "one window",
            "its document",
            "https://page.test/",
            "#/active",
            "a window is no node"
        ]
    );
    assert_eq!(page.console(), []);
}

/// `click()`, an element's own, which dispatches its event as it runs
/// (no listener hears it yet): a checkbox's default action checks it.
/// (`focus()` and `blur()` need the element rendered: `shell`'s
/// `wasm_documents` has them.)
#[test]
fn a_guest_clicks() {
    let mut page = Page::new("click");
    page.run(guest());
    assert_eq!(page.said(), ["", "checked"]);
    assert_eq!(page.console(), []);
}

/// What a listener says of a click made with `click()`.
const CLICKED: &str = "button 0 detail 1";

#[test]
fn the_pages_dispatch_calls_a_guests_listeners() {
    let mut page = Page::new("listen");
    page.run(guest());
    assert_eq!(page.lines(), [""; 0]);
    // The event doesn't bubble: the root's capturing listener, then the
    // target's (added twice, there once), and not the root's other.
    page.fire_click(0);
    assert_eq!(
        page.lines(),
        [
            "1:click of subject at root",
            "2:click of subject at subject"
        ]
    );
    assert_eq!(page.console(), []);
    // And again: the export is called each time.
    page.fire_click(0);
    assert_eq!(page.lines().len(), 4);
}

#[test]
fn each_listener_is_called_in_its_own_store() {
    let mut page = Page::new("listen");
    page.run(guest());
    page.run(guest());
    // The first script's checkbox: both scripts listen at the root (the
    // second's subject is its own), the first alone at the target.
    page.fire_click(0);
    assert_eq!(
        page.lines(),
        [
            "1:click of subject at root",
            "1:click at root",
            "2:click of subject at subject"
        ]
    );
}

#[test]
fn a_guests_own_dispatch_calls_its_listeners_before_it_returns() {
    let mut page = Page::new("listen-click");
    page.run(guest());
    assert_eq!(
        page.lines(),
        [
            format!("1:click of subject at root {CLICKED}"),
            format!("2:click of subject at subject {CLICKED}"),
            format!("3:click of subject at root {CLICKED}"),
            "clicked: checked".to_owned(),
        ]
    );
    assert_eq!(page.console(), []);
}

#[test]
fn a_guests_own_dispatch_calls_no_other_scripts_listener() {
    let mut page = Page::new("listen-click");
    page.run(guest());
    assert_eq!(page.lines().len(), 4);
    // The second script's click passes the first's listeners at the root:
    // they aren't called (the member's store alone is entered).
    page.run(guest());
    assert_eq!(
        page.lines()[4..],
        [
            format!("1:click of subject at root {CLICKED}"),
            format!("2:click of subject at subject {CLICKED}"),
            format!("3:click of subject at root {CLICKED}"),
            "clicked: checked".to_owned(),
        ]
    );
    assert_eq!(page.console(), []);
}

#[test]
fn a_listener_prevents_the_default_action() {
    let mut page = Page::new("prevent-click");
    page.run(guest());
    assert_eq!(
        page.lines(),
        [
            format!("18:click of subject at subject {CLICKED}"),
            "prevented".to_owned(),
            "clicked: not checked".to_owned(),
        ]
    );
}

#[test]
fn a_listener_stops_the_propagation() {
    let mut page = Page::new("stop-click");
    page.run(guest());
    assert_eq!(
        page.lines(),
        [
            format!("33:click of subject at root {CLICKED}"),
            "clicked: checked".to_owned(),
        ]
    );
}

#[test]
fn a_listener_is_removed_as_it_was_added() {
    let mut page = Page::new("remove-click");
    page.run(guest());
    // The capturing one was named with the other phase: it stays; so does
    // the target's other listener.
    assert_eq!(
        page.lines(),
        [
            format!("1:click of subject at root {CLICKED}"),
            format!("6:click of subject at subject {CLICKED}"),
            "clicked: checked".to_owned(),
        ]
    );
}

#[test]
fn a_listener_that_traps_ends_its_store() {
    let mut page = Page::new("listener-trap");
    page.run(guest());
    page.run(guest());
    assert_eq!(page.uncaught(), 0);
    page.fire_click(0);
    assert_eq!(page.lines(), ["66:click of subject at subject"]);
    assert_eq!(page.uncaught(), 1);
    assert_eq!(page.console.borrow()[0].url, "https://page.test/page.wasm");
    // Its listeners went with it; the other script's are still called.
    page.fire_click(0);
    assert_eq!(page.lines().len(), 1);
    page.fire_click(1);
    assert_eq!(
        page.lines(),
        [
            "66:click of subject at subject",
            "66:click of subject at subject"
        ]
    );
    assert_eq!(page.uncaught(), 2);
}

#[test]
fn a_listener_that_traps_in_the_guests_own_dispatch_ends_its_start() {
    let mut page = Page::new("trap-click");
    page.run(guest());
    // Neither the root's listener nor the rest of `start`.
    assert_eq!(
        page.lines(),
        [format!("66:click of subject at subject {CLICKED}")]
    );
    assert_eq!(page.uncaught(), 1);
    // The listener's own trap, not what calling the next one after it
    // would say.
    assert!(
        page.console()[0].0.contains("unreachable"),
        "{:?}",
        page.console()
    );
    page.fire_click(0);
    assert_eq!(page.lines().len(), 1);
    assert_eq!(page.uncaught(), 1);
}

#[test]
fn a_listener_dispatches_within_the_pages_dispatch() {
    let mut page = Page::new("nested");
    page.run(guest());
    page.fire_click(0);
    assert_eq!(
        page.lines(),
        [
            "130:click of subject at subject".to_owned(),
            format!("517:click elsewhere {CLICKED}"),
            "after the click within".to_owned(),
        ]
    );
    // What a listener prints is the console's when the dispatch is over.
    assert_eq!(
        page.console(),
        [("printed by a listener".to_owned(), false)]
    );
}

#[test]
fn an_events_handle_is_the_guests_for_the_call_only() {
    // The page's dispatch: the handle the listener kept is none of its
    // store's by its next call, and a member called with it traps.
    let mut page = Page::new("keep");
    page.run(guest());
    page.fire_click(0);
    assert_eq!(page.uncaught(), 0);
    page.fire_click(0);
    assert_eq!(
        page.lines(),
        [
            "258:click of subject at subject",
            "258:click of subject at subject"
        ]
    );
    assert_eq!(page.uncaught(), 1);
    assert!(page.console()[0].0.contains("is no handle of this store"));
}

#[test]
fn an_events_handle_in_the_guests_own_dispatch_is_its_for_the_call_only() {
    let mut page = Page::new("keep-click");
    page.run(guest());
    assert_eq!(
        page.lines(),
        [
            format!("258:click of subject at subject {CLICKED}"),
            format!("258:click of subject at subject {CLICKED}"),
        ]
    );
    assert_eq!(page.uncaught(), 1);
    assert!(page.console()[0].0.contains("is no handle of this store"));
}

/// What a `FrameClient` was told of navigations, in order; each to
/// another document numbered 7.
#[derive(Clone, Default)]
struct Navigations(Rc<RefCell<Vec<(String, bool)>>>);

impl dom_api::FrameClient for Navigations {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}

    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}

    fn frame_detached(&mut self, _: dom_api::FrameToken) {}

    fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        self.0
            .borrow_mut()
            .push((format!("{:?}", asked.navigation), asked.has_user_activation));
        matches!(asked.navigation, dom::FrameNavigation::To { .. }).then_some(7)
    }

    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }
}

/// The window's navigation (`location`'s, a link's, as the DOM records
/// it) reaches the host's frame client as the engine takes it, within
/// the call; the host hears of it after the call too, with the number the
/// client gave it.
#[test]
fn a_navigation_is_told_to_the_frame_client_as_it_is_asked() {
    let mut page = Page::new("none");
    let told = Navigations::default();
    page.engine
        .local_root(page.root)
        .expect("local root")
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(told.clone())),
            ..Default::default()
        });
    let document = page.document.clone();
    page.engine.dom_mut().mutate(|cx| {
        cx.request_navigation(
            document.get(cx.gc),
            dom::FrameNavigation::To {
                url: "https://page.test/next".into(),
                replace: false,
                form_submission: false,
            },
        );
    });
    page.engine.perform_microtask_checkpoint();
    assert_eq!(
        *told.0.borrow(),
        [(
            "To { url: \"https://page.test/next\", replace: false, form_submission: false }"
                .to_owned(),
            false
        )]
    );
    // Booked on the frame as it went, till the host takes it.
    let top = page.root;
    assert_eq!(
        page.engine.navigation(top).map(|asked| asked.begin_id),
        Some(7)
    );
    assert_eq!(
        page.engine
            .take_navigation(top, Some(6))
            .map(|asked| asked.begin_id),
        None
    );
    assert_eq!(
        page.engine
            .take_navigation(top, Some(7))
            .map(|asked| asked.begin_id),
        Some(7)
    );
    assert!(page.engine.navigation(top).is_none());

    // Once the document's window has transient activation, `has_user_activation` is true.
    page.engine.dom_mut().mutate(|cx| {
        let doc = document.get(cx.gc);
        let window = cx.window_of(doc).expect("main window");
        cx.notify_activation(window);
        cx.request_navigation(
            doc,
            dom::FrameNavigation::To {
                url: "https://page.test/activated".into(),
                replace: false,
                form_submission: false,
            },
        );
    });
    page.engine.perform_microtask_checkpoint();
    assert_eq!(
        told.0.borrow().last().cloned(),
        Some((
            "To { url: \"https://page.test/activated\", replace: false, form_submission: false }"
                .to_owned(),
            true
        ))
    );
}

/// A local root is a frame once it has a window, and goes with its own
/// page only.
#[test]
fn a_local_root_is_a_frame_with_its_window_and_goes_with_its_page() {
    let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
    let page_a = engine.create_page();
    let page_b = engine.create_page();
    let token_a = dom_api::new_frame_token();
    let token_b = dom_api::new_frame_token();
    let root_a = engine.create_local_root(page_a, token_a, dom_api::DevToolsFrameToken(token_a.0));
    let root_b = engine.create_local_root(page_b, token_b, dom_api::DevToolsFrameToken(token_b.0));
    assert!(engine.all_frames().is_empty());
    engine
        .create_window(root_b, "https://b.test/", Instant::now())
        .unwrap();
    assert_eq!(engine.all_frames(), [root_b]);

    engine.close_page(page_a);
    assert!(!engine.has_local_root(root_a));
    assert!(engine.has_local_root(root_b));
    assert_eq!(engine.all_frames(), [root_b]);
}

#[test]
fn two_local_roots_share_one_wasm_engine_and_destroy_independently() {
    let time = Arc::new(AtomicU64::new(1_000_000_000));
    let now = time.clone();
    let mut engine = WasmEngine::with_clock(
        EngineSettings { web_tests: false },
        Arc::new(move || now.load(Ordering::Relaxed)),
    );
    let page_a = engine.create_page();
    let page_b = engine.create_page();
    let token_a = dom_api::new_frame_token();
    let token_b = dom_api::new_frame_token();
    let root_a = engine.create_local_root(page_a, token_a, dom_api::DevToolsFrameToken(token_a.0));
    let root_b = engine.create_local_root(page_b, token_b, dom_api::DevToolsFrameToken(token_b.0));
    assert_ne!(root_a, root_b);
    assert_eq!(engine.page_of(root_a), Some(page_a));
    assert_eq!(engine.page_of(root_b), Some(page_b));
    assert_eq!(engine.frame_of_token(token_a), Some(root_a));
    assert_eq!(engine.frame_of_token(token_b), Some(root_b));

    let doc_a = engine
        .create_window(root_a, "https://a.test/", Instant::now())
        .unwrap();
    let doc_b = engine
        .create_window(root_b, "https://b.test/", Instant::now())
        .unwrap();
    let (id_a, id_b) = engine.dom_mut().mutate(|cx| {
        for (doc, case) in [(&doc_a, "sleep"), (&doc_b, "sleep")] {
            let document = doc.get(cx.gc);
            let html = cx.create_element(document, QualName::local("html"));
            cx.set_attribute(html, "data-case", case);
            cx.append_child(document, html).unwrap();
        }
        (cx.node_id(doc_a.get(cx.gc)), cx.node_id(doc_b.get(cx.gc)))
    });
    assert_eq!(engine.frame_of_document(id_a), Some(root_a));
    assert_eq!(engine.frame_of_document(id_b), Some(root_b));
    assert_eq!(engine.all_frames(), [root_a, root_b]);

    // Independent per-page visibility.
    engine.set_page_visible(page_a, false);
    let (hidden_a, hidden_b) = engine.dom_mut().read(|cx| {
        let win_a = cx.window_of(doc_a.get(cx.gc)).unwrap();
        let win_b = cx.window_of(doc_b.get(cx.gc)).unwrap();
        (cx.page_hidden(win_a), cx.page_hidden(win_b))
    });
    assert!(hidden_a);
    assert!(!hidden_b);

    // And each page's own session history.
    engine.set_session_history(
        page_a,
        dom::SessionHistory {
            index: 2,
            length: 5,
        },
    );
    let (history_a, history_b) = engine.dom_mut().read(|cx| {
        (
            cx.document_session_history(doc_a.get(cx.gc)),
            cx.document_session_history(doc_b.get(cx.gc)),
        )
    });
    assert_eq!((history_a.index, history_a.length), (2, 5));
    assert_eq!((history_b.index, history_b.length), (0, 1));

    // Both local roots run sleeping wasm scripts in the shared StoreSet.
    engine.run_wasm_script(
        root_a,
        &WasmScript {
            bytes: guest(),
            url: "https://a.test/page.wasm",
        },
    );
    engine.run_wasm_script(
        root_b,
        &WasmScript {
            bytes: guest(),
            url: "https://b.test/page.wasm",
        },
    );
    assert!(engine.until_next_timer().is_some());

    // Destroy root A: its sleeping script and document mapping go, while root B's survives.
    let _ = engine.destroy_local_root(root_a);
    assert!(!engine.has_local_root(root_a));
    assert!(engine.has_local_root(root_b));
    assert_eq!(engine.frame_of_document(id_a), None);
    assert_eq!(engine.frame_of_document(id_b), Some(root_b));
    assert_eq!(engine.frame_of_token(token_a), None);
    assert_eq!(engine.all_frames(), [root_b]);
    assert!(
        engine.until_next_timer().is_some(),
        "root B's timer remains"
    );

    // Advance past sleep deadline: only root B wakes and completes its turn.
    time.store(1_000_000_000 + 10_000_000, Ordering::Relaxed);
    assert!(engine.run_due_guests());
    let read_lines = |engine: &mut WasmEngine, doc: &NodeRoot| -> Vec<String> {
        engine.dom_mut().read(|cx| {
            let html = cx.first_child(doc.get(cx.gc)).unwrap();
            let mut lines = Vec::new();
            let mut child = cx.first_child(html);
            while let Some(at) = child {
                lines.push(cx.text_content(at).unwrap().to_string());
                child = cx.next_sibling(at);
            }
            lines
        })
    };
    assert_eq!(read_lines(&mut engine, &doc_a), ["before the wait"]);
    assert_eq!(
        read_lines(&mut engine, &doc_b),
        ["before the wait", "after the wait"]
    );

    drop(doc_a);
    drop(doc_b);
    engine.close_page(page_a);
    engine.close_page(page_b);
}

/// A local root's number is its frame's in the DOM, there until the root
/// is destroyed: one that never had a document too.
#[test]
fn a_local_roots_frame_is_the_doms_until_it_is_destroyed() {
    let mut engine = WasmEngine::with_clock(EngineSettings { web_tests: false }, Arc::new(|| 0));
    let page = engine.create_page();
    let roots = [(); 2].map(|()| {
        let token = dom_api::new_frame_token();
        engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0))
    });
    let document = engine
        .create_window(roots[0], "https://a.test/", Instant::now())
        .unwrap();
    let attached = |engine: &mut WasmEngine| {
        engine
            .dom_mut()
            .read(|cx| roots.map(|root| cx.frame(root.0).is_some()))
    };
    assert_eq!(attached(&mut engine), [true, true]);
    drop(engine.destroy_local_root(roots[1]));
    assert_eq!(attached(&mut engine), [true, false]);
    drop(document);
    drop(engine.destroy_local_root(roots[0]));
    assert_eq!(attached(&mut engine), [false, false]);
}

/// The titles a `FrameClient` was told.
#[derive(Clone, Default)]
struct Titles(Rc<RefCell<Vec<String>>>);

impl dom_api::FrameClient for Titles {
    fn title_changed(&mut self, title: &str) {
        self.0.borrow_mut().push(title.to_owned());
    }

    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}

    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}

    fn frame_detached(&mut self, _: dom_api::FrameToken) {}

    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }

    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }
}

/// A local root is where the browser says in its page's tree: its page's
/// main frame, or a frame below one of another process, whose document's
/// title is no page's.
#[test]
fn a_local_root_is_the_main_frame_only_as_the_browser_says() {
    let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
    let titles = Titles::default();
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(titles.clone())),
            ..Default::default()
        });
    let document = engine
        .create_window(root, "https://a.test/", Instant::now())
        .unwrap();
    let retitle = |engine: &mut WasmEngine, text: &str| {
        engine.dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            if let Some(old) = cx.first_child(document) {
                cx.remove(old);
            }
            let html = cx.create_element(document, QualName::html("html"));
            cx.append_child(document, html).unwrap();
            let title = cx.create_element(document, QualName::html("title"));
            cx.append_child(html, title).unwrap();
            let text = cx.create_text(document, text);
            cx.append_child(title, text).unwrap();
        });
        engine.local_root(root).unwrap().tell_title();
        std::mem::take(&mut *titles.0.borrow_mut())
    };

    // Its page's first frame: the main one until the browser says.
    assert!(engine.is_main_frame_root(root));
    assert_eq!(retitle(&mut engine, "one"), ["one"]);

    let parent = dom_api::RemoteFrameToken([9; 16]);
    engine.configure_local_root(
        root,
        false,
        Some(parent),
        dom_api::FrameReplicationState::default(),
        None,
    );
    assert!(!engine.is_main_frame_root(root));
    assert!(retitle(&mut engine, "two").is_empty());

    engine.configure_local_root(
        root,
        true,
        None,
        dom_api::FrameReplicationState::default(),
        None,
    );
    assert!(engine.is_main_frame_root(root));
    assert_eq!(retitle(&mut engine, "three"), ["three"]);
}

/// What the browser says of a local root's window is that window's: that
/// script opened it, its name. The root's document is its window's; it
/// has no parent here and no child frames.
#[test]
fn what_the_browser_tells_of_a_local_root_is_its_windows() {
    let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
    assert!(engine.local_root_document(root).is_none());
    let document = engine
        .create_window(root, "https://a.test/", Instant::now())
        .unwrap();
    let shown = engine.local_root_document(root).unwrap();
    assert!(
        engine
            .dom_mut()
            .read(|cx| elise::Gc::ptr_eq(shown.get(cx.gc), document.get(cx.gc)))
    );
    drop(shown);

    engine.set_opened_by_script(root);
    engine.set_frame_name(root, "popup");
    let (by_script, name) = engine.dom_mut().read(|cx| {
        let window = cx.window_of(document.get(cx.gc)).unwrap();
        (cx.window_opened_by_script(window), cx.window_name(window))
    });
    assert!(by_script);
    assert_eq!(name, "popup");

    assert!(engine.frame_parent(root).is_none());
    assert!(engine.child_frames(root).is_empty());
    assert!(!engine.local_root_take_frames_changed(root));
}

const TOP: dom_api::RemoteFrameToken = dom_api::RemoteFrameToken([0xA1; 16]);
const SIBLING: dom_api::RemoteFrameToken = dom_api::RemoteFrameToken([0xA2; 16]);

fn told(name: &str) -> dom_api::FrameReplicationState {
    dom_api::FrameReplicationState {
        name: dom_api::bounded_frame_name(name),
        ..Default::default()
    }
}

/// An engine whose one local root is a frame below a page's main frame
/// of another process, with a sibling there too: the proxies the browser
/// told of.
fn below_a_remote_main_frame() -> (WasmEngine, dom_api::PageId, dom_api::FrameId, NodeRoot) {
    let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
    let page = engine.create_page();
    engine.create_remote_frame(dom_api::RemoteFrameInit {
        token: TOP,
        devtools_token: dom_api::DevToolsFrameToken(TOP.0),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: told("top"),
    });
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
    engine.configure_local_root(root, false, Some(TOP), told("here"), None);
    let document = engine
        .create_window(root, "https://a.test/", Instant::now())
        .unwrap();
    engine.create_remote_frame(dom_api::RemoteFrameInit {
        token: SIBLING,
        devtools_token: dom_api::DevToolsFrameToken(SIBLING.0),
        page,
        parent: Some(dom_api::FrameToken::Remote(TOP)),
        previous_sibling: Some(dom_api::FrameToken::Local(token)),
        is_main_frame: false,
        replication: told("sibling"),
    });
    (engine, page, root, document)
}

/// The engine keeps the frames of other processes the browser tells of:
/// where each is in its page's tree, and what the browser says of it
/// since (its name, that it crashed, its surface, its page's state, its
/// opener), until the browser says it went.
#[test]
fn the_frames_of_other_processes_are_kept_as_the_browser_tells() {
    let (mut engine, page, root, document) = below_a_remote_main_frame();
    assert!(!engine.is_main_frame_root(root));
    let top = engine.remote_frame_info(TOP).unwrap();
    assert!(top.is_main_frame && top.parent.is_none() && !top.crashed);
    assert_eq!(top.page, page);
    let sibling = engine.remote_frame_info(SIBLING).unwrap();
    assert!(!sibling.is_main_frame);
    assert_eq!(sibling.parent, Some(dom_api::FrameToken::Remote(TOP)));
    assert!(
        engine
            .remote_frame_info(dom_api::RemoteFrameToken([7; 16]))
            .is_none()
    );

    let window = |engine: &mut WasmEngine, token| {
        engine.dom_mut().read(|cx| {
            let frame = dom_api::frame_tree::remote_of_token(cx, token).unwrap();
            let window = dom_api::frame_tree::remote_window(cx, frame).unwrap();
            (
                cx.remote_window_name(window),
                cx.remote_window_page_state(window),
                cx.remote_window_loading(window),
                cx.remote_window_opener(window).is_some(),
            )
        })
    };
    assert_eq!(window(&mut engine, SIBLING).0, "sibling");

    // Told of again: only what it says now.
    engine.create_remote_frame(dom_api::RemoteFrameInit {
        token: SIBLING,
        devtools_token: dom_api::DevToolsFrameToken(SIBLING.0),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: false,
        replication: told("again"),
    });
    assert_eq!(window(&mut engine, SIBLING).0, "again");
    assert_eq!(
        engine.remote_frame_info(SIBLING).unwrap().parent,
        Some(dom_api::FrameToken::Remote(TOP))
    );

    assert!(engine.child_frame_crashed(SIBLING));
    assert!(!engine.child_frame_crashed(dom_api::RemoteFrameToken([7; 16])));
    assert!(engine.remote_frame_info(SIBLING).unwrap().crashed);
    assert!(engine.update_replication_state(SIBLING, told("renamed")));
    assert!(!engine.update_replication_state(dom_api::RemoteFrameToken([7; 16]), told("none")));
    assert!(!engine.remote_frame_info(SIBLING).unwrap().crashed);
    assert_eq!(window(&mut engine, SIBLING).0, "renamed");

    assert!(engine.set_remote_frame_surface(SIBLING, None));
    assert!(!engine.set_remote_frame_surface(dom_api::RemoteFrameToken([7; 16]), None));

    engine.set_remote_page_state(TOP, true, 3);
    assert_eq!(window(&mut engine, TOP).1, (true, 3));
    assert!(engine.set_remote_frame_loading(SIBLING, true));
    assert!(!engine.set_remote_frame_loading(dom_api::RemoteFrameToken([7; 16]), true));
    assert!(window(&mut engine, SIBLING).2);
    assert!(engine.dispatch_remote_frame_load(SIBLING));
    assert!(!engine.dispatch_remote_frame_load(dom_api::RemoteFrameToken([7; 16])));

    // Its opener, a frame here; and a frame's here, one of another process.
    let here = engine.frame_token(root).unwrap();
    engine.set_frame_opener(
        dom_api::FrameToken::Remote(SIBLING),
        Some(dom_api::FrameToken::Local(here)),
    );
    assert!(window(&mut engine, SIBLING).3);
    engine.set_frame_opener(
        dom_api::FrameToken::Local(here),
        Some(dom_api::FrameToken::Remote(TOP)),
    );
    assert!(engine.dom_mut().read(|cx| {
        cx.window_opener(cx.window_of(document.get(cx.gc)).unwrap())
            .is_some()
    }));

    assert!(engine.delete_remote_frame(SIBLING));
    assert!(!engine.delete_remote_frame(SIBLING));
    assert!(engine.remote_frame_info(SIBLING).is_none());
    assert!(engine.remote_frame_info(TOP).is_some());
}

/// A local root is no frame to swap for a proxy, and a proxy at no iframe
/// is none to swap for a frame: nothing changes. A page's proxies go with
/// it.
#[test]
fn only_a_frame_at_an_iframe_is_swapped_and_a_pages_proxies_go_with_it() {
    let (mut engine, page, root, document) = below_a_remote_main_frame();
    let here = engine.frame_token(root).unwrap();
    assert_eq!(
        engine.swap_local_to_remote(here, dom_api::RemoteFrameToken([8; 16]), told("swapped")),
        None
    );
    assert!(engine.has_local_root(root));
    assert!(
        engine
            .remote_frame_info(dom_api::RemoteFrameToken([8; 16]))
            .is_none()
    );
    assert_eq!(
        engine.swap_remote_to_local(
            SIBLING,
            dom_api::new_frame_token(),
            dom_api::DevToolsFrameToken([8; 16]),
            dom_api::SandboxFlags::NONE,
        ),
        None
    );
    assert!(engine.remote_frame_info(SIBLING).is_some());

    let frames = |engine: &mut WasmEngine| {
        engine.dom_mut().read(|cx| {
            [TOP, SIBLING].map(|token| dom_api::frame_tree::remote_of_token(cx, token).is_some())
        })
    };
    assert_eq!(frames(&mut engine), [true, true]);
    drop(document);
    engine.close_page(page);
    assert_eq!(frames(&mut engine), [false, false]);
    assert!(engine.remote_frame_info(TOP).is_none());
}

/// The frames a loads' host was told are gone.
struct Gone(Rc<RefCell<Vec<dom_api::FrameId>>>);

impl dom_api::LoadSink for Gone {
    fn start_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn register_blob_url(&self, _: dom_api::FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, frame: dom_api::FrameId) {
        self.0.borrow_mut().push(frame);
    }
}

/// A local root destroyed is told to its loads' host, and its window's
/// opener is let go.
#[test]
fn a_local_root_destroyed_is_told_to_its_loads_host() {
    let (mut engine, _, root, document) = below_a_remote_main_frame();
    let gone = Rc::new(RefCell::new(Vec::new()));
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            load_sink: Some(Box::new(Gone(gone.clone()))),
            ..Default::default()
        });
    let here = engine.frame_token(root).unwrap();
    engine.set_frame_opener(
        dom_api::FrameToken::Local(here),
        Some(dom_api::FrameToken::Remote(TOP)),
    );
    let opener = |engine: &mut WasmEngine| {
        engine.dom_mut().read(|cx| {
            cx.window_opener(cx.window_of(document.get(cx.gc)).unwrap())
                .is_some()
        })
    };
    assert!(opener(&mut engine));
    drop(engine.destroy_local_root(root));
    assert_eq!(*gone.borrow(), [root]);
    assert!(!opener(&mut engine));
    assert!(!engine.has_local_root(root));
    // The proxies around it are its page's, not its own.
    assert!(engine.remote_frame_info(TOP).is_some());
}

/// A main frame whose document goes to another process leaves the proxy
/// the browser names as its page's main frame; a root with no document
/// stays. A message for a frame here is dropped: a guest hears none.
#[test]
fn a_main_frame_gone_to_another_process_leaves_its_proxy() {
    const MOVED: dom_api::RemoteFrameToken = dom_api::RemoteFrameToken([0xB1; 16]);
    let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
    let init = || dom_api::RemoteFrameInit {
        token: MOVED,
        devtools_token: dom_api::DevToolsFrameToken(MOVED.0),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: told("moved"),
    };
    assert!(engine.swap_local_root_to_remote(root, init()).is_none());
    assert!(engine.has_local_root(root));
    assert!(engine.remote_frame_info(MOVED).is_none());

    let document = engine
        .create_window(root, "https://a.test/", Instant::now())
        .unwrap();
    assert!(!engine.post_message_event(
        token,
        None,
        "https://b.test".to_owned(),
        None,
        dom_api::TransferableMessage::default(),
    ));
    drop(engine.swap_local_root_to_remote(root, init()));
    assert!(!engine.has_local_root(root));
    let moved = engine.remote_frame_info(MOVED).unwrap();
    assert!(moved.is_main_frame);
    assert_eq!(moved.page, page);
    assert!(
        engine
            .dom_mut()
            .read(|cx| cx.is_discarded(document.get(cx.gc)))
    );
}

/// A frame's layout that lays nothing out: the pointer is over the one
/// node it is given, if any.
struct NoLayout(Option<dom::NodeId>);

impl dom_api::FrameLayout for NoLayout {
    fn shows(&mut self, _: dom::NodeId) -> bool {
        true
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
    fn element_box(&self, _: dom::NodeId) -> Option<gfx::ElementBox> {
        None
    }
    fn client_rects(&self, _: dom::NodeId) -> Vec<gfx::RectF> {
        Vec::new()
    }
    fn viewport(&self) -> gfx::Viewport {
        gfx::Viewport {
            size: gfx::SizeF::new(100.0, 100.0),
            device_scale_factor: 1.0,
            scroll: gfx::PointF::new(0.0, 0.0),
            content_size: gfx::SizeF::new(100.0, 100.0),
        }
    }
    fn window_screen_rect(&self) -> Option<gfx::RectF> {
        None
    }
    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        None
    }
    fn element_at(&mut self, _: gfx::PointF) -> Option<dom::NodeId> {
        self.0
    }
    fn elements_at(&mut self, _: gfx::PointF) -> Vec<dom::NodeId> {
        Vec::new()
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// A local root's layout is its caller's again as the root goes.
#[test]
fn a_local_root_destroyed_hands_its_layout_back() {
    let (mut engine, _, root, _) = below_a_remote_main_frame();
    engine
        .local_root(root)
        .unwrap()
        .set_layout(Box::new(NoLayout(None)));
    assert!(engine.destroy_local_root(root).is_some());
}

/// A `FrameClient` that counts the windows it was asked to open.
struct Asked(Rc<RefCell<u32>>);

impl dom_api::FrameClient for Asked {
    fn title_changed(&mut self, _: &str) {}
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {}
    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, _: dom_api::FrameToken) {}
    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }
    fn navigate_child(
        &mut self,
        _: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        None
    }
    fn create_new_window(&mut self, _: &dom_api::NewWindowAsked<'_>) -> dom_api::NewWindow {
        *self.0.borrow_mut() += 1;
        dom_api::NewWindow::Ignored
    }
}

/// A link that names a window nobody has opens none from a guest's
/// document: the engine makes no document for one, so its host isn't
/// asked.
#[test]
fn a_link_to_a_new_window_opens_none() {
    let (mut engine, _, root, document) = below_a_remote_main_frame();
    let link = engine.dom_mut().mutate(|cx| {
        let document = document.get(cx.gc);
        let html = cx.create_element(document, QualName::html("html"));
        cx.append_child(document, html).unwrap();
        let link = cx.create_element(document, QualName::html("a"));
        cx.set_attribute(link, "href", "https://b.test/");
        cx.set_attribute(link, "target", "elsewhere");
        cx.append_child(html, link).unwrap();
        cx.node_id(link)
    });
    let asked = Rc::new(RefCell::new(0));
    {
        let mut local_root = engine.local_root(root).unwrap();
        local_root.bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(Asked(asked.clone()))),
            ..Default::default()
        });
        local_root.set_layout(Box::new(NoLayout(Some(link))));
        let button = dom_api::MouseButton::Primary;
        for action in [
            dom_api::MouseAction::Down {
                button,
                click_count: 1,
            },
            dom_api::MouseAction::Up {
                button,
                click_count: 1,
            },
        ] {
            local_root.handle_mouse(&dom_api::MouseInput {
                action,
                point: gfx::PointF::new(1.0, 1.0),
                buttons: 0,
                modifiers: 0,
            });
        }
    }
    assert_eq!(*asked.borrow(), 0);
}

/// A local root's frame is where the browser said as its first document
/// commits: the child of its parent of another process (what the browser
/// tells of after it comes after it), or in the place of the proxy it
/// replaces, the page's main frame if that was; its window has the name
/// the browser told of.
#[test]
fn a_local_roots_frame_is_where_the_browser_said_in_the_tree() {
    let (mut engine, page, root, document) = below_a_remote_main_frame();
    let here = engine.frame_token(root).unwrap();
    let (parent, children, name) = engine.dom_mut().read(|cx| {
        let parent = cx.frame_parent(cx.frame(root.0).unwrap());
        (
            parent.and_then(|parent| cx.frame_token(parent)),
            parent.map_or_else(Vec::new, |parent| {
                cx.frame_children(parent)
                    .into_iter()
                    .map(|child| cx.frame_token(child))
                    .collect()
            }),
            cx.window_name(cx.window_of(document.get(cx.gc)).unwrap()),
        )
    });
    assert_eq!(parent, Some(TOP.0));
    assert_eq!(children, [Some(here.0), Some(SIBLING.0)]);
    assert_eq!(name, "here");
    // Its next document's window has the name its frame has by then:
    // the one told of is not taken anew.
    engine.dom_mut().mutate(|cx| {
        cx.set_window_name(
            cx.window_of(document.get(cx.gc)).unwrap(),
            "changed".to_owned(),
        );
    });
    let next = engine
        .create_window(root, "https://a.test/next", Instant::now())
        .unwrap();
    let name = engine
        .dom_mut()
        .read(|cx| cx.window_name(cx.window_of(next.get(cx.gc)).unwrap()));
    assert_eq!(name, "changed");

    // The main frame's document comes to this process: its local root
    // takes the proxy's place, and those below the proxy go.
    let token = dom_api::new_frame_token();
    let main = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
    engine.configure_local_root(main, true, None, told("main"), Some(TOP));
    // The proxy is there till the document commits.
    assert!(engine.remote_frame_info(TOP).unwrap().is_main_frame);
    engine
        .create_window(main, "https://b.test/", Instant::now())
        .unwrap();
    assert!(engine.is_main_frame_root(main));
    assert!(engine.remote_frame_info(TOP).is_none());
    assert!(engine.remote_frame_info(SIBLING).is_none());
    // The local root that was below it is its host's to destroy.
    assert!(engine.has_local_root(root));
}

/// The frames a loads' host was asked for a sheet and an image by.
#[derive(Default)]
struct Asks {
    sheets: Vec<(dom_api::FrameId, String)>,
    images: Vec<(dom_api::FrameId, String)>,
}

struct AskedSink(Rc<RefCell<Asks>>);

impl dom_api::LoadSink for AskedSink {
    fn start_fetch(
        &mut self,
        _: dom_api::FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn start_image_fetch(
        &mut self,
        frame: dom_api::FrameId,
        _: dom::NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        self.0.borrow_mut().images.push((frame, url.to_owned()));
        Some(1)
    }
    fn start_sheet_fetch(
        &mut self,
        frame: dom_api::FrameId,
        _: dom::NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        self.0.borrow_mut().sheets.push((frame, url.to_owned()));
        Some(2)
    }
    fn register_blob_url(&self, _: dom_api::FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: dom_api::FrameId) {}
}

/// A `<link>` to a sheet and an `<img>`, each named `name`, in `parent`.
fn sheet_and_image<'gc>(cx: &dom::Cx<'_, 'gc>, parent: dom::NodeRef<'gc>, name: &str) {
    let document = cx.document_of(parent);
    let link = cx.create_element(document, dom::QualName::html("link"));
    cx.set_attribute(link, "rel", "stylesheet");
    cx.set_attribute(link, "href", &format!("https://a.test/{name}.css"));
    cx.append_child(parent, link).unwrap();
    let img = cx.create_element(document, dom::QualName::html("img"));
    cx.set_attribute(img, "src", &format!("https://a.test/{name}.png"));
    cx.append_child(parent, img).unwrap();
}

/// What a local root's document asks for is asked of its loads' host as
/// its frame's; another local root's waits for its own host.
#[test]
fn a_local_roots_document_loads_through_its_own_host() {
    let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
    let page = engine.create_page();
    let root_with = |engine: &mut WasmEngine, name: &str| {
        let token = dom_api::new_frame_token();
        let root = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
        let document = engine
            .create_window(root, "https://a.test/", Instant::now())
            .unwrap();
        engine.dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            let html = cx.create_element(document, dom::QualName::html("html"));
            cx.append_child(document, html).unwrap();
            sheet_and_image(cx, html, name);
        });
        root
    };
    let root = root_with(&mut engine, "one");
    let other = root_with(&mut engine, "two");
    engine.perform_microtask_checkpoint();
    let asks: Rc<RefCell<Asks>> = Rc::default();
    for (root, expected) in [(root, "one"), (other, "two")] {
        let mut local_root = engine.local_root(root).unwrap();
        // None without a host: they wait.
        local_root.send_sheet_fetches();
        local_root.send_image_fetches();
        local_root.bind_hosts(dom_api::LocalRootHostBundle {
            load_sink: Some(Box::new(AskedSink(asks.clone()))),
            ..Default::default()
        });
        local_root.send_sheet_fetches();
        local_root.send_image_fetches();
        let mut asks = asks.borrow_mut();
        assert_eq!(
            std::mem::take(&mut asks.sheets),
            [(root, format!("https://a.test/{expected}.css"))]
        );
        assert_eq!(
            std::mem::take(&mut asks.images),
            [(root, format!("https://a.test/{expected}.png"))]
        );
    }
}

/// `WasmEngine::bind_thread_hosts` and `local_root_bind_hosts` consume only the
/// wasm-supported fields and drop JS-only hosts immediately.
#[test]
fn bind_hosts_drops_js_only_hosts_and_keeps_wasm_hosts() {
    use std::cell::Cell;

    struct DropCounter(Rc<Cell<u32>>);
    impl Drop for DropCounter {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    struct JsOnlyStorage {
        _drop: DropCounter,
    }
    impl dom_api::StorageHost for JsOnlyStorage {
        fn open_storage_area(
            &self,
            _: dom_api::LocalFrameToken,
            _: dom_api::LocalFrameToken,
            _: dom::StorageKind,
        ) -> Option<dom_api::OpenedStorageArea> {
            None
        }
        fn storage_changed(&self, _: dom::StorageChange) {}
    }

    struct JsOnlyInputMonitor {
        _drop: DropCounter,
    }
    impl dom_api::InputMonitor for JsOnlyInputMonitor {
        fn pending_input(&self, _: bool) -> Vec<dom_api::PendingInput> {
            Vec::new()
        }
    }

    let dropped = Rc::new(Cell::new(0));
    let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
    let console = Rc::new(RefCell::new(Vec::new()));
    let console_sink = Rc::clone(&console);
    engine.bind_thread_hosts(dom_api::MainThreadHostBundle {
        common: dom_api::CommonThreadHosts {
            console_sink: Some(Box::new(move |msg| console_sink.borrow_mut().push(msg))),
            ..Default::default()
        },
        storage_host: Some(Box::new(JsOnlyStorage {
            _drop: DropCounter(Rc::clone(&dropped)),
        })),
        user_agent: Some("WasmTest/1".to_owned()),
        accept_languages: Some(dom::AcceptLanguages::of(["zh-TW".parse().unwrap()])),
        webdriver: Some(true),
        ..Default::default()
    });
    assert_eq!(
        dropped.get(),
        1,
        "JS-only StorageHost dropped immediately on bind_thread_hosts"
    );

    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
    let asks: Rc<RefCell<Asks>> = Rc::default();
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            load_sink: Some(Box::new(AskedSink(Rc::clone(&asks)))),
            input_monitor: Some(Box::new(JsOnlyInputMonitor {
                _drop: DropCounter(Rc::clone(&dropped)),
            })),
            ..Default::default()
        });
    assert_eq!(
        dropped.get(),
        2,
        "JS-only InputMonitor dropped immediately on local_root_bind_hosts"
    );
    // Wasm-used fields (`load_sink`, `user_agent`, `accept_languages`,
    // `webdriver`) remain active.
    let told = engine
        .dom_mut()
        .read(|cx| cx.accept_languages().languages());
    assert_eq!(told, ["zh-TW", "zh", "en-US", "en"]);
    let doc = engine
        .create_window(root, "https://a.test/", Instant::now())
        .unwrap();
    engine.dom_mut().mutate(|cx| {
        let doc = doc.get(cx.gc);
        let html = cx.create_element(doc, dom::QualName::html("html"));
        cx.append_child(doc, html).unwrap();
        sheet_and_image(cx, html, "kept");
    });
    engine.perform_microtask_checkpoint();
    engine.local_root(root).unwrap().send_sheet_fetches();
    assert_eq!(
        asks.borrow().sheets,
        [(root, "https://a.test/kept.css".to_owned())]
    );
}
