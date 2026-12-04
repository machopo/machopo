//! A wasm document's `<iframe>`s: each has a frame of its own and an
//! initial `about:blank`, as a JS document's has; the browser hears of
//! the frame and of where its iframe sends it, the engine swaps it for a
//! proxy when its document is another process's and back, and it goes
//! with its iframe or with the document its iframe is in. (No document
//! is loaded in one here: that is the renderer's.)

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use dom::{NodeId, NodeRoot, QualName};
use dom_api::{EngineSettings, FrameId, FrameToken, LocalFrameToken, ScriptEngine};
use dom_wasm::WasmEngine;

const REMOTE: dom_api::RemoteFrameToken = dom_api::RemoteFrameToken([0xB1; 16]);

/// What the frame client and the layout were told, in order.
#[derive(Debug, Clone, PartialEq)]
enum Told {
    /// A child frame, of this parent, with its iframe's name.
    Made(LocalFrameToken, LocalFrameToken, String),
    Detached(FrameToken),
    /// A frame, whether it shows its initial document, sent to this.
    Navigate(Option<FrameToken>, bool, String),
    /// A child frame's view: in this document, at this iframe, of this
    /// document.
    View(FrameId, NodeId, NodeId, NodeId),
    NoView(FrameId),
    /// A key scrolled, from this node out.
    Scrolled(NodeId),
}

type Log = Rc<RefCell<Vec<Told>>>;

struct Client(Log);

impl dom_api::FrameClient for Client {
    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _: &dom::Dom) {
        assert!(
            !made.created_by_script,
            "the steps run after a guest's turn"
        );
        self.0
            .borrow_mut()
            .push(Told::Made(made.parent, made.frame, made.name.to_owned()));
    }

    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: NodeId) {}

    fn frame_detached(&mut self, frame: FrameToken) {
        self.0.borrow_mut().push(Told::Detached(frame));
    }

    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &dom::Dom) -> Option<u64> {
        None
    }

    fn navigate_child(
        &mut self,
        asked: &dom_api::ChildNavigationAsked<'_>,
        _: &dom::Dom,
    ) -> Option<u64> {
        self.0.borrow_mut().push(Told::Navigate(
            asked.frame,
            asked.initial,
            format!("{:?}", asked.navigation),
        ));
        None
    }
}

/// A layout that gives every element a box (so that each can be focused)
/// and keeps the child frames' views it was told of.
struct Views(Log);

impl dom_api::FrameLayout for Views {
    fn shows(&mut self, _: NodeId) -> bool {
        true
    }
    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}
    fn element_box(&self, _: NodeId) -> Option<gfx::ElementBox> {
        let rect = gfx::RectF::new(0.0, 0.0, 10.0, 10.0);
        Some(gfx::ElementBox {
            border_box: rect,
            start: gfx::PointF::new(0.0, 0.0),
            block: None,
        })
    }
    fn client_rects(&self, _: NodeId) -> Vec<gfx::RectF> {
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
    fn element_at(&mut self, _: gfx::PointF) -> Option<NodeId> {
        None
    }
    fn elements_at(&mut self, _: gfx::PointF) -> Vec<NodeId> {
        Vec::new()
    }
    fn child_frame_created(
        &mut self,
        frame: FrameId,
        parent: NodeId,
        owner: NodeId,
        _: NodeRoot,
        document: NodeId,
    ) {
        self.0
            .borrow_mut()
            .push(Told::View(frame, parent, owner, document));
    }
    fn child_frame_removed(&mut self, frame: FrameId) {
        self.0.borrow_mut().push(Told::NoView(frame));
    }
    /// Whatever the chain starts at moves.
    fn keyboard_scroll(&mut self, chain: &[NodeId], _: &str, _: bool) -> bool {
        self.0.borrow_mut().push(Told::Scrolled(chain[0]));
        true
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn told(name: &str) -> dom_api::FrameReplicationState {
    dom_api::FrameReplicationState {
        name: name.to_owned(),
        origin: dom_api::ReplicatedOrigin::Tuple {
            scheme: "https".to_owned(),
            host: "b.test".to_owned(),
            port: 443,
        },
        sandbox: dom_api::SandboxFlags::NONE,
    }
}

/// An engine whose one local root, a page's main frame, shows a wasm
/// document with a `<body>`; its frame client and its layout tell `log`.
struct Framed {
    // Before the engine: a root doesn't outlive its heap.
    document: NodeRoot,
    body: NodeRoot,
    log: Log,
    page: dom_api::PageId,
    root: FrameId,
    token: LocalFrameToken,
    engine: WasmEngine,
}

impl Framed {
    fn new() -> Self {
        let mut engine = WasmEngine::new(EngineSettings { web_tests: false });
        let page = engine.create_page();
        let token = dom_api::new_frame_token();
        let root = engine.create_local_root(page, token, dom_api::DevToolsFrameToken(token.0));
        engine.configure_local_root(root, true, None, told("top"), None);
        let log = Log::default();
        let mut local_root = engine.local_root(root).unwrap();
        local_root.set_frame_client(Box::new(Client(log.clone())));
        local_root.set_layout(Box::new(Views(log.clone())));
        let document = engine
            .create_window(root, "https://a.test/", Instant::now())
            .unwrap();
        let body = engine.dom_mut().mutate(|cx| {
            let document = document.get(cx.gc);
            let html = cx.create_element(document, QualName::html("html"));
            let body = cx.create_element(document, QualName::html("body"));
            cx.append_child(document, html).unwrap();
            cx.append_child(html, body).unwrap();
            cx.root(body)
        });
        Self {
            document,
            body,
            log,
            page,
            root,
            token,
            engine,
        }
    }

    /// A new `local` element with `attributes`, the body's last child or
    /// before `before`; then the steps a guest's turn ends with.
    fn add(
        &mut self,
        local: &str,
        attributes: &[(&str, &str)],
        before: Option<&NodeRoot>,
    ) -> NodeRoot {
        let (document, body) = (self.document.clone(), self.body.clone());
        let element = self.engine.dom_mut().mutate(|cx| {
            let element = cx.create_element(document.get(cx.gc), QualName::html(local));
            for (name, value) in attributes {
                cx.set_attribute(element, name, value);
            }
            cx.pre_insert(
                body.get(cx.gc),
                element,
                before.map(|before| before.get(cx.gc)),
            )
            .unwrap();
            cx.root(element)
        });
        self.engine.perform_microtask_checkpoint();
        element
    }

    fn iframe(&mut self, attributes: &[(&str, &str)]) -> NodeRoot {
        self.add("iframe", attributes, None)
    }

    fn id(&mut self, node: &NodeRoot) -> NodeId {
        self.engine.dom_mut().read(|cx| cx.node_id(node.get(cx.gc)))
    }

    /// The document `iframe` shows.
    fn content(&mut self, iframe: &NodeRoot) -> Option<NodeRoot> {
        self.engine.dom_mut().read(|cx| {
            cx.content_document(iframe.get(cx.gc))
                .map(|document| cx.root(document))
        })
    }

    /// The one child frame of the root, and what the browser knows it by.
    fn child(&mut self) -> (FrameId, LocalFrameToken) {
        let children = self.engine.child_frames(self.root);
        let [child] = children[..] else {
            panic!("one child frame: {children:?}");
        };
        (child, self.engine.frame_token(child).unwrap())
    }

    fn take_log(&self) -> Vec<Told> {
        std::mem::take(&mut self.log.borrow_mut())
    }

    /// What the root's document has as the tab's focused frame.
    fn focused_frame(&mut self) -> String {
        let document = self.document.clone();
        self.engine
            .dom_mut()
            .read(|cx| match cx.focused_frame_state(document.get(cx.gc)) {
                dom::FocusedFrameState::Local(document) => {
                    format!("local {:?}", cx.node_id(document))
                }
                dom::FocusedFrameState::Remote(owner) => format!("remote {:?}", cx.node_id(owner)),
                dom::FocusedFrameState::Elsewhere => "elsewhere".to_owned(),
            })
    }

    fn focused(&mut self) -> Option<NodeId> {
        let document = self.document.clone();
        self.engine.dom_mut().read(|cx| {
            cx.focused_element(document.get(cx.gc))
                .map(|element| cx.node_id(element))
        })
    }

    fn tab(&mut self, reverse: bool) -> dom_api::EngineKeyResult {
        self.engine.local_root_handle_key(
            self.root,
            &dom_api::KeyInput {
                down: true,
                key: "Tab".to_owned(),
                code: "Tab".to_owned(),
                key_code: 9,
                text: String::new(),
                location: 0,
                repeat: false,
                modifiers: if reverse { dom::modifiers::SHIFT } else { 0 },
            },
        )
    }
}

/// An `<iframe>` in a wasm document has a frame, the child of its
/// document's, showing an initial `about:blank` of its parent's page: the
/// browser and the layout hear of it, and the engine's walks of the local
/// root's frames find it.
#[test]
fn an_iframe_has_a_frame_and_its_initial_document() {
    let mut page = Framed::new();
    assert!(page.engine.child_frames(page.root).is_empty());
    assert!(!page.engine.local_root_take_frames_changed(page.root));

    let iframe = page.iframe(&[("name", "kid")]);
    let (child, child_token) = page.child();
    let (parent, owner) = page.engine.frame_parent(child).unwrap();
    assert_eq!(parent, page.root);
    assert_eq!(page.id(&owner), page.id(&iframe));
    drop(owner);

    let content = page.content(&iframe).expect("its initial document");
    let (url, initial, filled) = page.engine.dom_mut().read(|cx| {
        let content = content.get(cx.gc);
        (
            cx.document_url(content).map(|url| url.to_string()),
            cx.is_initial_about_blank(content),
            cx.body(content).is_some(),
        )
    });
    assert_eq!(url.as_deref(), Some("about:blank"));
    assert!(initial && filled);
    let (top, iframe_id, content_id) = (
        page.id(&page.document.clone()),
        page.id(&iframe),
        page.id(&content),
    );
    assert_eq!(page.engine.frame_of_document(content_id), Some(child));

    // It is of its parent's local root and page, and no local root itself.
    assert_eq!(page.engine.local_root_of(child), Some(page.root));
    assert_eq!(page.engine.page_of(child), Some(page.page));
    assert!(!page.engine.has_local_root(child));
    assert!(page.engine.local_root_take_frames_changed(page.root));
    assert!(!page.engine.local_root_take_frames_changed(page.root));

    assert_eq!(
        page.take_log(),
        [
            Told::Made(page.token, child_token, "kid".to_owned()),
            Told::View(child, top, iframe_id, content_id),
        ]
    );

    // The walks: an iframe before it in the tree is before it there, and
    // after it as made.
    let first = page.add("iframe", &[], Some(&iframe));
    let first_content = page.content(&first).unwrap();
    let first_id = page.id(&first_content);
    let first_frame = page.engine.frame_of_document(first_id).unwrap();
    assert_eq!(
        page.engine.local_root_frames_in_tree_order(page.root),
        [page.root, first_frame, child]
    );
    assert_eq!(
        page.engine.local_root_documents_in_tree_order(page.root),
        [top, first_id, content_id]
    );
    assert_eq!(
        page.engine.local_root_frames(page.root),
        [page.root, child, first_frame]
    );
    // A rendering update goes through the documents it started with.
    page.engine.local_root_begin_rendering_update(page.root);
    let late = page.iframe(&[]);
    assert_eq!(
        page.engine.local_root_documents_in_tree_order(page.root),
        [top, first_id, content_id]
    );
    page.engine.local_root_end_rendering_update(page.root);
    let late_id = {
        let late = page.content(&late).unwrap();
        page.id(&late)
    };
    assert_eq!(
        page.engine.local_root_documents_in_tree_order(page.root),
        [top, first_id, content_id, late_id]
    );
}

/// An iframe's initial document has the cross-origin isolated capability
/// its parent's has, as the realm of a JS document's has its creator's.
#[test]
fn an_iframes_initial_document_has_its_parents_capability() {
    let mut page = Framed::new();
    let isolated = |page: &mut Framed, iframe: &NodeRoot| {
        let content = page.content(iframe).unwrap();
        page.engine
            .dom_mut()
            .read(|cx| dom_api::document_cross_origin_isolated(cx, content.get(cx.gc)))
    };
    let plain = page.iframe(&[]);
    assert!(!isolated(&mut page, &plain));
    let document = page.document.clone();
    page.engine.dom_mut().mutate(|cx| {
        dom_api::set_document_cross_origin_isolated(cx, document.get(cx.gc), true);
    });
    let capable = page.iframe(&[]);
    assert!(isolated(&mut page, &capable));
}

/// Where an iframe's `src` or `srcdoc` sends its frame is asked of the
/// browser, through the local root's frame client, as the frame is made:
/// the frame is the one told of just before.
#[test]
fn an_iframes_navigation_is_asked_of_the_frame_client() {
    let mut page = Framed::new();
    page.iframe(&[("src", "/child.html")]);
    let (_, child) = page.child();
    let log = page.take_log();
    assert_eq!(log[0], Told::Made(page.token, child, String::new()));
    assert_eq!(
        log[2],
        Told::Navigate(
            Some(FrameToken::Local(child)),
            true,
            r#"Src("https://a.test/child.html")"#.to_owned()
        )
    );
    assert_eq!(log.len(), 3);

    // One engine's DOM at a time on a thread.
    drop(page);
    let mut page = Framed::new();
    page.iframe(&[("srcdoc", "<p>hi")]);
    let (_, child) = page.child();
    assert_eq!(
        page.take_log()[2],
        Told::Navigate(
            Some(FrameToken::Local(child)),
            true,
            r#"Srcdoc("<p>hi")"#.to_owned()
        )
    );
}

/// A child frame whose document is another process's is a proxy at its
/// iframe, its view gone; back in this process it is a frame again, known
/// by what the browser says, with an initial document and a view. The
/// tab's focused frame is the frame or the proxy, as the browser says.
#[test]
fn a_child_frame_is_swapped_for_a_proxy_and_back() {
    let mut page = Framed::new();
    let iframe = page.iframe(&[]);
    let (child, child_token) = page.child();
    let (top, iframe_id) = (page.id(&page.document.clone()), page.id(&iframe));
    let first = {
        let content = page.content(&iframe).unwrap();
        page.id(&content)
    };
    page.take_log();

    page.engine
        .local_root_set_focused_frame(page.root, dom_api::FocusedFrameTarget::Local(child_token));
    assert_eq!(page.focused_frame(), format!("local {first:?}"));

    assert_eq!(
        page.engine
            .swap_local_to_remote(child_token, REMOTE, told("kid")),
        Some(child)
    );
    assert!(page.engine.child_frames(page.root).is_empty());
    assert!(page.content(&iframe).is_none());
    assert_eq!(page.engine.remote_frame_of_owner(iframe_id), Some(REMOTE));
    let proxies = page.engine.remote_frames_of_local_root(page.root);
    assert_eq!(
        proxies
            .iter()
            .map(|proxy| (proxy.token, proxy.owner))
            .collect::<Vec<_>>(),
        [(REMOTE, iframe_id)]
    );
    assert_eq!(page.engine.frame_of_token(child_token), None);
    assert_eq!(
        page.engine.local_root_frames_in_tree_order(page.root),
        [page.root]
    );
    assert_eq!(page.take_log(), [Told::NoView(child)]);

    page.engine
        .local_root_set_focused_frame(page.root, dom_api::FocusedFrameTarget::Remote(REMOTE));
    assert_eq!(page.focused_frame(), format!("remote {iframe_id:?}"));
    page.engine
        .local_root_set_focused_frame(page.root, dom_api::FocusedFrameTarget::Elsewhere);
    assert_eq!(page.focused_frame(), "elsewhere");
    // A proxy the engine doesn't know is elsewhere; a frame it doesn't
    // know leaves things as they were.
    page.engine
        .local_root_set_focused_frame(page.root, dom_api::FocusedFrameTarget::Remote(REMOTE));
    page.engine
        .local_root_set_focused_frame(page.root, dom_api::FocusedFrameTarget::Local(child_token));
    assert_eq!(page.focused_frame(), format!("remote {iframe_id:?}"));
    page.engine.local_root_set_focused_frame(
        page.root,
        dom_api::FocusedFrameTarget::Remote(dom_api::RemoteFrameToken([7; 16])),
    );
    assert_eq!(page.focused_frame(), "elsewhere");
    // As a new document's is set, with no event.
    page.engine
        .local_root_init_focused_frame(page.root, dom_api::FocusedFrameTarget::Remote(REMOTE));
    assert_eq!(page.focused_frame(), format!("remote {iframe_id:?}"));
    page.engine
        .local_root_init_focused_frame(page.root, dom_api::FocusedFrameTarget::Elsewhere);
    assert_eq!(page.focused_frame(), "elsewhere");

    let new_local = dom_api::new_frame_token();
    let back = page
        .engine
        .swap_remote_to_local(
            REMOTE,
            new_local,
            dom_api::DevToolsFrameToken(new_local.0),
            dom_api::SandboxFlags::NONE,
        )
        .expect("a frame again");
    assert_eq!(page.child(), (back, new_local));
    assert!(page.engine.remote_frame_info(REMOTE).is_none());
    assert_eq!(page.engine.remote_frame_of_owner(iframe_id), None);
    assert!(
        page.engine
            .remote_frames_of_local_root(page.root)
            .is_empty()
    );
    let content = page.content(&iframe).expect("an initial document again");
    let content_id = page.id(&content);
    assert_ne!(content_id, first);
    assert_eq!(page.engine.frame_of_document(content_id), Some(back));
    assert_eq!(
        page.take_log(),
        [Told::View(back, top, iframe_id, content_id)]
    );
    page.engine
        .local_root_init_focused_frame(page.root, dom_api::FocusedFrameTarget::Local(new_local));
    assert_eq!(page.focused_frame(), format!("local {content_id:?}"));
}

/// An iframe taken out of its document takes its frame: the browser and
/// the layout hear, and the engine's records of it are gone.
#[test]
fn an_iframe_taken_out_takes_its_frame() {
    let mut page = Framed::new();
    let iframe = page.iframe(&[]);
    let (child, child_token) = page.child();
    let content_id = {
        let content = page.content(&iframe).unwrap();
        page.id(&content)
    };
    page.take_log();
    assert!(page.engine.local_root_take_frames_changed(page.root));

    page.engine
        .dom_mut()
        .mutate(|cx| cx.remove(iframe.get(cx.gc)));
    page.engine.perform_microtask_checkpoint();
    assert!(page.engine.child_frames(page.root).is_empty());
    assert_eq!(page.engine.frame_of_document(content_id), None);
    assert_eq!(page.engine.frame_of_token(child_token), None);
    assert_eq!(page.engine.all_frames(), [page.root]);
    assert!(page.engine.local_root_take_frames_changed(page.root));
    assert_eq!(
        page.take_log(),
        [
            Told::Detached(FrameToken::Local(child_token)),
            Told::NoView(child)
        ]
    );
}

/// A local root's new document takes the frames of the one before, this
/// process's and the proxies: the browser hears of each child that went.
#[test]
fn a_new_document_takes_the_frames_of_the_one_before() {
    let mut page = Framed::new();
    let remote = page.iframe(&[]);
    let (_, remote_token) = page.child();
    page.engine
        .swap_local_to_remote(remote_token, REMOTE, told("kid"))
        .unwrap();
    page.iframe(&[]);
    let (local, local_token) = page.child();
    page.take_log();
    assert!(page.engine.local_root_take_frames_changed(page.root));
    drop(remote);

    let next = page
        .engine
        .create_window(page.root, "https://a.test/next", Instant::now())
        .unwrap();
    assert!(page.engine.child_frames(page.root).is_empty());
    assert!(page.engine.remote_frame_info(REMOTE).is_none());
    assert_eq!(page.engine.all_frames(), [page.root]);
    assert_eq!(page.engine.frame_of_token(local_token), None);
    let next_id = page.id(&next);
    assert_eq!(
        page.engine.local_root_documents_in_tree_order(page.root),
        [next_id]
    );
    assert!(page.engine.local_root_take_frames_changed(page.root));
    let log = page.take_log();
    assert_eq!(
        log,
        [
            Told::Detached(FrameToken::Remote(REMOTE)),
            Told::Detached(FrameToken::Local(local_token)),
        ],
        "{local:?}"
    );
}

/// Tab goes through a wasm document's elements and its frames of other
/// processes in order: at a proxy's iframe the host is told which proxy to
/// go into, and it comes back past that iframe, or in before the first,
/// as the browser says.
#[test]
fn tab_goes_into_a_frame_of_another_process_and_past_it() {
    let mut page = Framed::new();
    let input = |page: &mut Framed| {
        let input = page.add("input", &[], None);
        page.id(&input)
    };
    let before = input(&mut page);
    let iframe = {
        let iframe = page.iframe(&[]);
        page.id(&iframe)
    };
    let after = input(&mut page);
    let (_, child_token) = page.child();
    page.engine
        .swap_local_to_remote(child_token, REMOTE, told("kid"))
        .unwrap();
    page.engine
        .local_root_set_focused_frame(page.root, dom_api::FocusedFrameTarget::Local(page.token));

    // In from the browser's own: the first element.
    assert_eq!(
        page.engine
            .local_root_advance_focus(page.root, dom_api::AdvanceFocusFrom::Parent, false),
        dom_api::AdvanceFocusResult::Landed
    );
    assert_eq!(page.focused(), Some(before));
    assert_eq!(
        page.tab(false),
        dom_api::EngineKeyResult::AdvanceIntoRemote {
            remote: REMOTE,
            reverse: false
        }
    );
    // Out of the proxy's frame, past its iframe.
    assert_eq!(
        page.engine.local_root_advance_focus(
            page.root,
            dom_api::AdvanceFocusFrom::Child(REMOTE),
            false
        ),
        dom_api::AdvanceFocusResult::Landed
    );
    assert_eq!(page.focused(), Some(after));
    assert_eq!(
        page.tab(true),
        dom_api::EngineKeyResult::AdvanceIntoRemote {
            remote: REMOTE,
            reverse: true
        }
    );
    assert_eq!(
        page.engine.local_root_advance_focus(
            page.root,
            dom_api::AdvanceFocusFrom::Child(REMOTE),
            true
        ),
        dom_api::AdvanceFocusResult::Landed
    );
    assert_eq!(page.focused(), Some(before));
    // A proxy that isn't in this root's documents: out.
    assert_eq!(
        page.engine.local_root_advance_focus(
            page.root,
            dom_api::AdvanceFocusFrom::Child(dom_api::RemoteFrameToken([7; 16])),
            false
        ),
        dom_api::AdvanceFocusResult::Exited
    );
    assert_eq!(page.focused(), Some(before));

    // A key a document of the proxy's frame left unhandled scrolls from
    // its iframe out; a proxy that isn't this root's scrolls nothing.
    page.take_log();
    let scroll = |page: &mut Framed, token| {
        page.engine.local_root_handle_bubbled_key_scroll(
            page.root,
            token,
            dom_api::KeyScrollKey::ArrowDown,
            false,
        )
    };
    assert!(scroll(&mut page, REMOTE));
    assert!(!scroll(&mut page, dom_api::RemoteFrameToken([7; 16])));
    assert_eq!(page.take_log(), [Told::Scrolled(iframe)]);

    // In from the browser's own with the proxy's iframe first.
    drop(page);
    let mut page = Framed::new();
    page.iframe(&[]);
    page.add("input", &[], None);
    let (_, child_token) = page.child();
    page.engine
        .swap_local_to_remote(child_token, REMOTE, told("kid"))
        .unwrap();
    assert_eq!(
        page.engine
            .local_root_advance_focus(page.root, dom_api::AdvanceFocusFrom::Parent, false),
        dom_api::AdvanceFocusResult::RemoteFrame(REMOTE)
    );
}
