//! The frame tree: a frame of this process (Blink's `LocalFrame`) as an
//! object of the heap. Where it is among the others (its parent, its
//! siblings, its children), its `<iframe>`, its page and the document it
//! shows. An `<iframe>` points at its frame and a document at the frame
//! that shows it: an `<iframe>`'s content document, a document's
//! `<iframe>` and a document's page are read through the frame.
//!
//! What the host hangs on a frame (its loads' sink, its client) and what
//! the engine keeps for it (its realm) are not here: they are found by its
//! number, which the DOM gives it.
//!
//! The DOM holds each frame by its number until it is detached
//! (`Cx::detach_frame`): a frame is made and taken away when its host or
//! its `<iframe>` says, not when nothing points at it.
//!
//! A frame whose document is in another process has no object yet (its
//! `<iframe>` has a `RemoteWindow`): a frame without a parent here is the
//! root of this process's part of its page's tree (a local root), whose
//! parent may be in another process.

use std::cell::Cell;

use elise::{Gc, GcObject, Member, Persistent};

use crate::{Cx, Node, NodeRef, Page, sites};

#[derive(GcObject)]
pub struct Frame {
    /// What its engine and its host know it by.
    id: Cell<u64>,
    /// No longer in the tree, nor found by its number.
    detached: Cell<bool>,
    page: Member<Page>,
    parent: Member<Frame>,
    previous_sibling: Member<Frame>,
    next_sibling: Member<Frame>,
    first_child: Member<Frame>,
    last_child: Member<Frame>,
    /// Its `<iframe>`, if its parent is a frame of this process.
    owner: Member<Node>,
    /// The document it shows.
    document: Member<Node>,
}

/// The frames of a DOM that are in a tree, and the number the next one
/// gets.
#[derive(Default)]
pub(crate) struct Frames {
    /// Roots, by number: until a frame is detached. `RefCell`: read and
    /// changed through `&Cx`, never while borrowed (no call out while it
    /// is).
    attached: std::cell::RefCell<Vec<(u64, Persistent<Frame>)>>,
    made: Cell<u64>,
}

impl<'gc> Cx<'_, 'gc> {
    fn new_frame(&self, page: Option<Gc<'gc, Page>>) -> Gc<'gc, Frame> {
        let frames = &self.changes.frame_tree;
        let id = frames.made.get().checked_add(1).expect("2^64 frames");
        frames.made.set(id);
        let frame = self.gc.alloc_in(
            &sites::OTHER,
            FrameInit {
                id: Cell::new(id),
                detached: Cell::new(false),
                page,
                parent: None,
                previous_sibling: None,
                next_sibling: None,
                first_child: None,
                last_child: None,
                owner: None,
                document: None,
            },
        );
        frames
            .attached
            .borrow_mut()
            .push((id, Persistent::new(self.gc, frame)));
        frame
    }

    /// A new frame of `page` with no parent here: the root of this
    /// process's part of the page's frame tree (a local root; its parent,
    /// if it has one, is in another process).
    pub fn create_frame(&self, page: Option<Gc<'gc, Page>>) -> Gc<'gc, Frame> {
        self.new_frame(page)
    }

    /// A new frame for `owner` (an `<iframe>`): the last child of the
    /// frame that shows `owner`'s document, of its page (Blink's
    /// `LocalFrame` made for an `HTMLFrameOwnerElement`). `owner`'s frame
    /// is this one from now on. One it had before (an iframe its
    /// document's `unload` put back in, as it was removed) stays in the
    /// tree until whoever is taking it away detaches it, by the frame
    /// itself: no longer its `<iframe>`'s.
    pub fn create_child_frame(&self, owner: NodeRef<'gc>) -> Gc<'gc, Frame> {
        let parent = self.frame_of_document(self.document_of(owner));
        let frame = self.new_frame(parent.and_then(|parent| parent.page.get(self.gc)));
        frame.owner.set(self.gc, Some(owner));
        if let Some(parent) = parent {
            frame.parent.set(self.gc, Some(parent));
            match parent.last_child.get(self.gc) {
                Some(last) => {
                    last.next_sibling.set(self.gc, Some(frame));
                    frame.previous_sibling.set(self.gc, Some(last));
                }
                None => parent.first_child.set(self.gc, Some(frame)),
            }
            parent.last_child.set(self.gc, Some(frame));
        }
        self.element_data(owner)
            .into_ref()
            .content_frame
            .set(self.gc, Some(frame));
        frame
    }

    /// The frame with number `id`, while it is in a tree.
    pub fn frame(&self, id: u64) -> Option<Gc<'gc, Frame>> {
        self.changes
            .frame_tree
            .attached
            .borrow()
            .iter()
            .find(|(attached, _)| *attached == id)
            .map(|(_, frame)| frame.get(self.gc))
    }

    pub fn frame_id(&self, frame: Gc<'gc, Frame>) -> u64 {
        frame.id.get()
    }

    /// Whether `frame` was taken out of its tree (`detach_frame`).
    pub fn frame_detached(&self, frame: Gc<'gc, Frame>) -> bool {
        frame.detached.get()
    }

    pub fn frame_page(&self, frame: Gc<'gc, Frame>) -> Option<Gc<'gc, Page>> {
        frame.page.get(self.gc)
    }

    /// `frame`'s parent, if it is a frame of this process: one with none
    /// may still have a parent in another process, so this doesn't say
    /// whether it is its page's main frame.
    pub fn frame_parent(&self, frame: Gc<'gc, Frame>) -> Option<Gc<'gc, Frame>> {
        frame.parent.get(self.gc)
    }

    /// The root of `frame`'s tree here (its local root): itself, or its
    /// topmost ancestor of this process.
    pub fn frame_local_root(&self, frame: Gc<'gc, Frame>) -> Gc<'gc, Frame> {
        let mut at = frame;
        while let Some(parent) = at.parent.get(self.gc) {
            at = parent;
        }
        at
    }

    /// `frame`'s `<iframe>`.
    pub fn frame_owner_element(&self, frame: Gc<'gc, Frame>) -> Option<NodeRef<'gc>> {
        frame.owner.get(self.gc)
    }

    /// The document `frame` shows.
    pub fn frame_document(&self, frame: Gc<'gc, Frame>) -> Option<NodeRef<'gc>> {
        frame.document.get(self.gc)
    }

    /// `frame`'s child frames, in the order they were made.
    pub fn frame_children(&self, frame: Gc<'gc, Frame>) -> Vec<Gc<'gc, Frame>> {
        let mut children = Vec::new();
        let mut at = frame.first_child.get(self.gc);
        while let Some(child) = at {
            children.push(child);
            at = child.next_sibling.get(self.gc);
        }
        children
    }

    /// The frames below `frame`, each parent before its children.
    pub fn frame_descendants(&self, frame: Gc<'gc, Frame>) -> Vec<Gc<'gc, Frame>> {
        let mut below = self.frame_children(frame);
        let mut at = 0;
        while let Some(&next) = below.get(at) {
            below.extend(self.frame_children(next));
            at = at.saturating_add(1);
        }
        below
    }

    /// The frame that shows `document`, if one does.
    pub fn frame_of_document(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, Frame>> {
        self.document_data(document)?.into_ref().frame.get(self.gc)
    }

    /// `owner`'s (an `<iframe>`'s) frame, if its document is in this
    /// process (Blink's `HTMLFrameOwnerElement::ContentFrame`).
    pub fn content_frame(&self, owner: NodeRef<'gc>) -> Option<Gc<'gc, Frame>> {
        self.existing_element_data(owner)?
            .into_ref()
            .content_frame
            .get(self.gc)
    }

    /// `frame` shows `document` now (Blink's commit of a document in a
    /// frame). The one it showed before is no frame's; the frames of that
    /// one's `<iframe>`s leave the tree, and their numbers are given
    /// (each parent before its children) for whoever keeps something by
    /// them, their documents discarded (HTML's "unload a document" destroys
    /// its child navigables: machopo keeps no document in a back/forward
    /// cache). A child frame's old document is discarded too, so that it
    /// is no longer fully active; a local root's is its host's to discard.
    pub fn set_frame_document(&self, frame: Gc<'gc, Frame>, document: NodeRef<'gc>) -> Vec<u64> {
        debug_assert!(!frame.detached.get(), "a frame in its tree");
        let owner = frame.owner.get(self.gc);
        let old = frame.document.get(self.gc);
        if old.is_some_and(|old| Gc::ptr_eq(old, document)) {
            return Vec::new();
        }
        let mut gone = Vec::new();
        if let Some(old) = old {
            if owner.is_some() {
                self.keep_about_base_url(old);
            }
            for child in self.frame_children(frame) {
                gone.extend(self.detach_frame(child));
            }
            if owner.is_some() {
                self.discard_one_document(old);
            }
            if let Some(data) = self.document_data(old) {
                data.into_ref().frame.set(self.gc, None);
            }
        }
        frame.document.set(self.gc, Some(document));
        self.ensure_document_data(document)
            .into_ref()
            .frame
            .set(self.gc, Some(frame));
        self.note_agent_group(document);
        if let Some(owner) = owner {
            // Its document is here: no longer another process's.
            self.element_data(owner)
                .into_ref()
                .remote_window
                .set(self.gc, None);
            // A new `about:blank` takes its creator's base URL as it is now.
            self.copy_about_base_url(owner, document);
        }
        gone
    }

    /// `frame` out of its tree, and the frames below it (Blink's
    /// `Frame::Detach`, its tree's part: no script runs): each no longer
    /// its `<iframe>`'s nor found by its number, its document discarded
    /// and no frame's. Their numbers, `frame`'s first, each parent before
    /// its children: what the engine and the host keep by them goes by
    /// this list. Nothing for one detached already.
    pub fn detach_frame(&self, frame: Gc<'gc, Frame>) -> Vec<u64> {
        if frame.detached.get() {
            return Vec::new();
        }
        // Out of its parent's children.
        let parent = frame.parent.get(self.gc);
        let previous = frame.previous_sibling.get(self.gc);
        let next = frame.next_sibling.get(self.gc);
        match previous {
            Some(previous) => previous.next_sibling.set(self.gc, next),
            None => {
                if let Some(parent) = parent {
                    parent.first_child.set(self.gc, next);
                }
            }
        }
        match next {
            Some(next) => next.previous_sibling.set(self.gc, previous),
            None => {
                if let Some(parent) = parent {
                    parent.last_child.set(self.gc, previous);
                }
            }
        }
        let mut frames = vec![frame];
        frames.extend(self.frame_descendants(frame));
        let mut gone = Vec::with_capacity(frames.len());
        for &at in &frames {
            gone.push(at.id.get());
            at.detached.set(true);
            if let Some(owner) = at.owner.get(self.gc)
                && let Some(data) = self.existing_element_data(owner)
                && data
                    .into_ref()
                    .content_frame
                    .get(self.gc)
                    .is_some_and(|its| Gc::ptr_eq(its, at))
            {
                data.into_ref().content_frame.set(self.gc, None);
            }
            if let Some(document) = at.document.get(self.gc) {
                if at.owner.get(self.gc).is_some() {
                    self.keep_about_base_url(document);
                }
                self.discard_one_document(document);
                if let Some(data) = self.document_data(document) {
                    data.into_ref().frame.set(self.gc, None);
                }
            }
            at.parent.set(self.gc, None);
            at.previous_sibling.set(self.gc, None);
            at.next_sibling.set(self.gc, None);
            at.first_child.set(self.gc, None);
            at.last_child.set(self.gc, None);
            at.owner.set(self.gc, None);
            at.document.set(self.gc, None);
        }
        self.changes
            .frame_tree
            .attached
            .borrow_mut()
            .retain(|(id, _)| !gone.contains(id));
        gone
    }
}
