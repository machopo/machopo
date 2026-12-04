//! The frame tree: a frame is an object of the heap, numbered by the DOM
//! and found by its number until it is detached; a child frame hangs
//! under the frame of its `<iframe>`'s document, of its page; an
//! `<iframe>`'s content document, a document's `<iframe>` and its page
//! are read through its frame; detaching takes a frame and those below it
//! out, their documents discarded and of no page.

use dom::{Cx, Dom, DomWindow, Frame, NodeRef, QualName, RemoteWindowParent};
use elise::Gc;

/// A document with a window and a `<body>`, shown by `frame` if there is
/// one: the `<body>`.
fn shown<'gc>(cx: &Cx<'_, 'gc>, frame: Option<Gc<'gc, Frame>>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    let html = cx.create_element(document, QualName::html("html"));
    cx.append_child(document, html).unwrap();
    let body = cx.create_element(document, QualName::html("body"));
    cx.append_child(html, body).unwrap();
    if let Some(frame) = frame {
        cx.set_frame_document(frame, document);
    }
    body
}

/// An `<iframe>` in `body` with a frame that shows a new document: the
/// iframe, its frame and the document's `<body>`.
fn child<'gc>(
    cx: &Cx<'_, 'gc>,
    body: NodeRef<'gc>,
) -> (NodeRef<'gc>, Gc<'gc, Frame>, NodeRef<'gc>) {
    let iframe = cx.create_element(cx.document_of(body), QualName::html("iframe"));
    cx.append_child(body, iframe).unwrap();
    let frame = cx.create_child_frame(iframe);
    (iframe, frame, shown(cx, Some(frame)))
}

/// A remote window under the remote `parent`, after `previous`.
fn remote_child<'gc>(
    cx: &Cx<'_, 'gc>,
    token: u8,
    parent: Gc<'gc, dom::RemoteWindow>,
    previous: Option<DomWindow<'gc>>,
) -> Gc<'gc, dom::RemoteWindow> {
    cx.create_remote_window(
        [token; 16],
        String::new(),
        RemoteWindowParent::Remote { parent, previous },
    )
}

fn ids<'gc>(cx: &Cx<'_, 'gc>, frames: &[Gc<'gc, Frame>]) -> Vec<u64> {
    frames.iter().map(|&frame| cx.frame_id(frame)).collect()
}

#[test]
fn frames_are_numbered_and_found_until_detached() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        assert!(cx.frame(1).is_none());
        let page = cx.create_page(None, false, false);
        let a = cx.create_frame(Some(page));
        let b = cx.create_frame(None);
        assert_eq!(ids(cx, &[a, b]), [1, 2]);
        assert!(Gc::ptr_eq(cx.frame(1).unwrap(), a) && Gc::ptr_eq(cx.frame(2).unwrap(), b));
        assert!(Gc::ptr_eq(cx.frame_page(a).unwrap(), page) && cx.frame_page(b).is_none());
        // A root: no parent, no iframe, no document yet.
        assert!(cx.frame_parent(a).is_none() && cx.frame_owner_element(a).is_none());
        assert!(cx.frame_document(a).is_none() && !cx.frame_detached(a));

        assert_eq!(cx.detach_frame(a), [1]);
        assert!(cx.frame_detached(a) && cx.frame(1).is_none());
        assert!(Gc::ptr_eq(cx.frame(2).unwrap(), b));
        // Nothing for one detached already; a number is not given twice.
        assert!(cx.detach_frame(a).is_empty());
        assert_eq!(cx.frame_id(cx.create_frame(None)), 3);
    });
}

#[test]
fn a_frame_in_a_tree_is_kept_by_the_dom() {
    let mut dom = Dom::new();
    let id = dom.mutate(|cx| cx.frame_id(cx.create_frame(None)));
    dom.collect();
    dom.read(|cx| assert_eq!(cx.frame(id).map(|frame| cx.frame_id(frame)), Some(id)));
}

#[test]
fn a_child_frame_hangs_under_its_iframes_documents_frame() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let root = cx.create_frame(Some(page));
        let body = shown(cx, Some(root));
        let top = cx.document_of(body);
        let (first_iframe, first, first_body) = child(cx, body);
        let (second_iframe, second, _) = child(cx, body);
        let (inner_iframe, inner, inner_body) = child(cx, first_body);

        // In the order they were made, each under its iframe's document's.
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[first, second]));
        assert_eq!(ids(cx, &cx.frame_children(first)), ids(cx, &[inner]));
        assert!(cx.frame_children(second).is_empty());
        assert_eq!(
            ids(cx, &cx.frame_descendants(root)),
            ids(cx, &[first, second, inner]),
            "each parent before its children"
        );
        assert!(Gc::ptr_eq(cx.frame_parent(inner).unwrap(), first));
        assert!(Gc::ptr_eq(cx.frame_parent(second).unwrap(), root));
        assert!(Gc::ptr_eq(cx.frame_local_root(inner), root));
        assert!(Gc::ptr_eq(cx.frame_local_root(root), root));

        // Its iframe's, both ways; of its parent's page.
        assert!(Gc::ptr_eq(cx.content_frame(inner_iframe).unwrap(), inner));
        assert!(Gc::ptr_eq(
            cx.frame_owner_element(first).unwrap(),
            first_iframe
        ));
        assert!(Gc::ptr_eq(cx.frame_page(inner).unwrap(), page));

        // What the DOM reads through the frame.
        let first_document = cx.document_of(first_body);
        assert!(Gc::ptr_eq(
            cx.frame_of_document(first_document).unwrap(),
            first
        ));
        assert!(Gc::ptr_eq(
            cx.content_document(first_iframe).unwrap(),
            first_document
        ));
        assert!(Gc::ptr_eq(
            cx.frame_owner(first_document).unwrap(),
            first_iframe
        ));
        assert!(cx.frame_owner(top).is_none());
        assert!(Gc::ptr_eq(
            cx.document_page(cx.document_of(inner_body)).unwrap(),
            page
        ));
        assert!(cx.content_frame(body).is_none());
        let _ = second_iframe;
    });
}

#[test]
fn a_frame_of_a_document_no_frame_shows_has_no_parent_nor_page() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = shown(cx, None);
        let iframe = cx.create_element(cx.document_of(body), QualName::html("iframe"));
        cx.append_child(body, iframe).unwrap();
        let frame = cx.create_child_frame(iframe);
        assert!(cx.frame_parent(frame).is_none() && cx.frame_page(frame).is_none());
        assert!(Gc::ptr_eq(cx.content_frame(iframe).unwrap(), frame));
        assert!(cx.content_document(iframe).is_none(), "it shows none yet");
    });
}

#[test]
fn a_frame_that_shows_another_document_drops_the_one_before() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let root = cx.create_frame(Some(page));
        let body = shown(cx, Some(root));
        let (iframe, frame, old_body) = child(cx, body);
        let (_, inner, inner_body) = child(cx, old_body);
        let (old, inner_document) = (cx.document_of(old_body), cx.document_of(inner_body));

        // The same document again: nothing.
        assert!(cx.set_frame_document(frame, old).is_empty());
        assert!(!cx.is_discarded(old) && !cx.frame_detached(inner));

        let new = cx.create_document(true);
        assert_eq!(cx.set_frame_document(frame, new), [cx.frame_id(inner)]);
        assert!(Gc::ptr_eq(cx.content_document(iframe).unwrap(), new));
        assert!(Gc::ptr_eq(cx.frame_owner(new).unwrap(), iframe));
        // The one before is no frame's, discarded with those in it.
        assert!(cx.frame_of_document(old).is_none() && cx.frame_owner(old).is_none());
        assert!(cx.is_discarded(old) && cx.is_discarded(inner_document));
        assert!(cx.frame_detached(inner) && cx.frame_children(frame).is_empty());
        assert!(!cx.frame_detached(frame) && !cx.is_discarded(new));

        // A root's old document is its host's to discard; the frames in
        // it go all the same.
        let top = cx.document_of(body);
        let next = cx.create_document(true);
        assert_eq!(cx.set_frame_document(root, next), [cx.frame_id(frame)]);
        assert!(!cx.is_discarded(top) && cx.frame_of_document(top).is_none());
        assert!(cx.is_discarded(new) && cx.content_frame(iframe).is_none());
        assert!(Gc::ptr_eq(cx.document_page(next).unwrap(), page));
    });
}

#[test]
fn detaching_takes_a_frame_and_those_below_it_out() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let root = cx.create_frame(Some(page));
        let body = shown(cx, Some(root));
        let (_, before, _) = child(cx, body);
        let (iframe, frame, frame_body) = child(cx, body);
        let (_, after, _) = child(cx, body);
        let (inner_iframe, inner, inner_body) = child(cx, frame_body);
        let (deep_iframe, deep, deep_body) = child(cx, inner_body);
        let documents = [frame_body, inner_body, deep_body].map(|body| cx.document_of(body));

        assert_eq!(
            cx.detach_frame(frame),
            ids(cx, &[frame, inner, deep]),
            "its own first, each parent before its children"
        );
        // Its siblings close up.
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[before, after]));
        assert_eq!(
            ids(cx, &cx.frame_descendants(root)),
            ids(cx, &[before, after])
        );
        for (gone, owner) in [(frame, iframe), (inner, inner_iframe), (deep, deep_iframe)] {
            assert!(cx.frame_detached(gone) && cx.frame(cx.frame_id(gone)).is_none());
            assert!(cx.frame_parent(gone).is_none() && cx.frame_children(gone).is_empty());
            assert!(cx.frame_owner_element(gone).is_none() && cx.frame_document(gone).is_none());
            assert!(cx.content_frame(owner).is_none() && cx.content_document(owner).is_none());
        }
        for document in documents {
            assert!(cx.is_discarded(document) && cx.frame_of_document(document).is_none());
            assert!(cx.frame_owner(document).is_none() && cx.document_page(document).is_none());
        }
        assert!(!cx.is_discarded(cx.document_of(body)) && !cx.frame_detached(before));

        // The first and the last of their parent's.
        cx.detach_frame(before);
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[after]));
        let (_, last, _) = child(cx, body);
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[after, last]));
        cx.detach_frame(last);
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[after]));
        let (_, again, _) = child(cx, body);
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[after, again]));
        cx.detach_frame(after);
        cx.detach_frame(again);
        assert!(cx.frame_children(root).is_empty());

        // `discard_content_document` and `discard_document` detach.
        let (iframe, frame, frame_body) = child(cx, body);
        let document = cx.document_of(frame_body);
        assert!(Gc::ptr_eq(
            cx.discard_content_document(iframe).unwrap(),
            document
        ));
        assert!(cx.frame_detached(frame) && cx.discard_content_document(iframe).is_none());
        let (_, frame, _) = child(cx, body);
        cx.discard_document(cx.document_of(body));
        assert!(cx.frame_detached(root) && cx.frame_detached(frame));
        assert!(cx.is_discarded(cx.document_of(body)));
    });
}

#[test]
fn an_iframe_given_another_frame_keeps_it_as_the_old_one_goes() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let root = cx.create_frame(None);
        let body = shown(cx, Some(root));
        let (iframe, old, old_body) = child(cx, body);
        // Put back in as its document unloads: a new frame, the old one
        // still in the tree until its removal ends.
        let new = cx.create_child_frame(iframe);
        let new_document = cx.create_document(true);
        cx.set_frame_document(new, new_document);
        assert!(Gc::ptr_eq(cx.content_frame(iframe).unwrap(), new));
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[old, new]));
        assert!(!cx.frame_detached(old) && !cx.is_discarded(cx.document_of(old_body)));

        assert_eq!(cx.detach_frame(old), ids(cx, &[old]));
        assert!(Gc::ptr_eq(cx.content_frame(iframe).unwrap(), new));
        assert!(Gc::ptr_eq(
            cx.content_document(iframe).unwrap(),
            new_document
        ));
        assert!(cx.is_discarded(cx.document_of(old_body)) && !cx.is_discarded(new_document));
    });
}

#[test]
fn an_iframe_whose_document_goes_to_another_process_has_a_remote_frame() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let root = cx.create_frame(Some(page));
        let body = shown(cx, Some(root));
        let (iframe, frame, frame_body) = child(cx, body);
        let (inner_iframe, inner, _) = child(cx, frame_body);
        let inner_remote = cx.create_remote_window(
            [2; 16],
            String::new(),
            RemoteWindowParent::Owner(inner_iframe),
        );
        // The frame that showed its document here is gone; a remote one
        // is its frame, in the tree, with a number and no document.
        assert!(cx.frame_detached(inner) && cx.is_remote_frame(inner_iframe));
        let inner_frame = cx.content_frame(inner_iframe).unwrap();
        assert!(cx.frame_is_remote(inner_frame) && !cx.frame_is_remote(frame));
        assert!(cx.frame_document(inner_frame).is_none());
        assert!(cx.content_document(inner_iframe).is_none());
        assert!(Gc::ptr_eq(
            cx.frame_remote_window(inner_frame).unwrap(),
            inner_remote
        ));
        assert!(Gc::ptr_eq(
            cx.frame_of_window(inner_remote.into()).unwrap(),
            inner_frame
        ));
        assert!(Gc::ptr_eq(cx.frame_parent(inner_frame).unwrap(), frame));
        assert!(Gc::ptr_eq(cx.frame_page(inner_frame).unwrap(), page));
        assert!(Gc::ptr_eq(
            cx.frame(cx.frame_id(inner_frame)).unwrap(),
            inner_frame
        ));
        assert!(cx.frame_remote_window(frame).is_none());
        // One made for an iframe is loading until the browser says.
        assert!(cx.remote_window_loading(inner_remote));
        cx.set_remote_window_loading(inner_remote, false);
        assert!(!cx.remote_window_loading(inner_remote));

        let remote =
            cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Owner(iframe));
        assert!(cx.frame_detached(frame) && cx.is_discarded(cx.document_of(frame_body)));
        // The remote frame in the document that went is detached with it:
        // its window has no browsing context.
        assert!(cx.frame_detached(inner_frame) && cx.remote_window_detached(inner_remote));
        assert!(cx.frame_remote_window(inner_frame).is_none());
        assert!(cx.frame_of_window(inner_remote.into()).is_none());
        assert!(!cx.remote_window_detached(remote));
        let remote_frame = cx.content_frame(iframe).unwrap();
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[remote_frame]));

        // And back: a frame here again, the remote one gone.
        let back = cx.create_child_frame(iframe);
        cx.set_frame_document(back, cx.create_document(true));
        assert!(!cx.is_remote_frame(iframe) && cx.remote_window_detached(remote));
        assert!(cx.frame_detached(remote_frame));
        assert_eq!(ids(cx, &cx.frame_children(root)), ids(cx, &[back]));
    });
}

/// A local root under a remote parent: its frame is that one's child, in
/// the browser's order; it is the root of its own part of the tree, and
/// stays as its parent goes.
#[test]
fn a_local_root_is_its_remote_parents_child() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let top =
            cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(Some(page)));
        let top_frame = cx.frame_of_window(top.into()).unwrap();
        assert!(cx.frame_parent(top_frame).is_none());
        assert!(Gc::ptr_eq(cx.frame_page(top_frame).unwrap(), page));
        let sibling = cx.create_remote_window(
            [2; 16],
            String::new(),
            RemoteWindowParent::Remote {
                parent: top,
                previous: None,
            },
        );
        let sibling_frame = cx.frame_of_window(sibling.into()).unwrap();
        assert!(Gc::ptr_eq(cx.frame_page(sibling_frame).unwrap(), page));

        let root = cx.create_frame(Some(page));
        let body = shown(cx, Some(root));
        let window = cx.window_of(cx.document_of(body)).unwrap();
        assert!(cx.window_remote_parent(window).is_none());
        cx.set_frame_remote_parent(root, top, Some(sibling.into()));
        assert_eq!(
            ids(cx, &cx.frame_children(top_frame)),
            ids(cx, &[sibling_frame, root])
        );
        assert!(Gc::ptr_eq(cx.window_remote_parent(window).unwrap(), top));
        assert!(Gc::ptr_eq(cx.frame_of_window(window.into()).unwrap(), root));
        // Its own local root, and its frames'.
        let (_, inner, _) = child(cx, body);
        assert!(Gc::ptr_eq(cx.frame_local_root(inner), root));
        assert!(Gc::ptr_eq(cx.frame_local_root(root), root));
        // Moved first: there once.
        cx.set_frame_remote_parent(root, top, None);
        assert_eq!(
            ids(cx, &cx.frame_children(top_frame)),
            ids(cx, &[root, sibling_frame])
        );

        // Its parent gone: the remote frames below go, it stays, alone.
        assert_eq!(
            cx.detach_frame(top_frame),
            ids(cx, &[top_frame, sibling_frame])
        );
        assert!(!cx.frame_detached(root) && !cx.frame_detached(inner));
        assert!(cx.frame_parent(root).is_none() && cx.window_remote_parent(window).is_none());
        assert!(!cx.is_discarded(cx.document_of(body)));
        // A parent that is gone takes no child.
        cx.set_frame_remote_parent(root, top, None);
        assert!(cx.frame_parent(root).is_none());
    });
}

/// A local root's frame takes the place of the remote frame it replaces
/// (its document came to this process), the frames below that one gone.
#[test]
fn a_local_root_replaces_a_remote_frame_in_its_place() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let top = cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(None));
        let top_frame = cx.frame_of_window(top.into()).unwrap();
        let a = remote_child(cx, 2, top, None);
        let b = remote_child(cx, 3, top, Some(a.into()));
        let c = remote_child(cx, 4, top, Some(b.into()));
        let below = remote_child(cx, 5, b, None);
        let [a_frame, b_frame, c_frame, below_frame] =
            [a, b, c, below].map(|window| cx.frame_of_window(window.into()).unwrap());

        let root = cx.create_frame(None);
        shown(cx, Some(root));
        assert_eq!(
            cx.replace_remote_frame(b, root),
            ids(cx, &[b_frame, below_frame])
        );
        assert_eq!(
            ids(cx, &cx.frame_children(top_frame)),
            ids(cx, &[a_frame, root, c_frame])
        );
        assert!(cx.remote_window_detached(b) && cx.remote_window_detached(below));
        assert!(cx.frame_children(root).is_empty());
        // One gone already: nothing.
        assert!(cx.replace_remote_frame(b, root).is_empty());
        // The first of its parent's.
        let first = cx.create_frame(None);
        cx.replace_remote_frame(a, first);
        assert_eq!(
            ids(cx, &cx.frame_children(top_frame)),
            ids(cx, &[first, root, c_frame])
        );

        // One put between two knows both: the one after it gone, it is
        // still there.
        let between = remote_child(cx, 6, top, Some(c.into()));
        let last = remote_child(cx, 7, top, Some(c.into()));
        let [between_frame, last_frame] =
            [between, last].map(|window| cx.frame_of_window(window.into()).unwrap());
        assert_eq!(
            ids(cx, &cx.frame_children(top_frame)),
            ids(cx, &[first, root, c_frame, last_frame, between_frame])
        );
        cx.detach_frame(between_frame);
        assert_eq!(
            ids(cx, &cx.frame_children(top_frame)),
            ids(cx, &[first, root, c_frame, last_frame])
        );
        // One told to follow a child of another parent goes last.
        let other = cx.create_remote_window([8; 16], String::new(), RemoteWindowParent::Top(None));
        let elsewhere = remote_child(cx, 9, other, None);
        let stray = remote_child(cx, 10, top, Some(elsewhere.into()));
        let after_stray = remote_child(cx, 11, top, Some(elsewhere.into()));
        let tail: Vec<u64> = cx
            .frame_children(top_frame)
            .iter()
            .rev()
            .take(2)
            .map(|&f| cx.frame_id(f))
            .collect();
        assert_eq!(
            tail,
            ids(
                cx,
                &[after_stray, stray].map(|w| cx.frame_of_window(w.into()).unwrap())
            )
        );
    });
}

/// A page's main frame is the one its host says (of this process or a
/// remote one), until that frame is out of the tree.
#[test]
fn a_pages_main_frame_is_the_one_its_host_says() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let other = cx.create_page(None, false, false);
        let root = cx.create_frame(Some(page));
        let body = shown(cx, Some(root));
        assert!(cx.page_main_frame(page).is_none());
        assert!(!cx.frame_is_main_frame(root));

        cx.set_page_main_frame(page, Some(root));
        assert_eq!(
            ids(cx, &[cx.page_main_frame(page).unwrap()]),
            ids(cx, &[root])
        );
        assert!(cx.frame_is_main_frame(root));
        // Its own page's only, and only that frame.
        assert!(cx.page_main_frame(other).is_none());
        let (_, inner, _) = child(cx, body);
        assert!(!cx.frame_is_main_frame(inner));
        // A frame of no page is no page's main frame.
        assert!(!cx.frame_is_main_frame(cx.create_frame(None)));

        // A frame below it out of the tree: still the page's.
        cx.detach_frame(inner);
        assert!(cx.frame_is_main_frame(root));
        // Itself out: the page has none.
        cx.detach_frame(root);
        assert!(cx.page_main_frame(page).is_none());
        assert!(!cx.frame_is_main_frame(root));

        // A remote one, and none again as its host says.
        let top =
            cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(Some(page)));
        let top_frame = cx.frame_of_window(top.into()).unwrap();
        cx.set_page_main_frame(page, Some(top_frame));
        assert!(cx.frame_is_main_frame(top_frame));
        cx.set_page_main_frame(page, None);
        assert!(!cx.frame_is_main_frame(top_frame));
    });
}

/// A local root that takes a remote main frame's place is its page's main
/// frame; one that takes another's place is not.
#[test]
fn a_frame_in_the_remote_main_frames_place_is_the_main_frame() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let top =
            cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(Some(page)));
        let top_frame = cx.frame_of_window(top.into()).unwrap();
        cx.set_page_main_frame(page, Some(top_frame));
        let below = remote_child(cx, 2, top, None);

        // A child's place: the main frame stays the remote one.
        let inner = cx.create_frame(Some(page));
        cx.replace_remote_frame(below, inner);
        assert!(cx.frame_is_main_frame(top_frame));
        assert!(!cx.frame_is_main_frame(inner));

        // The main frame's.
        let root = cx.create_frame(Some(page));
        cx.replace_remote_frame(top, root);
        assert_eq!(
            ids(cx, &[cx.page_main_frame(page).unwrap()]),
            ids(cx, &[root])
        );
        assert!(cx.frame_is_main_frame(root));
        assert!(!cx.frame_is_main_frame(top_frame));
    });
}

/// A remote window whose frame is gone has no opener: it has no browsing
/// context.
#[test]
fn a_frame_is_known_by_what_its_host_says() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, false, false);
        let root = cx.create_frame(Some(page));
        let body = shown(cx, Some(root));
        // By nothing until its host says.
        assert_eq!(cx.frame_token(root), None);
        assert_eq!(cx.frame_devtools_token(root), None);
        assert!(cx.frame_of_token([0; 16], false).is_none());

        cx.set_frame_tokens(root, [1; 16], [2; 16]);
        let (_, inner, _) = child(cx, body);
        cx.set_frame_tokens(inner, [3; 16], [4; 16]);
        assert_eq!(cx.frame_token(root), Some([1; 16]));
        assert_eq!(cx.frame_devtools_token(root), Some([2; 16]));
        assert_eq!(cx.frame_token(inner), Some([3; 16]));
        assert_eq!(cx.frame_devtools_token(inner), Some([4; 16]));
        let found = |token, remote| {
            cx.frame_of_token(token, remote)
                .map(|frame| cx.frame_id(frame))
        };
        assert_eq!(found([1; 16], false), Some(cx.frame_id(root)));
        assert_eq!(found([3; 16], false), Some(cx.frame_id(inner)));
        // Not by what DevTools knows it by, nor as a remote one.
        assert_eq!(found([2; 16], false), None);
        assert_eq!(found([1; 16], true), None);

        // A remote one is known by what it was made with, as a remote one
        // only: a frame of this process may have the same bytes.
        let remote = cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(None));
        let remote_frame = cx.frame_of_window(remote.into()).unwrap();
        assert_eq!(cx.frame_token(remote_frame), Some([1; 16]));
        assert_eq!(cx.remote_window_token(remote), Some([1; 16]));
        assert_eq!(found([1; 16], true), Some(cx.frame_id(remote_frame)));
        assert_eq!(found([1; 16], false), Some(cx.frame_id(root)));
        // What DevTools knows it by, and what the browser by now.
        cx.set_frame_tokens(remote_frame, [5; 16], [6; 16]);
        assert_eq!(cx.remote_window_token(remote), Some([5; 16]));
        assert_eq!(cx.frame_devtools_token(remote_frame), Some([6; 16]));
        assert_eq!(found([1; 16], true), None);

        // Its sandbox flags, as told: its own only.
        assert_eq!(cx.frame_replicated_sandbox(remote_frame), 0);
        cx.set_frame_replicated_sandbox(remote_frame, 9);
        assert_eq!(cx.frame_replicated_sandbox(remote_frame), 9);
        assert_eq!(cx.frame_replicated_sandbox(root), 0);

        // Out of the tree: found by nothing, and its window known by
        // nothing (the frame still says what it was known by).
        cx.detach_frame(inner);
        assert_eq!(found([3; 16], false), None);
        assert_eq!(cx.frame_token(inner), Some([3; 16]));
        cx.detach_remote_window(remote);
        assert_eq!(found([5; 16], true), None);
        assert_eq!(cx.remote_window_token(remote), None);
    });
}

#[test]
fn nothing_is_asked_of_a_remote_window_without_its_frame() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let root = cx.create_frame(None);
        let document = cx.document_of(shown(cx, Some(root)));
        let remote = cx.create_remote_window([7; 16], String::new(), RemoteWindowParent::Top(None));
        cx.request_remote_navigation(remote, document, "https://a.test/".to_owned(), false);
        cx.request_of_remote_window(remote, document, dom::RemoteWindowAsk::Close);
        let navigations = cx.take_remote_navigation_requests();
        assert_eq!(navigations.len(), 1);
        assert_eq!(navigations[0].target, [7; 16]);
        let requests = cx.take_remote_window_requests();
        assert_eq!(requests.len(), 1);
        assert_eq!(requests[0].target, [7; 16]);

        cx.detach_remote_window(remote);
        cx.request_remote_navigation(remote, document, "https://a.test/".to_owned(), false);
        cx.request_of_remote_window(remote, document, dom::RemoteWindowAsk::Close);
        assert!(cx.take_remote_navigation_requests().is_empty());
        assert!(cx.take_remote_window_requests().is_empty());
    });
}

#[test]
fn a_remote_window_without_its_frame_has_no_opener() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let top = || cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(None));
        let opener = top();
        // An opener is a frame: a window no frame shows opened nothing.
        let frame = cx.create_frame(None);
        let local = cx
            .window_of(cx.document_of(shown(cx, Some(frame))))
            .unwrap();
        let (by_local, by_remote) = (top(), top());
        cx.set_remote_window_opener(by_local, Some(local.into()));
        cx.set_remote_window_opener(by_remote, Some(opener.into()));
        assert!(cx.remote_window_opener(by_local).is_some());
        assert!(cx.remote_window_opener(by_remote).is_some());
        cx.detach_remote_window(by_local);
        cx.detach_remote_window(by_remote);
        assert!(cx.remote_window_opener(by_local).is_none());
        assert!(cx.remote_window_opener(by_remote).is_none());
    });
}

#[test]
fn a_document_out_of_its_frame_is_of_no_page_but_of_its_agent_cluster() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let page = cx.create_page(None, true, false);
        let other = cx.create_page(None, true, false);
        let make = |page| {
            let frame = cx.create_frame(Some(page));
            let document = cx.create_document(true);
            cx.set_document_url(document, "https://a.test/");
            // A window first, then a frame; and the other way round.
            let window = cx.create_window(document);
            cx.set_frame_document(frame, document);
            (frame, document, window)
        };
        let (frame, document, window) = make(page);
        let (_, _, same) = make(page);
        let (other_frame, other_document, _) = make(other);
        assert!(cx.page_focused(window) && !cx.page_hidden(window));

        cx.detach_frame(frame);
        cx.detach_frame(other_frame);
        // Hidden, without focus: of no page.
        assert!(cx.document_page(document).is_none());
        assert!(!cx.page_focused(window) && cx.page_hidden(window));
        // Its agent cluster, asked for only now, is the one of the page it
        // was of.
        let cluster =
            |document| cx.context_agent_cluster(cx.window_context(cx.window_of(document).unwrap()));
        assert!(cluster(document) == cx.context_agent_cluster(cx.window_context(same)));
        assert!(cluster(document) != cluster(other_document));

        // A window made for a document a frame shows already; and one
        // reused for the frame's next document.
        let frame = cx.create_frame(Some(other));
        let late = cx.create_document(true);
        cx.set_document_url(late, "https://a.test/");
        cx.set_frame_document(frame, late);
        let late_window = cx.create_window(late);
        let next = cx.create_document(true);
        cx.set_document_url(next, "https://a.test/");
        cx.set_frame_document(frame, next);
        // A window of no page's document yet, reused for one a frame
        // shows.
        let blank_window = cx.create_window(cx.create_document(true));
        cx.reuse_window(blank_window, next);
        cx.detach_frame(frame);
        assert!(cluster(late) == cluster(other_document));
        assert!(cluster(next) == cluster(other_document));
        let _ = late_window;
    });
}

/// A document no frame shows is discarded alone.
#[test]
fn discarding_a_document_of_no_frame() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let document = cx.create_document(true);
        cx.discard_document(document);
        assert!(cx.is_discarded(document));
    });
}

/// A srcdoc document's base URL is its container's; one that left its
/// frame (detached, or its frame showing another) keeps the one it had
/// then.
#[test]
fn a_srcdoc_document_out_of_its_frame_keeps_its_base_url() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let root = cx.create_frame(None);
        let body = shown(cx, Some(root));
        let parent = cx.document_of(body);
        cx.set_document_url(parent, "https://example.test/a/page");
        let base_element = cx.create_element(parent, QualName::html("base"));
        cx.set_attribute(base_element, "href", "https://example.test/first/");
        cx.append_child(body, base_element).unwrap();
        let srcdoc = || {
            let iframe = cx.create_element(parent, QualName::html("iframe"));
            cx.append_child(body, iframe).unwrap();
            let frame = cx.create_child_frame(iframe);
            let document = cx.create_document(true);
            cx.set_document_url(document, "about:srcdoc");
            cx.set_frame_document(frame, document);
            (frame, document)
        };
        let base = |document| {
            cx.document_base_url(document)
                .map(|url| url.to_string())
                .unwrap_or_default()
        };
        let (detached_frame, detached) = srcdoc();
        let (replaced_frame, replaced) = srcdoc();
        cx.detach_frame(detached_frame);
        cx.set_frame_document(replaced_frame, cx.create_document(true));
        cx.set_attribute(base_element, "href", "https://example.test/second/");
        assert_eq!(base(detached), "https://example.test/first/");
        assert_eq!(base(replaced), "https://example.test/first/");
    });
}

/// A browsing context's name, its opener, that script opened it and that
/// it is closing are its frame's: each document the frame shows has them
/// through its window, and a window whose document left the frame has
/// none.
#[test]
fn a_frames_name_and_opener_are_its_windows_whatever_document_it_shows() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let opener_frame = cx.create_frame(None);
        let opener = cx
            .window_of(cx.document_of(shown(cx, Some(opener_frame))))
            .unwrap();
        let frame = cx.create_frame(None);
        let first = cx
            .window_of(cx.document_of(shown(cx, Some(frame))))
            .unwrap();
        let about = |window| {
            (
                cx.window_name(window),
                cx.window_opener(window)
                    .is_some_and(|its| its.ptr_eq(opener.into())),
                cx.window_opened_by_script(window),
                cx.window_closing(window),
            )
        };
        assert_eq!(about(first), (String::new(), false, false, false));

        cx.set_window_name(first, "named".to_owned());
        cx.set_window_opener(first, Some(opener.into()));
        cx.set_window_opened_by_script(first, true);
        cx.set_window_closing(first, true);
        assert_eq!(about(first), ("named".to_owned(), true, true, true));
        assert_eq!(cx.frame_name(frame), "named");
        assert!(
            cx.frame_opener(frame)
                .is_some_and(|its| Gc::ptr_eq(its, opener_frame))
        );
        assert!(cx.frame_opened_by_script(frame) && cx.frame_closing(frame));

        // Its next document's window has them; the one before has none,
        // and setting them through it changes nothing.
        let second = cx
            .window_of(cx.document_of(shown(cx, Some(frame))))
            .unwrap();
        assert_eq!(about(second), ("named".to_owned(), true, true, true));
        assert_eq!(about(first), (String::new(), false, false, false));
        cx.set_window_name(first, "late".to_owned());
        cx.set_window_opener(first, None);
        cx.set_window_opened_by_script(first, false);
        cx.set_window_closing(first, false);
        assert_eq!(about(second), ("named".to_owned(), true, true, true));

        // The opener's next document's window is the opener.
        let next = cx
            .window_of(cx.document_of(shown(cx, Some(opener_frame))))
            .unwrap();
        assert!(
            cx.window_opener(second)
                .is_some_and(|its| its.ptr_eq(next.into()))
        );
        cx.set_window_opener(second, None);
        assert!(cx.window_opener(second).is_none());
        cx.set_window_closing(second, false);
        cx.set_window_opened_by_script(second, false);
        assert_eq!(about(second), ("named".to_owned(), false, false, false));
    });
}

/// An opener that leaves the tree is no opener, and a frame that leaves
/// keeps none; what a frame opened follows it to the frame that takes its
/// place.
#[test]
fn an_opener_gone_is_none_and_one_replaced_is_followed() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let top = |token: u8| {
            let window = cx.create_remote_window(
                [token; 16],
                "told".to_owned(),
                RemoteWindowParent::Top(None),
            );
            (window, cx.frame_of_window(window.into()).unwrap())
        };
        let (opener_window, opener) = top(1);
        let (opened_window, opened) = top(2);
        let (_, other) = top(3);
        let (_, after) = top(4);
        assert_eq!(cx.remote_window_name(opened_window), "told");
        assert_eq!(cx.frame_name(opened), "told");
        cx.set_remote_window_opener(opened_window, Some(opener_window.into()));
        cx.set_frame_opener(other, Some(opened));

        // Only what `opener` opened follows it.
        cx.retarget_frame_openers(opener, after);
        assert!(
            cx.frame_opener(opened)
                .is_some_and(|its| Gc::ptr_eq(its, after))
        );
        assert!(
            cx.frame_opener(other)
                .is_some_and(|its| Gc::ptr_eq(its, opened))
        );

        // Script here closed it, as the browser said script opened it.
        cx.set_remote_window_closing(opened_window);
        cx.set_remote_window_page_state(opened_window, true, 3);
        assert!(cx.remote_window_closing(opened_window));
        assert!(cx.frame_closing(opened) && cx.frame_opened_by_script(opened));
        assert_eq!(cx.remote_window_page_state(opened_window), (true, 3));
        cx.set_remote_window_name(opened_window, "renamed".to_owned());
        assert_eq!(cx.frame_name(opened), "renamed");

        // Its opener gone: none. Gone itself: nothing of its frame's.
        cx.detach_frame(after);
        assert!(cx.frame_opener(opened).is_none());
        assert!(cx.remote_window_opener(opened_window).is_none());
        cx.set_frame_opener(opened, Some(other));
        cx.detach_frame(opened);
        assert!(cx.frame_opener(opened).is_none());
        assert_eq!(cx.remote_window_name(opened_window), "");
        assert!(!cx.remote_window_closing(opened_window));
        assert_eq!(cx.remote_window_page_state(opened_window), (false, 3));
        cx.set_remote_window_name(opened_window, "late".to_owned());
        cx.set_remote_window_closing(opened_window);
        cx.set_remote_window_page_state(opened_window, true, 4);
        assert_eq!(cx.frame_name(opened), "renamed");
        assert_eq!(cx.remote_window_page_state(opened_window), (false, 4));
    });
}
