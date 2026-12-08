//! An `<iframe>`'s bookkeeping: what happened to the iframes, recorded in
//! order for the engine's frame steps (`take_element_changes`, asked
//! for by `Microtasks::elements`): connected and disconnected (in shadow
//! trees too), `src` and `srcdoc` changed while connected; nothing before
//! the first iframe is made, nor for other elements and attributes. Its
//! content document on both sides (`content_document`, `frame_owner`);
//! discarded with those below it as its browsing context goes.

use dom::ElementChange::Frame;
use dom::{
    Cx, Dom, DomWindow, FrameOwnerChange, NodeRef, QualName, RemoteWindowParent, ShadowRootInit,
    ShadowRootMode, SlotAssignmentMode,
};
use elise::Gc;

/// A document with a window and a `<body>`: the `<body>`.
fn page<'gc>(cx: &Cx<'_, 'gc>) -> NodeRef<'gc> {
    let document = cx.create_document(true);
    cx.create_window(document);
    let html = cx.create_element(document, QualName::html("html"));
    cx.append_child(document, html).unwrap();
    let body = cx.create_element(document, QualName::html("body"));
    cx.append_child(html, body).unwrap();
    body
}

#[test]
fn what_happens_to_iframes_is_recorded_in_order() {
    let mut dom = Dom::new();
    let (body, div) = dom.mutate(|cx| {
        let body = page(cx);
        let div = cx.create_element(cx.document_of(body), QualName::html("div"));
        cx.append_child(body, div).unwrap();
        cx.remove(div);
        assert!(!cx.has_element_changes(), "no iframe made yet");
        (cx.root(body), cx.root(div))
    });
    assert!(!dom.take_microtasks().elements());
    let iframe = dom.mutate(|cx| {
        let (body, div) = (body.get(cx.gc), div.get(cx.gc));
        let iframe = cx.create_element(cx.document_of(body), QualName::html("iframe"));
        cx.set_attribute(iframe, "src", "a.html");
        assert!(!cx.has_element_changes(), "not connected");
        cx.append_child(div, iframe).unwrap();
        assert!(!cx.has_element_changes(), "in a disconnected tree");
        cx.append_child(body, div).unwrap();
        assert!(cx.has_element_changes());
        cx.root(iframe)
    });
    assert!(dom.take_microtasks().elements());
    dom.mutate(|cx| {
        let (body, div, iframe) = (body.get(cx.gc), div.get(cx.gc), iframe.get(cx.gc));
        let document = cx.document_of(body);
        cx.set_attribute(iframe, "src", "b.html");
        cx.set_attribute(iframe, "srcdoc", "<p>");
        cx.set_attribute(iframe, "name", "n");
        cx.set_attribute(div, "src", "c.html");
        cx.remove_attribute(iframe, "srcdoc");
        cx.remove(div);
        cx.set_attribute(iframe, "src", "d.html");
        let id = cx.node_id(iframe);
        assert_eq!(
            cx.take_element_changes(),
            [
                Frame(FrameOwnerChange::Inserted(id)),
                Frame(FrameOwnerChange::SrcChanged(id)),
                Frame(FrameOwnerChange::SrcdocChanged(id)),
                Frame(FrameOwnerChange::SrcdocChanged(id)),
                Frame(FrameOwnerChange::Removed(id)),
            ]
        );
        assert!(!cx.has_element_changes(), "taken");
        assert!(cx.take_element_changes().is_empty());

        // In a shadow tree, connected through its host.
        let host = cx.create_element(document, QualName::html("div"));
        let root = cx.attach_shadow(
            host,
            ShadowRootInit {
                mode: ShadowRootMode::Open,
                delegates_focus: false,
                slot_assignment: SlotAssignmentMode::Named,
                clonable: false,
                serializable: false,
            },
        );
        let shadowed = cx.create_element(document, QualName::html("iframe"));
        cx.append_child(root, shadowed).unwrap();
        cx.append_child(body, host).unwrap();
        cx.remove(host);
        let id = cx.node_id(shadowed);
        assert_eq!(
            cx.take_element_changes(),
            [
                Frame(FrameOwnerChange::Inserted(id)),
                Frame(FrameOwnerChange::Removed(id))
            ]
        );
    });
}

#[test]
fn a_discarded_content_document_takes_those_below_it() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let iframe = cx.create_element(cx.document_of(body), QualName::html("iframe"));
        cx.append_child(body, iframe).unwrap();
        let child = page(cx);
        let inner = cx.create_element(cx.document_of(child), QualName::html("iframe"));
        cx.append_child(child, inner).unwrap();
        let grandchild = page(cx);
        let (child, grandchild) = (cx.document_of(child), cx.document_of(grandchild));
        set_content_document(cx, iframe, child);
        set_content_document(cx, inner, grandchild);
        assert_eq!(id(cx, cx.content_document(iframe)), Some(cx.node_id(child)));
        assert_eq!(id(cx, cx.frame_owner(child)), Some(cx.node_id(iframe)));
        assert_eq!(id(cx, cx.frame_owner(grandchild)), Some(cx.node_id(inner)));

        assert!(!cx.is_discarded(child));
        assert_eq!(
            id(cx, cx.discard_content_document(iframe)),
            Some(cx.node_id(child))
        );
        assert!(cx.is_discarded(child));
        assert!(cx.is_discarded(grandchild));
        assert!(!cx.is_discarded(cx.document_of(body)));
        assert_eq!(id(cx, cx.content_document(iframe)), None);
        assert_eq!(id(cx, cx.content_document(inner)), None);
        assert_eq!(id(cx, cx.frame_owner(child)), None);
        assert_eq!(id(cx, cx.frame_owner(grandchild)), None);
        assert!(cx.discard_content_document(iframe).is_none(), "none left");

        // Another document for an iframe: the one before is no longer its,
        // and is discarded with those below it (unloaded); the new one
        // isn't.
        let first = page(cx);
        let nested = cx.create_element(cx.document_of(first), QualName::html("iframe"));
        cx.append_child(first, nested).unwrap();
        let (first, below) = (cx.document_of(first), cx.document_of(page(cx)));
        set_content_document(cx, iframe, first);
        set_content_document(cx, nested, below);
        let other = cx.document_of(page(cx));
        set_content_document(cx, iframe, other);
        assert_eq!(id(cx, cx.frame_owner(first)), None);
        assert!(cx.is_discarded(first));
        assert!(cx.is_discarded(below));
        assert_eq!(id(cx, cx.content_document(nested)), None);
        assert!(!cx.is_discarded(other));
        assert_eq!(id(cx, cx.frame_owner(other)), Some(cx.node_id(iframe)));
        // The same one again: nothing discarded.
        set_content_document(cx, iframe, other);
        assert!(!cx.is_discarded(other));
    });
}

/// `node`'s id, if there is one.
fn id<'gc>(cx: &Cx<'_, 'gc>, node: Option<NodeRef<'gc>>) -> Option<dom::NodeId> {
    node.map(|node| cx.node_id(node))
}

/// The focused frame of a tree: the one set while a frame of the tree shows
/// it, the top-level document once it is discarded.
#[test]
fn the_focused_frame_is_one_the_tree_shows() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let top = cx.document_of(body);
        let iframe = cx.create_element(top, QualName::html("iframe"));
        cx.append_child(body, iframe).unwrap();
        let child = cx.document_of(page(cx));
        set_content_document(cx, iframe, child);
        assert_eq!(id(cx, Some(cx.focused_frame(top))), Some(cx.node_id(top)));
        assert_eq!(id(cx, Some(cx.top_document(child))), Some(cx.node_id(top)));
        cx.set_focused_frame(top, child);
        assert_eq!(id(cx, Some(cx.focused_frame(top))), Some(cx.node_id(child)));
        cx.discard_content_document(iframe);
        assert_eq!(id(cx, Some(cx.focused_frame(top))), Some(cx.node_id(top)));
    });
}

/// The base URL of `document`, as text.
fn base<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> String {
    cx.document_base_url(document)
        .map(|url| url.to_string())
        .unwrap_or_default()
}

/// An iframe's `about:blank` takes its parent's base URL as it is made,
/// and keeps it (HTML's about base URL); a srcdoc document's follows its
/// parent's (also with a fragment: it is still the srcdoc document); either
/// with a `<base>` of its own goes by it.
#[test]
fn about_documents_base_urls() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let parent = cx.document_of(body);
        cx.set_document_url(parent, "https://example.test/a/page");
        let base_element = cx.create_element(parent, QualName::html("base"));
        cx.set_attribute(base_element, "href", "https://example.test/first/");
        cx.append_child(body, base_element).unwrap();
        let frame = |url: &str| {
            let iframe = cx.create_element(parent, QualName::html("iframe"));
            cx.append_child(body, iframe).unwrap();
            let child_body = page(cx);
            let child = cx.document_of(child_body);
            cx.set_document_url(child, url);
            set_content_document(cx, iframe, child);
            (child, child_body)
        };
        let (blank, blank_body) = frame("about:blank");
        let (srcdoc, _) = frame("about:srcdoc#x");
        assert_eq!(base(cx, blank), "https://example.test/first/");
        assert_eq!(base(cx, srcdoc), "https://example.test/first/");

        cx.set_attribute(base_element, "href", "https://example.test/second/");
        assert_eq!(
            base(cx, blank),
            "https://example.test/first/",
            "kept as made"
        );
        assert_eq!(
            base(cx, srcdoc),
            "https://example.test/second/",
            "its parent's now"
        );

        let own = cx.create_element(blank, QualName::html("base"));
        cx.set_attribute(own, "href", "own/");
        cx.append_child(blank_body, own).unwrap();
        assert_eq!(base(cx, blank), "https://example.test/first/own/");
    });
}

/// How a document's subresources use the HTTP cache by how it was loaded
/// (`subresource_cache_mode`, Blink's `DetermineFrameCacheMode`): as usual
/// once its `load` fired; past the cache for a reload that bypassed it;
/// stored, stale or not, for one back or forward loaded; a child frame's by
/// its parent's while that one's is special, unless its own bypasses.
#[test]
fn a_documents_load_says_how_its_subresources_use_the_cache() {
    use dom::{NavigationTiming, NavigationType, SubresourceCacheMode as Mode};
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let bypass = |document| cx.set_reloaded_past_cache(document);
        let timing = |document, navigation_type| {
            let window = cx.window_of(document).expect("a window");
            cx.set_navigation_timing(
                window,
                NavigationTiming {
                    navigation_type,
                    ..NavigationTiming::default()
                },
            );
        };
        let body = page(cx);
        let top = cx.document_of(body);
        let iframe = cx.create_element(top, QualName::html("iframe"));
        cx.append_child(body, iframe).unwrap();
        let child = cx.document_of(page(cx));
        set_content_document(cx, iframe, child);
        assert_eq!(cx.subresource_cache_mode(top), Mode::Default);
        assert_eq!(cx.subresource_cache_mode(child), Mode::Default);
        // Back or forward: the child goes by its parent's.
        timing(top, NavigationType::BackForward);
        assert_eq!(cx.subresource_cache_mode(top), Mode::ForceCache);
        assert_eq!(cx.subresource_cache_mode(child), Mode::ForceCache);
        // A child's own reload past the cache comes first.
        bypass(child);
        assert_eq!(cx.subresource_cache_mode(child), Mode::BypassCache);
        // Once the parent has had its `load`, the child goes by its own,
        // until its own `load`.
        cx.set_completely_loaded(top);
        assert_eq!(cx.subresource_cache_mode(top), Mode::Default);
        assert_eq!(cx.subresource_cache_mode(child), Mode::BypassCache);
        cx.set_completely_loaded(child);
        assert_eq!(cx.subresource_cache_mode(child), Mode::Default);
        // A parent reloaded past the cache: its child goes past it too.
        let body = page(cx);
        let reloaded = cx.document_of(body);
        let iframe = cx.create_element(reloaded, QualName::html("iframe"));
        cx.append_child(body, iframe).unwrap();
        let inner = cx.document_of(page(cx));
        set_content_document(cx, iframe, inner);
        bypass(reloaded);
        assert_eq!(cx.subresource_cache_mode(inner), Mode::BypassCache);
        // A reload that validates is as usual for its subresources.
        let other = cx.document_of(page(cx));
        timing(other, NavigationType::Reload);
        assert_eq!(cx.subresource_cache_mode(other), Mode::Default);
    });
}

#[test]
fn an_iframes_remote_window_is_never_with_a_content_document_and_goes_with_its_container() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let top = cx.document_of(body);
        let iframe = cx.create_element(top, QualName::html("iframe"));
        cx.append_child(body, iframe).unwrap();
        let remote = |owner| {
            cx.create_remote_window([7; 16], String::new(), RemoteWindowParent::Owner(owner))
        };

        assert!(!cx.is_remote_frame(iframe));
        let child = cx.document_of(page(cx));
        set_content_document(cx, iframe, child);
        assert!(!cx.is_remote_frame(iframe));
        assert_eq!(id(cx, cx.content_document(iframe)), Some(cx.node_id(child)));

        // A remote window unlinks the content document.
        let window = remote(iframe);
        assert!(cx.is_remote_frame(iframe));
        assert!(
            cx.remote_window(iframe)
                .is_some_and(|w| Gc::ptr_eq(w, window))
        );
        assert!(
            cx.remote_window_owner(window)
                .is_some_and(|o| Gc::ptr_eq(o, iframe))
        );
        assert_eq!(id(cx, cx.content_document(iframe)), None);
        assert_eq!(id(cx, cx.frame_owner(child)), None);

        // A new content document takes the remote window's place.
        let restored = cx.document_of(page(cx));
        set_content_document(cx, iframe, restored);
        assert!(!cx.is_remote_frame(iframe));
        assert_eq!(
            id(cx, cx.content_document(iframe)),
            Some(cx.node_id(restored))
        );

        // Detached, it is its iframe's no more, and has no parent.
        let window = remote(iframe);
        assert!(cx.is_remote_frame(iframe));
        assert!(cx.remote_window_parent(window).is_some());
        cx.detach_remote_window(window);
        assert!(!cx.is_remote_frame(iframe));
        assert!(cx.remote_window_detached(window));
        assert!(cx.remote_window_parent(window).is_none());
        // Once more does nothing.
        cx.detach_remote_window(window);

        // A discarded document's iframes' remote windows are detached.
        let outer_body = page(cx);
        let outer = cx.document_of(outer_body);
        let outer_iframe = cx.create_element(outer, QualName::html("iframe"));
        cx.append_child(outer_body, outer_iframe).unwrap();
        let inner_body = page(cx);
        let inner = cx.document_of(inner_body);
        let remote_leaf = cx.create_element(inner, QualName::html("iframe"));
        cx.append_child(inner_body, remote_leaf).unwrap();
        set_content_document(cx, outer_iframe, inner);
        let leaf = remote(remote_leaf);
        assert!(cx.is_remote_frame(remote_leaf));
        let _ = cx.discard_content_document(outer_iframe);
        assert!(!cx.is_remote_frame(remote_leaf));
        assert!(cx.remote_window_detached(leaf));
    });
}

/// A new document with a window, shown by `frame`.
fn shown<'gc>(cx: &Cx<'_, 'gc>, frame: Gc<'gc, dom::Frame>) -> NodeRef<'gc> {
    let document = cx.document_of(page(cx));
    cx.set_frame_document(frame, document);
    document
}

/// `children`'s tokens' first bytes, a local window's as 0.
fn tokens<'gc>(cx: &Cx<'_, 'gc>, parent: Gc<'gc, dom::RemoteWindow>) -> Vec<u8> {
    cx.remote_window_children(parent)
        .into_iter()
        .map(|child| match child {
            DomWindow::Remote(child) => cx.remote_window_token(child).unwrap()[0],
            DomWindow::Local(_) => 0,
        })
        .collect()
}

#[test]
fn a_remote_windows_children_are_in_the_order_they_are_put() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let top = cx.create_remote_window([1; 16], String::new(), RemoteWindowParent::Top(None));
        assert!(cx.remote_window_parent(top).is_none());
        let child = |token: u8, previous| {
            cx.create_remote_window(
                [token; 16],
                format!("n{token}"),
                RemoteWindowParent::Remote {
                    parent: top,
                    previous,
                },
            )
        };
        // First, then after it, then first again, then between.
        let a = child(2, None);
        let b = child(3, Some(a.into()));
        assert_eq!(tokens(cx, top), [2, 3]);
        let c = child(4, None);
        assert_eq!(tokens(cx, top), [4, 2, 3]);
        let d = child(5, Some(a.into()));
        assert_eq!(tokens(cx, top), [4, 2, 5, 3]);
        // One told to follow a window that isn't a child goes last.
        let stray = cx.create_remote_window([9; 16], String::new(), RemoteWindowParent::Top(None));
        let e = child(6, Some(stray.into()));
        assert_eq!(tokens(cx, top), [4, 2, 5, 3, 6]);
        for window in [a, b, c, d, e] {
            assert!(
                cx.remote_window_parent(window)
                    .is_some_and(|parent| parent.ptr_eq(top.into()))
            );
        }
        assert_eq!(cx.remote_window_name(d), "n5");
        cx.set_remote_window_name(d, "renamed".to_owned());
        assert_eq!(cx.remote_window_name(d), "renamed");
        assert_eq!(tokens(cx, top), [4, 2, 5, 3, 6]);

        // A local root's window among them, and the one after it navigates
        // in its place.
        let root = cx.create_frame(None);
        let before = cx.window_of(shown(cx, root)).unwrap();
        cx.set_frame_remote_parent(root, top, Some(c.into()));
        assert_eq!(tokens(cx, top), [4, 0, 2, 5, 3, 6]);
        assert!(
            cx.window_remote_parent(before)
                .is_some_and(|p| Gc::ptr_eq(p, top))
        );
        let after = cx.window_of(shown(cx, root)).unwrap();
        assert!(cx.window_remote_parent(before).is_none());
        assert!(
            cx.window_remote_parent(after)
                .is_some_and(|p| Gc::ptr_eq(p, top))
        );
        let children = cx.remote_window_children(top);
        assert!(children[1].ptr_eq(after.into()));
        assert_eq!(children.len(), 6);
        // Put elsewhere, it is there once.
        cx.set_frame_remote_parent(root, top, Some(e.into()));
        assert_eq!(tokens(cx, top), [4, 2, 5, 3, 6, 0]);

        // One detached leaves the others in order; its own children go too,
        // a local root among them left with no parent.
        let grandchild = cx.create_remote_window(
            [7; 16],
            String::new(),
            RemoteWindowParent::Remote {
                parent: a,
                previous: None,
            },
        );
        let under_root = cx.create_frame(None);
        let under = cx.window_of(shown(cx, under_root)).unwrap();
        cx.set_frame_remote_parent(under_root, a, None);
        cx.detach_remote_window(a);
        assert_eq!(tokens(cx, top), [4, 5, 3, 6, 0]);
        assert!(cx.remote_window_detached(a));
        assert!(cx.remote_window_detached(grandchild));
        assert!(cx.remote_window_children(a).is_empty());
        assert!(cx.window_remote_parent(under).is_none());
        assert!(!cx.frame_detached(under_root), "its host's to destroy");
        // The top one detached takes them all.
        cx.detach_remote_window(top);
        assert!(cx.remote_window_children(top).is_empty());
        assert!(cx.remote_window_detached(b));
        assert!(cx.window_remote_parent(after).is_none());
    });
}

/// The document a document has its origin from: itself; for a child
/// frame's `about:` or `javascript:` document with no source set, its
/// iframe's document (and on up through such documents); the source it
/// was given, whatever its URL; itself again once sandboxed into an
/// origin of its own. Its origin is that document's URL's.
#[test]
fn a_document_has_its_origin_from_its_frames_owner_or_its_source() {
    let mut dom = Dom::new();
    dom.mutate(|cx| {
        let body = page(cx);
        let top = cx.document_of(body);
        cx.set_document_url(top, "https://a.test/top");
        // A content document at `url` of a new iframe in `parent`, and
        // its root element.
        fn child_of<'gc>(
            cx: &Cx<'_, 'gc>,
            parent: NodeRef<'gc>,
            url: &str,
        ) -> (NodeRef<'gc>, NodeRef<'gc>) {
            let iframe = cx.create_element(cx.document_of(parent), QualName::html("iframe"));
            cx.append_child(parent, iframe).unwrap();
            let child = cx.create_document(true);
            cx.set_document_url(child, url);
            set_content_document(cx, iframe, child);
            let html = cx.create_element(child, QualName::html("html"));
            cx.append_child(child, html).unwrap();
            (child, html)
        }
        let from = |document| cx.node_id(cx.origin_document(document));
        let origin = |document| {
            cx.document_origin(document)
                .map(|origin| origin.ascii_serialization())
        };
        assert_eq!(from(top), cx.node_id(top));

        // Through its iframe's document, and that one's.
        let (blank, blank_html) = child_of(cx, body, "about:blank");
        let (srcdoc, _) = child_of(cx, blank_html, "about:srcdoc");
        let (script, _) = child_of(cx, body, "javascript:1");
        for document in [blank, srcdoc, script] {
            assert_eq!(from(document), cx.node_id(top));
            assert_eq!(origin(document).as_deref(), Some("https://a.test"));
        }

        // One at a URL of its own is its own, in whatever document.
        let (other, other_html) = child_of(cx, body, "https://b.test/");
        assert_eq!(from(other), cx.node_id(other));
        assert_eq!(origin(other).as_deref(), Some("https://b.test"));
        let (inner, _) = child_of(cx, other_html, "about:blank");
        assert_eq!(from(inner), cx.node_id(other));

        // A source set, whatever the URLs and the frame's owner.
        cx.set_origin_source(inner, top);
        assert_eq!(from(inner), cx.node_id(top));
        assert_eq!(origin(inner).as_deref(), Some("https://a.test"));
        // A source's source: the first one's, as it is set.
        let (third, _) = child_of(cx, other_html, "about:blank");
        cx.set_origin_source(third, inner);
        assert_eq!(from(third), cx.node_id(top));

        // Sandboxed into an origin of its own: itself, an opaque origin.
        cx.set_sandbox(blank, 1, true, false);
        assert_eq!(from(blank), cx.node_id(blank));
        assert!(!cx.document_origin(blank).unwrap().is_tuple());
        // And what had its origin through it has that one now.
        assert_eq!(from(srcdoc), cx.node_id(blank));
    });
}

/// `document` is `iframe`'s content document now: its frame's (made if
/// it has none).
fn set_content_document<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    iframe: dom::NodeRef<'gc>,
    document: dom::NodeRef<'gc>,
) {
    let frame = cx
        .content_frame(iframe)
        .filter(|frame| !cx.frame_is_remote(*frame))
        .unwrap_or_else(|| cx.create_child_frame(iframe));
    cx.set_frame_document(frame, document);
}
