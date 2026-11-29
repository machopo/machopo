//! What the renderer has of each frame (Chromium's `RenderFrameImpl`, which
//! `g_frame_map` has one of a frame): one table, the top-level frame's and
//! the child frames' alike, keyed by the engine's numbers for them. The
//! engine numbers frames as it makes them, the top-level one first, so the
//! table goes in the order they were made. Which frames there are, their
//! parents, iframes and tokens are the engine's alone
//! (`RenderThread::child_parent`, `child_token`): the table keeps what the
//! renderer has of them, read once the engine says it has the frame
//! (`RenderThread::doc`), a child frame's initial document's made as it is
//! first asked for, a frame gone's let go of after the task
//! (`forget_gone_frames`). So are their navigations on their way
//! (`ScriptEngine::navigation`), booked as they are sent.

use std::collections::BTreeMap;

use dom_api::FrameId;

use super::documents::FrameDocument;

/// The renderer's frames.
#[derive(Default)]
pub(super) struct RenderFrames {
    frames: BTreeMap<FrameId, RenderFrame>,
    /// The top-level frame, once a document committed in it.
    top: Option<FrameId>,
    /// The local-root token the browser bound this top-level frame to
    /// (`CreateLocalRoot`): used for IPC messages with the browser.
    top_local_token: Option<protocol::LocalFrameToken>,
    /// The DevTools token the browser gave this top-level frame
    /// (`CreateLocalRoot`): stable across renderer swaps, used for CDP.
    top_devtools_token: Option<protocol::DevToolsFrameToken>,
}

/// What the renderer has of one frame.
pub(super) struct RenderFrame {
    /// The document loading or loaded in it: a child frame's from as it is
    /// made (its first `about:blank`), the top-level frame's from its first
    /// commit.
    document: Option<FrameDocument>,
}

impl RenderFrame {
    fn with(document: Option<FrameDocument>) -> Self {
        Self { document }
    }
}

impl RenderFrames {
    /// The top-level frame, if a document committed in it.
    pub(super) fn top(&self) -> Option<FrameId> {
        self.top
    }

    /// The top-level frame's document.
    pub(super) fn top_document(&self) -> Option<&FrameDocument> {
        self.frames.get(&self.top?)?.document.as_ref()
    }

    pub(super) fn top_document_mut(&mut self) -> Option<&mut FrameDocument> {
        let top = self.top?;
        self.frames.get_mut(&top)?.document.as_mut()
    }

    /// `frame`'s document, if the renderer has the frame.
    pub(super) fn document(&self, frame: FrameId) -> Option<&FrameDocument> {
        self.frames.get(&frame)?.document.as_ref()
    }

    pub(super) fn document_mut(&mut self, frame: FrameId) -> Option<&mut FrameDocument> {
        self.frames.get_mut(&frame)?.document.as_mut()
    }

    /// Whether the renderer has `frame`.
    pub(super) fn contains(&self, frame: FrameId) -> bool {
        self.frames.contains_key(&frame)
    }

    /// The frames' documents: the top-level one's, then the children's in
    /// the order their frames were made.
    pub(super) fn documents(&self) -> impl Iterator<Item = &FrameDocument> {
        self.top_document()
            .into_iter()
            .chain(self.child_documents())
    }

    /// The child frames' documents, in the order their frames were made.
    fn child_documents(&self) -> impl Iterator<Item = &FrameDocument> {
        let top = self.top;
        self.frames
            .iter()
            .filter(move |(frame, _)| Some(**frame) != top)
            .filter_map(|(_, next)| next.document.as_ref())
    }

    /// The child frames, in the order they were made.
    pub(super) fn children(&self) -> impl Iterator<Item = FrameId> + '_ {
        self.frames
            .keys()
            .copied()
            .filter(move |frame| Some(*frame) != self.top)
    }

    /// `document` committed in the top-level frame `top`: the frames of the
    /// document before go with it.
    pub(super) fn commit_top(&mut self, top: FrameId, document: FrameDocument) {
        self.frames.clear();
        self.frames.insert(top, RenderFrame::with(Some(document)));
        self.top = Some(top);
    }

    /// `document` is child frame `frame`'s: its first, or one committed in
    /// it in place of the one before.
    pub(super) fn set_child_document(&mut self, frame: FrameId, document: FrameDocument) {
        debug_assert!(
            Some(frame) != self.top,
            "the top-level frame's commits by `commit_top`"
        );
        self.frames
            .entry(frame)
            .or_insert_with(|| RenderFrame::with(None))
            .document = Some(document);
    }

    /// The frames `gone` (a frame and those in it) gone, and what the
    /// renderer had of them.
    pub(super) fn remove(&mut self, gone: &[FrameId]) {
        self.frames.retain(|frame, _| !gone.contains(frame));
    }

    /// Every frame gone (the engine replaced, its DOM with it); the
    /// browser's token for the top-level frame stays.
    pub(super) fn clear(&mut self) {
        self.frames.clear();
        self.top = None;
    }

    /// The browser's local-root token for the top-level frame (IPC).
    pub(super) fn top_local_token(&self) -> Option<protocol::LocalFrameToken> {
        self.top_local_token
    }

    /// The browser's DevTools token for the top-level frame (CDP).
    pub(super) fn top_devtools_token(&self) -> Option<protocol::DevToolsFrameToken> {
        self.top_devtools_token
    }

    pub(super) fn set_top_tokens(
        &mut self,
        local: protocol::LocalFrameToken,
        devtools: protocol::DevToolsFrameToken,
    ) {
        self.top_local_token = Some(local);
        self.top_devtools_token = Some(devtools);
    }
}

#[cfg(test)]
mod tests {
    use dom::{Dom, NodeRoot};

    use super::*;

    const TOP: FrameId = FrameId(0);

    fn documents(dom: &mut Dom, count: usize) -> Vec<NodeRoot> {
        dom.mutate(|cx| {
            (0..count)
                .map(|_| cx.root(cx.create_document(true)))
                .collect()
        })
    }

    fn of(frames: &RenderFrames, dom: &Dom) -> Vec<dom::NodeId> {
        dom.read(|cx| {
            frames
                .documents()
                .map(|next| cx.node_id(next.node().get(cx.gc)))
                .collect()
        })
    }

    /// The frames, the top-level one first.
    fn ids(frames: &RenderFrames) -> Vec<FrameId> {
        frames.top().into_iter().chain(frames.children()).collect()
    }

    fn id(dom: &Dom, document: &NodeRoot) -> dom::NodeId {
        dom.read(|cx| cx.node_id(document.get(cx.gc)))
    }

    /// The top-level frame's document first, then the children's in the
    /// order their frames were made; the children are those not the
    /// top-level one.
    #[test]
    fn the_top_level_frame_goes_first() {
        let mut dom = Dom::new();
        let docs = documents(&mut dom, 3);
        let mut frames = RenderFrames::default();
        frames.set_child_document(
            FrameId(2),
            FrameDocument::for_test(FrameId(2), docs[2].clone()),
        );
        frames.set_child_document(
            FrameId(1),
            FrameDocument::for_test(FrameId(1), docs[1].clone()),
        );
        assert_eq!(frames.top(), None);
        assert_eq!(ids(&frames), [FrameId(1), FrameId(2)]);
        // A commit in the top-level frame drops those of the document before.
        frames.commit_top(TOP, FrameDocument::for_test(TOP, docs[0].clone()));
        assert_eq!(ids(&frames), [TOP]);
        frames.set_child_document(
            FrameId(2),
            FrameDocument::for_test(FrameId(2), docs[2].clone()),
        );
        frames.set_child_document(
            FrameId(1),
            FrameDocument::for_test(FrameId(1), docs[1].clone()),
        );
        assert_eq!(frames.top(), Some(TOP));
        assert_eq!(ids(&frames), [TOP, FrameId(1), FrameId(2)]);
        assert_eq!(
            frames.children().collect::<Vec<_>>(),
            [FrameId(1), FrameId(2)]
        );
        assert_eq!(
            of(&frames, &dom),
            docs.iter().map(|doc| id(&dom, doc)).collect::<Vec<_>>()
        );
        assert_eq!(frames.child_documents().count(), 2);
        drop(frames);
    }

    /// A child frame's document replaced, and frames gone, and every frame
    /// with the engine.
    #[test]
    fn frames_go_and_documents_are_replaced() {
        let mut dom = Dom::new();
        let docs = documents(&mut dom, 4);
        let mut frames = RenderFrames::default();
        frames.commit_top(TOP, FrameDocument::for_test(TOP, docs[0].clone()));
        frames.set_child_document(
            FrameId(1),
            FrameDocument::for_test(FrameId(1), docs[1].clone()),
        );
        frames.set_child_document(
            FrameId(2),
            FrameDocument::for_test(FrameId(2), docs[2].clone()),
        );
        frames.set_child_document(
            FrameId(1),
            FrameDocument::for_test(FrameId(1), docs[3].clone()),
        );
        assert_eq!(
            frames
                .document(FrameId(1))
                .map(|next| id(&dom, next.node())),
            Some(id(&dom, &docs[3]))
        );
        frames.remove(&[FrameId(1)]);
        assert!(!frames.contains(FrameId(1)));
        assert_eq!(ids(&frames), [TOP, FrameId(2)]);
        frames.clear();
        assert_eq!(frames.top(), None);
        assert!(ids(&frames).is_empty());
        assert!(frames.documents().next().is_none());
    }

    /// The browser's tokens for the top-level frame outlast the frames.
    #[test]
    fn the_top_level_frames_token_outlasts_the_frames() {
        let mut frames = RenderFrames::default();
        frames.set_top_tokens(
            protocol::LocalFrameToken([1; 16]),
            protocol::DevToolsFrameToken([2; 16]),
        );
        frames.clear();
        assert_eq!(
            frames.top_local_token(),
            Some(protocol::LocalFrameToken([1; 16]))
        );
        assert_eq!(
            frames.top_devtools_token(),
            Some(protocol::DevToolsFrameToken([2; 16]))
        );
    }
}
