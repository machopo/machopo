//! `RemoteFrame` proxies, in-place local <-> remote swaps, owner element
//! routing with `FrameToken::Remote`, and main-frame vs subframe local-root
//! separation in `V8Engine`.

use std::any::Any;
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use dom::NodeId;
use dom_api::{
    ChildNavigation, ClassicScript, DevToolsFrameToken, DocumentLifecycle, EngineSettings,
    FrameClient, FrameId, FrameLayout, FrameReplicationState, FrameToken, LocalFrameToken,
    NewWindow, NewWindowAsked, OpenedPage, RemoteFrameInit, RemoteFrameToken, SandboxFlags,
    ScriptEngine,
};
use dom_js::V8Engine;
use gfx::{ElementBox, PointF, RectF, SizeF, Viewport};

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

fn commit_html(engine: &mut V8Engine, frame: FrameId, url: &str) -> dom::NodeRoot {
    let doc = engine
        .create_window(frame, url, Instant::now())
        .expect("window created");
    engine.dom_mut().mutate(|cx| {
        let d = doc.get(cx.gc);
        let html = cx.create_element(d, dom::QualName::html("html"));
        let head = cx.create_element(d, dom::QualName::html("head"));
        let body = cx.create_element(d, dom::QualName::html("body"));
        cx.append_child(html, head).unwrap();
        cx.append_child(html, body).unwrap();
        cx.append_child(d, html).unwrap();
    });
    doc
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ClientEvent {
    Title(String),
    Created(LocalFrameToken),
    Policy(FrameToken, SandboxFlags),
    Detached(FrameToken),
    Navigate {
        frame: Option<LocalFrameToken>,
        top: bool,
        close: bool,
    },
    NavigateChild {
        frame: Option<FrameToken>,
        has_document: bool,
        nav: ChildNavigation,
    },
    Lifecycle {
        frame: DevToolsFrameToken,
        top: bool,
        event: DocumentLifecycle,
    },
}

#[derive(Clone, Default)]
struct RecordingClient {
    events: Rc<RefCell<Vec<ClientEvent>>>,
}

impl RecordingClient {
    fn take(&self) -> Vec<ClientEvent> {
        std::mem::take(&mut *self.events.borrow_mut())
    }
}

impl FrameClient for RecordingClient {
    fn title_changed(&mut self, title: &str) {
        self.events
            .borrow_mut()
            .push(ClientEvent::Title(title.to_owned()));
    }

    fn document_lifecycle(
        &mut self,
        frame: DevToolsFrameToken,
        top: bool,
        _: NodeId,
        _: Option<dom::DocumentLoader>,
        event: DocumentLifecycle,
    ) {
        self.events
            .borrow_mut()
            .push(ClientEvent::Lifecycle { frame, top, event });
    }

    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {
        self.events
            .borrow_mut()
            .push(ClientEvent::Created(made.frame));
    }

    fn child_document_created(&mut self, _: DevToolsFrameToken, _: NodeId) {}

    fn frame_policy_changed(
        &mut self,
        frame: FrameToken,
        sandbox: SandboxFlags,
        _container_policy: protocol::permissions_policy::WireContainerPolicy,
    ) {
        self.events
            .borrow_mut()
            .push(ClientEvent::Policy(frame, sandbox));
    }

    fn frame_detached(&mut self, frame: FrameToken) {
        self.events.borrow_mut().push(ClientEvent::Detached(frame));
    }

    fn navigate(&mut self, asked: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        self.events.borrow_mut().push(ClientEvent::Navigate {
            frame: asked.frame,
            top: asked.top,
            close: matches!(asked.navigation, dom::FrameNavigation::Close),
        });
        None
    }

    fn navigate_child(
        &mut self,
        asked: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        self.events.borrow_mut().push(ClientEvent::NavigateChild {
            frame: asked.frame,
            has_document: asked.document.is_some(),
            nav: asked.navigation.clone(),
        });
        Some(1)
    }

    fn create_new_window(&mut self, _: &NewWindowAsked<'_>) -> NewWindow {
        let local_token = dom_api::new_frame_token();
        let devtools_token = DevToolsFrameToken(local_token.0);
        NewWindow::Opened(Box::new(OpenedPage {
            local_token,
            devtools_token,
            hosts: dom_api::LocalRootHostBundle {
                frame_client: Some(Box::new(Self::default())),
                load_sink: Some(Box::new(NullLoadSink)),
                input_monitor: None,
            },
            initial_loader: Some(1),
            focused: true,
            hidden: false,
        }))
    }
}

struct NullLoadSink;
impl dom_api::LoadSink for NullLoadSink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn start_image_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn start_script_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &dom::ScriptRequest,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn start_sheet_fetch(
        &mut self,
        _: FrameId,
        _: NodeId,
        _: &str,
        _: Option<dom::ScriptCors>,
        _: Option<&str>,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, _: FrameId) {}
}

#[derive(Clone, Default)]
struct LayoutLog {
    created: Rc<RefCell<Vec<(FrameId, NodeId)>>>,
    removed: Rc<RefCell<Vec<FrameId>>>,
}

struct RecordingLayout {
    log: LayoutLog,
}

impl FrameLayout for RecordingLayout {
    fn shows(&mut self, _: NodeId) -> bool {
        true
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
    fn element_box(&self, _: NodeId) -> Option<ElementBox> {
        None
    }
    fn client_rects(&self, _: NodeId) -> Vec<RectF> {
        Vec::new()
    }
    fn viewport(&self) -> Viewport {
        Viewport {
            size: SizeF::new(800.0, 600.0),
            device_scale_factor: 1.0,
            scroll: PointF::new(0.0, 0.0),
            content_size: SizeF::new(800.0, 600.0),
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
    fn child_frame_created(
        &mut self,
        frame: FrameId,
        _: NodeId,
        owner: NodeId,
        _: dom::NodeRoot,
        _: NodeId,
    ) {
        self.log.created.borrow_mut().push((frame, owner));
    }
    fn child_frame_removed(&mut self, frame: FrameId) {
        self.log.removed.borrow_mut().push(frame);
    }
    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }
}

fn replication(name: &str, _host: &str, _sandbox: SandboxFlags) -> FrameReplicationState {
    FrameReplicationState {
        name: dom_api::bounded_frame_name(name),
        ..Default::default()
    }
}

/// What the browser told of proxy `token`, as the DOM has it: its window's
/// browsing context target name.
fn told(engine: &mut V8Engine, token: RemoteFrameToken) -> String {
    engine.dom_mut().read(|cx| {
        let frame = cx.frame_of_token(token.0, true).expect("the proxy's frame");
        let window = cx.frame_remote_window(frame).expect("its window");
        cx.remote_window_name(window)
    })
}

#[test]
fn create_update_crash_delete_and_close_page_for_remote_frames() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page_a = engine.create_page();
    let page_b = engine.create_page();
    let remote_a = RemoteFrameToken([0x11; 16]);
    let remote_b = RemoteFrameToken([0x22; 16]);
    let devtools_a = DevToolsFrameToken([0xA1; 16]);
    let devtools_b = DevToolsFrameToken([0xB2; 16]);

    engine.create_remote_frame(RemoteFrameInit {
        token: remote_a,
        devtools_token: devtools_a,
        page: page_a,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: replication("main-a", "a.test", SandboxFlags::NONE),
    });
    engine.create_remote_frame(RemoteFrameInit {
        token: remote_b,
        devtools_token: devtools_b,
        page: page_b,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: replication("main-b", "b.test", SandboxFlags::ORIGIN),
    });

    let info_a = engine.remote_frame_info(remote_a).expect("remote A exists");
    assert_eq!(info_a.token, remote_a);
    assert_eq!(info_a.devtools_token, devtools_a);
    assert_eq!(info_a.page, page_a);
    assert_eq!(info_a.parent, None);
    assert_eq!(info_a.owner, None);
    assert!(info_a.is_main_frame);
    assert!(!info_a.crashed);
    assert_eq!(told(&mut engine, remote_a), "main-a");
    assert_eq!(told(&mut engine, remote_b), "main-b");

    // Marking crashed sets crashed=true; updating replication clears it.
    assert!(engine.child_frame_crashed(remote_a));
    assert!(engine.remote_frame_info(remote_a).unwrap().crashed);
    assert!(!engine.child_frame_crashed(RemoteFrameToken([0xFF; 16])));

    let updated = replication("renamed-a", "a2.test", SandboxFlags::SCRIPTS);
    assert!(engine.update_replication_state(remote_a, updated.clone()));
    let info_a = engine.remote_frame_info(remote_a).unwrap();
    assert!(!info_a.crashed);
    assert_eq!(told(&mut engine, remote_a), "renamed-a");
    assert!(!engine.update_replication_state(RemoteFrameToken([0xFF; 16]), updated));

    // Closing page_a drops remote_a while leaving page_b's remote_b intact.
    engine.close_page(page_a);
    assert!(engine.remote_frame_info(remote_a).is_none());
    assert!(engine.remote_frame_info(remote_b).is_some());

    // Explicit delete removes remote_b once.
    assert!(engine.delete_remote_frame(remote_b));
    assert!(engine.remote_frame_info(remote_b).is_none());
    assert!(!engine.delete_remote_frame(remote_b));
}

#[test]
fn swap_local_to_remote_preserves_iframe_and_routes_owner_changes_with_remote_token() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let main_tok = dom_api::new_frame_token();
    let root = engine.create_local_root(page, main_tok, DevToolsFrameToken(main_tok.0));
    let client = RecordingClient::default();
    let layout_log = LayoutLog::default();
    {
        let mut lr = engine.local_root(root).unwrap();
        lr.bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
        lr.set_layout(Box::new(RecordingLayout {
            log: layout_log.clone(),
        }));
    }

    let url = "https://a.test/";
    let _doc = commit_html(&mut engine, root, url);
    run_in(
        &mut engine,
        root,
        url,
        "window.unloaded = false;
         window.mainUnloaded = false;
         window.addEventListener('unload', () => { window.mainUnloaded = true; });
         const f = document.createElement('iframe');
         f.id = 'f';
         f.name = 'sub';
         document.body.appendChild(f);",
    );

    let child_id = engine.child_frames(root)[0];
    let child_tok = engine.frame_token(child_id).unwrap();
    // Commit a non-initial document so its `unload` handler fires on swap.
    let _child_doc = commit_html(&mut engine, child_id, "https://a.test/local");
    run_in(
        &mut engine,
        child_id,
        "https://a.test/local",
        "window.addEventListener('unload', () => { parent.unloaded = true; });
         const made = document.createElement('div');
         made.id = 'marker';
         (document.body || document.documentElement).appendChild(made);
         parent.byName = function () { return marker.id; };",
    );
    let _ = client.take();
    layout_log.removed.borrow_mut().clear();

    // Swapping a local root itself is rejected before running its unload handlers.
    let remote = RemoteFrameToken([0x33; 16]);
    assert_eq!(
        engine.swap_local_to_remote(
            main_tok,
            remote,
            replication("root", "b.test", SandboxFlags::NONE)
        ),
        None
    );
    assert_eq!(
        eval_str(&mut engine, root, url, "window.mainUnloaded"),
        "false"
    );

    // Swap the child frame in place into `remote`.
    let swapped = engine.swap_local_to_remote(
        child_tok,
        remote,
        replication("sub", "b.test", SandboxFlags::POPUPS),
    );
    assert_eq!(swapped, Some(child_id));
    assert_eq!(told(&mut engine, remote), "sub");

    // Old document ran unload; browser was NOT told DidDetachFrame; layout removed child view.
    assert_eq!(eval_str(&mut engine, root, url, "window.unloaded"), "true");
    // A function of the document that left still finds its elements by
    // name: its realm's window's, not the proxy's that took its place.
    assert_eq!(
        eval_str(&mut engine, root, url, "window.byName()"),
        "marker"
    );
    assert!(
        client
            .take()
            .into_iter()
            .all(|e| !matches!(e, ClientEvent::Detached(_))),
        "SwapLocalToRemote must not send frame_detached"
    );
    assert_eq!(*layout_log.removed.borrow(), vec![child_id]);
    assert_eq!(engine.frame_of_token(child_tok), None);

    // Owner element stayed in the DOM, contentDocument is null, remote flag is set.
    assert_eq!(
        eval_str(
            &mut engine,
            root,
            url,
            "document.getElementById('f') !== null && document.getElementById('f').contentDocument === null"
        ),
        "true"
    );
    let info = engine.remote_frame_info(remote).expect("remote exists");
    let owner_id = info.owner.expect("attached to iframe owner");
    assert_eq!(info.parent, Some(FrameToken::Local(main_tok)));
    assert_eq!(engine.remote_frame_of_owner(owner_id), Some(remote));
    assert!(engine.dom_mut().read(|cx| {
        let node = cx.node_by_id(owner_id).unwrap();
        cx.is_remote_frame(node)
    }));

    // Setting src, srcdoc, sandbox on the remote <iframe> sends FrameToken::Remote.
    run_in(
        &mut engine,
        root,
        url,
        "{
           const el = document.getElementById('f');
           el.src = 'https://c.test/page';
           el.srcdoc = '<p>hi</p>';
           el.setAttribute('sandbox', 'allow-scripts');
         }",
    );
    let events = client.take();
    assert_eq!(
        events,
        vec![
            ClientEvent::NavigateChild {
                frame: Some(FrameToken::Remote(remote)),
                has_document: false,
                nav: ChildNavigation::Src("https://c.test/page".to_owned()),
            },
            ClientEvent::NavigateChild {
                frame: Some(FrameToken::Remote(remote)),
                has_document: false,
                nav: ChildNavigation::Srcdoc("<p>hi</p>".to_owned()),
            },
            ClientEvent::Policy(
                FrameToken::Remote(remote),
                SandboxFlags::from_bits(
                    SandboxFlags::ALL.bits()
                        & !(SandboxFlags::SCRIPTS.bits() | SandboxFlags::AUTOMATIC_FEATURES.bits()),
                ),
            ),
        ]
    );

    // Removing the remote <iframe> sends frame_detached(Remote) and drops the proxy.
    run_in(
        &mut engine,
        root,
        url,
        "document.getElementById('f').remove();",
    );
    assert_eq!(
        client.take(),
        vec![ClientEvent::Detached(FrameToken::Remote(remote))]
    );
    assert!(engine.remote_frame_info(remote).is_none());
    assert!(engine.remote_frame_of_owner(owner_id).is_none());
}

#[test]
fn swap_remote_to_local_restores_local_child_in_place_without_create_notification() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let main_tok = dom_api::new_frame_token();
    let root = engine.create_local_root(page, main_tok, DevToolsFrameToken(main_tok.0));
    let client = RecordingClient::default();
    let layout_log = LayoutLog::default();
    {
        let mut lr = engine.local_root(root).unwrap();
        lr.bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
        lr.set_layout(Box::new(RecordingLayout {
            log: layout_log.clone(),
        }));
    }

    let url = "https://a.test/";
    let _doc = commit_html(&mut engine, root, url);
    run_in(
        &mut engine,
        root,
        url,
        "const f = document.createElement('iframe');
         f.id = 'f';
         document.body.appendChild(f);",
    );
    let child_id = engine.child_frames(root)[0];
    let child_tok = engine.frame_token(child_id).unwrap();
    let remote = RemoteFrameToken([0x44; 16]);
    assert_eq!(
        engine.swap_local_to_remote(
            child_tok,
            remote,
            replication("replicated-sub", "b.test", SandboxFlags::NONE)
        ),
        Some(child_id)
    );
    let owner_id = engine.remote_frame_info(remote).unwrap().owner.unwrap();
    let _ = client.take();
    layout_log.created.borrow_mut().clear();

    // Swap back to a fresh local child with browser-assigned token & sandbox.
    let new_local = dom_api::new_frame_token();
    let new_devtools = DevToolsFrameToken(new_local.0);
    let restored = engine
        .swap_remote_to_local(remote, new_local, new_devtools, SandboxFlags::FORMS)
        .expect("restored local child");

    assert!(
        client
            .take()
            .into_iter()
            .all(|e| !matches!(e, ClientEvent::Created(_))),
        "SwapRemoteToLocal must not send child_frame_created"
    );
    assert_eq!(*layout_log.created.borrow(), vec![(restored, owner_id)]);
    assert!(engine.remote_frame_info(remote).is_none());
    assert_eq!(engine.frame_of_token(new_local), Some(restored));
    assert!(engine.dom_mut().read(|cx| {
        let node = cx.node_by_id(owner_id).unwrap();
        !cx.is_remote_frame(node) && cx.content_document(node).is_some()
    }));

    // The restored initial about:blank carries the replicated name and sandbox.
    assert_eq!(
        eval_str(
            &mut engine,
            root,
            url,
            "document.getElementById('f').contentWindow.name"
        ),
        "replicated-sub"
    );
    assert!(engine.dom_mut().read(|cx| {
        let doc = cx
            .content_document(cx.node_by_id(owner_id).unwrap())
            .unwrap();
        dom_api::document_sandbox(cx, doc).contains(SandboxFlags::FORMS)
    }));

    // Committing a new document into the restored local child preserves `window.name`
    // and applies the new sandbox flags.
    let restored_doc = engine
        .create_sandboxed_window(
            restored,
            "https://a.test/back",
            Instant::now(),
            SandboxFlags::FORMS | SandboxFlags::ORIGIN,
            false,
            true,
            true,
            None,
        )
        .expect("commit in restored local child");
    assert!(engine.dom_mut().read(|cx| {
        let doc = restored_doc.get(cx.gc);
        let win = cx.window_of(doc).unwrap();
        dom_api::document_sandbox(cx, doc).contains(SandboxFlags::FORMS | SandboxFlags::ORIGIN)
            && cx.window_name(win) == "replicated-sub"
    }));
}

/// A remote child frame made local again has an initial `about:blank`
/// with its parent's cross-origin isolated capability, and
/// `SharedArrayBuffer` with it alone.
#[test]
fn a_child_made_local_again_has_its_parents_capability() {
    for isolated in [true, false] {
        let mut engine = V8Engine::new(EngineSettings { web_tests: true });
        let page = engine.create_page();
        let main_tok = dom_api::new_frame_token();
        let root = engine.create_local_root(page, main_tok, DevToolsFrameToken(main_tok.0));
        engine
            .local_root(root)
            .unwrap()
            .bind_hosts(dom_api::LocalRootHostBundle {
                frame_client: Some(Box::new(RecordingClient::default())),
                ..Default::default()
            });
        let url = "https://a.test/";
        engine
            .create_sandboxed_window(
                root,
                url,
                Instant::now(),
                SandboxFlags::NONE,
                isolated,
                dom_api::is_url_potentially_trustworthy(url),
                true,
                None,
            )
            .expect("the parent's window");
        run_in(
            &mut engine,
            root,
            url,
            "document.appendChild(document.createElement('html'))
                 .appendChild(document.createElement('body'))
                 .appendChild(document.createElement('iframe')).id = 'f';",
        );
        let child = engine.child_frames(root)[0];
        let child_token = engine.frame_token(child).unwrap();
        let remote = RemoteFrameToken([0x45; 16]);
        engine
            .swap_local_to_remote(
                child_token,
                remote,
                replication("", "b.test", SandboxFlags::NONE),
            )
            .expect("made remote");
        let local = dom_api::new_frame_token();
        engine
            .swap_remote_to_local(
                remote,
                local,
                DevToolsFrameToken(local.0),
                SandboxFlags::NONE,
            )
            .expect("made local again");
        let told = eval_str(
            &mut engine,
            root,
            url,
            "(() => { const w = document.getElementById('f').contentWindow; \
             return [w.crossOriginIsolated, typeof w.SharedArrayBuffer].join('|'); })()",
        );
        let expected = if isolated {
            "true|function"
        } else {
            "false|undefined"
        };
        assert_eq!(told, expected);
    }
}

#[test]
fn parent_navigation_detaches_remote_children_and_delete_remote_frame_stays_quiet() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let main_tok = dom_api::new_frame_token();
    let root = engine.create_local_root(page, main_tok, DevToolsFrameToken(main_tok.0));
    let client = RecordingClient::default();
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });

    let url = "https://a.test/";
    let _ = commit_html(&mut engine, root, url);
    run_in(
        &mut engine,
        root,
        url,
        "const f1 = document.createElement('iframe');
         const f2 = document.createElement('iframe');
         document.body.append(f1, f2);",
    );
    let children = engine.child_frames(root);
    assert_eq!(children.len(), 2);
    let tok1 = engine.frame_token(children[0]).unwrap();
    let tok2 = engine.frame_token(children[1]).unwrap();
    let remote1 = RemoteFrameToken([0x51; 16]);
    let remote2 = RemoteFrameToken([0x52; 16]);
    engine.swap_local_to_remote(
        tok1,
        remote1,
        replication("r1", "b.test", SandboxFlags::NONE),
    );
    engine.swap_local_to_remote(
        tok2,
        remote2,
        replication("r2", "c.test", SandboxFlags::NONE),
    );
    let owner1 = engine.remote_frame_info(remote1).unwrap().owner.unwrap();
    let _ = client.take();

    // Browser-driven DeleteRemoteFrame clears the remote flag without DidDetachFrame.
    assert!(engine.delete_remote_frame(remote1));
    assert!(client.take().is_empty());
    assert!(
        engine
            .dom_mut()
            .read(|cx| !cx.is_remote_frame(cx.node_by_id(owner1).unwrap()))
    );

    // Navigating the parent detaches remaining direct remote child remote2.
    let _ = engine
        .create_window(root, "https://a.test/next", Instant::now())
        .unwrap();
    assert_eq!(
        client.take(),
        vec![ClientEvent::Detached(FrameToken::Remote(remote2))]
    );
    assert!(engine.remote_frame_info(remote2).is_none());
}

#[test]
fn subframe_local_root_is_distinct_from_main_frame() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let main_tok = dom_api::new_frame_token();
    let main_devtools = DevToolsFrameToken(main_tok.0);
    let main_root = engine.create_local_root(page, main_tok, main_devtools);

    let sub_tok = dom_api::new_frame_token();
    let sub_devtools = DevToolsFrameToken(sub_tok.0);
    let sub_root = engine.create_local_root(page, sub_tok, sub_devtools);
    let parent_proxy = RemoteFrameToken([0x66; 16]);
    engine.create_remote_frame(RemoteFrameInit {
        token: parent_proxy,
        devtools_token: DevToolsFrameToken([0x67; 16]),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: false,
        replication: replication("", "a.test", SandboxFlags::NONE),
    });
    engine.configure_local_root(
        sub_root,
        false,
        Some(parent_proxy),
        replication("oopif-sub", "b.test", SandboxFlags::NONE),
        None,
    );

    assert!(engine.is_main_frame_root(main_root));
    assert!(!engine.is_main_frame_root(sub_root));

    let main_client = RecordingClient::default();
    let sub_client = RecordingClient::default();
    engine
        .local_root(main_root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(main_client.clone())),
            ..Default::default()
        });
    engine
        .local_root(sub_root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(sub_client.clone())),
            ..Default::default()
        });

    let main_url = "https://a.test/";
    let sub_url = "https://b.test/frame";
    let main_doc = commit_html(&mut engine, main_root, main_url);
    let sub_doc = commit_html(&mut engine, sub_root, sub_url);

    // Initial replication.name seeds window.name on subframe local root's first commit.
    assert_eq!(
        eval_str(&mut engine, sub_root, sub_url, "window.name"),
        "oopif-sub"
    );

    // Setting document.title in main_root reports title_changed; sub_root must NOT.
    run_in(
        &mut engine,
        main_root,
        main_url,
        "document.title = 'Main Title';",
    );
    run_in(
        &mut engine,
        sub_root,
        sub_url,
        "document.title = 'Sub Title';",
    );
    engine.local_root(main_root).unwrap().tell_title();
    engine.local_root(sub_root).unwrap().tell_title();
    assert_eq!(
        main_client.take(),
        vec![ClientEvent::Title("Main Title".to_owned())]
    );
    assert!(
        sub_client.take().is_empty(),
        "subframe local root must not report tab title changes"
    );

    // `related_top_documents` excludes subframe local roots: open a popup in
    // `main_root`'s related-page group (a distinct `PageId`), then call
    // `window.open("", "oopif-sub")` FROM THE POPUP (while `sub_root` is still
    // open and not closing) so `related_top_documents` inspects `page`'s local
    // roots. It must NOT match `sub_root` as an existing top-level browsing
    // context, so a fresh 4th local root is opened.
    engine.dom_mut().mutate(|cx| {
        let win = cx.window_of(main_doc.get(cx.gc)).unwrap();
        cx.notify_activation(win);
    });
    run_in(
        &mut engine,
        main_root,
        main_url,
        "window.__popup = window.open('', 'popup-win');",
    );
    let popup_root = engine
        .all_frames()
        .into_iter()
        .find(|&f| f != main_root && f != sub_root)
        .expect("opened popup local root");
    let popup_doc = engine.local_root(popup_root).unwrap().document().unwrap();
    engine.dom_mut().mutate(|cx| {
        let win = cx.window_of(popup_doc.get(cx.gc)).unwrap();
        cx.notify_activation(win);
    });
    let frames_before = engine.all_frames().len();
    run_in(
        &mut engine,
        popup_root,
        main_url,
        "window.__second = window.open('', 'oopif-sub');",
    );
    assert_eq!(engine.all_frames().len(), frames_before + 1);
    assert_eq!(
        eval_str(
            &mut engine,
            popup_root,
            main_url,
            "window.__second !== null && window.__second.location.href === 'about:blank'"
        ),
        "true"
    );

    // window.close() in sub_root must pass top: false (even if marked opened_by_script).
    engine.dom_mut().mutate(|cx| {
        let win = cx.window_of(sub_doc.get(cx.gc)).unwrap();
        cx.set_window_opened_by_script(win, true);
    });
    run_in(&mut engine, sub_root, sub_url, "window.close();");
    assert_eq!(
        eval_str(&mut engine, sub_root, sub_url, "window.closed"),
        "false",
        "subframe local root under a remote parent must never close itself"
    );
    let sub_events = sub_client.take();
    assert!(
        sub_events.iter().all(|e| match e {
            ClientEvent::Navigate { top, .. } => !*top,
            _ => true,
        }),
        "subframe local root must never emit a top-level Close navigation: {sub_events:?}"
    );

    // Lifecycle events pass top: true for main_root and top: false for sub_root.
    engine.tell_lifecycle(main_root, DocumentLifecycle::DomContentLoaded);
    engine.tell_lifecycle(main_root, DocumentLifecycle::Load);
    engine.tell_lifecycle(sub_root, DocumentLifecycle::DomContentLoaded);
    engine.tell_lifecycle(sub_root, DocumentLifecycle::Load);
    let main_lc: Vec<_> = main_client
        .take()
        .into_iter()
        .filter_map(|e| match e {
            ClientEvent::Lifecycle { top, event, .. } => Some((top, event)),
            _ => None,
        })
        .collect();
    let sub_lc: Vec<_> = sub_client
        .take()
        .into_iter()
        .filter_map(|e| match e {
            ClientEvent::Lifecycle { top, event, .. } => Some((top, event)),
            _ => None,
        })
        .collect();
    assert_eq!(
        main_lc,
        vec![
            (true, DocumentLifecycle::DomContentLoaded),
            (true, DocumentLifecycle::Load),
        ]
    );
    assert_eq!(
        sub_lc,
        vec![
            (false, DocumentLifecycle::DomContentLoaded),
            (false, DocumentLifecycle::Load),
        ]
    );
}

#[test]
fn remote_frame_surface_id_updates_and_clears_on_crash() {
    let mut engine = V8Engine::new(EngineSettings::default());
    let page = engine.create_page();
    let main_tok = dom_api::new_frame_token();
    let root = engine.create_local_root(page, main_tok, DevToolsFrameToken(main_tok.0));
    let client = RecordingClient::default();
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
    let url = "https://a.test/";
    let _doc = commit_html(&mut engine, root, url);
    run_in(
        &mut engine,
        root,
        url,
        "const f = document.createElement('iframe'); f.id = 'f'; document.body.appendChild(f);",
    );
    let children = engine.child_frames(root);
    assert_eq!(children.len(), 1);
    let child_token = engine.frame_token(children[0]).unwrap();
    let owner = engine
        .frame_parent(children[0])
        .map(|(_, owner)| engine.dom_mut().read(|cx| cx.node_id(owner.get(cx.gc))))
        .unwrap();

    let remote = RemoteFrameToken([0x42; 16]);
    assert!(
        engine
            .swap_local_to_remote(child_token, remote, FrameReplicationState::default())
            .is_some()
    );
    assert_eq!(
        engine.remote_frames_of_local_root(root),
        vec![dom_api::RemoteFrameAttachment {
            token: remote,
            owner,
            surface_id: None,
            crashed: false,
        }]
    );

    let surface_a = dom_api::SurfaceId {
        frame_sink_id: protocol::viz::FrameSinkId {
            client_id: 7,
            sink_id: 2,
        },
        local_surface_id: protocol::viz::LocalSurfaceId {
            parent_sequence_number: 1,
            child_sequence_number: 0,
            embed_token: protocol::viz::EmbedToken([0xAA; 16]),
        },
    };
    assert!(engine.set_remote_frame_surface(remote, Some(surface_a)));
    assert_eq!(
        engine.remote_frame_info(remote).unwrap().surface_id,
        Some(surface_a)
    );
    assert_eq!(
        engine.remote_frames_of_local_root(root),
        vec![dom_api::RemoteFrameAttachment {
            token: remote,
            owner,
            surface_id: Some(surface_a),
            crashed: false,
        }]
    );

    // Crashing clears the bound surface and marks crashed = true.
    assert!(engine.child_frame_crashed(remote));
    assert_eq!(
        engine.remote_frames_of_local_root(root),
        vec![dom_api::RemoteFrameAttachment {
            token: remote,
            owner,
            surface_id: None,
            crashed: true,
        }]
    );

    // Binding a fresh surface after recovery clears crashed = false.
    let surface_b = dom_api::SurfaceId {
        frame_sink_id: protocol::viz::FrameSinkId {
            client_id: 8,
            sink_id: 1,
        },
        local_surface_id: protocol::viz::LocalSurfaceId {
            parent_sequence_number: 1,
            child_sequence_number: 0,
            embed_token: protocol::viz::EmbedToken([0xBB; 16]),
        },
    };
    assert!(engine.set_remote_frame_surface(remote, Some(surface_b)));
    assert_eq!(
        engine.remote_frames_of_local_root(root),
        vec![dom_api::RemoteFrameAttachment {
            token: remote,
            owner,
            surface_id: Some(surface_b),
            crashed: false,
        }]
    );
    assert!(!engine.set_remote_frame_surface(RemoteFrameToken([0xEE; 16]), Some(surface_b)));
}

fn proxy(
    page: dom_api::PageId,
    token: RemoteFrameToken,
    parent: Option<RemoteFrameToken>,
    is_main_frame: bool,
) -> RemoteFrameInit {
    RemoteFrameInit {
        token,
        devtools_token: DevToolsFrameToken(token.0),
        page,
        parent: parent.map(FrameToken::Remote),
        previous_sibling: None,
        is_main_frame,
        replication: replication("", "a.test", SandboxFlags::NONE),
    }
}

/// A proxy the browser tells of again takes what it says now, and is no
/// longer crashed.
#[test]
fn a_proxy_told_of_again_takes_what_the_browser_says_now() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let token = RemoteFrameToken([0x41; 16]);
    engine.create_remote_frame(proxy(page, token, None, true));
    assert!(engine.child_frame_crashed(token));

    let mut again = proxy(page, token, None, true);
    again.devtools_token = DevToolsFrameToken([0x42; 16]);
    again.replication = replication("again", "b.test", SandboxFlags::SCRIPTS);
    engine.create_remote_frame(again);
    let info = engine.remote_frame_info(token).unwrap();
    assert_eq!(info.devtools_token, DevToolsFrameToken([0x42; 16]));
    assert!(!info.crashed);
    assert_eq!(told(&mut engine, token), "again");
}

/// A page has one main frame: its first local root until the browser says
/// which is.
#[test]
fn a_pages_first_local_root_is_its_main_frame_until_told_otherwise() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let root = |engine: &mut V8Engine| {
        let token = dom_api::new_frame_token();
        engine.create_local_root(page, token, DevToolsFrameToken(token.0))
    };
    let first = root(&mut engine);
    assert!(engine.is_main_frame_root(first));
    let second = root(&mut engine);
    assert!(engine.is_main_frame_root(first));
    assert!(!engine.is_main_frame_root(second));

    // Told it is a subframe's: the page has no main frame here.
    let about = replication("", "a.test", SandboxFlags::NONE);
    engine.configure_local_root(first, false, None, about.clone(), None);
    assert!(!engine.is_main_frame_root(first));
    assert!(!engine.is_main_frame_root(second));
    // Told again of one that is not: the other stays what it is.
    engine.configure_local_root(second, true, None, about.clone(), None);
    engine.configure_local_root(first, false, None, about, None);
    assert!(engine.is_main_frame_root(second));
    assert!(!engine.is_main_frame_root(first));
}

/// A local root that takes the place of the proxy that is its page's main
/// frame is the main frame from when the browser says so; the proxy is the
/// page's until the first document commits.
#[test]
fn a_local_root_in_the_main_proxys_place_is_the_main_frame() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let main = RemoteFrameToken([0x31; 16]);
    let child = RemoteFrameToken([0x32; 16]);
    engine.create_remote_frame(proxy(page, main, None, true));
    engine.create_remote_frame(proxy(page, child, Some(main), false));
    assert!(engine.remote_frame_info(main).unwrap().is_main_frame);
    assert!(!engine.remote_frame_info(child).unwrap().is_main_frame);

    let about = replication("", "b.test", SandboxFlags::NONE);
    // In a child's place: not the main frame.
    let token = dom_api::new_frame_token();
    let inner = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    assert!(!engine.is_main_frame_root(inner));
    engine.configure_local_root(inner, false, Some(main), about.clone(), Some(child));
    assert!(!engine.is_main_frame_root(inner));

    // In the main frame's.
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(root, true, None, about, Some(main));
    assert!(engine.is_main_frame_root(root));
    assert!(engine.remote_frame_info(main).unwrap().is_main_frame);

    engine
        .create_window(root, "https://b.test/", Instant::now())
        .expect("a window");
    assert!(engine.is_main_frame_root(root));
    assert!(!engine.is_main_frame_root(inner));
    // The proxy went, with the one below it (the document that was's).
    assert!(engine.remote_frame_info(main).is_none());
    assert!(engine.remote_frame_info(child).is_none());
    assert!(!engine.delete_remote_frame(child));

    // Its document goes to another process again: the proxy is the main
    // frame.
    let back = RemoteFrameToken([0x33; 16]);
    let mut init = proxy(page, back, None, true);
    init.replication.name = dom_api::bounded_frame_name("returned");
    engine
        .local_root(root)
        .unwrap()
        .set_layout(Box::new(RecordingLayout {
            log: LayoutLog::default(),
        }));
    // Its layout is the caller's from then.
    assert!(engine.swap_local_root_to_remote(root, init).is_some());
    assert!(!engine.is_main_frame_root(root));
    assert!(engine.remote_frame_info(back).unwrap().is_main_frame);
    assert_eq!(told(&mut engine, back), "returned");
}

/// Where a proxy is comes from the tree: its page, its parent, and that it
/// goes with the proxy it is below.
#[test]
fn a_proxy_goes_with_the_proxies_below_it() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let other = engine.create_page();
    let [main, child, grandchild, second, elsewhere] =
        [0x41, 0x42, 0x43, 0x44, 0x45].map(|byte| RemoteFrameToken([byte; 16]));
    engine.create_remote_frame(proxy(page, main, None, true));
    engine.create_remote_frame(proxy(page, child, Some(main), false));
    engine.create_remote_frame(proxy(page, grandchild, Some(child), false));
    engine.create_remote_frame(proxy(page, second, Some(main), false));
    engine.create_remote_frame(proxy(other, elsewhere, None, false));

    let info = engine.remote_frame_info(grandchild).unwrap();
    assert_eq!(info.page, page);
    assert_eq!(info.parent, Some(FrameToken::Remote(child)));
    assert_eq!(info.owner, None);
    assert!(!info.is_main_frame);
    assert_eq!(engine.remote_frame_info(main).unwrap().parent, None);
    assert_eq!(engine.remote_frame_info(elsewhere).unwrap().page, other);
    assert!(!engine.remote_frame_info(elsewhere).unwrap().is_main_frame);

    // Told of again as the main frame: its page's now.
    engine.create_remote_frame(proxy(other, elsewhere, None, true));
    assert!(engine.remote_frame_info(elsewhere).unwrap().is_main_frame);

    // One deleted takes what is below it, nothing else.
    assert!(engine.delete_remote_frame(child));
    assert!(engine.remote_frame_info(child).is_none());
    assert!(engine.remote_frame_info(grandchild).is_none());
    assert!(!engine.delete_remote_frame(grandchild));
    assert!(engine.remote_frame_info(second).is_some());

    // A page closed takes its proxies, at any depth, and no other page's.
    engine.close_page(page);
    assert!(engine.remote_frame_info(main).is_none());
    assert!(engine.remote_frame_info(second).is_none());
    assert!(engine.remote_frame_info(elsewhere).is_some());
}

/// A local root's records go with it: its child frames' and its proxies',
/// at any depth. Its client hears of the frames that were its document's
/// only as it navigates: the browser takes what is below each with it.
#[test]
fn a_local_roots_frames_and_proxies_go_with_it() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    let client = RecordingClient::default();
    engine
        .local_root(root)
        .unwrap()
        .bind_hosts(dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(client.clone())),
            ..Default::default()
        });
    let url = "https://a.test/";
    let [direct, nested] = [0x61, 0x62].map(|byte| RemoteFrameToken([byte; 16]));
    // A child frame with a proxy in its document, and a proxy of its own.
    let fill = |engine: &mut V8Engine| {
        run_in(
            engine,
            root,
            url,
            "const f1 = document.createElement('iframe');
             const f2 = document.createElement('iframe');
             document.body.append(f1, f2);
             f1.contentDocument.body.append(f1.contentDocument.createElement('iframe'));",
        );
        let children = engine.child_frames(root);
        let inner = engine.child_frames(children[0]);
        let about = replication("", "b.test", SandboxFlags::NONE);
        let within = engine.frame_token(inner[0]).unwrap();
        engine.swap_local_to_remote(within, nested, about.clone());
        let second = engine.frame_token(children[1]).unwrap();
        engine.swap_local_to_remote(second, direct, about);
        (children[0], engine.frame_token(children[0]).unwrap())
    };

    let _ = commit_html(&mut engine, root, url);
    let (child, child_token) = fill(&mut engine);
    let _ = client.take();
    let _ = engine
        .create_window(root, "https://a.test/next", Instant::now())
        .unwrap();
    assert_eq!(
        client.take(),
        vec![
            ClientEvent::Detached(FrameToken::Local(child_token)),
            ClientEvent::Detached(FrameToken::Remote(direct)),
        ]
    );
    assert_eq!(engine.all_frames(), [root]);
    assert!(!engine.all_frames().contains(&child));
    assert!(!engine.delete_remote_frame(direct));
    assert!(!engine.delete_remote_frame(nested));

    // Destroyed with the same in it.
    let _ = commit_html(&mut engine, root, url);
    fill(&mut engine);
    assert_eq!(engine.all_frames().len(), 2);
    drop(engine.destroy_local_root(root));
    assert!(engine.all_frames().is_empty());
    assert!(!engine.delete_remote_frame(direct));
    assert!(!engine.delete_remote_frame(nested));
}

/// The name the browser told of a local root is its first document's
/// window's; a later document's window has the name the one before had.
#[test]
fn a_local_roots_replicated_name_is_its_first_windows_only() {
    let mut engine = V8Engine::new(EngineSettings { web_tests: true });
    let page = engine.create_page();
    let token = dom_api::new_frame_token();
    let root = engine.create_local_root(page, token, DevToolsFrameToken(token.0));
    engine.configure_local_root(
        root,
        true,
        None,
        replication("told", "a.test", SandboxFlags::NONE),
        None,
    );
    let name = |engine: &mut V8Engine, document: &dom::NodeRoot| {
        engine
            .dom_mut()
            .read(|cx| cx.window_name(cx.window_of(document.get(cx.gc)).unwrap()))
    };
    let first = engine
        .create_window(root, "https://a.test/", Instant::now())
        .expect("a window");
    assert_eq!(name(&mut engine, &first), "told");
    engine.dom_mut().mutate(|cx| {
        cx.set_window_name(
            cx.window_of(first.get(cx.gc)).unwrap(),
            "changed".to_owned(),
        );
    });
    let second = engine
        .create_window(root, "https://a.test/next", Instant::now())
        .expect("a window");
    assert_eq!(name(&mut engine, &second), "changed");
}
