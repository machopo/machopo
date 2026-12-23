//! Where a frame is, read from the DOM's frame tree by its number: the
//! engine keeps a frame's realm and what its host hangs on it, not its
//! place among the others.

use crate::{DevToolsFrameToken, FrameId, FrameToken, LocalFrameToken, PageId, RemoteFrameToken};
use dom::{Cx, NodeRef};

/// `frame`'s parent, if that is a frame of this process (none for a local
/// root, whose parent, if it has one, is remote).
pub fn local_parent(cx: &Cx<'_, '_>, frame: FrameId) -> Option<FrameId> {
    let parent = cx.frame_parent(cx.frame(frame.0)?)?;
    (!cx.frame_is_remote(parent)).then(|| FrameId(cx.frame_id(parent)))
}

/// `frame`'s `<iframe>`.
pub fn owner<'gc>(cx: &Cx<'_, 'gc>, frame: FrameId) -> Option<NodeRef<'gc>> {
    cx.frame_owner_element(cx.frame(frame.0)?)
}

/// `frame`'s parent and its `<iframe>` there, if its parent is a frame of
/// this process.
pub fn local_parent_and_owner(dom: &dom::Dom, frame: FrameId) -> Option<(FrameId, dom::NodeRoot)> {
    dom.read(|cx| Some((local_parent(cx, frame)?, cx.root(owner(cx, frame)?))))
}

/// `frame`'s child frames of this process, in the order they were made.
pub fn local_children(cx: &Cx<'_, '_>, frame: FrameId) -> Vec<FrameId> {
    let Some(frame) = cx.frame(frame.0) else {
        return Vec::new();
    };
    cx.frame_children(frame)
        .into_iter()
        .filter(|&child| !cx.frame_is_remote(child))
        .map(|child| FrameId(cx.frame_id(child)))
        .collect()
}

/// `frame`'s child frames, of this process or not, in tree order.
pub fn children(cx: &Cx<'_, '_>, frame: FrameId) -> Vec<FrameId> {
    let Some(frame) = cx.frame(frame.0) else {
        return Vec::new();
    };
    cx.frame_children(frame)
        .into_iter()
        .map(|child| FrameId(cx.frame_id(child)))
        .collect()
}

/// `frame` and the frames that go with it (what `Cx::detach_frame` would
/// take out, `frame` first): those below it, of this process or not, but
/// not a frame of this process below a remote one, which is another local
/// root.
pub fn with_below(cx: &Cx<'_, '_>, frame: FrameId) -> Vec<FrameId> {
    let Some(frame) = cx.frame(frame.0) else {
        return Vec::new();
    };
    let mut frames = vec![frame];
    let mut next = 0;
    while let Some(&at) = frames.get(next) {
        next = next.saturating_add(1);
        let remote = cx.frame_is_remote(at);
        frames.extend(
            cx.frame_children(at)
                .into_iter()
                .filter(|&child| !remote || cx.frame_is_remote(child)),
        );
    }
    frames
        .into_iter()
        .map(|frame| FrameId(cx.frame_id(frame)))
        .collect()
}

/// The frame of remote window `window`.
pub fn of_remote_window<'gc>(
    cx: &Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
) -> Option<FrameId> {
    cx.frame_of_window(window.into())
        .map(|frame| FrameId(cx.frame_id(frame)))
}

/// What the browser knows `frame` by, a frame of this process.
pub fn token(cx: &Cx<'_, '_>, frame: FrameId) -> Option<LocalFrameToken> {
    let frame = cx
        .frame(frame.0)
        .filter(|&frame| !cx.frame_is_remote(frame))?;
    cx.frame_token(frame).map(LocalFrameToken)
}

/// What the browser knows `frame` by, a remote one.
pub fn remote_token(cx: &Cx<'_, '_>, frame: FrameId) -> Option<RemoteFrameToken> {
    let frame = cx
        .frame(frame.0)
        .filter(|&frame| cx.frame_is_remote(frame))?;
    cx.frame_token(frame).map(RemoteFrameToken)
}

/// What the browser knows `frame` by, of this process or not.
pub fn frame_token(cx: &Cx<'_, '_>, frame: FrameId) -> Option<FrameToken> {
    token(cx, frame)
        .map(FrameToken::Local)
        .or_else(|| remote_token(cx, frame).map(FrameToken::Remote))
}

/// `frame`'s children, each with what the browser knows it by: for what
/// is told of them once the DOM has taken them out of its tree.
pub fn children_tokens(cx: &Cx<'_, '_>, frame: FrameId) -> Vec<(FrameId, FrameToken)> {
    children(cx, frame)
        .into_iter()
        .filter_map(|child| Some((child, frame_token(cx, child)?)))
        .collect()
}

/// What DevTools knows `frame` by.
pub fn devtools_token(cx: &Cx<'_, '_>, frame: FrameId) -> Option<DevToolsFrameToken> {
    cx.frame_devtools_token(cx.frame(frame.0)?)
        .map(DevToolsFrameToken)
}

/// `frame` is known by these from now.
pub fn set_tokens(
    cx: &Cx<'_, '_>,
    frame: FrameId,
    token: [u8; 16],
    devtools_token: DevToolsFrameToken,
) {
    if let Some(frame) = cx.frame(frame.0) {
        cx.set_frame_tokens(frame, token, devtools_token.0);
    }
}

/// The frame of this process the browser knows by `token`.
pub fn of_token(cx: &Cx<'_, '_>, token: LocalFrameToken) -> Option<FrameId> {
    cx.frame_of_token(token.0, false)
        .map(|frame| FrameId(cx.frame_id(frame)))
}

/// The remote frame the browser knows by `token`.
pub fn remote_of_token(cx: &Cx<'_, '_>, token: RemoteFrameToken) -> Option<FrameId> {
    cx.frame_of_token(token.0, true)
        .map(|frame| FrameId(cx.frame_id(frame)))
}

/// Remote frame `frame`'s window.
pub fn remote_window<'gc>(
    cx: &Cx<'_, 'gc>,
    frame: FrameId,
) -> Option<elise::Gc<'gc, dom::RemoteWindow>> {
    cx.frame_remote_window(cx.frame(frame.0)?)
}

/// What the browser tells of the frame of `window` now.
pub fn replicate<'gc>(
    cx: &Cx<'_, 'gc>,
    window: elise::Gc<'gc, dom::RemoteWindow>,
    replication: &crate::FrameReplicationState,
) {
    cx.set_remote_window_name(window, replication.name.as_str().to_owned());
    cx.set_remote_window_user_activated(window, replication.user_activated);
}

/// The remote frame of `owner` (an `<iframe>`), if its document is in
/// another process.
pub fn remote_of_owner<'gc>(cx: &Cx<'_, 'gc>, owner: NodeRef<'gc>) -> Option<FrameId> {
    let frame = cx.content_frame(owner)?;
    cx.frame_is_remote(frame)
        .then(|| FrameId(cx.frame_id(frame)))
}

/// The local root whose part of the tree `frame`'s parent is in: the one
/// that embeds a remote frame of an `<iframe>` here. None for a frame
/// with no parent of this process.
pub fn embedding_local_root(cx: &Cx<'_, '_>, frame: FrameId) -> Option<FrameId> {
    let parent = cx.frame_parent(cx.frame(frame.0)?)?;
    local_root(cx, FrameId(cx.frame_id(parent)))
}

/// The number of a new frame of `page` with no parent here (a local
/// root's), its main frame if it had none.
pub fn new_root_frame(cx: &Cx<'_, '_>, page: PageId) -> FrameId {
    let page = cx.page(page.0);
    let frame = cx.create_frame(page);
    // A page's first frame is its main frame until its host says which
    // is (`Frames::configure_local_root`): a page script opened has no
    // other.
    if let Some(page) = page
        && cx.page_main_frame(page).is_none()
    {
        cx.set_page_main_frame(page, Some(frame));
    }
    FrameId(cx.frame_id(frame))
}

/// Whether `frame` is its page's main frame.
pub fn is_main_frame(cx: &Cx<'_, '_>, frame: FrameId) -> bool {
    cx.frame(frame.0)
        .is_some_and(|frame| cx.frame_is_main_frame(frame))
}

/// `frame` is its page's main frame now.
pub fn set_main_frame(cx: &Cx<'_, '_>, frame: FrameId) {
    if let Some(frame) = cx.frame(frame.0)
        && let Some(page) = cx.frame_page(frame)
    {
        cx.set_page_main_frame(page, Some(frame));
    }
}

/// The local root `frame` is of (itself, for one).
pub fn local_root(cx: &Cx<'_, '_>, frame: FrameId) -> Option<FrameId> {
    let frame = cx
        .frame(frame.0)
        .filter(|&frame| !cx.frame_is_remote(frame))?;
    Some(FrameId(cx.frame_id(cx.frame_local_root(frame))))
}

/// The page `frame` is of.
pub fn page(cx: &Cx<'_, '_>, frame: FrameId) -> Option<PageId> {
    let page = cx.frame_page(cx.frame(frame.0)?)?;
    Some(PageId(cx.page_id(page)))
}

/// The document `frame` shows.
pub fn document<'gc>(cx: &Cx<'_, 'gc>, frame: FrameId) -> Option<NodeRef<'gc>> {
    cx.frame_document(cx.frame(frame.0)?)
}

/// The frame that shows `document`.
pub fn of_document<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>) -> Option<FrameId> {
    cx.frame_of_document(document)
        .map(|frame| FrameId(cx.frame_id(frame)))
}

/// The frame that shows the document with id `document`.
pub fn of_document_id(cx: &Cx<'_, '_>, document: dom::NodeId) -> Option<FrameId> {
    of_document(cx, cx.node_by_id(document)?)
}

/// The frames of this process of local root `root`'s part of the tree,
/// `root` first, in the order they were made.
pub fn frames_in(cx: &Cx<'_, '_>, root: FrameId) -> Vec<FrameId> {
    let mut frames = vec![root];
    let mut next = 0;
    while let Some(&at) = frames.get(next) {
        next = next.saturating_add(1);
        frames.extend(local_children(cx, at));
    }
    frames.sort_unstable();
    frames
}

#[cfg(test)]
mod tests {
    use dom::{Dom, QualName, RemoteWindowParent};

    use super::*;

    /// A document with a `<body>`, shown by `frame`: the `<body>`.
    fn shown<'gc>(cx: &Cx<'_, 'gc>, frame: elise::Gc<'gc, dom::Frame>) -> NodeRef<'gc> {
        let document = cx.create_document(true);
        cx.create_window(document);
        let body = cx.create_element(document, QualName::html("body"));
        cx.append_child(document, body).unwrap();
        cx.set_frame_document(frame, document);
        body
    }

    fn iframe<'gc>(cx: &Cx<'_, 'gc>, body: NodeRef<'gc>) -> NodeRef<'gc> {
        let iframe = cx.create_element(cx.document_of(body), QualName::html("iframe"));
        cx.append_child(body, iframe).unwrap();
        iframe
    }

    /// A local root under a remote parent, with a child frame and a proxy
    /// in its document, a proxy in the child's, and another local root
    /// under the first proxy: where each is, as the engine asks.
    #[test]
    fn where_a_frame_is_stops_at_the_frames_of_other_processes() {
        let mut dom = Dom::new();
        dom.mutate(|cx| {
            let id = |frame| FrameId(cx.frame_id(frame));
            let remote = |token: u8, parent| {
                let window = cx.create_remote_window([token; 16], String::new(), parent);
                (window, of_remote_window(cx, window).unwrap())
            };
            let (top_window, top) = remote(1, RemoteWindowParent::Top(None));
            let root_frame = cx.create_frame(None);
            let body = shown(cx, root_frame);
            cx.set_frame_remote_parent(root_frame, top_window, None);
            let root = id(root_frame);

            let child_frame = cx.create_child_frame(iframe(cx, body));
            let child_body = shown(cx, child_frame);
            let child = id(child_frame);
            let (proxy_window, proxy) = remote(2, RemoteWindowParent::Owner(iframe(cx, body)));
            let (_, nested) = remote(3, RemoteWindowParent::Owner(iframe(cx, child_body)));
            let (_, deeper) = remote(
                4,
                RemoteWindowParent::Remote {
                    parent: proxy_window,
                    previous: None,
                },
            );
            let other_frame = cx.create_frame(None);
            shown(cx, other_frame);
            cx.set_frame_remote_parent(other_frame, proxy_window, None);
            let other = id(other_frame);

            assert_eq!(local_parent(cx, root), None);
            assert_eq!(local_parent(cx, child), Some(root));
            assert_eq!(local_parent(cx, proxy), Some(root));
            assert_eq!(local_parent(cx, other), None);

            assert_eq!(children(cx, root), [child, proxy]);
            assert_eq!(local_children(cx, root), [child]);
            assert_eq!(frames_in(cx, root), [root, child]);

            let mut below = with_below(cx, root);
            below.sort_unstable();
            assert_eq!(below, [root, child, proxy, nested, deeper]);
            // The local root below the proxy isn't its to take.
            assert_eq!(with_below(cx, proxy), [proxy, deeper]);

            assert_eq!(local_root(cx, root), Some(root));
            assert_eq!(local_root(cx, child), Some(root));
            assert_eq!(local_root(cx, other), Some(other));
            assert_eq!(local_root(cx, proxy), None);
            assert_eq!(local_root(cx, top), None);

            assert_eq!(embedding_local_root(cx, proxy), Some(root));
            assert_eq!(embedding_local_root(cx, nested), Some(root));
            assert_eq!(embedding_local_root(cx, root), None);
            assert_eq!(embedding_local_root(cx, top), None);
        });
    }
}
