//! The window of a browsing context whose document is in another process
//! (Blink's `RemoteDOMWindow`): no document, no realm, only what script of
//! this process may see of it through HTML's cross-origin properties. The
//! browser tells of each one; the engine keeps its global proxy.
//!
//! Where it is among the others is its frame's (`frame_tree`: a remote
//! frame is made with its window, and the window has no browsing context
//! once its frame is detached): its parent, its `<iframe>` and its
//! children are read through the frame.

use std::cell::Cell;

use elise::{Gc, GcObject, JsEdge, LocalExternal, Member};

use crate::{Cx, Frame, NodeRef, Page, Window, sites};

/// A window in another process.
#[derive(GcObject)]
pub struct RemoteWindow {
    /// What the browser knows its frame by in this process (a remote frame
    /// token's bytes): the DOM only compares it.
    token: Cell<[u8; 16]>,
    /// Its frame, until that is gone: then it has no browsing context
    /// (its members answer as a discarded document's window's).
    pub(crate) frame: Member<Frame>,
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
    /// Script here closed it (`close()`): `closed` from then on, before
    /// the browser has taken its frame away (Blink's `window_is_closing_`).
    closing: Cell<bool>,
    /// Whether script opened its page, and how long that page's session
    /// history is, as the browser last told of a top-level one (Blink's
    /// `Page::OpenedByDOM` and `BackForwardLength` of a remote main
    /// frame's page): whether script may close it.
    opened_by_script: Cell<bool>,
    history_length: Cell<u32>,
    /// The global proxy (V8's): the engine's reference, which the DOM never
    /// reads.
    wrapper: JsEdge,
    /// Its `Location` object, once script asked for it: the engine's too.
    location_wrapper: JsEdge,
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
    /// A top-level one, of this page.
    Top(Option<Gc<'gc, Page>>),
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
                frame: None,
                name: LocalExternal::new(Cell::new(name)),
                origin: LocalExternal::new(Cell::new("null".to_owned())),
                opener: None,
                remote_opener: None,
                closing: Cell::new(false),
                opened_by_script: Cell::new(false),
                history_length: Cell::new(0),
                wrapper: (),
                location_wrapper: (),
            },
        );
        let frame = self.create_remote_frame(window, parent);
        window.frame.set(self.gc, Some(frame));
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
        window
            .frame
            .get(self.gc)
            .is_some_and(|frame| self.frame_loading(frame))
    }

    pub fn set_remote_window_loading(&self, window: Gc<'gc, RemoteWindow>, loading: bool) {
        if let Some(frame) = window.frame.get(self.gc) {
            self.set_frame_loading(frame, loading);
        }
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
        window.frame.get(self.gc).is_none()
    }

    /// The window `window`'s browsing context is the child of; none for a
    /// top-level one, a detached one, or one whose `<iframe>`'s document
    /// has no window.
    pub fn remote_window_parent(&self, window: Gc<'gc, RemoteWindow>) -> Option<DomWindow<'gc>> {
        let frame = window.frame.get(self.gc)?;
        if let Some(owner) = self.frame_owner_element(frame) {
            return self.window_of(self.document_of(owner)).map(Into::into);
        }
        self.frame_window(self.frame_parent(frame)?)
    }

    /// `window`'s `<iframe>`, if its parent is a window of this process.
    pub fn remote_window_owner(&self, window: Gc<'gc, RemoteWindow>) -> Option<NodeRef<'gc>> {
        self.frame_owner_element(window.frame.get(self.gc)?)
    }

    /// `window`'s child windows, in the browser's order.
    pub fn remote_window_children(&self, window: Gc<'gc, RemoteWindow>) -> Vec<DomWindow<'gc>> {
        let Some(frame) = window.frame.get(self.gc) else {
            return Vec::new();
        };
        self.frame_children(frame)
            .into_iter()
            .filter_map(|child| self.frame_window(child))
            .collect()
    }

    /// `window`'s frame is gone (the browser deleted its proxy, or its
    /// `<iframe>` went): it leaves the tree, and the frames below it with
    /// it (`detach_frame`, whose list this gives).
    pub fn detach_remote_window(&self, window: Gc<'gc, RemoteWindow>) -> Vec<u64> {
        match window.frame.get(self.gc) {
            Some(frame) => self.detach_frame(frame),
            None => Vec::new(),
        }
    }

    /// `window`'s frame was detached: it has no browsing context.
    pub(crate) fn remote_window_frame_gone(&self, window: Gc<'gc, RemoteWindow>) {
        window.frame.set(self.gc, None);
        window.opener.set(self.gc, None);
        window.remote_opener.set(self.gc, None);
    }

    /// The remote window of `owner`'s (an `<iframe>`'s) browsing context,
    /// if its document is in another process.
    pub fn remote_window(&self, owner: NodeRef<'gc>) -> Option<Gc<'gc, RemoteWindow>> {
        self.frame_remote_window(self.content_frame(owner)?)
    }

    /// The remote window `window`'s browsing context (a local root's) is
    /// the child of.
    pub fn window_remote_parent(&self, window: Gc<'gc, Window>) -> Option<Gc<'gc, RemoteWindow>> {
        let frame = self.frame_of_document(self.window_document(window))?;
        self.frame_remote_window(self.frame_parent(frame)?)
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
