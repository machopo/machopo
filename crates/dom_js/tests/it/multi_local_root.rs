//! Multiple pages (`PageId`) and multiple local roots (`EngineLocalRoot`)
//! inside a single `V8Engine` isolate: independent per-page visibility/focus/
//! history, shared page state across same-page local roots, per-local-root
//! layouts/subtrees/sinks/monitors/DevTools context groups, `DevToolsPage::
//! show_root` layout switching, and clean independent `destroy_local_root`.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use dom::NodeId;
use dom_api::{
    ClassicScript, DevToolsFrameToken, EngineSettings, FetchOrigin, FrameClient, FrameId,
    FrameLayout, InputMonitor, LoadSink, LocalFrameToken, PendingInput, ScriptEngine,
};
use dom_js::V8Engine;
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};
use serde_json::{Value, json};

fn run_in(engine: &mut V8Engine, frame: FrameId, url: &str, source: &str) {
    engine.run_classic_script(
        frame,
        &ClassicScript {
            source,
            url,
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
}

fn eval_str(engine: &mut V8Engine, frame: FrameId, url: &str, expr: &str) -> String {
    run_in(
        engine,
        frame,
        url,
        &format!("testRunner.reportHarnessResults(String({expr}))"),
    );
    engine.take_harness_results().expect("reported")
}

/// Minimal `FrameLayout` bound to one document, reporting a fixed element
/// width so tests can distinguish which local root's layout was consulted.
struct FixedWidthLayout {
    document: NodeId,
    width: f32,
    /// Keeps a `NodeRoot` to verify layout drops before the DOM's GC heap.
    _root: dom::NodeRoot,
}

impl FrameLayout for FixedWidthLayout {
    fn shows(&mut self, document: NodeId) -> bool {
        self.document == document
    }

    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}

    fn element_box(&self, _: NodeId) -> Option<ElementBox> {
        None
    }

    fn client_rects(&self, _: NodeId) -> Vec<RectF> {
        vec![RectF::new(0.0, 0.0, self.width, 40.0)]
    }

    fn viewport(&self) -> Viewport {
        Viewport {
            size: SizeF::new(self.width, 600.0),
            device_scale_factor: 1.0,
            scroll: PointF::new(0.0, 0.0),
            content_size: SizeF::new(self.width, 600.0),
        }
    }

    fn window_screen_rect(&self) -> Option<RectF> {
        None
    }

    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<Arc<computed_style::ComputedStyle>> {
        None
    }

    fn element_at(&mut self, _: PointF) -> Option<NodeId> {
        None
    }

    fn elements_at(&mut self, _: PointF) -> Vec<NodeId> {
        Vec::new()
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

#[derive(Clone, Default)]
struct RecordingLoadSink {
    images: Rc<RefCell<Vec<(FrameId, String)>>>,
    scripts: Rc<RefCell<Vec<(FrameId, String)>>>,
    sheets: Rc<RefCell<Vec<(FrameId, String)>>>,
    next_id: Rc<std::cell::Cell<u64>>,
}

impl RecordingLoadSink {
    fn next(&self) -> u64 {
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        id
    }
}

impl LoadSink for RecordingLoadSink {
    fn start_fetch(&mut self, _: FrameId, _: &dom::FetchRequest, _: &FetchOrigin) -> Option<u64> {
        Some(self.next())
    }

    fn cancel_fetch(&mut self, _: u64) {}

    fn start_image_fetch(
        &mut self,
        frame: FrameId,
        _: NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        self.images.borrow_mut().push((frame, url.to_owned()));
        Some(self.next())
    }

    fn start_script_fetch(
        &mut self,
        frame: FrameId,
        _: NodeId,
        request: &dom::ScriptRequest,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        self.scripts.borrow_mut().push((frame, request.url.clone()));
        Some(self.next())
    }

    fn start_sheet_fetch(
        &mut self,
        frame: FrameId,
        _: NodeId,
        url: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &FetchOrigin,
    ) -> Option<u64> {
        self.sheets.borrow_mut().push((frame, url.to_owned()));
        Some(self.next())
    }

    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}

    fn revoke_blob_url(&self, _: u64, _: &str) {}

    fn frame_gone(&self, _: FrameId) {}
}

struct FixedInputMonitor(bool);

impl InputMonitor for FixedInputMonitor {
    fn pending_input(&self, _: bool) -> Vec<PendingInput> {
        if self.0 {
            vec![PendingInput::FocusedFrame]
        } else {
            Vec::new()
        }
    }
}

#[derive(Clone, Default)]
struct RecordingFrameClient {
    created: Rc<RefCell<Vec<(LocalFrameToken, LocalFrameToken)>>>,
    detached: Rc<RefCell<Vec<LocalFrameToken>>>,
}

impl FrameClient for RecordingFrameClient {
    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {
        self.created.borrow_mut().push((made.parent, made.frame));
    }

    fn child_document_created(&mut self, _: DevToolsFrameToken, _: NodeId) {}

    fn frame_detached(&mut self, frame: dom_api::FrameToken) {
        if let Some(local) = frame.as_local() {
            self.detached.borrow_mut().push(local);
        }
    }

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

#[test]
fn two_pages_and_two_local_roots_isolate_state_layouts_subtrees_and_fetches() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page_a = engine.create_page();
    let page_b = engine.create_page();
    let tok_a = dom_api::new_frame_token();
    let tok_b = dom_api::new_frame_token();
    let root_a = engine.create_local_root(page_a, tok_a, DevToolsFrameToken(tok_a.0));
    let root_b = engine.create_local_root(page_b, tok_b, DevToolsFrameToken(tok_b.0));

    let sink_a = RecordingLoadSink::default();
    let sink_b = RecordingLoadSink::default();
    let client_a = RecordingFrameClient::default();
    let client_b = RecordingFrameClient::default();

    {
        let mut lr = engine.local_root(root_a).expect("root A");
        lr.set_load_sink(Box::new(sink_a.clone()));
        lr.set_frame_client(Box::new(client_a.clone()));
        lr.set_input_monitor(Box::new(FixedInputMonitor(true)));
    }
    {
        let mut lr = engine.local_root(root_b).expect("root B");
        lr.set_load_sink(Box::new(sink_b.clone()));
        lr.set_frame_client(Box::new(client_b.clone()));
        lr.set_input_monitor(Box::new(FixedInputMonitor(false)));
    }

    let doc_a = engine
        .create_window(root_a, "https://a.test/", Instant::now())
        .expect("doc A");
    let doc_b = engine
        .create_window(root_b, "https://b.test/", Instant::now())
        .expect("doc B");
    let (id_a, id_b) = engine
        .dom_mut()
        .read(|cx| (cx.node_id(doc_a.get(cx.gc)), cx.node_id(doc_b.get(cx.gc))));

    engine
        .local_root(root_a)
        .unwrap()
        .set_layout(Box::new(FixedWidthLayout {
            document: id_a,
            width: 111.0,
            _root: doc_a.clone(),
        }));
    engine
        .local_root(root_b)
        .unwrap()
        .set_layout(Box::new(FixedWidthLayout {
            document: id_b,
            width: 222.0,
            _root: doc_b.clone(),
        }));

    for (root, url) in [(root_a, "https://a.test/"), (root_b, "https://b.test/")] {
        run_in(
            &mut engine,
            root,
            url,
            "var vis = 0; document.addEventListener('visibilitychange', () => vis++);
             const html = document.createElement('html');
             const body = document.createElement('body');
             const box = document.createElement('div');
             box.id = 'box';
             body.appendChild(box);
             html.appendChild(body);
             document.appendChild(html);",
        );
    }

    // Per-page visibility, focus, and session history are independent.
    engine.set_page_visible(page_a, false);
    engine.set_page_focused(page_a, true);
    engine.set_session_history(
        page_a,
        dom::SessionHistory {
            index: 2,
            length: 5,
        },
    );
    engine.set_session_history(
        page_b,
        dom::SessionHistory {
            index: 0,
            length: 1,
        },
    );

    assert_eq!(
        eval_str(
            &mut engine,
            root_a,
            "https://a.test/",
            "[document.visibilityState, vis, document.hasFocus(), history.length, navigator.scheduling.isInputPending()].join(',')"
        ),
        "hidden,1,true,5,true"
    );
    assert_eq!(
        eval_str(
            &mut engine,
            root_b,
            "https://b.test/",
            "[document.visibilityState, vis, document.hasFocus(), history.length, navigator.scheduling.isInputPending()].join(',')"
        ),
        "visible,0,false,1,false"
    );

    // Per-local-root layouts resolve by document through `Layouts`.
    assert_eq!(
        eval_str(
            &mut engine,
            root_a,
            "https://a.test/",
            "document.getElementById('box').getBoundingClientRect().width"
        ),
        "111"
    );
    assert_eq!(
        eval_str(
            &mut engine,
            root_b,
            "https://b.test/",
            "document.getElementById('box').getBoundingClientRect().width"
        ),
        "222"
    );

    // Child iframes stay scoped to their own local root & frame client.
    engine.local_root(root_a).unwrap().take_frames_changed();
    engine.local_root(root_b).unwrap().take_frames_changed();
    run_in(
        &mut engine,
        root_a,
        "https://a.test/",
        "document.body.appendChild(document.createElement('iframe'));",
    );
    assert!(engine.local_root(root_a).unwrap().take_frames_changed());
    assert!(!engine.local_root(root_b).unwrap().take_frames_changed());
    run_in(
        &mut engine,
        root_b,
        "https://b.test/",
        "document.body.appendChild(document.createElement('iframe'));",
    );
    assert!(engine.local_root(root_b).unwrap().take_frames_changed());

    let frames_a = engine.local_root(root_a).unwrap().frames_in_tree_order();
    let frames_b = engine.local_root(root_b).unwrap().frames_in_tree_order();
    assert_eq!(frames_a.len(), 2);
    assert_eq!(frames_b.len(), 2);
    let child_a = frames_a[1];
    let child_b = frames_b[1];
    assert_eq!(engine.local_root_of(child_a), Some(root_a));
    assert_eq!(engine.local_root_of(child_b), Some(root_b));
    assert_eq!(engine.page_of(child_a), Some(page_a));
    assert_eq!(engine.page_of(child_b), Some(page_b));
    assert_eq!(client_a.created.borrow().len(), 1);
    assert_eq!(client_a.created.borrow()[0].0, tok_a);
    assert_eq!(client_b.created.borrow().len(), 1);
    assert_eq!(client_b.created.borrow()[0].0, tok_b);

    // Script-created `<img>` / `<script>` flush to their own local root's sink;
    // `<link rel=stylesheet>` waits for `send_sheet_fetches`.
    run_in(
        &mut engine,
        root_a,
        "https://a.test/",
        "const img = document.createElement('img'); img.src = 'a.png'; document.body.appendChild(img);
         const s = document.createElement('script'); s.src = 'a.js'; document.body.appendChild(s);
         const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'a.css'; document.body.appendChild(l);",
    );
    run_in(
        &mut engine,
        root_b,
        "https://b.test/",
        "const img = document.createElement('img'); img.src = 'b.png'; document.body.appendChild(img);
         const s = document.createElement('script'); s.src = 'b.js'; document.body.appendChild(s);
         const l = document.createElement('link'); l.rel = 'stylesheet'; l.href = 'b.css'; document.body.appendChild(l);",
    );
    assert_eq!(
        *sink_a.images.borrow(),
        [(root_a, "https://a.test/a.png".to_owned())]
    );
    assert_eq!(
        *sink_b.images.borrow(),
        [(root_b, "https://b.test/b.png".to_owned())]
    );
    assert_eq!(
        *sink_a.scripts.borrow(),
        [(root_a, "https://a.test/a.js".to_owned())]
    );
    assert_eq!(
        *sink_b.scripts.borrow(),
        [(root_b, "https://b.test/b.js".to_owned())]
    );
    assert!(sink_a.sheets.borrow().is_empty() && sink_b.sheets.borrow().is_empty());

    // Queue pending image + script fetches directly in DOM (as style/parser do)
    // and verify draining `root_a` leaves `root_b`'s queued fetches untouched.
    sink_a.images.borrow_mut().clear();
    sink_b.images.borrow_mut().clear();
    sink_a.scripts.borrow_mut().clear();
    sink_b.scripts.borrow_mut().clear();
    engine.dom_mut().mutate(|cx| {
        let da = doc_a.get(cx.gc);
        let db = doc_b.get(cx.gc);
        cx.background_image("https://a.test/bg-a.png", id_a, None);
        cx.background_image("https://b.test/bg-b.png", id_b, None);
        let sa = cx.create_element(da, dom::QualName::html("script"));
        let sb = cx.create_element(db, dom::QualName::html("script"));
        cx.queue_script(
            sa,
            dom::ScriptRequest {
                url: "https://a.test/p-a.js".into(),
                cors: None,
                charset: None,
                referrer_policy: dom::ReferrerPolicy::Default,
                metadata: Default::default(),
                integrity: String::new(),
                module: None,
            },
            false,
        );
        cx.queue_script(
            sb,
            dom::ScriptRequest {
                url: "https://b.test/p-b.js".into(),
                cors: None,
                charset: None,
                referrer_policy: dom::ReferrerPolicy::Default,
                metadata: Default::default(),
                integrity: String::new(),
                module: None,
            },
            false,
        );
    });
    {
        let mut lr = engine.local_root(root_a).unwrap();
        lr.send_image_fetches();
        lr.send_script_fetches();
        lr.send_sheet_fetches();
    }
    assert_eq!(
        *sink_a.images.borrow(),
        [(root_a, "https://a.test/bg-a.png".to_owned())]
    );
    assert_eq!(
        *sink_a.scripts.borrow(),
        [(root_a, "https://a.test/p-a.js".to_owned())]
    );
    assert_eq!(
        *sink_a.sheets.borrow(),
        [(root_a, "https://a.test/a.css".to_owned())]
    );
    assert!(
        sink_b.images.borrow().is_empty()
            && sink_b.scripts.borrow().is_empty()
            && sink_b.sheets.borrow().is_empty(),
        "root A draining fetches must not touch root B's sink"
    );
    {
        let mut lr = engine.local_root(root_b).unwrap();
        lr.send_image_fetches();
        lr.send_script_fetches();
        lr.send_sheet_fetches();
    }
    assert_eq!(
        *sink_b.images.borrow(),
        [(root_b, "https://b.test/bg-b.png".to_owned())]
    );
    assert_eq!(
        *sink_b.scripts.borrow(),
        [(root_b, "https://b.test/p-b.js".to_owned())]
    );
    assert_eq!(
        *sink_b.sheets.borrow(),
        [(root_b, "https://b.test/b.css".to_owned())]
    );

    // Navigating root A clears ONLY root A's child iframes, not root B's.
    let _doc_a2 = engine
        .create_window(root_a, "https://a.test/two", Instant::now())
        .expect("doc A2");
    assert_eq!(engine.child_frames(root_a), []);
    assert_eq!(engine.child_frames(root_b), [child_b]);
    assert_eq!(client_a.detached.borrow().len(), 1);
    assert!(client_b.detached.borrow().is_empty());

    drop(_doc_a2);
    drop(doc_a);
    drop(doc_b);
    let _ = engine.destroy_local_root(root_a);
    let _ = engine.destroy_local_root(root_b);
    // A closed page is the DOM's no longer.
    let open = |engine: &mut V8Engine| {
        engine
            .dom_mut()
            .read(|cx| (cx.page(page_a.0).is_some(), cx.page(page_b.0).is_some()))
    };
    assert_eq!(open(&mut engine), (true, true));
    engine.close_page(page_a);
    assert_eq!(open(&mut engine), (false, true));
    engine.close_page(page_b);
    assert_eq!(open(&mut engine), (false, false));
}

#[test]
fn two_local_roots_on_one_page_share_page_level_state() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page_shared = engine.create_page();
    let page_other = engine.create_page();

    let tok_1 = dom_api::new_frame_token();
    let tok_2 = dom_api::new_frame_token();
    let tok_other = dom_api::new_frame_token();
    let root_1 = engine.create_local_root(page_shared, tok_1, DevToolsFrameToken(tok_1.0));
    let root_2 = engine.create_local_root(page_shared, tok_2, DevToolsFrameToken(tok_2.0));
    let root_other =
        engine.create_local_root(page_other, tok_other, DevToolsFrameToken(tok_other.0));

    let _d1 = engine
        .create_window(root_1, "https://a.test/top", Instant::now())
        .unwrap();
    let _d2 = engine
        .create_window(root_2, "https://a.test/sub", Instant::now())
        .unwrap();
    let _do = engine
        .create_window(root_other, "https://other.test/", Instant::now())
        .unwrap();

    engine.set_page_visible(page_shared, false);
    engine.set_page_focused(page_shared, true);
    engine.set_session_history(
        page_shared,
        dom::SessionHistory {
            index: 1,
            length: 4,
        },
    );
    engine.set_session_history(
        page_other,
        dom::SessionHistory {
            index: 0,
            length: 1,
        },
    );

    let read = |engine: &mut V8Engine, root: FrameId, url: &str| {
        eval_str(
            engine,
            root,
            url,
            "[document.visibilityState, document.hasFocus(), history.length].join(',')",
        )
    };
    assert_eq!(
        read(&mut engine, root_1, "https://a.test/top"),
        "hidden,true,4"
    );
    assert_eq!(
        read(&mut engine, root_2, "https://a.test/sub"),
        "hidden,true,4"
    );
    assert_eq!(
        read(&mut engine, root_other, "https://other.test/"),
        "visible,false,1"
    );

    drop(_d1);
    drop(_d2);
    drop(_do);
    let _ = engine.destroy_local_root(root_1);
    let _ = engine.destroy_local_root(root_2);
    let _ = engine.destroy_local_root(root_other);
    engine.close_page(page_shared);
    engine.close_page(page_other);
}

#[test]
fn devtools_context_groups_show_root_and_destroy_local_root_isolate_cleanly() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page_a = engine.create_page();
    let page_b = engine.create_page();
    let tok_a = dom_api::new_frame_token();
    let tok_b = dom_api::new_frame_token();
    let dt_a = DevToolsFrameToken(tok_a.0);
    let dt_b = DevToolsFrameToken(tok_b.0);
    let root_a = engine.create_local_root(page_a, tok_a, dt_a);
    let root_b = engine.create_local_root(page_b, tok_b, dt_b);

    let group_a = engine.local_root(root_a).unwrap().context_group().unwrap();
    let group_b = engine.local_root(root_b).unwrap().context_group().unwrap();
    assert_ne!(group_a, group_b);

    let msgs_a: Rc<RefCell<Vec<Value>>> = Rc::default();
    let msgs_b: Rc<RefCell<Vec<Value>>> = Rc::default();
    {
        let sink = msgs_a.clone();
        engine.local_root(root_a).unwrap().devtools_attach(
            "sa".into(),
            Box::new(move |msg, _| sink.borrow_mut().push(serde_json::from_str(&msg).unwrap())),
            None,
        );
    }
    {
        let sink = msgs_b.clone();
        engine.local_root(root_b).unwrap().devtools_attach(
            "sb".into(),
            Box::new(move |msg, _| sink.borrow_mut().push(serde_json::from_str(&msg).unwrap())),
            None,
        );
    }

    let doc_a = engine
        .create_window(root_a, "https://a.test/", Instant::now())
        .unwrap();
    let doc_b = engine
        .create_window(root_b, "https://b.test/", Instant::now())
        .unwrap();
    let (id_a, id_b) = engine
        .dom_mut()
        .read(|cx| (cx.node_id(doc_a.get(cx.gc)), cx.node_id(doc_b.get(cx.gc))));

    engine
        .local_root(root_a)
        .unwrap()
        .set_layout(Box::new(FixedWidthLayout {
            document: id_a,
            width: 111.0,
            _root: doc_a.clone(),
        }));
    engine
        .local_root(root_b)
        .unwrap()
        .set_layout(Box::new(FixedWidthLayout {
            document: id_b,
            width: 222.0,
            _root: doc_b.clone(),
        }));

    run_in(
        &mut engine,
        root_a,
        "https://a.test/",
        "globalThis.who = 'A';",
    );
    run_in(
        &mut engine,
        root_b,
        "https://b.test/",
        "globalThis.who = 'B';",
    );

    assert!(engine.dispatch_devtools_message(
        "sa",
        &json!({ "id": 1, "method": "Runtime.enable" }).to_string(),
    ));
    assert!(engine.dispatch_devtools_message(
        "sb",
        &json!({ "id": 1, "method": "Runtime.enable" }).to_string(),
    ));

    let created_frames = |msgs: &Rc<RefCell<Vec<Value>>>| -> Vec<String> {
        msgs.borrow()
            .iter()
            .filter(|m| m["method"] == "Runtime.executionContextCreated")
            .filter_map(|m| m["params"]["context"]["auxData"]["frameId"].as_str())
            .map(str::to_owned)
            .collect()
    };
    assert_eq!(created_frames(&msgs_a), [dt_a.to_string()]);
    assert_eq!(created_frames(&msgs_b), [dt_b.to_string()]);

    // Each session evaluates in its own local root's default context.
    assert!(
        engine.dispatch_devtools_message(
            "sa",
            &json!({ "id": 2, "method": "Runtime.evaluate", "params": { "expression": "who" } })
                .to_string(),
        )
    );
    assert!(
        engine.dispatch_devtools_message(
            "sb",
            &json!({ "id": 2, "method": "Runtime.evaluate", "params": { "expression": "who" } })
                .to_string(),
        )
    );
    let result_of = |msgs: &Rc<RefCell<Vec<Value>>>, id: u64| -> Option<String> {
        msgs.borrow()
            .iter()
            .find(|m| m["id"] == id)
            .and_then(|m| m["result"]["result"]["value"].as_str())
            .map(str::to_owned)
    };
    assert_eq!(result_of(&msgs_a, 2).as_deref(), Some("A"));
    assert_eq!(result_of(&msgs_b, 2).as_deref(), Some("B"));

    // `DevToolsPage::show_root` switches lent layouts and restores them cleanly.
    {
        let mut page = engine.local_root(root_a).unwrap().into_devtools_page();
        assert_eq!(page.root(), root_a);
        assert_eq!(
            page.dom_and_layout()
                .1
                .expect("layout A")
                .viewport()
                .size
                .width,
            111.0
        );
        page.show_root(root_b);
        assert_eq!(page.root(), root_b);
        assert_eq!(
            page.dom_and_layout()
                .1
                .expect("layout B")
                .viewport()
                .size
                .width,
            222.0
        );
        page.show_root(root_a);
        assert_eq!(page.root(), root_a);
        assert_eq!(
            page.dom_and_layout()
                .1
                .expect("layout A again")
                .viewport()
                .size
                .width,
            111.0
        );
    }
    // After `DevToolsPage` drops, both layouts are back in `Layouts`.
    assert_eq!(
        engine
            .local_root(root_a)
            .unwrap()
            .dom_and_layout()
            .1
            .expect("layout A restored")
            .viewport()
            .size
            .width,
        111.0
    );
    assert_eq!(
        engine
            .local_root(root_b)
            .unwrap()
            .dom_and_layout()
            .1
            .expect("layout B restored")
            .viewport()
            .size
            .width,
        222.0
    );

    // Destroying root A returns its layout and clears ONLY root A's context group.
    msgs_a.borrow_mut().clear();
    msgs_b.borrow_mut().clear();
    let taken_a = engine.destroy_local_root(root_a);
    assert!(taken_a.is_some());
    drop(taken_a);
    assert!(!engine.has_local_root(root_a));
    assert!(engine.has_local_root(root_b));
    assert_eq!(engine.frame_of_token(tok_a), None);
    assert_eq!(engine.frame_of_token(tok_b), Some(root_b));
    assert!(
        msgs_a
            .borrow()
            .iter()
            .any(|m| m["method"] == "Runtime.executionContextsCleared"),
        "session on destroyed local root hears executionContextsCleared"
    );
    assert!(
        !msgs_b
            .borrow()
            .iter()
            .any(|m| m["method"] == "Runtime.executionContextsCleared"),
        "session on surviving local root must not be cleared"
    );

    // Root B continues working for JS and DevTools after root A is destroyed.
    assert!(engine.dispatch_devtools_message(
        "sb",
        &json!({ "id": 3, "method": "Runtime.evaluate", "params": { "expression": "who + '!'" } })
            .to_string(),
    ));
    assert_eq!(result_of(&msgs_b, 3).as_deref(), Some("B!"));
    assert_eq!(eval_str(&mut engine, root_b, "https://b.test/", "who"), "B");

    drop(doc_a);
    drop(doc_b);
    let _ = engine.destroy_local_root(root_b);
    engine.close_page(page_a);
    engine.close_page(page_b);
}

/// A local root's number is its frame's in the DOM, there until the root
/// is destroyed: one that never had a document too.
#[test]
fn a_local_roots_frame_is_the_doms_until_it_is_destroyed() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let roots = [(); 2].map(|()| {
        let token = dom_api::new_frame_token();
        engine.create_local_root(page, token, DevToolsFrameToken(token.0))
    });
    let _document = engine
        .create_window(roots[0], "https://a.test/", std::time::Instant::now())
        .expect("a window");
    let attached = |engine: &mut V8Engine| {
        engine.dom_mut().read(|cx| {
            roots.map(|root| {
                cx.frame(root.0)
                    .map(|frame| cx.frame_page(frame).map(|page| cx.page_id(page)))
            })
        })
    };
    assert_eq!(attached(&mut engine), [Some(Some(page.0)); 2]);
    drop(engine.destroy_local_root(roots[1]));
    assert_eq!(attached(&mut engine), [Some(Some(page.0)), None]);
    drop(_document);
    drop(engine.destroy_local_root(roots[0]));
    assert_eq!(attached(&mut engine), [None, None]);
}
