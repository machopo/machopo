//! The frame tree: a frame (Blink's `Frame`) as an object of the heap.
//! Where it is among the others (its parent, its siblings, its children),
//! its `<iframe>`, its page, and either the document it shows (a frame of
//! this process, Blink's `LocalFrame`) or the window script here sees of
//! it (one whose document is in another process, Blink's `RemoteFrame`:
//! `remote_window`). One type for both, as a node is one type for every
//! kind: a frame whose document moves to or from another process is
//! another object in its place, not this one changed.
//!
//! An `<iframe>` points at its frame and a document at the frame that
//! shows it: an `<iframe>`'s content document, a document's `<iframe>`
//! and a document's page are read through the frame.
//!
//! What the host hangs on a frame (its loads' sink, its client) and what
//! the engine keeps for it (its realm) are not here: they are found by its
//! number, which the DOM gives it.
//!
//! The DOM holds each frame by its number until it is detached
//! (`Cx::detach_frame`): a frame is made and taken away when its host or
//! its `<iframe>` says, not when nothing points at it.
//!
//! The children of a frame of this process are in the order they were
//! made; those of a remote one (remote ones, and the local roots of this
//! process: frames here under a parent in another) in the order the
//! browser tells, since the parent's document isn't here to give its
//! tree's. A local root is the top of a part of the tree that is this
//! process's: it stays as its remote parent goes, for its host to destroy.

use std::cell::Cell;

use elise::{Gc, GcObject, LocalExternal, Member, Persistent};

use crate::{Cx, DomWindow, Node, NodeRef, Page, RemoteWindow, RemoteWindowParent, sites};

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
    /// The document it shows, if it is a frame of this process.
    document: Member<Node>,
    /// Its document is in another process (it has none here).
    remote: Cell<bool>,
    /// A remote one's window, until it is detached.
    remote_window: Member<RemoteWindow>,
    /// A remote one is loading, as the browser last told (Blink's
    /// `RemoteFrame::IsLoading`): it delays the `load` of the document its
    /// `<iframe>` is in, as a child frame of this process does.
    loading: Cell<bool>,
    /// What the browser knows it by (Blink's `Frame::GetFrameToken`: a
    /// local frame token's bytes, or a remote one's, each its own kind)
    /// and what DevTools does (`GetDevToolsFrameToken`), once its host
    /// said: the DOM only compares them.
    pub(crate) token: Cell<Option<[u8; 16]>>,
    devtools_token: Cell<Option<[u8; 16]>>,
    /// Its browsing context's name (`window.name`, HTML's navigable's
    /// target name; Blink's `FrameTree::GetName`): an iframe's `name` as
    /// it was made, a new window's as `window.open` named it, what script
    /// set, or what the browser told of a remote one. The frame's, so the
    /// documents it shows one after another have the same.
    name: LocalExternal<Cell<String>>,
    /// The frame that opened this one's browsing context (`window.open`:
    /// HTML's opener browsing context; Blink's `Frame::opener_`), of this
    /// process or not, for a top-level one; none for one opened with
    /// noopener, one script set `opener` to null on, or one no page
    /// opened.
    opener: Member<Frame>,
    /// HTML's "one permitted sandboxed navigator" (Chromium's
    /// `FrameTreeNode::one_permitted_sandboxed_navigator_`): the sandboxed
    /// frame (`SandboxFlags::NAVIGATION`) that created this auxiliary
    /// top-level browsing context, which remains allowed to navigate it even
    /// after `window.opener = null`.
    permitted_sandboxed_navigator: Member<Frame>,
    /// Its top-level browsing context was made by script (HTML's "is
    /// created by script", Blink's `Page::OpenedByDOM`), which script may
    /// close: `window.open` here, or as the browser told.
    opened_by_script: Cell<bool>,
    /// Script has called `close()` on its window (HTML's "is closing",
    /// Blink's `window_is_closing_`): `closed` from then on, before the
    /// browser has taken it away.
    closing: Cell<bool>,
    /// The user has acted in it, for all that its window here doesn't know:
    /// of a remote one, as the browser tells; of one of this process, in a
    /// document of the same site whose page went on to this one (Blink's
    /// `Frame::HadStickyUserActivationBeforeNavigation`).
    user_activated: Cell<bool>,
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
                remote: Cell::new(false),
                remote_window: None,
                loading: Cell::new(false),
                token: Cell::new(None),
                devtools_token: Cell::new(None),
                name: LocalExternal::new(Cell::new(String::new())),
                opener: None,
                permitted_sandboxed_navigator: None,
                opened_by_script: Cell::new(false),
                closing: Cell::new(false),
                user_activated: Cell::new(false),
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
    /// is this one from now on. A local one it had before (an iframe its
    /// document's `unload` put back in, as it was removed) stays in the
    /// tree until whoever is taking it away detaches it, by the frame
    /// itself: no longer its `<iframe>`'s.
    pub fn create_child_frame(&self, owner: NodeRef<'gc>) -> Gc<'gc, Frame> {
        // Its document is here now: a remote frame it had is gone.
        if let Some(remote) = self.content_frame(owner).filter(|old| old.remote.get()) {
            self.detach_frame(remote);
        }
        let parent = self.frame_of_document(self.document_of(owner));
        let frame = self.new_frame(parent.and_then(|parent| parent.page.get(self.gc)));
        frame.owner.set(self.gc, Some(owner));
        if let Some(parent) = parent {
            self.link_frame(parent, parent.last_child.get(self.gc), frame);
        }
        self.element_data(owner)
            .into_ref()
            .content_frame
            .set(self.gc, Some(frame));
        frame
    }

    /// `frame` among `parent`'s children, after `previous` (first if
    /// none). `frame` is in no tree.
    fn link_frame(
        &self,
        parent: Gc<'gc, Frame>,
        previous: Option<Gc<'gc, Frame>>,
        frame: Gc<'gc, Frame>,
    ) {
        let next = match previous {
            Some(previous) => previous.next_sibling.get(self.gc),
            None => parent.first_child.get(self.gc),
        };
        frame.parent.set(self.gc, Some(parent));
        frame.previous_sibling.set(self.gc, previous);
        frame.next_sibling.set(self.gc, next);
        match previous {
            Some(previous) => previous.next_sibling.set(self.gc, Some(frame)),
            None => parent.first_child.set(self.gc, Some(frame)),
        }
        match next {
            Some(next) => next.previous_sibling.set(self.gc, Some(frame)),
            None => parent.last_child.set(self.gc, Some(frame)),
        }
    }

    /// `frame` out of its parent's children: it has no parent, the frames
    /// below it stay its own.
    fn unlink_frame(&self, frame: Gc<'gc, Frame>) {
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
        frame.parent.set(self.gc, None);
        frame.previous_sibling.set(self.gc, None);
        frame.next_sibling.set(self.gc, None);
    }

    /// The frame of `window`'s browsing context, if it is in a tree.
    pub fn frame_of_window(&self, window: DomWindow<'gc>) -> Option<Gc<'gc, Frame>> {
        match window {
            DomWindow::Local(window) => self.frame_of_document(self.window_document(window)),
            DomWindow::Remote(window) => window.frame.get(self.gc),
        }
    }

    /// The window of `frame`'s browsing context: its document's, or a
    /// remote one's.
    pub fn frame_window(&self, frame: Gc<'gc, Frame>) -> Option<DomWindow<'gc>> {
        match frame.remote_window.get(self.gc) {
            Some(remote) => Some(remote.into()),
            None => self.window_of(frame.document.get(self.gc)?).map(Into::into),
        }
    }

    /// `among` if it is a child of `parent`, else `parent`'s last child:
    /// what the browser told out of order only puts the count right.
    fn previous_among(
        &self,
        parent: Gc<'gc, Frame>,
        previous: Option<DomWindow<'gc>>,
    ) -> Option<Gc<'gc, Frame>> {
        let previous = previous?;
        self.frame_of_window(previous)
            .filter(|frame| {
                frame
                    .parent
                    .get(self.gc)
                    .is_some_and(|its| Gc::ptr_eq(its, parent))
            })
            .or_else(|| parent.last_child.get(self.gc))
    }

    /// A new remote frame, `window` its window, at `place` (Blink's
    /// `RemoteFrame`): for `remote_window`, which makes the window.
    pub(crate) fn create_remote_frame(
        &self,
        window: Gc<'gc, RemoteWindow>,
        place: RemoteWindowParent<'gc>,
    ) -> Gc<'gc, Frame> {
        let frame = match place {
            RemoteWindowParent::Top(page) => self.new_frame(page),
            RemoteWindowParent::Owner(owner) => {
                // Its document went to another process: the frame that
                // showed it here goes, with those below it.
                if let Some(local) = self.content_frame(owner) {
                    self.detach_frame(local);
                }
                let parent = self.frame_of_document(self.document_of(owner));
                let frame = self.new_frame(parent.and_then(|parent| parent.page.get(self.gc)));
                frame.owner.set(self.gc, Some(owner));
                if let Some(parent) = parent {
                    self.link_frame(parent, parent.last_child.get(self.gc), frame);
                }
                self.element_data(owner)
                    .into_ref()
                    .content_frame
                    .set(self.gc, Some(frame));
                // It went there to load, and the browser tells when it has.
                frame.loading.set(true);
                frame
            }
            RemoteWindowParent::Remote { parent, previous } => {
                let parent = parent.frame.get(self.gc);
                let frame = self.new_frame(parent.and_then(|parent| parent.page.get(self.gc)));
                if let Some(parent) = parent {
                    self.link_frame(parent, self.previous_among(parent, previous), frame);
                }
                frame
            }
        };
        frame.remote.set(true);
        frame.remote_window.set(self.gc, Some(window));
        frame
    }

    /// `frame`, a local root's, is the child of `parent`'s frame, after
    /// `previous` among its children (first if none).
    pub fn set_frame_remote_parent(
        &self,
        frame: Gc<'gc, Frame>,
        parent: Gc<'gc, RemoteWindow>,
        previous: Option<DomWindow<'gc>>,
    ) {
        let Some(parent) = parent.frame.get(self.gc) else {
            return;
        };
        self.unlink_frame(frame);
        self.link_frame(parent, self.previous_among(parent, previous), frame);
    }

    /// `remote`'s frame is of this process now, `frame` its frame (a local
    /// root's, where the frame was a proxy; Blink's provisional frame
    /// swapped in for its `RemoteFrame`): in the remote one's place among
    /// its parent's children. The remote one is detached, with the frames
    /// below it (those of the document that was): their numbers. Its
    /// page's main frame, if the remote one was.
    pub fn replace_remote_frame(
        &self,
        remote: Gc<'gc, RemoteWindow>,
        frame: Gc<'gc, Frame>,
    ) -> Vec<u64> {
        let Some(old) = remote.frame.get(self.gc) else {
            return Vec::new();
        };
        let parent = old.parent.get(self.gc);
        let previous = old.previous_sibling.get(self.gc);
        let main = self.frame_is_main_frame(old);
        let gone = self.detach_frame(old);
        if let Some(parent) = parent {
            self.unlink_frame(frame);
            self.link_frame(parent, previous, frame);
        }
        // The main frame it was is this one now.
        if main && let Some(page) = frame.page.get(self.gc) {
            self.set_page_main_frame(page, Some(frame));
        }
        gone
    }

    /// What the browser knows `frame` by, once its host said.
    pub fn frame_token(&self, frame: Gc<'gc, Frame>) -> Option<[u8; 16]> {
        frame.token.get()
    }

    /// What DevTools knows `frame` by, once its host said.
    pub fn frame_devtools_token(&self, frame: Gc<'gc, Frame>) -> Option<[u8; 16]> {
        frame.devtools_token.get()
    }

    /// `frame` is known by `token`, and by `devtools_token` to DevTools.
    pub fn set_frame_tokens(
        &self,
        frame: Gc<'gc, Frame>,
        token: [u8; 16],
        devtools_token: [u8; 16],
    ) {
        frame.token.set(Some(token));
        frame.devtools_token.set(Some(devtools_token));
    }

    /// The frame in the tree the browser knows by `token`: one of this
    /// process, or a remote one (`remote`; the two kinds of token are
    /// told apart by which is asked for).
    pub fn frame_of_token(&self, token: [u8; 16], remote: bool) -> Option<Gc<'gc, Frame>> {
        self.changes
            .frame_tree
            .attached
            .borrow()
            .iter()
            .map(|(_, frame)| frame.get(self.gc))
            .find(|frame| frame.remote.get() == remote && frame.token.get() == Some(token))
    }

    /// `frame`'s browsing context's name.
    pub fn frame_name(&self, frame: Gc<'gc, Frame>) -> String {
        let name = frame.name.take();
        frame.name.set(name.clone());
        name
    }

    /// `frame`'s browsing context's name is `name` now.
    pub fn set_frame_name(&self, frame: Gc<'gc, Frame>, name: String) {
        frame.name.set(name);
    }

    /// The frame that opened `frame`'s browsing context, while it is in
    /// the tree: one that has gone is forgotten as it is asked for.
    pub fn frame_opener(&self, frame: Gc<'gc, Frame>) -> Option<Gc<'gc, Frame>> {
        let opener = frame.opener.get(self.gc)?;
        if opener.detached.get() {
            frame.opener.set(self.gc, None);
            return None;
        }
        Some(opener)
    }

    /// `frame`'s opener is `opener` now (a new window's; none: HTML's
    /// disowning, `opener = null`).
    pub fn set_frame_opener(&self, frame: Gc<'gc, Frame>, opener: Option<Gc<'gc, Frame>>) {
        frame.opener.set(self.gc, opener);
    }

    /// The sandboxed frame permitted to navigate `frame` (HTML's "one
    /// permitted sandboxed navigator"), while it is in the tree.
    pub fn frame_permitted_sandboxed_navigator(
        &self,
        frame: Gc<'gc, Frame>,
    ) -> Option<Gc<'gc, Frame>> {
        let navigator = frame.permitted_sandboxed_navigator.get(self.gc)?;
        if navigator.detached.get() {
            frame.permitted_sandboxed_navigator.set(self.gc, None);
            return None;
        }
        Some(navigator)
    }

    /// Sets `frame`'s one permitted sandboxed navigator.
    pub fn set_frame_permitted_sandboxed_navigator(
        &self,
        frame: Gc<'gc, Frame>,
        navigator: Option<Gc<'gc, Frame>>,
    ) {
        frame.permitted_sandboxed_navigator.set(self.gc, navigator);
    }

    /// Every frame in the tree whose opener or permitted sandboxed navigator
    /// is `before` has `after` instead: `after` is `before`'s browsing context
    /// from now (its document went to another process, or came from one, and
    /// the frame with it; Blink's `Frame::Swap` moves the opened frames over).
    pub fn retarget_frame_openers(&self, before: Gc<'gc, Frame>, after: Gc<'gc, Frame>) {
        let frames: Vec<Gc<'gc, Frame>> = self
            .changes
            .frame_tree
            .attached
            .borrow()
            .iter()
            .map(|(_, frame)| frame.get(self.gc))
            .collect();
        for frame in frames {
            if frame
                .opener
                .get(self.gc)
                .is_some_and(|opener| Gc::ptr_eq(opener, before))
            {
                frame.opener.set(self.gc, Some(after));
            }
            if frame
                .permitted_sandboxed_navigator
                .get(self.gc)
                .is_some_and(|navigator| Gc::ptr_eq(navigator, before))
            {
                frame
                    .permitted_sandboxed_navigator
                    .set(self.gc, Some(after));
            }
        }
    }

    /// Whether `frame`'s top-level browsing context was made by script.
    pub fn frame_opened_by_script(&self, frame: Gc<'gc, Frame>) -> bool {
        frame.opened_by_script.get()
    }

    pub fn set_frame_opened_by_script(&self, frame: Gc<'gc, Frame>, opened: bool) {
        frame.opened_by_script.set(opened);
    }

    /// Whether script has closed `frame`'s window.
    pub fn frame_closing(&self, frame: Gc<'gc, Frame>) -> bool {
        frame.closing.get()
    }

    pub fn set_frame_closing(&self, frame: Gc<'gc, Frame>, closing: bool) {
        frame.closing.set(closing);
    }

    /// Whether `frame`'s document is in another process.
    pub fn frame_is_remote(&self, frame: Gc<'gc, Frame>) -> bool {
        frame.remote.get()
    }

    /// Whether the user has acted in `frame`: in the document it shows, or in
    /// one before it, as far as the browser said that this counts.
    pub fn frame_user_activated(&self, frame: Gc<'gc, Frame>) -> bool {
        frame.user_activated.get()
            || self
                .frame_document(frame)
                .and_then(|document| self.window_of(document))
                .is_some_and(|window| self.has_sticky_activation(window))
    }

    /// What the browser says of that, other than of the document it shows.
    pub fn set_frame_user_activated(&self, frame: Gc<'gc, Frame>, activated: bool) {
        frame.user_activated.set(activated);
    }

    /// A remote frame's window, until it is detached.
    pub fn frame_remote_window(&self, frame: Gc<'gc, Frame>) -> Option<Gc<'gc, RemoteWindow>> {
        frame.remote_window.get(self.gc)
    }

    pub(crate) fn frame_loading(&self, frame: Gc<'gc, Frame>) -> bool {
        frame.loading.get()
    }

    pub(crate) fn set_frame_loading(&self, frame: Gc<'gc, Frame>, loading: bool) {
        frame.loading.set(loading);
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

    /// `frame`'s parent: of this process, or a remote one.
    pub fn frame_parent(&self, frame: Gc<'gc, Frame>) -> Option<Gc<'gc, Frame>> {
        frame.parent.get(self.gc)
    }

    /// The local root of `frame`, one of this process: itself, or its
    /// topmost ancestor with no remote frame between.
    pub fn frame_local_root(&self, frame: Gc<'gc, Frame>) -> Gc<'gc, Frame> {
        let mut at = frame;
        while let Some(parent) = at.parent.get(self.gc).filter(|parent| !parent.remote.get()) {
            at = parent;
        }
        at
    }

    /// `frame`'s `<iframe>`.
    pub fn frame_owner_element(&self, frame: Gc<'gc, Frame>) -> Option<NodeRef<'gc>> {
        frame.owner.get(self.gc)
    }

    /// Parent local document in the same local root, preferring the acyclic
    /// `Frame::parent` link (which remains valid while an `<iframe>` is
    /// mid-adoption into its own `contentDocument`) and falling back to
    /// `owner`'s document for frameless unit-test root documents.
    pub(crate) fn local_parent_document(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let frame = self.frame_of_document(document)?;
        if let Some(parent) = frame.parent.get(self.gc) {
            return (!parent.remote.get())
                .then(|| parent.document.get(self.gc))
                .flatten();
        }
        let owner = frame.owner.get(self.gc)?;
        let parent_doc = self.document_of(owner);
        (!Gc::ptr_eq(parent_doc, document)).then_some(parent_doc)
    }

    /// The document `frame` shows: none for a remote one.
    pub fn frame_document(&self, frame: Gc<'gc, Frame>) -> Option<NodeRef<'gc>> {
        frame.document.get(self.gc)
    }

    /// `frame`'s child frames, in their order.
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

    /// `owner`'s (an `<iframe>`'s) frame, of this process or remote
    /// (Blink's `HTMLFrameOwnerElement::ContentFrame`).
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
        debug_assert!(!frame.remote.get(), "a remote frame shows no document");
        let owner = frame.owner.get(self.gc);
        let old = frame.document.get(self.gc);
        if old.is_some_and(|old| Gc::ptr_eq(old, document)) {
            return Vec::new();
        }
        let mut gone = Vec::new();
        if let Some(old) = old {
            self.pointer_capture_document_detached_on(self.pointer_capture_root(old), old);
            if owner.is_some() {
                self.keep_about_base_url(old);
            }
            for child in self.frame_children(frame) {
                gone.extend(self.detach_frame(child));
            }
            if owner.is_some() {
                self.discard_one_document(old);
            } else {
                self.abort_document_transports(old);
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
            // A new `about:blank` takes its creator's base URL as it is now.
            self.copy_about_base_url(owner, document);
        }
        gone
    }

    /// `frame` out of its tree, and the frames below it (Blink's
    /// `Frame::Detach`, its tree's part: no script runs): each no longer
    /// its `<iframe>`'s nor found by its number, its document discarded
    /// and no frame's, a remote one's window without a browsing context.
    /// Their numbers, `frame`'s first, each parent before its children:
    /// what the engine and the host keep by them goes by this list. A
    /// local root under a remote frame that goes only loses its parent:
    /// it is its host's to destroy. Nothing for one detached already.
    pub fn detach_frame(&self, frame: Gc<'gc, Frame>) -> Vec<u64> {
        if frame.detached.get() {
            return Vec::new();
        }
        let top = frame
            .document
            .get(self.gc)
            .map(|doc| self.pointer_capture_root(doc));
        self.unlink_frame(frame);
        let mut frames = vec![frame];
        let mut next = 0;
        while let Some(&at) = frames.get(next) {
            next = next.saturating_add(1);
            for child in self.frame_children(at) {
                if at.remote.get() && !child.remote.get() {
                    self.unlink_frame(child);
                } else {
                    frames.push(child);
                }
            }
        }
        let mut gone = Vec::with_capacity(frames.len());
        for &at in &frames {
            gone.push(at.id.get());
            at.detached.set(true);
            // It keeps what opened it no longer.
            at.opener.set(self.gc, None);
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
                if let Some(top) = top {
                    self.pointer_capture_document_detached_on(top, document);
                }
                if at.owner.get(self.gc).is_some() {
                    self.keep_about_base_url(document);
                }
                self.discard_one_document(document);
                if let Some(data) = self.document_data(document) {
                    data.into_ref().frame.set(self.gc, None);
                }
            }
            if let Some(window) = at.remote_window.get(self.gc) {
                self.remote_window_frame_gone(window);
            }
            if self.frame_is_main_frame(at)
                && let Some(page) = at.page.get(self.gc)
            {
                self.set_page_main_frame(page, None);
            }
            at.parent.set(self.gc, None);
            at.previous_sibling.set(self.gc, None);
            at.next_sibling.set(self.gc, None);
            at.first_child.set(self.gc, None);
            at.last_child.set(self.gc, None);
            at.owner.set(self.gc, None);
            at.document.set(self.gc, None);
            at.remote_window.set(self.gc, None);
        }
        self.changes
            .frame_tree
            .attached
            .borrow_mut()
            .retain(|(id, _)| !gone.contains(id));
        gone
    }
}
