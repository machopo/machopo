//! What happens to an engine's frames with nothing of the engine's
//! (`Frames`'s operations, `navigate_child`): a navigation booked on its
//! frame, the frames' host told, a local root marked changed, the openers
//! that were a window gone or replaced.

use std::cell::RefCell;
use std::rc::Rc;

use dom::{Dom, NodeRoot, QualName};
use dom_api::{
    ChildNavigation, FrameId, FrameToken, Frames, LocalFrame, LocalFrameToken, Pending,
    RemoteFrame, RemoteFrameToken, WindowRoot,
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
    activations: usize,
    detached: Vec<FrameToken>,
}

/// A frame's host that keeps what it was told, and takes no navigation
/// unless `takes`.
struct Client(Rc<RefCell<Told>>, bool);

impl dom_api::FrameClient for Client {
    fn child_frame_created(&mut self, _: &dom_api::ChildFrameMade<'_>, _: &Dom) {}
    fn child_document_created(&mut self, _: dom_api::DevToolsFrameToken, _: dom::NodeId) {}
    fn frame_detached(&mut self, frame: FrameToken) {
        self.0.borrow_mut().detached.push(frame);
    }
    fn did_notify_user_activation(&mut self) {
        self.0.borrow_mut().activations += 1;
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
    frames.discard_remote_child(&dom, tree.root, tree.remote, Some(token));
    assert!(take_changed(&mut frames, tree.root));
    assert_eq!(tree.told.borrow().detached, [token]);
    // Its record is gone: nothing the second time.
    frames.discard_remote_child(&dom, tree.root, tree.remote, Some(token));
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

/// A proxy whose opener is a window that is replaced has the new one; one
/// whose opener's document went has none.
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

    // Another's document gone: it keeps its own.
    frames.clear_openers_to(&mut dom, [&tree.child_document]);
    assert!(opener_of(&dom, Some(&tree.document)));
    frames.clear_openers_to(&mut dom, [&tree.document]);
    assert!(opener_of(&dom, None));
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
    assert_eq!(tree.told.borrow().activations, 1);
    let stray = dom.mutate(|cx| cx.root(cx.create_document(true)));
    frames.notify_user_activation(&dom, &stray);
    assert_eq!(tree.told.borrow().activations, 1);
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
    assert_eq!(tree.told.borrow().activations, 1);
    drop(tree);
}
