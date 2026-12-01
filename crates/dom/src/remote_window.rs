//! The window of a browsing context whose document is in another process
//! (Blink's `RemoteDOMWindow`, with its `RemoteFrame`'s place in the frame
//! tree): no document, no realm, only what script of this process may see
//! of it through HTML's cross-origin properties. The browser tells of each
//! one, and of where it is among the others; the engine keeps its global
//! proxy.
//!
//! Where it is: the child of a window of this process (its `<iframe>`
//! knows it, as it would its content document), or of another remote one,
//! or a top-level one. Its own children are remote ones and the local
//! roots of this process (a frame of this process under a parent in
//! another), in the order the browser made them: the parent's document
//! isn't here to give its tree's order.

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, NodeRef, Window, sites};

/// A window in another process.
#[derive(GcObject)]
pub struct RemoteWindow {
    /// What the browser knows its frame by in this process (a remote frame
    /// token's bytes): the DOM only compares it.
    token: Cell<[u8; 16]>,
    /// Its parent, if that is remote too.
    parent: Member<RemoteWindow>,
    /// Its `<iframe>`, if its parent is a window of this process.
    owner: Member<crate::Node>,
    /// Its child windows, once it has one, in the browser's order.
    children: Member<HeapVector<ChildWindow>>,
    /// Its browsing context's name, as the browser last told.
    name: LocalExternal<Cell<String>>,
    /// Its document's origin, serialized, as the browser last told (`null`
    /// till it does, and for an opaque one): for what is said of it (a
    /// console message), never compared.
    origin: LocalExternal<Cell<String>>,
    /// The window of the browsing context that opened its own, as the
    /// browser told (a window of this process, or another remote one):
    /// what another origin may read of it.
    opener: Member<crate::Window>,
    remote_opener: Member<RemoteWindow>,
    /// Its frame is gone: it has no browsing context (its members answer
    /// as a discarded document's window's).
    detached: Cell<bool>,
    /// Script here closed it (`close()`): `closed` from then on, before
    /// the browser has taken its frame away (Blink's `window_is_closing_`).
    closing: Cell<bool>,
    /// Whether script opened its page, and how long that page's session
    /// history is, as the browser last told of a top-level one (Blink's
    /// `Page::OpenedByDOM` and `BackForwardLength` of a remote main
    /// frame's page): whether script may close it.
    opened_by_script: Cell<bool>,
    history_length: Cell<u32>,
    /// Its frame is loading, as the browser last told (Blink's
    /// `RemoteFrame::IsLoading`): it delays the `load` of the document its
    /// `<iframe>` is in, as a child frame of this process does. One made
    /// for an `<iframe>` starts so: its document went to another process
    /// to load there, and the browser tells when it has.
    loading: Cell<bool>,
    /// The global proxy (V8's): the engine's reference, which the DOM never
    /// reads.
    wrapper: JsEdge,
    /// Its `Location` object, once script asked for it: the engine's too.
    location_wrapper: JsEdge,
}

/// A remote window's child: a remote one, or a local root's window.
#[derive(GcObject)]
pub struct ChildWindow {
    remote: Member<RemoteWindow>,
    local: Member<Window>,
}

/// A window, here or in another process (Blink's `DOMWindow`).
#[derive(Clone, Copy)]
pub enum DomWindow<'gc> {
    Local(Gc<'gc, Window>),
    Remote(Gc<'gc, RemoteWindow>),
}

impl<'gc> DomWindow<'gc> {
    /// Whether they are the same window.
    pub fn ptr_eq(self, other: Self) -> bool {
        match (self, other) {
            (Self::Local(a), Self::Local(b)) => Gc::ptr_eq(a, b),
            (Self::Remote(a), Self::Remote(b)) => Gc::ptr_eq(a, b),
            _ => false,
        }
    }

    /// The window, if it is of this process.
    pub fn local(self) -> Option<Gc<'gc, Window>> {
        match self {
            Self::Local(window) => Some(window),
            Self::Remote(_) => None,
        }
    }
}

impl<'gc> From<Gc<'gc, Window>> for DomWindow<'gc> {
    fn from(window: Gc<'gc, Window>) -> Self {
        Self::Local(window)
    }
}

impl<'gc> From<Gc<'gc, RemoteWindow>> for DomWindow<'gc> {
    fn from(window: Gc<'gc, RemoteWindow>) -> Self {
        Self::Remote(window)
    }
}

/// Where a new remote window is in the frame tree.
#[derive(Clone, Copy)]
pub enum RemoteWindowParent<'gc> {
    /// A top-level one.
    None,
    /// The child of a window of this process: its `<iframe>`.
    Owner(NodeRef<'gc>),
    /// The child of a remote one, after `previous` among its children
    /// (first if none).
    Remote {
        parent: Gc<'gc, RemoteWindow>,
        previous: Option<DomWindow<'gc>>,
    },
}

impl<'gc> Cx<'_, 'gc> {
    /// A new remote window, `token` its frame's.
    pub fn create_remote_window(
        &self,
        token: [u8; 16],
        name: String,
        parent: RemoteWindowParent<'gc>,
    ) -> Gc<'gc, RemoteWindow> {
        let window = self.gc.alloc_in(
            &sites::OTHER,
            RemoteWindowInit {
                token: Cell::new(token),
                parent: None,
                owner: None,
                children: None,
                name: LocalExternal::new(Cell::new(name)),
                origin: LocalExternal::new(Cell::new("null".to_owned())),
                opener: None,
                remote_opener: None,
                detached: Cell::new(false),
                closing: Cell::new(false),
                opened_by_script: Cell::new(false),
                history_length: Cell::new(0),
                loading: Cell::new(matches!(parent, RemoteWindowParent::Owner(_))),
                wrapper: (),
                location_wrapper: (),
            },
        );
        match parent {
            RemoteWindowParent::None => {}
            RemoteWindowParent::Owner(owner) => self.set_remote_window(owner, Some(window)),
            RemoteWindowParent::Remote { parent, previous } => {
                window.parent.set(self.gc, Some(parent));
                self.insert_child_window(parent, previous, window.into());
            }
        }
        window
    }

    pub fn remote_window_token(&self, window: Gc<'gc, RemoteWindow>) -> [u8; 16] {
        window.token.get()
    }

    /// `window`'s frame has another token now (the frame of this process it
    /// stands for went to another process again: the browser numbers each
    /// proxy anew).
    pub fn set_remote_window_token(&self, window: Gc<'gc, RemoteWindow>, token: [u8; 16]) {
        window.token.set(token);
    }

    /// `window`'s browsing context's name, as the browser last told.
    pub fn remote_window_name(&self, window: Gc<'gc, RemoteWindow>) -> String {
        let name = window.name.take();
        window.name.set(name.clone());
        name
    }

    pub fn set_remote_window_name(&self, window: Gc<'gc, RemoteWindow>, name: String) {
        window.name.set(name);
    }

    /// `window`'s document's origin, serialized, as the browser last told.
    pub fn remote_window_origin(&self, window: Gc<'gc, RemoteWindow>) -> String {
        let origin = window.origin.take();
        window.origin.set(origin.clone());
        origin
    }

    pub fn set_remote_window_origin(&self, window: Gc<'gc, RemoteWindow>, origin: String) {
        window.origin.set(origin);
    }

    /// Whether `window`'s frame is loading, as the browser last told; not
    /// once it is gone.
    pub fn remote_window_loading(&self, window: Gc<'gc, RemoteWindow>) -> bool {
        window.loading.get() && !window.detached.get()
    }

    pub fn set_remote_window_loading(&self, window: Gc<'gc, RemoteWindow>, loading: bool) {
        window.loading.set(loading);
    }

    /// Whether a frame of another process in one of `document`'s iframes
    /// is loading.
    pub fn remote_children_loading(&self, document: NodeRef<'gc>) -> bool {
        if !self.has_seen_iframes() {
            return false;
        }
        let mut loading = false;
        self.for_each_shadow_including_inclusive_descendant(document, |node, _| {
            loading = loading
                || self
                    .remote_window(node)
                    .is_some_and(|window| self.remote_window_loading(window));
        });
        loading
    }

    /// The window of the browsing context that opened `window`'s, as the
    /// browser last told: one that has gone since is still it, for the
    /// caller to see it discarded.
    pub fn remote_window_opener(&self, window: Gc<'gc, RemoteWindow>) -> Option<DomWindow<'gc>> {
        match window.opener.get(self.gc) {
            Some(opener) => Some(opener.into()),
            None => window.remote_opener.get(self.gc).map(Into::into),
        }
    }

    /// `window`'s opener is `opener` now (none: it has none, or was
    /// disowned).
    pub fn set_remote_window_opener(
        &self,
        window: Gc<'gc, RemoteWindow>,
        opener: Option<DomWindow<'gc>>,
    ) {
        let (local, remote) = match opener {
            Some(DomWindow::Local(opener)) => (Some(opener), None),
            Some(DomWindow::Remote(opener)) => (None, Some(opener)),
            None => (None, None),
        };
        window.opener.set(self.gc, local);
        window.remote_opener.set(self.gc, remote);
    }

    /// Whether script here closed `window`.
    pub fn remote_window_closing(&self, window: Gc<'gc, RemoteWindow>) -> bool {
        window.closing.get()
    }

    /// Script here closed `window`.
    pub fn set_remote_window_closing(&self, window: Gc<'gc, RemoteWindow>) {
        window.closing.set(true);
    }

    /// Whether script opened `window`'s page, and how long its session
    /// history is, as the browser last told.
    pub fn remote_window_page_state(&self, window: Gc<'gc, RemoteWindow>) -> (bool, u32) {
        (window.opened_by_script.get(), window.history_length.get())
    }

    /// `window`'s page was opened by script or not, and its session
    /// history is `history_length` long, as the browser tells.
    pub fn set_remote_window_page_state(
        &self,
        window: Gc<'gc, RemoteWindow>,
        opened_by_script: bool,
        history_length: u32,
    ) {
        window.opened_by_script.set(opened_by_script);
        window.history_length.set(history_length);
    }

    /// Whether `window`'s frame is gone.
    pub fn remote_window_detached(&self, window: Gc<'gc, RemoteWindow>) -> bool {
        window.detached.get()
    }

    /// The window `window`'s browsing context is the child of; none for a
    /// top-level one, a detached one, or one whose `<iframe>`'s document
    /// has no window.
    pub fn remote_window_parent(&self, window: Gc<'gc, RemoteWindow>) -> Option<DomWindow<'gc>> {
        if window.detached.get() {
            return None;
        }
        if let Some(parent) = window.parent.get(self.gc) {
            return Some(parent.into());
        }
        let owner = window.owner.get(self.gc)?;
        self.window_of(self.document_of(owner)).map(Into::into)
    }

    /// `window`'s `<iframe>`, if its parent is a window of this process.
    pub fn remote_window_owner(&self, window: Gc<'gc, RemoteWindow>) -> Option<NodeRef<'gc>> {
        window.owner.get(self.gc)
    }

    /// `window`'s child windows, in the browser's order.
    pub fn remote_window_children(&self, window: Gc<'gc, RemoteWindow>) -> Vec<DomWindow<'gc>> {
        let Some(children) = window.children.get(self.gc) else {
            return Vec::new();
        };
        (0..children.len())
            .filter_map(|index| children.get(self.gc, index))
            .filter_map(|child| self.child_window(child))
            .collect()
    }

    fn child_window(&self, child: Gc<'gc, ChildWindow>) -> Option<DomWindow<'gc>> {
        match child.remote.get(self.gc) {
            Some(remote) => Some(remote.into()),
            None => child.local.get(self.gc).map(Into::into),
        }
    }

    /// `child` among `parent`'s children, after `previous` (first if none;
    /// last if `previous` isn't one of them: the browser told of it out of
    /// order, which only puts the count right).
    fn insert_child_window(
        &self,
        parent: Gc<'gc, RemoteWindow>,
        previous: Option<DomWindow<'gc>>,
        child: DomWindow<'gc>,
    ) {
        let slot = self.gc.alloc_in(
            &sites::OTHER,
            ChildWindowInit {
                remote: match child {
                    DomWindow::Remote(remote) => Some(remote),
                    DomWindow::Local(_) => None,
                },
                local: child.local(),
            },
        );
        let children = match parent.children.get(self.gc) {
            Some(children) => children,
            None => {
                let children = HeapVector::new(self.gc, 1);
                parent.children.set(self.gc, Some(children));
                children
            }
        };
        let existing: Vec<_> = (0..children.len())
            .filter_map(|index| children.get(self.gc, index))
            .collect();
        let at = match previous {
            None => 0,
            Some(previous) => existing
                .iter()
                .position(|&other| {
                    self.child_window(other)
                        .is_some_and(|other| other.ptr_eq(previous))
                })
                .map_or(existing.len(), |index| index.saturating_add(1)),
        };
        // The vector has no insert: the few children are put back in order.
        children.clear(self.gc);
        let (before, after) = existing.split_at(at.min(existing.len()));
        for &other in before {
            children.push(self.gc, other);
        }
        children.push(self.gc, slot);
        for &other in after {
            children.push(self.gc, other);
        }
    }

    fn remove_child_window(&self, parent: Gc<'gc, RemoteWindow>, child: DomWindow<'gc>) {
        let Some(children) = parent.children.get(self.gc) else {
            return;
        };
        let found = (0..children.len()).find(|&index| {
            children
                .get(self.gc, index)
                .and_then(|other| self.child_window(other))
                .is_some_and(|other| other.ptr_eq(child))
        });
        if let Some(index) = found {
            children.remove(self.gc, index);
        }
    }

    /// `window` has no children any more: the remote ones are detached, a
    /// local root's window has no remote parent.
    fn drop_child_windows(&self, window: Gc<'gc, RemoteWindow>) {
        for child in self.remote_window_children(window) {
            match child {
                DomWindow::Remote(child) => self.detach_remote_window(child),
                DomWindow::Local(child) => child.remote_parent.set(self.gc, None),
            }
        }
        if let Some(children) = window.children.get(self.gc) {
            children.clear(self.gc);
        }
    }

    /// `window`'s frame is gone (the browser deleted its proxy, or its
    /// `<iframe>` went): it leaves the tree, and its children with it.
    pub fn detach_remote_window(&self, window: Gc<'gc, RemoteWindow>) {
        if window.detached.replace(true) {
            return;
        }
        if let Some(parent) = window.parent.get(self.gc) {
            self.remove_child_window(parent, window.into());
        }
        if let Some(owner) = window.owner.get(self.gc)
            && self
                .remote_window(owner)
                .is_some_and(|other| Gc::ptr_eq(other, window))
        {
            self.set_remote_window(owner, None);
        }
        self.drop_child_windows(window);
        window.parent.set(self.gc, None);
        window.owner.set(self.gc, None);
        window.opener.set(self.gc, None);
        window.remote_opener.set(self.gc, None);
    }

    /// The remote window of `owner`'s (an `<iframe>`'s) browsing context,
    /// if its document is in another process.
    pub fn remote_window(&self, owner: NodeRef<'gc>) -> Option<Gc<'gc, RemoteWindow>> {
        self.existing_element_data(owner)?
            .into_ref()
            .remote_window
            .get(self.gc)
    }

    /// `owner`'s browsing context's document is in another process, its
    /// window `window` (none: no longer). A content document it has is
    /// unlinked first, not discarded: the caller does that.
    pub fn set_remote_window(&self, owner: NodeRef<'gc>, window: Option<Gc<'gc, RemoteWindow>>) {
        match window {
            Some(window) => {
                debug_assert_eq!(self.kind(owner), crate::NodeKind::Element);
                if self.content_document(owner).is_some() {
                    self.set_content_document(owner, None);
                }
                self.element_data(owner)
                    .remote_window
                    .set(self.gc, Some(window));
                window.owner.set(self.gc, Some(owner));
            }
            None => {
                if let Some(data) = self.existing_element_data(owner) {
                    data.into_ref().remote_window.set(self.gc, None);
                }
            }
        }
    }

    /// The remote window `window`'s browsing context (a local root's) is
    /// the child of.
    pub fn window_remote_parent(&self, window: Gc<'gc, Window>) -> Option<Gc<'gc, RemoteWindow>> {
        window.remote_parent.get(self.gc)
    }

    /// `window`, a local root's, is the child of `parent`, after
    /// `previous` among its children.
    pub fn set_window_remote_parent(
        &self,
        window: Gc<'gc, Window>,
        parent: Gc<'gc, RemoteWindow>,
        previous: Option<DomWindow<'gc>>,
    ) {
        if let Some(old) = window.remote_parent.get(self.gc) {
            self.remove_child_window(old, window.into());
        }
        window.remote_parent.set(self.gc, Some(parent));
        self.insert_child_window(parent, previous, window.into());
    }

    /// `window`'s browsing context, a local root's, is gone: it is its
    /// remote parent's child no more.
    pub fn clear_window_remote_parent(&self, window: Gc<'gc, Window>) {
        if let Some(parent) = window.remote_parent.get(self.gc) {
            self.remove_child_window(parent, DomWindow::Local(window));
            window.remote_parent.set(self.gc, None);
        }
    }

    /// A local root navigated: `after` is its browsing context's window
    /// now, in `before`'s place under its remote parent.
    pub fn move_window_remote_parent(&self, before: Gc<'gc, Window>, after: Gc<'gc, Window>) {
        let Some(parent) = before.remote_parent.get(self.gc) else {
            return;
        };
        before.remote_parent.set(self.gc, None);
        after.remote_parent.set(self.gc, Some(parent));
        let Some(children) = parent.children.get(self.gc) else {
            return;
        };
        for index in 0..children.len() {
            if let Some(child) = children.get(self.gc, index)
                && child
                    .local
                    .get(self.gc)
                    .is_some_and(|local| Gc::ptr_eq(local, before))
            {
                child.local.set(self.gc, Some(after));
            }
        }
    }

    /// `remote`'s frame is of this process now, `window` its window (a
    /// local root's first document, where the frame was a proxy; Blink's
    /// provisional frame swapped in for its `RemoteFrame`): the window is
    /// in the remote one's place among its parent's children, and the
    /// remote one is detached (the frames of the document that was are
    /// gone with it).
    pub fn replace_remote_window(&self, remote: Gc<'gc, RemoteWindow>, window: Gc<'gc, Window>) {
        if remote.detached.replace(true) {
            return;
        }
        if let Some(parent) = remote.parent.get(self.gc) {
            window.remote_parent.set(self.gc, Some(parent));
            if let Some(children) = parent.children.get(self.gc) {
                for index in 0..children.len() {
                    if let Some(child) = children.get(self.gc, index)
                        && child
                            .remote
                            .get(self.gc)
                            .is_some_and(|other| Gc::ptr_eq(other, remote))
                    {
                        child.remote.set(self.gc, None);
                        child.local.set(self.gc, Some(window));
                    }
                }
            }
        }
        self.drop_child_windows(remote);
        remote.parent.set(self.gc, None);
    }

    /// A remote window's reference to its `Location` object, which only the
    /// JS engine reads and writes.
    pub fn remote_location_edge(&self, window: Gc<'gc, RemoteWindow>) -> &'gc JsEdge {
        &window.into_ref().location_wrapper
    }

    pub(crate) fn remote_window_wrapper_edge(&self, window: Gc<'gc, RemoteWindow>) -> &'gc JsEdge {
        &window.into_ref().wrapper
    }
}
