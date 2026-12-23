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

use elise::{Gc, GcObject, JsEdge, Member};

use crate::{Cx, Frame, NodeRef, Page, Window, sites};

/// A window in another process.
#[derive(GcObject)]
pub struct RemoteWindow {
    /// Its frame, until that is gone: then it has no browsing context
    /// (its members answer as a discarded document's window's).
    pub(crate) frame: Member<Frame>,
    /// How long its page's session history is, as the browser last told
    /// of a top-level one (Blink's `BackForwardLength` of a remote main
    /// frame's page): with whether script opened it, whether script may
    /// close it.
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
                frame: None,
                history_length: Cell::new(0),
                wrapper: (),
                location_wrapper: (),
            },
        );
        let frame = self.create_remote_frame(window, parent);
        frame.token.set(Some(token));
        self.set_frame_name(frame, name);
        window.frame.set(self.gc, Some(frame));
        window
    }

    /// What the browser knows `window`'s frame by: none once that is gone
    /// (it has no browsing context to ask anything of).
    pub fn remote_window_token(&self, window: Gc<'gc, RemoteWindow>) -> Option<[u8; 16]> {
        window.frame.get(self.gc)?.token.get()
    }

    /// `window`'s browsing context's name, as the browser last told.
    pub fn remote_window_name(&self, window: Gc<'gc, RemoteWindow>) -> String {
        window
            .frame
            .get(self.gc)
            .map(|frame| self.frame_name(frame))
            .unwrap_or_default()
    }

    pub fn set_remote_window_name(&self, window: Gc<'gc, RemoteWindow>, name: String) {
        if let Some(frame) = window.frame.get(self.gc) {
            self.set_frame_name(frame, name);
        }
    }

    /// Whether the user has acted in `window`'s frame, as the browser tells.
    pub fn set_remote_window_user_activated(&self, window: Gc<'gc, RemoteWindow>, activated: bool) {
        if let Some(frame) = window.frame.get(self.gc) {
            self.set_frame_user_activated(frame, activated);
        }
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

    /// The window of the frame that opened `window`'s browsing context
    /// (`Cx::frame_opener`), as it is now; none once `window`'s frame is
    /// gone.
    pub fn remote_window_opener(&self, window: Gc<'gc, RemoteWindow>) -> Option<DomWindow<'gc>> {
        let opener = self.frame_opener(window.frame.get(self.gc)?)?;
        self.frame_window(opener)
    }

    /// `window`'s opener is `opener`'s browsing context now (none: it has
    /// none, or was disowned).
    pub fn set_remote_window_opener(
        &self,
        window: Gc<'gc, RemoteWindow>,
        opener: Option<DomWindow<'gc>>,
    ) {
        if let Some(frame) = window.frame.get(self.gc) {
            self.set_frame_opener(
                frame,
                opener.and_then(|opener| self.frame_of_window(opener)),
            );
        }
    }

    /// The window of `window`'s browsing context's one permitted sandboxed
    /// navigator (`Cx::frame_permitted_sandboxed_navigator`), if any.
    pub fn remote_window_permitted_sandboxed_navigator(
        &self,
        window: Gc<'gc, RemoteWindow>,
    ) -> Option<DomWindow<'gc>> {
        let navigator = self.frame_permitted_sandboxed_navigator(window.frame.get(self.gc)?)?;
        self.frame_window(navigator)
    }

    /// Sets `window`'s browsing context's one permitted sandboxed navigator.
    pub fn set_remote_window_permitted_sandboxed_navigator(
        &self,
        window: Gc<'gc, RemoteWindow>,
        navigator: Option<DomWindow<'gc>>,
    ) {
        if let Some(frame) = window.frame.get(self.gc) {
            self.set_frame_permitted_sandboxed_navigator(
                frame,
                navigator.and_then(|navigator| self.frame_of_window(navigator)),
            );
        }
    }

    /// Whether script here closed `window`.
    pub fn remote_window_closing(&self, window: Gc<'gc, RemoteWindow>) -> bool {
        window
            .frame
            .get(self.gc)
            .is_some_and(|frame| self.frame_closing(frame))
    }

    /// Script here closed `window`.
    pub fn set_remote_window_closing(&self, window: Gc<'gc, RemoteWindow>) {
        if let Some(frame) = window.frame.get(self.gc) {
            self.set_frame_closing(frame, true);
        }
    }

    /// Whether script opened `window`'s page, and how long its session
    /// history is, as the browser last told.
    pub fn remote_window_page_state(&self, window: Gc<'gc, RemoteWindow>) -> (bool, u32) {
        let opened_by_script = window
            .frame
            .get(self.gc)
            .is_some_and(|frame| self.frame_opened_by_script(frame));
        (opened_by_script, window.history_length.get())
    }

    /// `window`'s page was opened by script or not, and its session
    /// history is `history_length` long, as the browser tells.
    pub fn set_remote_window_page_state(
        &self,
        window: Gc<'gc, RemoteWindow>,
        opened_by_script: bool,
        history_length: u32,
    ) {
        if let Some(frame) = window.frame.get(self.gc) {
            self.set_frame_opened_by_script(frame, opened_by_script);
        }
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
