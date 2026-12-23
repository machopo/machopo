//! What happens to an engine's frames with nothing of the engine's
//! (`Frames`'s operations, `navigate_child`): a navigation booked on its
//! frame, the frames' host told, a local root marked changed, the openers
//! that were a window gone or replaced; a child frame gone with its
//! iframe or swapped for a proxy, a proxy made, a frame shown a new
//! document, and what is asked of the engine for each, in order.

use std::cell::RefCell;
use std::rc::Rc;

use dom::{Dom, NodeRoot, QualName};
use dom_api::{
    ChildNavigation, FrameId, FrameToken, Frames, LocalFrame, LocalFrameToken, Pending,
    RemoteFrame, RemoteFrameToken, SandboxFlags, WindowRoot,
};
use elise::Persistent;

use crate::TestFrames;

const ROOT: [u8; 16] = [1; 16];
const CHILD: [u8; 16] = [2; 16];
const REMOTE: [u8; 16] = [3; 16];

/// What a frame's host was told, in order.
#[derive(Default)]
struct Told {
    /// Each child navigation: its frame, the stack given, whether it is
    /// made here.
    children: Vec<(Option<FrameToken>, Option<String>, bool)>,
    committed_here: Vec<LocalFrameToken>,
    activations: Vec<LocalFrameToken>,
    detached: Vec<FrameToken>,
    /// Each child frame made: its parent's token, its name, whether
    /// script made it, the stack given, its iframe's sandbox flags.
    made: Vec<(LocalFrameToken, String, bool, Option<String>, SandboxFlags)>,
    /// Where it notes that it was told of a child frame, among what was
    /// asked of the engine.
    log: Option<Rc<RefCell<Vec<String>>>>,
    /// Each window asked for (its URL, name, `noopener`), and what it
    /// makes of the next.
    asked: Vec<(String, String, bool)>,
    answer: Option<dom_api::NewWindow>,
    /// Each child frame's new document: what DevTools knows the frame by.
    documents: Vec<(dom_api::DevToolsFrameToken, dom::NodeId)>,
}

/// A frame's host that keeps what it was told, and takes no navigation
/// unless `takes`.
struct Client(Rc<RefCell<Told>>, bool);

impl dom_api::FrameClient for Client {
    fn child_frame_created(&mut self, made: &dom_api::ChildFrameMade<'_>, _: &Dom) {
        let mut told = self.0.borrow_mut();
        told.made.push((
            made.parent,
            made.name.to_owned(),
            made.created_by_script,
            made.stack.map(str::to_owned),
            made.sandbox,
        ));
        if let Some(log) = &told.log {
            log.borrow_mut().push("told".to_owned());
        }
    }
    fn create_new_window(&mut self, asked: &dom_api::NewWindowAsked<'_>) -> dom_api::NewWindow {
        let mut told = self.0.borrow_mut();
        told.asked
            .push((asked.url.to_owned(), asked.name.to_owned(), asked.noopener));
        told.answer.take().unwrap_or(dom_api::NewWindow::Blocked)
    }
    fn child_document_created(
        &mut self,
        frame: dom_api::DevToolsFrameToken,
        document: dom::NodeId,
    ) {
        let mut told = self.0.borrow_mut();
        told.documents.push((frame, document));
        if let Some(log) = &told.log {
            log.borrow_mut().push("told".to_owned());
        }
    }
    fn frame_detached(&mut self, frame: FrameToken) {
        self.0.borrow_mut().detached.push(frame);
    }
    fn did_notify_user_activation(&mut self, frame: LocalFrameToken) {
        self.0.borrow_mut().activations.push(frame);
    }
    fn navigate(&mut self, _: &dom_api::NavigationAsked<'_>, _: &Dom) -> Option<u64> {
        self.1.then_some(9)
    }
    fn navigate_child(
        &mut self,
        asked: &dom_api::ChildNavigationAsked<'_>,
        _: &Dom,
    ) -> Option<u64> {
        self.0.borrow_mut().children.push((
            asked.frame,
            asked.stack.map(str::to_owned),
            asked.here,
        ));
        self.1.then_some(9)
    }
    fn commit_here(&mut self, frame: LocalFrameToken) {
        self.0.borrow_mut().committed_here.push(frame);
    }
}

/// A page of one local root, its document with two iframes: the first's
/// frame is here (an initial `about:blank`), the second's in another
/// process.
struct Tree {
    root: FrameId,
    child: FrameId,
    remote: FrameId,
    document: NodeRoot,
    child_document: NodeRoot,
    local_owner: NodeRoot,
    remote_window: Persistent<dom::RemoteWindow>,
    told: Rc<RefCell<Told>>,
}

fn make_tree(dom: &mut Dom, frames: &mut Frames<TestFrames>, takes: bool) -> Tree {
    let told = Rc::new(RefCell::new(Told::default()));
    let tree = dom.mutate(|cx| {
        let page = cx.create_page(None, true, false);
        let root = dom_api::frame_tree::new_root_frame(cx, dom_api::PageId(cx.page_id(page)));
        let document = cx.create_document(true);
        cx.set_document_url(document, "https://a.test/");
        cx.create_window(document);
        cx.set_frame_document(cx.frame(root.0).unwrap(), document);
        dom_api::frame_tree::set_tokens(cx, root, ROOT, dom_api::DevToolsFrameToken(ROOT));

        let html = cx.create_element(document, QualName::html("html"));
        cx.append_child(document, html).unwrap();
        let local_owner = cx.create_element(document, QualName::html("iframe"));
        cx.append_child(html, local_owner).unwrap();
        let child_frame = cx.create_child_frame(local_owner);
        let child = FrameId(cx.frame_id(child_frame));
        let child_document = cx.create_document(true);
        cx.create_window(child_document);
        cx.set_frame_document(child_frame, child_document);
        dom_api::frame_tree::set_tokens(cx, child, CHILD, dom_api::DevToolsFrameToken(CHILD));

        let remote_owner = cx.create_element(document, QualName::html("iframe"));
        cx.append_child(html, remote_owner).unwrap();
        let remote_window = cx.create_remote_window(
            REMOTE,
            String::new(),
            dom::RemoteWindowParent::Owner(remote_owner),
        );
        let remote = dom_api::frame_tree::remote_of_owner(cx, remote_owner).unwrap();
        Tree {
            root,
            child,
            remote,
            document: cx.root(document),
            child_document: cx.root(child_document),
            local_owner: cx.root(local_owner),
            remote_window: Persistent::new(cx.gc, remote_window),
            told: told.clone(),
        }
    });
    frames.create_local_root(tree.root, ());
    frames.set(LocalFrame::new(tree.root, (), tree.document.clone(), false));
    frames.set(LocalFrame::new(
        tree.child,
        (),
        tree.child_document.clone(),
        true,
    ));
    frames.push_remote(RemoteFrame {
        id: tree.remote,
        surface_id: None,
        crashed: false,
    });
    let data = frames.local_root_data_mut(tree.root).unwrap();
    data.client = Some(Box::new(Client(told, takes)));
    data.changed = false;
    tree
}

/// The local root's `changed`, read and reset.
fn take_changed(frames: &mut Frames<TestFrames>, root: FrameId) -> bool {
    std::mem::take(&mut frames.local_root_data_mut(root).unwrap().changed)
}

/// A remote frame that goes, with its iframe or as the browser says,
/// changes what its local root shows; one gone with its iframe is told to
/// the browser, one the browser deleted is not.
#[test]
fn a_remote_frame_gone_changes_its_local_root() {
    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, false);

    let token = FrameToken::Remote(RemoteFrameToken(REMOTE));
    frames.discard_remote_child(&dom, tree.root, &[tree.remote], Some(token));
    assert!(take_changed(&mut frames, tree.root));
    assert_eq!(tree.told.borrow().detached, [token]);
    // Its record is gone: nothing the second time.
    frames.discard_remote_child(&dom, tree.root, &[tree.remote], Some(token));
    assert!(!take_changed(&mut frames, tree.root));
    assert_eq!(tree.told.borrow().detached.len(), 1);
    drop((tree, frames));

    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, false);
    assert!(frames.delete_remote_frame(&mut dom, RemoteFrameToken(REMOTE)));
    assert!(take_changed(&mut frames, tree.root));
    assert!(tree.told.borrow().detached.is_empty());
    assert!(!frames.delete_remote_frame(&mut dom, RemoteFrameToken(REMOTE)));
    assert!(!take_changed(&mut frames, tree.root));
    drop((tree, frames));
}

/// A proxy whose opener's browsing context is another frame's now has
/// that one's window; one whose opener's frame went has none.
#[test]
fn a_proxys_opener_follows_its_window() {
    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, false);
    let opener_of = |dom: &Dom, document: Option<&NodeRoot>| {
        dom.read(|cx| {
            let opener = cx.remote_window_opener(tree.remote_window.get(cx.gc));
            match (opener, document) {
                (None, None) => true,
                (Some(opener), Some(document)) => cx
                    .window_of(document.get(cx.gc))
                    .is_some_and(|window| opener.ptr_eq(window.into())),
                _ => false,
            }
        })
    };
    dom.mutate(|cx| {
        let opener = cx.window_of(tree.child_document.get(cx.gc)).unwrap();
        cx.set_remote_window_opener(tree.remote_window.get(cx.gc), Some(opener.into()));
    });
    assert!(opener_of(&dom, Some(&tree.child_document)));

    frames.retarget_openers(
        &mut dom,
        &WindowRoot::Local(tree.child_document.clone()),
        &WindowRoot::Local(tree.document.clone()),
    );
    assert!(opener_of(&dom, Some(&tree.document)));

    // Another's frame gone: it keeps its own, till that one's goes.
    for (gone, left) in [(tree.child, Some(&tree.document)), (tree.root, None)] {
        dom.mutate(|cx| cx.detach_frame(cx.frame(gone.0).unwrap()));
        assert!(opener_of(&dom, left));
    }
    drop((tree, frames));
}

/// A user's activation of a document is told to its frame's local root's
/// host: none of a document no frame shows.
#[test]
fn a_user_activation_is_told_to_the_local_roots_host() {
    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, false);
    frames.notify_user_activation(&dom, &tree.child_document);
    assert_eq!(tree.told.borrow().activations, [LocalFrameToken(CHILD)]);
    let stray = dom.mutate(|cx| cx.root(cx.create_document(true)));
    frames.notify_user_activation(&dom, &stray);
    assert_eq!(tree.told.borrow().activations.len(), 1);
    drop((stray, tree, frames));
}

/// A navigation its host took is booked on the frame; the main frame's is
/// not a child's that keeps its parent's `load` waiting.
#[test]
fn a_navigation_its_host_took_is_booked_on_its_frame() {
    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, true);
    let to = || dom::FrameNavigation::To {
        url: "https://a.test/next".to_owned(),
        replace: false,
        form_submission: false,
    };
    frames.navigate(&mut dom, &tree.document, &tree.document, to());
    assert!(matches!(
        frames.get(tree.root).unwrap().navigation,
        Some(Pending::Sent(_))
    ));
    assert!(!dom.read(|cx| cx.frame_navigating(tree.document.get(cx.gc))));

    frames.navigate(&mut dom, &tree.child_document, &tree.document, to());
    assert!(matches!(
        frames.get(tree.child).unwrap().navigation,
        Some(Pending::Sent(_))
    ));
    assert!(dom.read(|cx| cx.frame_navigating(tree.child_document.get(cx.gc))));
    drop((tree, frames));
}

/// An iframe's navigation: the stack of the script that asked goes with
/// it only if the host wants the requests' stacks; one to a `javascript:`
/// URL its host didn't take is made here, booked on the frame and told.
#[test]
fn a_childs_navigation_takes_the_stack_wanted_and_is_made_here() {
    let test_dom = crate::TestDom::new();
    let tree = {
        let frames = test_dom.1.frames.clone();
        let mut dom = test_dom.0.borrow_mut();
        make_tree(&mut dom, &mut frames.borrow_mut(), false)
    };
    *test_dom.1.script_stack.borrow_mut() = Some(Rc::from("at f (a.js:1:1)"));
    let navigate = |test_dom: &crate::TestDom, src: &str| {
        crate::with_host(test_dom, |host| {
            dom_api::navigate_child(
                host,
                &tree.local_owner,
                ChildNavigation::Src(src.to_owned()),
            )
        })
    };
    let child = Some(FrameToken::Local(LocalFrameToken(CHILD)));

    assert_eq!(navigate(&test_dom, "https://a.test/one"), None);
    test_dom.0.borrow().set_stacks_wanted(true, false);
    assert_eq!(navigate(&test_dom, "https://a.test/two"), None);
    assert_eq!(
        tree.told.borrow().children,
        [
            (child, None, false),
            (child, Some("at f (a.js:1:1)".to_owned()), false),
        ]
    );
    assert!(
        test_dom
            .1
            .frames
            .borrow()
            .get(tree.child)
            .unwrap()
            .navigation
            .is_none()
    );

    assert_eq!(navigate(&test_dom, "javascript:void 0"), None);
    assert!(tree.told.borrow().children[2].2);
    assert_eq!(tree.told.borrow().committed_here, [LocalFrameToken(CHILD)]);
    assert!(matches!(
        test_dom
            .1
            .frames
            .borrow()
            .get(tree.child)
            .unwrap()
            .navigation,
        Some(Pending::Here(_))
    ));
    assert!(test_dom.read(|cx| cx.frame_navigating(tree.child_document.get(cx.gc))));
    drop(tree);
}

/// A key pressed in a document is user input that activates it: its
/// frame's local root's host is told, as its windows are activated.
#[test]
fn a_key_pressed_tells_the_host_of_the_activation() {
    let test_dom = crate::TestDom::new();
    let tree = {
        let frames = test_dom.1.frames.clone();
        let mut dom = test_dom.0.borrow_mut();
        make_tree(&mut dom, &mut frames.borrow_mut(), false)
    };
    let mut handler = dom_api::EventHandler::default();
    crate::with_host(&test_dom, |host| {
        handler.handle_key(host, &tree.document, &crate::input::key(true, "a", "a", 0));
    });
    assert_eq!(tree.told.borrow().activations, [LocalFrameToken(ROOT)]);
    drop(tree);
}

/// So does a press on nothing that an open popover is dismissed by, though no
/// event says so.
#[test]
fn a_press_that_dismisses_tells_the_host_of_the_activation() {
    // Its layout, which finds nothing where the press is.
    let (test_dom, _, _) = crate::geometry::page(false, &[]);
    let tree = {
        let frames = test_dom.1.frames.clone();
        let mut dom = test_dom.0.borrow_mut();
        make_tree(&mut dom, &mut frames.borrow_mut(), false)
    };
    let press = dom_api::MouseInput {
        action: dom_api::MouseAction::Down {
            button: dom_api::MouseButton::Primary,
            click_count: 1,
        },
        point: gfx::PointF::new(1.0, 1.0),
        buttons: 1,
        modifiers: 0,
    };
    for open in [false, true] {
        if open {
            test_dom.0.borrow_mut().mutate(|cx| {
                let document = tree.document.get(cx.gc);
                let popover = cx.create_element(document, dom::QualName::html("div"));
                cx.push_auto_popover(document, popover);
            });
        }
        crate::with_host(&test_dom, |host| {
            dom_api::EventHandler::default().handle_mouse(host, &tree.document, &press);
        });
        let expected: &[_] = if open { &[LocalFrameToken(ROOT)] } else { &[] };
        assert_eq!(tree.told.borrow().activations, expected);
    }
    drop(tree);
}

/// The host's layout as the frames' operations use it: the views of child
/// frames it is told to make and drop, logged with what is asked of the
/// engine. It shows no document: nothing else is asked of it.
struct Views(Rc<RefCell<Vec<String>>>);

impl dom_api::FrameLayout for Views {
    fn shows(&mut self, _: dom::NodeId) -> bool {
        false
    }

    fn update_style_and_layout(&mut self, _: &dom::Cx<'_, '_>) {}

    fn element_box(&self, _: dom::NodeId) -> Option<gfx::ElementBox> {
        None
    }

    fn client_rects(&self, _: dom::NodeId) -> Vec<gfx::RectF> {
        Vec::new()
    }

    fn viewport(&self) -> gfx::Viewport {
        unreachable!("not asked")
    }

    fn computed_style<'gc>(
        &self,
        _: &dom::Cx<'_, 'gc>,
        _: dom::NodeRef<'gc>,
    ) -> Option<std::sync::Arc<computed_style::ComputedStyle>> {
        None
    }

    fn window_screen_rect(&self) -> Option<gfx::RectF> {
        None
    }

    fn element_at(&mut self, _: gfx::PointF) -> Option<dom::NodeId> {
        None
    }

    fn elements_at(&mut self, _: gfx::PointF) -> Vec<dom::NodeId> {
        Vec::new()
    }

    fn child_frame_created(
        &mut self,
        frame: FrameId,
        parent: dom::NodeId,
        owner: dom::NodeId,
        _: NodeRoot,
        document: dom::NodeId,
    ) {
        self.0.borrow_mut().push(format!(
            "view+ {} {parent:?} {owner:?} {document:?}",
            frame.0
        ));
    }

    fn child_frame_removed(&mut self, frame: FrameId) {
        self.0.borrow_mut().push(format!("view {}", frame.0));
    }

    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// What `Views` logs of the view made for child frame `frame`, of
/// `owner`'s iframe, showing `document`.
fn view_made(
    dom: &crate::TestDom,
    frame: FrameId,
    owner: &NodeRoot,
    document: &NodeRoot,
) -> String {
    dom.read(|cx| {
        let owner = owner.get(cx.gc);
        format!(
            "view+ {} {:?} {:?} {:?}",
            frame.0,
            cx.node_id(cx.document_of(owner)),
            cx.node_id(owner),
            cx.node_id(document.get(cx.gc))
        )
    })
}

/// A `TestDom` with `make_tree`'s frames in its host's records, its layout
/// one that logs the child frames' views.
fn hosted_tree(takes: bool) -> (crate::TestDom, Tree) {
    let test_dom = crate::TestDom::new();
    test_dom
        .1
        .layout
        .set(Some(Box::new(Views(test_dom.1.frame_hooks.clone()))));
    let tree = {
        let frames = test_dom.1.frames.clone();
        let mut dom = test_dom.0.borrow_mut();
        let tree = make_tree(&mut dom, &mut frames.borrow_mut(), takes);
        // Its iframes have their frames: their insertion asks for none.
        dom.mutate(|cx| {
            cx.take_element_changes();
            // Its origin's documents share an agent cluster by site,
            // which those made from it take on.
            cx.set_document_origin_agent_cluster(tree.document.get(cx.gc), false);
        });
        tree
    };
    (test_dom, tree)
}

/// What the operations asked of the engine since the last call.
fn hooks(dom: &crate::TestDom) -> Vec<String> {
    dom.1.frame_hooks.borrow_mut().drain(..).collect()
}

/// A child frame's document unloads in its frame's realm, counted as
/// unloading meanwhile; an initial `about:blank` fires nothing.
#[test]
fn a_childs_document_unloads_in_its_realm_unless_initial() {
    let (dom, tree) = hosted_tree(false);
    crate::with_host(&dom, |host| {
        dom_api::unload_child(host, &tree.child_document)
    });
    assert!(hooks(&dom).is_empty());

    dom.1
        .frames
        .borrow_mut()
        .get_mut(tree.child)
        .unwrap()
        .initial = false;
    crate::with_host(&dom, |host| {
        dom_api::unload_child(host, &tree.child_document)
    });
    assert_eq!(hooks(&dom), [format!("unload {} true", tree.child.0)]);
    assert!(!dom.read(|cx| cx.unloading(tree.child_document.get(cx.gc))));
    drop(tree);
}

/// A child frame gone with its iframe: its record goes, the browser is
/// told of it, its workers and realm are the engine's to end, and its
/// local root's layout drops its view.
#[test]
fn a_child_gone_with_its_iframe_leaves_the_records() {
    let (mut dom, tree) = hosted_tree(false);
    let gone: Vec<FrameId> = dom.mutate(|cx| {
        let gone = cx.detach_frame(cx.frame(tree.child.0).unwrap());
        gone.into_iter().map(FrameId).collect()
    });
    let token = FrameToken::Local(LocalFrameToken(CHILD));
    crate::with_host(&dom, |host| {
        dom_api::discard_child(host, tree.root, Some(token), &gone);
    });
    assert!(dom.1.frames.borrow().get(tree.child).is_none());
    assert!(dom.1.frames.borrow().get(tree.root).is_some());
    assert_eq!(tree.told.borrow().detached, [token]);
    assert_eq!(
        hooks(&dom),
        [
            "workers 1".to_owned(),
            format!("realms {}", tree.child.0),
            format!("view {}", tree.child.0),
        ]
    );
    // Nothing gone: nothing asked.
    crate::with_host(&dom, |host| {
        dom_api::discard_child(host, tree.root, Some(token), &[]);
    });
    assert!(hooks(&dom).is_empty());
    drop(tree);
}

/// The frames inside a frame's document go as it navigates to another:
/// the browser told of each child, the frame itself kept.
#[test]
fn the_frames_inside_a_document_go_as_it_navigates() {
    let (dom, tree) = hosted_tree(false);
    crate::with_host(&dom, |host| dom_api::discard_descendants(host, tree.root));
    assert!(dom.1.frames.borrow().get(tree.child).is_none());
    assert!(dom.1.frames.borrow().get(tree.root).is_some());
    assert_eq!(
        tree.told.borrow().detached,
        [
            FrameToken::Local(LocalFrameToken(CHILD)),
            FrameToken::Remote(RemoteFrameToken(REMOTE)),
        ]
    );
    assert_eq!(
        hooks(&dom),
        ["workers 1".to_owned(), format!("realms {}", tree.child.0)]
    );
    drop(tree);
}

/// A proxy the browser tells of: its window, record and global proxy
/// made; told of again, it takes the name and origin said now and nothing
/// is made.
#[test]
fn a_proxy_told_of_is_made_once() {
    let (dom, tree) = hosted_tree(false);
    let page = dom.read(|cx| dom_api::frame_tree::page(cx, tree.root).unwrap());
    let init = |name: &str| dom_api::RemoteFrameInit {
        page,
        token: RemoteFrameToken([8; 16]),
        devtools_token: dom_api::DevToolsFrameToken([8; 16]),
        parent: None,
        previous_sibling: None,
        is_main_frame: false,
        replication: dom_api::FrameReplicationState {
            name: dom_api::bounded_frame_name(name),
            user_activated: name == "two",
        },
    };
    let told = |dom: &crate::TestDom| {
        let frames = dom.1.frames.borrow();
        let window = frames.remote_window(&dom.dom(), RemoteFrameToken([8; 16]))?;
        Some(dom.read(|cx| {
            let window = window.get(cx.gc);
            let frame = cx.frame_of_token([8; 16], true).unwrap();
            (
                cx.remote_window_name(window),
                cx.frame_user_activated(frame),
            )
        }))
    };
    let proxies = |dom: &crate::TestDom| dom.1.frames.borrow().remote_frames().count();
    assert_eq!(proxies(&dom), 1);

    crate::with_host(&dom, |host| dom_api::create_remote_frame(host, init("one")));
    assert_eq!(proxies(&dom), 2);
    assert_eq!(hooks(&dom), ["proxy false"]);
    assert_eq!(told(&dom), Some(("one".to_owned(), false)));

    crate::with_host(&dom, |host| dom_api::create_remote_frame(host, init("two")));
    assert_eq!(proxies(&dom), 2);
    assert!(hooks(&dom).is_empty());
    assert_eq!(told(&dom), Some(("two".to_owned(), true)));
    drop(tree);
}

/// A child frame whose document goes to another process: it unloads, its
/// realm is told it leaves, its record goes with nothing told back to the
/// browser, and a proxy takes its place at its iframe, with the global
/// proxy of the realm that went; its local root's view of it dropped.
#[test]
fn a_child_swapped_for_a_proxy_hands_its_realm_on() {
    let (dom, tree) = hosted_tree(false);
    dom.1
        .frames
        .borrow_mut()
        .get_mut(tree.child)
        .unwrap()
        .initial = false;
    let swap = |dom: &crate::TestDom, local: [u8; 16]| {
        crate::with_host(dom, |host| {
            dom_api::swap_local_to_remote(
                host,
                LocalFrameToken(local),
                RemoteFrameToken([9; 16]),
                dom_api::FrameReplicationState {
                    name: dom_api::bounded_frame_name("swapped"),
                    user_activated: true,
                },
            )
        })
    };
    // The local root itself, and a frame unknown: not a child's swap.
    assert_eq!(swap(&dom, ROOT), None);
    assert_eq!(swap(&dom, [77; 16]), None);
    assert!(hooks(&dom).is_empty());
    take_changed(&mut dom.1.frames.borrow_mut(), tree.root);

    assert_eq!(swap(&dom, CHILD), Some(tree.child));
    assert_eq!(
        hooks(&dom),
        [
            format!("unload {} true", tree.child.0),
            format!("leaving {}", tree.child.0),
            "workers 1".to_owned(),
            format!("realms {}", tree.child.0),
            format!("view {}", tree.child.0),
            "proxy true".to_owned(),
        ]
    );
    assert!(tree.told.borrow().detached.is_empty());
    let mut frames = dom.1.frames.borrow_mut();
    assert!(frames.get(tree.child).is_none());
    assert!(take_changed(&mut frames, tree.root));
    assert_eq!(frames.remote_frames().count(), 2);
    // At its iframe, known by the token given and to DevTools as before.
    let (at_owner, devtools, name) = dom.read(|cx| {
        let id = dom_api::frame_tree::remote_of_owner(cx, tree.local_owner.get(cx.gc)).unwrap();
        assert!(cx.frame_user_activated(cx.frame(id.0).unwrap()));
        let window = cx.remote_window(tree.local_owner.get(cx.gc)).unwrap();
        (
            dom_api::frame_tree::remote_token(cx, id),
            dom_api::frame_tree::devtools_token(cx, id),
            cx.remote_window_name(window),
        )
    });
    assert_eq!(at_owner, Some(RemoteFrameToken([9; 16])));
    assert_eq!(devtools, Some(dom_api::DevToolsFrameToken(CHILD)));
    assert_eq!(name, "swapped");
    drop(frames);
    drop(tree);
}

/// A load sink that keeps the frames it was told went.
struct Sink(Rc<RefCell<Vec<FrameId>>>);

impl dom_api::LoadSink for Sink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, frame: FrameId) {
        self.0.borrow_mut().push(frame);
    }
}

/// A frame of an iframe in `tree`'s child's document, shown a document
/// that isn't its first: its number.
fn grandchild(dom: &mut crate::TestDom, tree: &Tree) -> FrameId {
    let (id, document) = dom.mutate(|cx| {
        let parent = tree.child_document.get(cx.gc);
        let html = cx.create_element(parent, QualName::html("html"));
        cx.append_child(parent, html).unwrap();
        let owner = cx.create_element(parent, QualName::html("iframe"));
        cx.append_child(html, owner).unwrap();
        let frame = cx.create_child_frame(owner);
        let document = cx.create_document(true);
        cx.create_window(document);
        cx.set_frame_document(frame, document);
        // Its frame is made here: its insertion asks for none.
        cx.take_element_changes();
        (FrameId(cx.frame_id(frame)), cx.root(document))
    });
    let mut frames = dom.1.frames.borrow_mut();
    frames.set(LocalFrame::new(id, (), document, false));
    frames.get_mut(tree.child).unwrap().initial = false;
    id
}

/// An iframe taken out of its document: its frame's document unloads,
/// then those of the frames in it, each counted as unloading only
/// meanwhile; then they go, the loads' host told of each.
#[test]
fn a_removed_iframes_frames_unload_then_go() {
    let (mut dom, tree) = hosted_tree(false);
    let inner = grandchild(&mut dom, &tree);
    let gone = Rc::new(RefCell::new(Vec::new()));
    dom.1
        .frames
        .borrow_mut()
        .local_root_data_mut(tree.root)
        .unwrap()
        .load_sink = Some(Box::new(Sink(gone.clone())));

    dom.mutate(|cx| cx.remove(tree.local_owner.get(cx.gc)));
    crate::with_host(&dom, |host| dom_api::update_elements(host));
    assert_eq!(
        hooks(&dom),
        [
            format!("unload {} true", tree.child.0),
            format!("unload {} true", inner.0),
            "workers 2".to_owned(),
            format!("realms {},{}", tree.child.0, inner.0),
            format!("view {}", tree.child.0),
        ]
    );
    assert_eq!(*gone.borrow(), [tree.child, inner]);
    assert_eq!(
        tree.told.borrow().detached,
        [FrameToken::Local(LocalFrameToken(CHILD))]
    );
    assert!(dom.1.frames.borrow().get(inner).is_none());
    drop(tree);
}

/// A change to the DOM by hand, through a shared `TestDom`.
fn change<R>(dom: &crate::TestDom, f: impl for<'gc> FnOnce(&dom::Cx<'_, 'gc>) -> R) -> R {
    dom.0.borrow_mut().mutate(f)
}

/// A new iframe in `tree`'s document, with `attributes`.
fn new_iframe(dom: &crate::TestDom, tree: &Tree, attributes: &[(&str, &str)]) -> NodeRoot {
    change(dom, |cx| {
        let document = tree.document.get(cx.gc);
        let owner = cx.create_element(document, QualName::html("iframe"));
        for (name, value) in attributes {
            cx.set_attribute(owner, name, value);
        }
        let html = cx.first_child(document).unwrap();
        cx.append_child(html, owner).unwrap();
        // What its insertion asks for is made by hand here.
        cx.take_element_changes();
        cx.root(owner)
    })
}

/// What an iframe's `sandbox` attribute of `value` says.
fn sandbox_of(dom: &crate::TestDom, value: &str) -> SandboxFlags {
    change(dom, |cx| {
        let document = cx.create_document(true);
        let owner = cx.create_element(document, QualName::html("iframe"));
        cx.set_attribute(owner, "sandbox", value);
        dom_api::iframe_sandbox(cx, owner)
    })
}

/// `tree` with its host noting when it is told of a child frame among
/// what is asked of the engine.
fn logged(dom: &crate::TestDom, tree: &Tree) {
    tree.told.borrow_mut().log = Some(dom.1.frame_hooks.clone());
}

/// What a document made for a frame is: whether it is an initial
/// `about:blank`, its origin, its sandbox flags, whether its origin has
/// an agent cluster of its own, its window's name.
fn made_document(
    dom: &crate::TestDom,
    document: &NodeRoot,
) -> (bool, Option<String>, SandboxFlags, bool, String) {
    dom.read(|cx| {
        let document = document.get(cx.gc);
        (
            cx.is_initial_about_blank(document),
            dom_api::origin(cx, document)
                .filter(url::Origin::is_tuple)
                .map(|origin| origin.ascii_serialization()),
            dom_api::document_sandbox(cx, document),
            cx.document_origin_agent_cluster(document),
            cx.window_name(cx.window_of(document).unwrap()),
        )
    })
}

/// An iframe's child frame is made in this order: its realm, of its
/// parent's origin; its frame, which the browser is told of before the
/// inspector hears of the realm; its document's first state; its record;
/// its view. The parser's has no stack.
#[test]
fn a_child_frame_is_made_realm_first_and_told_before_its_realm_is() {
    let (dom, tree) = hosted_tree(false);
    logged(&dom, &tree);
    let owner = new_iframe(
        &dom,
        &tree,
        &[("name", "inner"), ("sandbox", "allow-same-origin")],
    );
    dom.0.borrow().set_stacks_wanted(false, true);
    take_changed(&mut dom.1.frames.borrow_mut(), tree.root);

    let document = crate::with_host(&dom, |host| dom_api::create_child(host, &owner)).unwrap();
    let id = dom.read(|cx| FrameId(cx.frame_id(cx.content_frame(owner.get(cx.gc)).unwrap())));
    // Showing its document is its caller's.
    assert!(dom.read(|cx| cx.content_document(owner.get(cx.gc)).is_none()));
    // Its DevTools token is its own.
    let (token, devtools) = dom.read(|cx| {
        (
            dom_api::frame_tree::token(cx, id).unwrap(),
            dom_api::frame_tree::devtools_token(cx, id).unwrap(),
        )
    });
    assert_eq!(token.0, devtools.0);
    assert_eq!(
        hooks(&dom),
        [
            "realm false false".to_owned(),
            format!("origin SameAs({:?})", tree.root),
            "told".to_owned(),
            format!(
                "made {} false {} https://a.test/",
                tree.root.0, devtools.0[0]
            ),
            view_made(&dom, id, &owner, &document),
        ]
    );
    let sandbox = sandbox_of(&dom, "allow-same-origin");
    assert_eq!(
        tree.told.borrow().made,
        [(
            LocalFrameToken(ROOT),
            "inner".to_owned(),
            false,
            None,
            sandbox
        )]
    );
    assert_eq!(
        made_document(&dom, &document),
        (
            true,
            Some("https://a.test".to_owned()),
            sandbox,
            false,
            // Its window's once its frame shows the document.
            String::new()
        )
    );
    assert_eq!(
        dom.read(|cx| cx.frame_name(cx.frame(id.0).unwrap())),
        "inner"
    );
    let mut frames = dom.1.frames.borrow_mut();
    assert!(frames.get(id).unwrap().initial);
    assert!(take_changed(&mut frames, tree.root));
    drop(frames);
    drop(tree);
}

/// A child frame script made is told so, with the script's stack if
/// DevTools wants the frames'; one sandboxed into an origin of its own
/// has a realm of an opaque origin and nothing of its parent's; one whose
/// parent set `document.domain` has a realm no other shares.
#[test]
fn a_child_frames_realm_is_of_its_sandbox_and_its_parents_domain() {
    let (dom, tree) = hosted_tree(false);
    *dom.1.script_stack.borrow_mut() = Some(Rc::from("at f"));
    let make = |attributes: &[(&str, &str)]| {
        let owner = new_iframe(&dom, &tree, attributes);
        let document = crate::with_host(&dom, |host| dom_api::create_child(host, &owner)).unwrap();
        (hooks(&dom)[1].clone(), document)
    };

    // Script's, its stack not wanted.
    let (origin, _) = make(&[]);
    assert_eq!(origin, format!("origin SameAs({:?})", tree.root));
    assert!(tree.told.borrow().made[0].2);
    assert_eq!(tree.told.borrow().made[0].3, None);
    dom.0.borrow().set_stacks_wanted(false, true);
    make(&[]);
    assert_eq!(tree.told.borrow().made[1].3.as_deref(), Some("at f"));

    // The parent's document sandboxed, the iframe not: its own flags are
    // told, both are its document's.
    change(&dom, |cx| {
        dom_api::set_document_sandbox(cx, tree.document.get(cx.gc), SandboxFlags::FORMS);
    });
    let (origin, document) = make(&[("sandbox", "allow-forms allow-same-origin")]);
    assert_eq!(origin, format!("origin SameAs({:?})", tree.root));
    let own = sandbox_of(&dom, "allow-forms allow-same-origin");
    assert_eq!(tree.told.borrow().made[2].4, own);
    assert_eq!(made_document(&dom, &document).2, own | SandboxFlags::FORMS);
    change(&dom, |cx| {
        dom_api::set_document_sandbox(cx, tree.document.get(cx.gc), SandboxFlags::NONE);
    });

    let (origin, document) = make(&[("sandbox", "")]);
    assert_eq!(origin, "origin Opaque");
    let (initial, origin, sandbox, cluster, _) = made_document(&dom, &document);
    assert!(initial && cluster);
    assert_eq!(origin, None);
    assert!(sandbox.contains(SandboxFlags::ORIGIN));

    change(&dom, |cx| {
        cx.set_document_domain(tree.document.get(cx.gc), "a.test".to_owned())
    });
    let (origin, document) = make(&[]);
    assert_eq!(origin, "origin Unshared");
    assert_eq!(
        made_document(&dom, &document).1.as_deref(),
        Some("https://a.test")
    );
    // Sandboxed into its own, whatever its parent set.
    let (origin, _) = make(&[("sandbox", "")]);
    assert_eq!(origin, "origin Opaque");
    drop(tree);
}

/// An iframe whose document no frame shows gets no child, and nothing is
/// asked of the engine; one put in a document gets its, filled and shown.
#[test]
fn an_iframe_put_in_a_shown_document_gets_its_frame() {
    let (dom, tree) = hosted_tree(false);
    let orphan = change(&dom, |cx| {
        let document = cx.create_document(true);
        cx.create_window(document);
        let owner = cx.create_element(document, QualName::html("iframe"));
        cx.append_child(document, owner).unwrap();
        cx.take_element_changes();
        cx.root(owner)
    });
    assert!(crate::with_host(&dom, |host| dom_api::create_child(host, &orphan)).is_none());
    assert!(hooks(&dom).is_empty());

    change(&dom, |cx| cx.take_element_changes());
    let owner = change(&dom, |cx| {
        let document = tree.document.get(cx.gc);
        let owner = cx.create_element(document, QualName::html("iframe"));
        cx.append_child(cx.first_child(document).unwrap(), owner)
            .unwrap();
        cx.root(owner)
    });
    crate::with_host(&dom, |host| dom_api::update_elements(host));
    assert_eq!(hooks(&dom).len(), 4);
    let filled = dom.read(|cx| {
        let shown = cx.content_document(owner.get(cx.gc)).unwrap();
        cx.body(shown).is_some()
    });
    assert!(filled);
    drop(tree);
}

const OPENED: [u8; 16] = [5; 16];

/// What the browser gives of a window it opened in this renderer.
fn opened_page(told: &Rc<RefCell<Told>>) -> dom_api::NewWindow {
    dom_api::NewWindow::Opened(Box::new(dom_api::OpenedPage {
        local_token: LocalFrameToken(OPENED),
        devtools_token: dom_api::DevToolsFrameToken(OPENED),
        hosts: dom_api::LocalRootHostBundle {
            frame_client: Some(Box::new(Client(told.clone(), false))),
            load_sink: Some(Box::new(Sink(Rc::default()))),
            input_monitor: None,
        },
        initial_loader: Some(7),
        focused: false,
        hidden: true,
    }))
}

fn open(dom: &crate::TestDom, tree: &Tree) -> dom_api::OpenedWindow {
    crate::with_host(dom, |host| {
        dom_api::open_window(
            host,
            &tree.document,
            &dom_api::WindowOpen {
                url: "https://b.test/",
                name: "popup",
                user_gesture: true,
                noopener: false,
                noreferrer: false,
                referrer_policy: protocol::network::ReferrerPolicy::Default,
                post_data: None,
                form_submission: false,
            },
        )
    })
}

/// A window the browser blocked or opened elsewhere makes nothing here;
/// one it opened here is a page of its opener's group and a local root
/// with the hosts given, made in this order: its root's records, its
/// realm of its opener's origin, the inspector told; then its document's
/// first state, its opener and name, and its record.
#[test]
fn a_window_opened_here_is_a_page_and_a_local_root() {
    let (dom, tree) = hosted_tree(false);
    assert!(matches!(open(&dom, &tree), dom_api::OpenedWindow::Blocked));
    tree.told.borrow_mut().answer = Some(dom_api::NewWindow::Ignored);
    assert!(matches!(open(&dom, &tree), dom_api::OpenedWindow::Ignored));
    assert!(hooks(&dom).is_empty());
    assert_eq!(
        tree.told.borrow().asked[0],
        ("https://b.test/".to_owned(), "popup".to_owned(), false)
    );
    assert_eq!(dom.read(|cx| cx.pages().len()), 1);

    let popup_told = Rc::new(RefCell::new(Told::default()));
    tree.told.borrow_mut().answer = Some(opened_page(&popup_told));
    let dom_api::OpenedWindow::Opened(document) = open(&dom, &tree) else {
        panic!("it opened here");
    };
    let root = dom.read(|cx| {
        dom_api::frame_tree::of_document_id(cx, cx.node_id(document.get(cx.gc))).unwrap()
    });
    assert_ne!(root, tree.root);
    assert_eq!(
        hooks(&dom),
        [
            "root".to_owned(),
            "realm false false".to_owned(),
            format!("origin SameAs({:?})", tree.root),
            format!("made {} true {} about:blank", root.0, OPENED[0]),
        ]
    );
    assert_eq!(
        made_document(&dom, &document),
        (
            true,
            Some("https://a.test".to_owned()),
            SandboxFlags::NONE,
            false,
            "popup".to_owned()
        )
    );
    let (group, focused, hidden, opener, by_script, loader, token, is_main) = dom.read(|cx| {
        let doc = document.get(cx.gc);
        let window = cx.window_of(doc).unwrap();
        let page = cx.document_page(doc).unwrap();
        let opener_page = cx.document_page(tree.document.get(cx.gc)).unwrap();
        (
            cx.page_group(page) == cx.page_group(opener_page)
                && !elise::Gc::ptr_eq(page, opener_page),
            cx.page_focused(window),
            cx.page_hidden(window),
            cx.window_opener(window).is_some_and(|opener| {
                opener.ptr_eq(cx.window_of(tree.document.get(cx.gc)).unwrap().into())
            }),
            cx.window_opened_by_script(window),
            cx.document_loader(doc).map(|loader| loader.loader),
            dom_api::frame_tree::token(cx, root),
            dom_api::frame_tree::is_main_frame(cx, root),
        )
    });
    assert!(group && !focused && hidden && opener && by_script && is_main);
    assert_eq!(loader, Some(7));
    assert_eq!(token, Some(LocalFrameToken(OPENED)));
    let frames = dom.1.frames.borrow();
    assert!(frames.get(root).unwrap().initial);
    let data = frames.local_root_data(root).unwrap();
    assert!(data.client.is_some() && data.load_sink.is_some());
    drop(frames);
    drop(tree);
}

/// A window opened by a document whose sandbox goes on to the windows it
/// opens is sandboxed so, of an opaque origin if that says; by one that
/// set `document.domain`, of a realm no other shares.
#[test]
fn a_window_openeds_realm_is_of_its_openers_sandbox_and_domain() {
    let (dom, tree) = hosted_tree(false);
    let origin_asked = |sandbox: SandboxFlags| {
        change(&dom, |cx| {
            dom_api::set_document_sandbox(cx, tree.document.get(cx.gc), sandbox)
        });
        tree.told.borrow_mut().answer = Some(opened_page(&Rc::default()));
        let dom_api::OpenedWindow::Opened(document) = open(&dom, &tree) else {
            panic!("it opened here");
        };
        (hooks(&dom)[2].clone(), made_document(&dom, &document))
    };
    // Not propagated: none of it.
    let (origin, made) = origin_asked(SandboxFlags::ORIGIN | SandboxFlags::FORMS);
    assert_eq!(origin, format!("origin SameAs({:?})", tree.root));
    assert_eq!(made.2, SandboxFlags::NONE);

    let propagated = SandboxFlags::PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS | SandboxFlags::FORMS;
    let (origin, made) = origin_asked(propagated);
    assert_eq!(origin, format!("origin SameAs({:?})", tree.root));
    assert_eq!(made.2, propagated);
    assert!(!made.3);

    let (origin, made) = origin_asked(propagated | SandboxFlags::ORIGIN);
    assert_eq!(origin, "origin Opaque");
    assert!(made.3);

    change(&dom, |cx| {
        cx.set_document_domain(tree.document.get(cx.gc), "a.test".to_owned())
    });
    let (origin, _) = origin_asked(SandboxFlags::NONE);
    assert_eq!(origin, "origin Unshared");
    drop(tree);
}

/// The initial `about:blank` this renderer makes itself has the Content
/// Security Policies of the document that made it (the same list, not a
/// copy): a child frame's and a proxy swapped for a frame's its parent's.
#[test]
fn an_initial_about_blank_has_its_makers_content_security_policies() {
    use site::csp::{Delivery, Disposition, Policy, SelfSource};

    let (dom, tree) = hosted_tree(false);
    let policies: std::sync::Arc<[Policy]> = [Policy::parse(
        "img-src 'self'",
        Disposition::Enforce,
        Delivery::Header,
        &SelfSource::new("https", "a.test", Some(443)),
    )]
    .into();
    let has_them = |document: &dom::NodeRoot, what: &str| {
        let got = dom.read(|cx| cx.document_content_security_policies(document.get(cx.gc)));
        assert!(std::sync::Arc::ptr_eq(&got, &policies), "{what}");
    };
    // None yet: a child made now has none.
    let before = new_iframe(&dom, &tree, &[]);
    let document = crate::with_host(&dom, |host| dom_api::create_child(host, &before)).unwrap();
    assert!(
        dom.read(|cx| cx.document_content_security_policies(document.get(cx.gc)))
            .is_empty()
    );

    dom.read(|cx| {
        cx.set_document_content_security_policies(tree.document.get(cx.gc), policies.clone());
    });
    let owner = new_iframe(&dom, &tree, &[]);
    let document = crate::with_host(&dom, |host| dom_api::create_child(host, &owner)).unwrap();
    has_them(&document, "a child frame's");

    let owner = dom.read(|cx| cx.root(dom_api::frame_tree::owner(cx, tree.remote).unwrap()));
    crate::with_host(&dom, |host| {
        dom_api::swap_remote_to_local(
            host,
            RemoteFrameToken(REMOTE),
            LocalFrameToken([8; 16]),
            dom_api::DevToolsFrameToken([6; 16]),
            SandboxFlags::NONE,
        )
    })
    .unwrap();
    let document = dom.read(|cx| cx.root(cx.content_document(owner.get(cx.gc)).unwrap()));
    has_them(&document, "a swapped proxy's");
    drop(tree);
}

/// A proxy at an iframe swapped for a frame here: the proxy's frame goes,
/// then the realm is made with the proxy's window to take its global
/// proxy from, of its parent's origin; its frame, the inspector told (the
/// browser is not: it asked); its document filled and shown, its window
/// named as the proxy was; its record and view. One whose iframe is out
/// of its document only goes; one unknown is nothing.
#[test]
fn a_proxy_swapped_for_a_child_hands_its_window_on() {
    let (dom, tree) = hosted_tree(false);
    logged(&dom, &tree);
    let swap = |token: [u8; 16], sandbox: SandboxFlags| {
        crate::with_host(&dom, |host| {
            dom_api::swap_remote_to_local(
                host,
                RemoteFrameToken(token),
                LocalFrameToken([8; 16]),
                dom_api::DevToolsFrameToken([6; 16]),
                sandbox,
            )
        })
    };
    assert_eq!(swap([77; 16], SandboxFlags::NONE), None);
    assert!(hooks(&dom).is_empty());
    change(&dom, |cx| {
        cx.set_remote_window_name(tree.remote_window.get(cx.gc), "far".to_owned())
    });
    let owner = dom.read(|cx| cx.root(dom_api::frame_tree::owner(cx, tree.remote).unwrap()));
    take_changed(&mut dom.1.frames.borrow_mut(), tree.root);
    // Its parent's document's flags are its own too.
    change(&dom, |cx| {
        dom_api::set_document_sandbox(cx, tree.document.get(cx.gc), SandboxFlags::POPUPS);
    });

    let id = swap(REMOTE, SandboxFlags::FORMS).unwrap();
    // Its frame shows its document by now.
    let shown = dom.read(|cx| cx.root(cx.content_document(owner.get(cx.gc)).unwrap()));
    assert_eq!(
        hooks(&dom),
        [
            "realm false true".to_owned(),
            format!("origin SameAs({:?})", tree.root),
            format!("made {} false 6 https://a.test/", tree.root.0),
            view_made(&dom, id, &owner, &shown),
        ]
    );
    assert!(tree.told.borrow().made.is_empty());
    let (document, token, devtools, at_owner, filled, proxy_gone) = dom.read(|cx| {
        let owner = owner.get(cx.gc);
        let document = cx.content_document(owner).unwrap();
        (
            cx.root(document),
            dom_api::frame_tree::token(cx, id),
            dom_api::frame_tree::devtools_token(cx, id),
            cx.content_frame(owner)
                .map(|frame| FrameId(cx.frame_id(frame))),
            cx.body(document).is_some(),
            dom_api::frame_tree::remote_of_token(cx, RemoteFrameToken(REMOTE)).is_none(),
        )
    });
    assert_eq!(token, Some(LocalFrameToken([8; 16])));
    assert_eq!(devtools, Some(dom_api::DevToolsFrameToken([6; 16])));
    assert_eq!(at_owner, Some(id));
    assert!(filled && proxy_gone);
    assert_eq!(
        made_document(&dom, &document),
        (
            true,
            Some("https://a.test".to_owned()),
            SandboxFlags::FORMS | SandboxFlags::POPUPS,
            false,
            "far".to_owned()
        )
    );
    // Its origin is its parent's, not its URL's.
    change(&dom, |cx| {
        cx.set_document_url(document.get(cx.gc), "https://b.test/")
    });
    assert_eq!(
        made_document(&dom, &document).1.as_deref(),
        Some("https://a.test")
    );
    let mut frames = dom.1.frames.borrow_mut();
    assert!(frames.get(id).unwrap().initial);
    assert_eq!(frames.remote_frames().count(), 0);
    assert!(take_changed(&mut frames, tree.root));
    drop(frames);
    drop(tree);
}

/// A proxy whose iframe left its document, asked to be a frame here, only
/// goes: no realm is made. One sandboxed into its own origin, or whose
/// parent's document is, has a realm of an opaque origin.
#[test]
fn a_proxy_swapped_out_of_its_document_only_goes() {
    let (dom, tree) = hosted_tree(false);
    let swap = |sandbox: SandboxFlags| {
        crate::with_host(&dom, |host| {
            dom_api::swap_remote_to_local(
                host,
                RemoteFrameToken(REMOTE),
                LocalFrameToken([8; 16]),
                dom_api::DevToolsFrameToken([6; 16]),
                sandbox,
            )
        })
    };
    let owner = dom.read(|cx| cx.root(dom_api::frame_tree::owner(cx, tree.remote).unwrap()));
    change(&dom, |cx| {
        cx.remove(owner.get(cx.gc));
        cx.take_element_changes();
    });
    assert_eq!(swap(SandboxFlags::NONE), None);
    assert!(hooks(&dom).is_empty());
    assert_eq!(dom.1.frames.borrow().remote_frames().count(), 0);
    drop(tree);

    let (dom, tree) = hosted_tree(false);
    let swap = |sandbox: SandboxFlags| {
        crate::with_host(&dom, |host| {
            dom_api::swap_remote_to_local(
                host,
                RemoteFrameToken(REMOTE),
                LocalFrameToken([8; 16]),
                dom_api::DevToolsFrameToken([6; 16]),
                sandbox,
            )
        })
    };
    change(&dom, |cx| {
        cx.set_document_domain(tree.document.get(cx.gc), "a.test".to_owned())
    });
    let id = swap(SandboxFlags::ORIGIN).unwrap();
    assert_eq!(hooks(&dom)[1], "origin Opaque");
    let document = dom.1.frames.borrow().get(id).unwrap().document.clone();
    let (_, origin, sandbox, cluster, _) = made_document(&dom, &document);
    assert_eq!(origin, None);
    assert!(cluster && sandbox.contains(SandboxFlags::ORIGIN));
    drop(tree);

    let (dom, tree) = hosted_tree(false);
    change(&dom, |cx| {
        cx.set_document_domain(tree.document.get(cx.gc), "a.test".to_owned())
    });
    let id = crate::with_host(&dom, |host| {
        dom_api::swap_remote_to_local(
            host,
            RemoteFrameToken(REMOTE),
            LocalFrameToken([8; 16]),
            dom_api::DevToolsFrameToken([6; 16]),
            SandboxFlags::NONE,
        )
    });
    assert!(id.is_some());
    assert_eq!(hooks(&dom)[1], "origin Unshared");
    drop(tree);
}

/// What the browser says of a proxy is its frame's and its window's: its
/// sandbox flags, its name and origin, that it hasn't crashed, its page's
/// state. Of one unknown, nothing.
#[test]
fn what_the_browser_tells_of_a_proxy_is_its_windows() {
    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, false);
    let told = dom_api::FrameReplicationState {
        name: dom_api::bounded_frame_name("far"),
        user_activated: true,
    };
    assert!(!frames.update_replication_state(&mut dom, RemoteFrameToken([77; 16]), &told));
    assert!(frames.mark_remote_crashed(&dom, RemoteFrameToken(REMOTE)));
    assert!(frames.update_replication_state(&mut dom, RemoteFrameToken(REMOTE), &told));
    assert!(frames.remote_frames().all(|remote| !remote.crashed));
    frames.set_remote_page_state(&mut dom, RemoteFrameToken(REMOTE), true, 4);
    frames.set_remote_page_state(&mut dom, RemoteFrameToken([77; 16]), false, 9);
    let (name, page) = dom.read(|cx| {
        let window = tree.remote_window.get(cx.gc);
        assert!(cx.frame_user_activated(cx.frame(tree.remote.0).unwrap()));
        (
            cx.remote_window_name(window),
            cx.remote_window_page_state(window),
        )
    });
    assert_eq!(name, "far");
    assert_eq!(page, (true, 4));
    drop((tree, frames));
}

/// What the browser says of a frame here is its window's: that script
/// opened its local root's (the windows to come too), its name. A frame's
/// document is the one it shows; a local root's frames changed is told
/// once; a frame's parent here comes with its iframe.
#[test]
fn what_the_browser_tells_of_a_frame_here_is_its_windows() {
    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, false);
    let window = |dom: &Dom, document: &NodeRoot| {
        dom.read(|cx| {
            let window = cx.window_of(document.get(cx.gc)).unwrap();
            (cx.window_opened_by_script(window), cx.window_name(window))
        })
    };
    assert_eq!(window(&dom, &tree.document), (false, String::new()));
    frames.set_opened_by_script(&mut dom, tree.root);
    frames.set_frame_name(&mut dom, tree.child, "inner");
    assert_eq!(window(&dom, &tree.document), (true, String::new()));
    assert_eq!(
        window(&dom, &tree.child_document),
        (false, "inner".to_owned())
    );
    // One not here: nothing.
    frames.set_opened_by_script(&mut dom, tree.remote);
    frames.set_frame_name(&mut dom, tree.remote, "none");
    assert!(dom.read(|cx| {
        let remote = cx.frame(tree.remote.0).unwrap();
        !cx.frame_opened_by_script(remote) && cx.frame_name(remote).is_empty()
    }));

    let same = |a: Option<NodeRoot>, b: &NodeRoot| {
        a.is_some_and(|a| dom.read(|cx| elise::Gc::ptr_eq(a.get(cx.gc), b.get(cx.gc))))
    };
    assert!(same(frames.document(tree.child), &tree.child_document));
    assert!(frames.document(tree.remote).is_none());
    let (parent, owner) = dom_api::frame_tree::local_parent_and_owner(&dom, tree.child).unwrap();
    assert_eq!(parent, tree.root);
    assert!(same(Some(owner), &tree.local_owner));
    assert!(dom_api::frame_tree::local_parent_and_owner(&dom, tree.root).is_none());

    assert!(!frames.take_changed(tree.root));
    frames.local_root_data_mut(tree.root).unwrap().changed = true;
    assert!(frames.take_changed(tree.root));
    assert!(!frames.take_changed(tree.root));
    assert!(!frames.take_changed(tree.child));

    // Its host from now on is the one set.
    let told = Rc::new(RefCell::new(Told::default()));
    frames.set_client(tree.root, Box::new(Client(told.clone(), false)));
    frames.set_client(tree.child, Box::new(Client(Rc::default(), false)));
    frames.discard_remote_child(
        &dom,
        tree.root,
        &[tree.remote],
        Some(FrameToken::Remote(RemoteFrameToken(REMOTE))),
    );
    assert_eq!(told.borrow().detached.len(), 1);
    assert!(tree.told.borrow().detached.is_empty());
    drop((tree, frames));
}

/// A loads' host that notes each frame gone among what is asked of the
/// engine.
struct LoggedSink(Rc<RefCell<Vec<String>>>);

impl dom_api::LoadSink for LoggedSink {
    fn start_fetch(
        &mut self,
        _: FrameId,
        _: &dom::FetchRequest,
        _: &dom_api::FetchOrigin,
    ) -> Option<u64> {
        None
    }
    fn cancel_fetch(&mut self, _: u64) {}
    fn register_blob_url(&self, _: FrameId, _: u64, _: &str, _: &dom::BlobData) {}
    fn revoke_blob_url(&self, _: u64, _: &str) {}
    fn frame_gone(&self, frame: FrameId) {
        self.0.borrow_mut().push(format!("sink {}", frame.0));
    }
}

/// `tree` with its loads' host noting each frame gone among the hooks.
fn sunk(dom: &crate::TestDom, tree: &Tree) {
    dom.1
        .frames
        .borrow_mut()
        .local_root_data_mut(tree.root)
        .unwrap()
        .load_sink = Some(Box::new(LoggedSink(dom.1.frame_hooks.clone())));
}

/// A new local root is a frame of its page with no parent, known by its
/// tokens, the page's main frame if it is its first. One destroyed takes
/// its frames and proxies with it, in this order: the workers, the
/// documents and the frame out of the tree, the openers, the loads' host,
/// and the engine's own last. One with no document goes too; one that is
/// none is nothing.
#[test]
fn a_local_root_comes_with_its_frame_and_goes_with_all_below_it() {
    let (dom, tree) = hosted_tree(false);
    sunk(&dom, &tree);
    let page = dom.read(|cx| dom_api::frame_tree::page(cx, tree.root).unwrap());
    let second = dom.1.frames.borrow_mut().new_local_root(
        &mut dom.0.borrow_mut(),
        page,
        LocalFrameToken([5; 16]),
        dom_api::DevToolsFrameToken([6; 16]),
        (),
    );
    {
        let frames = dom.1.frames.borrow();
        let dom = dom.0.borrow();
        assert!(frames.has_local_root(second));
        assert_eq!(
            frames.of_token(&dom, LocalFrameToken([5; 16])),
            Some(second)
        );
        assert_eq!(
            frames.devtools_token(&dom, second),
            Some(dom_api::DevToolsFrameToken([6; 16]))
        );
        assert_eq!(frames.page_of(&dom, second), Some(page));
        // Not its page's first.
        assert!(!frames.is_main_frame(&dom, second));
    }

    let nested = nested_proxy(&dom, &tree);
    // Its window's opener goes with it.
    change(&dom, |cx| {
        let window = cx.window_of(tree.document.get(cx.gc)).unwrap();
        cx.set_window_opener(window, Some(tree.remote_window.get(cx.gc).into()));
    });
    let removed = crate::with_host(&dom, |host| dom_api::destroy_local_root(host, tree.root));
    let ids: Vec<FrameId> = removed.unwrap().iter().map(|frame| frame.id).collect();
    assert_eq!(ids, [tree.root, tree.child]);
    assert_eq!(
        hooks(&dom),
        [
            "workers 2".to_owned(),
            format!("sink {}", tree.root.0),
            format!("sink {}", tree.child.0),
            format!("realms {},{}", tree.root.0, tree.child.0),
            format!("gone {0} {0} true", tree.root.0),
        ]
    );
    let (opener, remote_there) = dom.read(|cx| {
        let window = cx.window_of(tree.document.get(cx.gc)).unwrap();
        (
            cx.window_opener(window).is_some(),
            cx.frame(tree.remote.0).is_some(),
        )
    });
    assert!(!opener && !remote_there);
    assert!(dom.read(|cx| {
        cx.is_discarded(tree.document.get(cx.gc)) && cx.is_discarded(tree.child_document.get(cx.gc))
    }));
    {
        let frames = dom.1.frames.borrow();
        assert!(!frames.has_local_root(tree.root));
        assert!(frames.get(tree.child).is_none());
        // The proxy below its proxy too.
        assert!(dom.read(|cx| cx.frame(nested.0).is_none()));
        assert_eq!(frames.remote_frames().count(), 0);
        assert!(frames.has_local_root(second));
    }
    assert!(crate::with_host(&dom, |host| dom_api::destroy_local_root(host, tree.root)).is_none());
    assert!(hooks(&dom).is_empty());

    // One that never had a document.
    let removed = crate::with_host(&dom, |host| dom_api::destroy_local_root(host, second));
    assert!(removed.unwrap().is_empty());
    assert_eq!(
        hooks(&dom),
        [
            "workers 0".to_owned(),
            format!("gone {0} {0} true", second.0)
        ]
    );
    assert!(!dom.1.frames.borrow().has_local_root(second));
    drop(tree);
}

/// A main frame whose document goes to another process leaves a proxy:
/// its realm is told its window leaves, the proxy's window is made and
/// what had the old window as its opener has that one, the local root
/// goes as any, and the proxy, the page's main frame from then, takes the
/// global proxy of the realm that went. A root with no document stays.
#[test]
fn a_main_frame_gone_to_another_process_leaves_a_proxy() {
    const NEW: [u8; 16] = [9; 16];
    const OTHER: [u8; 16] = [8; 16];
    let (dom, tree) = hosted_tree(false);
    let page = dom.read(|cx| dom_api::frame_tree::page(cx, tree.root).unwrap());
    // A window of another page that this one opened.
    let other = change(&dom, |cx| {
        let page = cx.create_page(None, false, false);
        let window = cx.create_remote_window(
            OTHER,
            String::new(),
            dom::RemoteWindowParent::Top(Some(page)),
        );
        let opener = cx.window_of(tree.document.get(cx.gc)).unwrap();
        cx.set_remote_window_opener(window, Some(opener.into()));
        (
            dom_api::frame_tree::of_remote_window(cx, window).unwrap(),
            Persistent::new(cx.gc, window),
        )
    });
    dom.1.frames.borrow_mut().push_remote(RemoteFrame {
        id: other.0,
        surface_id: None,
        crashed: false,
    });
    let init = |page| dom_api::RemoteFrameInit {
        token: RemoteFrameToken(NEW),
        devtools_token: dom_api::DevToolsFrameToken([7; 16]),
        page,
        parent: None,
        previous_sibling: None,
        is_main_frame: true,
        replication: dom_api::FrameReplicationState {
            name: dom_api::bounded_frame_name("moved"),
            ..Default::default()
        },
    };

    // One with no document: nothing.
    let bare = dom.1.frames.borrow_mut().new_local_root(
        &mut dom.0.borrow_mut(),
        page,
        LocalFrameToken([5; 16]),
        dom_api::DevToolsFrameToken([6; 16]),
        (),
    );
    assert!(!crate::with_host(&dom, |host| {
        dom_api::swap_local_root_to_remote(host, bare, init(page))
    }));
    assert!(hooks(&dom).is_empty());
    assert!(dom.1.frames.borrow().has_local_root(bare));

    assert!(crate::with_host(&dom, |host| {
        dom_api::swap_local_root_to_remote(host, tree.root, init(page))
    }));
    assert_eq!(
        hooks(&dom),
        [
            format!("leaving {}", tree.root.0),
            "workers 2".to_owned(),
            format!("realms {},{}", tree.root.0, tree.child.0),
            format!("gone {0} {0} true", tree.root.0),
            "proxy true".to_owned(),
        ]
    );
    let (main, devtools, name, opener_is_proxy) = dom.read(|cx| {
        let id = dom_api::frame_tree::remote_of_token(cx, RemoteFrameToken(NEW)).unwrap();
        let window = dom_api::frame_tree::remote_window(cx, id).unwrap();
        (
            dom_api::frame_tree::is_main_frame(cx, id),
            dom_api::frame_tree::devtools_token(cx, id),
            cx.remote_window_name(window),
            matches!(
                cx.remote_window_opener(other.1.get(cx.gc)),
                Some(dom::DomWindow::Remote(opener)) if elise::Gc::ptr_eq(opener, window)
            ),
        )
    });
    assert!(main && opener_is_proxy);
    assert_eq!(devtools, Some(dom_api::DevToolsFrameToken([7; 16])));
    assert_eq!(name, "moved");
    let frames = dom.1.frames.borrow();
    assert!(!frames.has_local_root(tree.root));
    assert!(
        frames
            .remote(&dom.0.borrow(), RemoteFrameToken(NEW))
            .is_some_and(|id| frames.remote_frames().any(|remote| remote.id == id))
    );
    drop(frames);
    drop((tree, other));
}

/// A proxy below `tree`'s proxy, as the browser tells of a frame of
/// another process inside one: its number.
fn nested_proxy(dom: &crate::TestDom, tree: &Tree) -> FrameId {
    let id = change(dom, |cx| {
        let window = cx.create_remote_window(
            [0x77; 16],
            String::new(),
            dom::RemoteWindowParent::Remote {
                parent: tree.remote_window.get(cx.gc),
                previous: None,
            },
        );
        dom_api::frame_tree::of_remote_window(cx, window).unwrap()
    });
    dom.1.frames.borrow_mut().push_remote(RemoteFrame {
        id,
        surface_id: None,
        crashed: false,
    });
    id
}

/// The iframe of a frame of another process taken out of its document:
/// the proxies below its proxy go with it, their records too.
#[test]
fn a_removed_iframes_proxy_takes_those_below_it() {
    let (dom, tree) = hosted_tree(false);
    let nested = nested_proxy(&dom, &tree);
    assert_eq!(dom.1.frames.borrow().remote_frames().count(), 2);
    change(&dom, |cx| {
        // The proxy's iframe: the last in the root's document.
        let html = cx.first_child(tree.document.get(cx.gc)).unwrap();
        cx.remove(cx.last_child(html).unwrap());
    });
    crate::with_host(&dom, |host| dom_api::update_elements(host));
    assert!(dom.read(|cx| cx.frame(nested.0).is_none()));
    assert_eq!(dom.1.frames.borrow().remote_frames().count(), 0);
    assert_eq!(
        tree.told.borrow().detached,
        [FrameToken::Remote(RemoteFrameToken(REMOTE))]
    );
    drop(tree);
}

/// A local root's first document puts its frame where the browser said:
/// in the place of the proxy it replaces (the page's main frame, if that
/// was; what the proxy opened has the new window as its opener), or below
/// its parent of another process. Its window has the name, the opener and
/// that script opened it as the browser told; a later document's is left
/// as it is.
#[test]
fn a_local_roots_first_document_takes_its_place_in_the_tree() {
    const PROXY: [u8; 16] = [0x51; 16];
    let mut dom = Dom::new();
    let mut frames = Frames::new();
    let tree = make_tree(&mut dom, &mut frames, false);
    let shown = |dom: &mut Dom, frames: &mut Frames<TestFrames>, root: FrameId| {
        let document = dom.mutate(|cx| {
            let document = cx.create_document(true);
            cx.create_window(document);
            cx.set_frame_document(cx.frame(root.0).unwrap(), document);
            cx.root(document)
        });
        frames.set(LocalFrame::new(root, (), document.clone(), false));
        document
    };

    // A page whose main frame is a proxy, which opened another page.
    let (page, proxy, opened) = dom.mutate(|cx| {
        let page = cx.create_page(None, true, false);
        let window = cx.create_remote_window(
            PROXY,
            String::new(),
            dom::RemoteWindowParent::Top(Some(page)),
        );
        let proxy = dom_api::frame_tree::of_remote_window(cx, window).unwrap();
        dom_api::frame_tree::set_main_frame(cx, proxy);
        let other = cx.create_page(None, true, false);
        let opened = cx.create_remote_window(
            [0x52; 16],
            String::new(),
            dom::RemoteWindowParent::Top(Some(other)),
        );
        cx.set_remote_window_opener(opened, Some(window.into()));
        (
            dom_api::PageId(cx.page_id(page)),
            proxy,
            Persistent::new(cx.gc, opened),
        )
    });
    let opened_frame =
        dom.read(|cx| dom_api::frame_tree::of_remote_window(cx, opened.get(cx.gc)).unwrap());
    for id in [proxy, opened_frame] {
        frames.push_remote(RemoteFrame {
            id,
            surface_id: None,
            crashed: false,
        });
    }
    let root = frames.new_local_root(
        &mut dom,
        page,
        LocalFrameToken([0x53; 16]),
        dom_api::DevToolsFrameToken([0x53; 16]),
        (),
    );
    let named = |name: &str| dom_api::FrameReplicationState {
        name: dom_api::bounded_frame_name(name),
        ..Default::default()
    };
    frames.configure_local_root(
        &mut dom,
        root,
        true,
        None,
        named("named"),
        Some(RemoteFrameToken(PROXY)),
    );
    {
        let data = frames.local_root_data_mut(root).unwrap();
        data.opener = Some(FrameToken::Local(LocalFrameToken(ROOT)));
    }
    frames.set_opened_by_script(&mut dom, root);
    let replaced = frames.take_replaced(&dom, root);
    assert!(replaced.is_some());
    assert!(frames.take_replaced(&dom, root).is_none());
    let document = shown(&mut dom, &mut frames, root);
    frames.local_root_committed(&mut dom, root, &document, true, replaced.as_ref());

    let about = |dom: &Dom| {
        dom.read(|cx| {
            let window = cx.window_of(document.get(cx.gc)).unwrap();
            let opener = cx.window_of(tree.document.get(cx.gc)).unwrap();
            (
                cx.window_name(window),
                cx.window_opener(window)
                    .is_some_and(|its| its.ptr_eq(opener.into())),
                cx.window_opened_by_script(window),
                cx.remote_window_opener(opened.get(cx.gc))
                    .is_some_and(|its| its.ptr_eq(window.into())),
            )
        })
    };
    assert_eq!(about(&dom), ("named".to_owned(), true, true, true));
    assert!(frames.is_main_frame(&dom, root));
    assert!(dom.read(|cx| cx.frame(proxy.0).is_none()));
    assert!(frames.remote_frames().all(|remote| remote.id != proxy));
    assert!(frames.local_root_data(root).unwrap().opener.is_none());

    // A later document: what the browser told since is not its window's.
    {
        let data = frames.local_root_data_mut(root).unwrap();
        data.replication = named("other");
        data.opener = Some(FrameToken::Remote(RemoteFrameToken(REMOTE)));
    }
    frames.local_root_committed(&mut dom, root, &document, false, None);
    assert_eq!(about(&dom), ("named".to_owned(), true, true, true));
    assert!(frames.local_root_data(root).unwrap().opener.is_some());

    // One below a frame of another process: its child, once.
    let page = dom.read(|cx| dom_api::frame_tree::page(cx, tree.root).unwrap());
    let below = frames.new_local_root(
        &mut dom,
        page,
        LocalFrameToken([0x54; 16]),
        dom_api::DevToolsFrameToken([0x54; 16]),
        (),
    );
    frames.configure_local_root(
        &mut dom,
        below,
        false,
        Some(RemoteFrameToken(REMOTE)),
        named(""),
        None,
    );
    let document = shown(&mut dom, &mut frames, below);
    frames.local_root_committed(&mut dom, below, &document, true, None);
    // What the browser tells of after it stays after it as its next
    // document commits.
    let after = dom.mutate(|cx| {
        let window = cx.create_remote_window(
            [0x55; 16],
            String::new(),
            dom::RemoteWindowParent::Remote {
                parent: tree.remote_window.get(cx.gc),
                previous: cx.window_of(document.get(cx.gc)).map(Into::into),
            },
        );
        dom_api::frame_tree::of_remote_window(cx, window).unwrap()
    });
    frames.local_root_committed(&mut dom, below, &document, false, None);
    let children = dom.read(|cx| {
        let parent = cx.frame(tree.remote.0).unwrap();
        cx.frame_children(parent)
            .into_iter()
            .map(|child| FrameId(cx.frame_id(child)))
            .collect::<Vec<_>>()
    });
    assert_eq!(children, [below, after]);
    assert_eq!(
        dom.read(|cx| cx.window_name(cx.window_of(document.get(cx.gc)).unwrap())),
        ""
    );
    drop((tree, opened, replaced, frames));
}

/// What the engine is asked for the realm's origin of a document at `url`.
fn origin_of_url(url: &str) -> String {
    let origin = url::Url::parse(url).unwrap().origin();
    format!("origin {:?}", dom_api::RealmOrigin::Tuple(origin))
}

/// `frame` shown a new document at `url` (`install_new_document`).
fn install(
    dom: &crate::TestDom,
    frame: FrameId,
    url: &str,
    cross_origin_isolated: bool,
) -> Option<NodeRoot> {
    crate::with_host(dom, |host| {
        dom_api::install_new_document(
            host,
            frame,
            url,
            std::time::Instant::now(),
            cross_origin_isolated,
            false,
            SandboxFlags::NONE,
            None,
        )
    })
}

/// A child frame shown a new document, in this order: the frames in the
/// one before go; its realm is left; a new one is made, with the window
/// proxy of the one before, of its URL's origin; the frame shows the new
/// document, loading, which the browser is told of before the inspector
/// hears of the realm; the workers of the one before end; its record is
/// the new document's, the frame the same one.
#[test]
fn a_child_frame_shown_a_new_document_leaves_its_realm_for_a_new_one() {
    const URL: &str = "https://b.test/next";
    let (mut dom, tree) = hosted_tree(false);
    let inner = grandchild(&mut dom, &tree);
    logged(&dom, &tree);
    let before = dom.read(|cx| cx.node_id(tree.child_document.get(cx.gc)));
    let document = install(&dom, tree.child, URL, true).expect("a frame that is there");
    let id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
    assert_ne!(id, before);
    assert_eq!(
        hooks(&dom),
        [
            "workers 1".to_owned(),
            format!("realms {}", inner.0),
            format!("left {} false", tree.child.0),
            format!("realm true of {before:?}"),
            origin_of_url(URL),
            "told".to_owned(),
            format!("made {} false {} {URL}", tree.root.0, CHILD[0]),
            "workers 1".to_owned(),
        ]
    );
    assert_eq!(
        tree.told.borrow().documents,
        [(dom_api::DevToolsFrameToken(CHILD), id)]
    );
    let (shown, ready, source) = dom.read(|cx| {
        let new = document.get(cx.gc);
        (
            cx.content_document(tree.local_owner.get(cx.gc))
                .map(|shown| cx.node_id(shown)),
            cx.ready_state(new),
            dom_api::same_origin(cx, new, tree.document.get(cx.gc)),
        )
    });
    assert_eq!(shown, Some(id));
    assert_eq!(ready, dom::DocumentReadyState::Loading);
    assert!(!source, "its origin is its URL's, not its parent's");
    {
        let frames = dom.1.frames.borrow();
        let record = frames.get(tree.child).expect("the frame, the same one");
        assert!(!record.initial);
        let same = dom.read(|cx| cx.node_id(record.document.get(cx.gc)) == id);
        assert!(same);
        assert!(frames.get(inner).is_none());
        assert_eq!(frames.of_document(&dom.dom(), before).map(|f| f.id), None);
    }
    drop((tree, document));
}

/// An `about:` document in a child frame is of its parent's origin: the
/// realm's as its parent's frame's, or no other's by the engine's check
/// once the parent has set `document.domain`; the document's its
/// parent's. A `javascript:` URL's document has its parent's origin too,
/// and its realm follows. Each has it as its parent had it then: it keeps
/// it once its frame is gone.
#[test]
fn an_about_document_in_a_child_frame_is_of_its_parents_origin() {
    let (dom, tree) = hosted_tree(false);
    let origin = |hooks: Vec<String>| {
        hooks
            .into_iter()
            .find(|hook| hook.starts_with("origin "))
            .unwrap()
    };
    let same = |document: &NodeRoot| {
        dom.read(|cx| dom_api::same_origin(cx, document.get(cx.gc), tree.document.get(cx.gc)))
    };
    let blank = install(&dom, tree.child, "about:blank", false).unwrap();
    assert_eq!(
        origin(hooks(&dom)),
        format!("origin {:?}", dom_api::RealmOrigin::SameAs(tree.root))
    );
    assert!(same(&blank));
    let script = install(&dom, tree.child, "javascript:1", false).unwrap();
    assert_eq!(
        origin(hooks(&dom)),
        format!("origin {:?}", dom_api::RealmOrigin::SameAs(tree.root))
    );
    assert!(same(&script));
    change(&dom, |cx| {
        cx.set_document_domain(tree.document.get(cx.gc), "a.test".to_owned());
    });
    let after = install(&dom, tree.child, "about:blank", false).unwrap();
    assert_eq!(origin(hooks(&dom)), "origin Unshared");
    assert!(same(&after));
    // No frame shows the first two now, and the third's goes.
    change(&dom, |cx| {
        cx.detach_frame(cx.frame(tree.child.0).unwrap());
    });
    assert!(same(&blank), "an about: document's, kept");
    assert!(same(&script), "a javascript: URL's document's, kept");
    assert!(same(&after));
    drop((tree, blank, script, after));
}

/// A local root shown a new document: its realm is left as a local
/// root's; the new one has the window proxy of the one before; the
/// inspector hears of it as a local root's; then the frames that were in
/// the document before go, as an iframe's taken out, the browser told of
/// each. Not told of the document: the browser committed it.
#[test]
fn a_local_root_shown_a_new_document_takes_the_frames_of_the_one_before() {
    const URL: &str = "https://a.test/next";
    let (dom, tree) = hosted_tree(false);
    logged(&dom, &tree);
    let before = dom.read(|cx| cx.node_id(tree.document.get(cx.gc)));
    let document = install(&dom, tree.root, URL, false).unwrap();
    assert_eq!(
        hooks(&dom),
        [
            format!("left {} true", tree.root.0),
            format!("realm false of {before:?}"),
            origin_of_url(URL),
            format!("made {} true {} {URL}", tree.root.0, ROOT[0]),
            "workers 1".to_owned(),
            "workers 1".to_owned(),
            format!("realms {}", tree.child.0),
        ]
    );
    assert!(tree.told.borrow().documents.is_empty());
    assert_eq!(
        tree.told.borrow().detached,
        [
            FrameToken::Local(LocalFrameToken(CHILD)),
            FrameToken::Remote(RemoteFrameToken(REMOTE)),
        ]
    );
    let frames = dom.1.frames.borrow();
    assert!(frames.get(tree.child).is_none());
    assert!(
        frames
            .remote(&dom.dom(), RemoteFrameToken(REMOTE))
            .is_none()
    );
    let shown = frames.document(tree.root).unwrap();
    let same = dom.read(|cx| cx.node_id(shown.get(cx.gc)) == cx.node_id(document.get(cx.gc)));
    assert!(same);
    drop(frames);
    drop((tree, document, shown));
}

/// A local root shown a new document starts its input state over: where
/// the pointer last was is the document before's.
#[test]
fn a_local_root_shown_a_new_document_starts_its_input_state_over() {
    let (dom, tree) = hosted_tree(false);
    let handler = |dom: &crate::TestDom| {
        let mut frames = dom.1.frames.borrow_mut();
        std::mem::take(&mut frames.local_root_data_mut(tree.root).unwrap().event_handler)
    };
    let put = |dom: &crate::TestDom, handler: dom_api::EventHandler| {
        let mut frames = dom.1.frames.borrow_mut();
        frames.local_root_data_mut(tree.root).unwrap().event_handler = handler;
    };
    let mut state = handler(&dom);
    let moved = dom_api::MouseInput {
        action: dom_api::MouseAction::Move,
        point: gfx::PointF::new(1.0, 1.0),
        buttons: 0,
        modifiers: 0,
    };
    crate::with_host(&dom, |host| {
        state.handle_mouse(host, &tree.document, &moved);
        assert!(state.recompute_under_mouse(host, &tree.document).is_some());
    });
    put(&dom, state);
    let document = install(&dom, tree.root, "https://a.test/next", false).unwrap();
    let mut state = handler(&dom);
    crate::with_host(&dom, |host| {
        assert!(state.recompute_under_mouse(host, &document).is_none());
    });
    drop((tree, document));
}

/// A frame that went, or a proxy's, is shown no document: nothing is
/// asked of the engine.
#[test]
fn a_frame_that_went_is_shown_no_document() {
    let (dom, tree) = hosted_tree(false);
    assert!(install(&dom, FrameId(u64::MAX), "https://a.test/", false).is_none());
    assert!(install(&dom, tree.remote, "https://a.test/", false).is_none());
    assert_eq!(hooks(&dom), [""; 0]);
    drop(tree);
}
