//! An `<iframe>`'s content document (HTML's content navigable's active
//! document; Blink's `HTMLFrameOwnerElement::ContentDocument` and
//! `Document::LocalOwner`): kept on both sides, the iframe's data and the
//! document's. What the engine does as an iframe comes or goes, or its
//! `src` or `srcdoc` changes (DOM's post-connection steps, HTML's removing
//! and attribute change steps), and as a script element is to be prepared
//! (`script`), it does once the operation is over: the DOM records each
//! change here, in order (tree order for a subtree connected: a script
//! runs after the iframes before it got their browsing contexts, before
//! those after it), and asks for the engine's attention
//! (`Microtasks::elements`, taken after each call, as Blink does them as
//! the operation ends: `DidNotifySubtreeInsertionsToDocument`). Nothing is
//! recorded before the first `<iframe>`, or script element that may run,
//! is made.

use std::cell::{Cell, RefCell};

use elise::{Gc, LocalExternal};

use crate::{
    Cx, Microtasks, NodeId, NodeKind, NodeRef, QualifiedName, SecurityOrigin, SecurityOriginInit,
    names, sites,
};

/// What happened to an element that has steps for the engine to run once
/// the operation is over (`Cx::take_element_changes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ElementChange {
    Frame(FrameOwnerChange),
    /// A script element that isn't parser-inserted or already started
    /// became connected, had a node inserted while connected, or got a
    /// `src` while connected: it is to be prepared (HTML's "prepare the
    /// script element", which looks again).
    Script(NodeId),
    /// A `<link rel=modulepreload>` became connected (not in a shadow
    /// tree), or its `rel`, `href`, `as` or `crossorigin` changed while
    /// connected (to another value): it is to be processed (HTML's, Blink's
    /// `HTMLLinkElement::Process`).
    ModulePreload(NodeId),
    /// An element with an `autofocus` attribute became connected (HTML's
    /// "autofocus" steps are to run for it).
    Autofocus(NodeId),
    /// A `<meta name="referrer">` element in a document tree became connected
    /// or had its `name`/`content` attribute changed: processed in tree order
    /// during post-insertion steps (HTML §4.2.5.1, Blink's
    /// `HTMLMetaElement::ProcessReferrerPolicyData`).
    MetaReferrer(NodeId),
    /// An open popover's `popover` content attribute changed state or was
    /// removed: HTML §6.12.1 runs the hide popover algorithm (with `beforetoggle`
    /// and focus restoration) once the attribute mutation completes.
    PopoverAttributeChanged(NodeId),
    /// A fullscreen element was disconnected from `document` (WHATWG Fullscreen
    /// removing steps): when it was topmost (`was_top`) or emptied the stack,
    /// triggers fullscreen exit and queues `fullscreenchange`.
    FullscreenElementRemoved {
        document: NodeId,
        element: NodeId,
        was_top: bool,
    },
}

/// What happened to an `<iframe>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameOwnerChange {
    /// Connected: it gets a child browsing context, if its document is
    /// shown in one.
    Inserted(NodeId),
    /// Disconnected: its browsing context goes, and its document.
    Removed(NodeId),
    /// Its `src` or `srcdoc` changed, connected.
    SrcChanged(NodeId),
    SrcdocChanged(NodeId),
    /// Its `sandbox` changed, connected.
    SandboxChanged(NodeId),
    /// Its `allow` changed, connected.
    AllowChanged(NodeId),
}

#[derive(Default)]
pub(crate) struct FrameState {
    changes: Cell<Vec<ElementChange>>,
    navigations: Cell<Vec<NavigationRequest>>,
    remote_navigations: Cell<Vec<RemoteNavigationRequest>>,
    /// What script asked of windows of other processes since the engine
    /// last took them.
    remote_window_requests: Cell<Vec<RemoteWindowRequest>>,
    blob_urls: Cell<Vec<BlobUrlRequest>>,
    /// `fetch()`s to start and to cancel, in order (`fetch`).
    pub(crate) fetches: Cell<Vec<crate::FetchHostRequest>>,
}

/// A blob URL script registered or revoked (`URL.createObjectURL`,
/// `revokeObjectURL`), for the host, which keeps the URLs (Chrome's
/// `BlobURLStore`, not the DOM).
#[derive(Debug, Clone)]
pub enum BlobUrlRequest {
    /// `url` stands for `data` now, for as long as `document`'s realm (the
    /// one that made it) lives; none: a worker's global's, for as long as
    /// the worker does.
    Register {
        document: Option<NodeId>,
        url: String,
        data: crate::BlobData,
    },
    /// `url` stands for nothing now, requested from `document`'s realm (or a
    /// worker's global when `None`).
    Revoke {
        document: Option<NodeId>,
        url: String,
    },
}

/// A navigation script asked for (`location`, `history`): of the frame
/// showing `document`, asked for by `initiator`'s (HTML's source
/// document; `document` itself for what isn't asked by another).
#[derive(Debug, Clone, PartialEq)]
pub struct NavigationRequest {
    pub document: NodeId,
    pub initiator: NodeId,
    pub navigation: FrameNavigation,
    pub referrer_policy: crate::ReferrerPolicy,
    pub noreferrer: bool,
    /// Snapshotted viewport scroll offset of `document` at the moment the
    /// navigation was requested, if eligible for persisting to session history.
    pub scroll_offset: Option<gfx::PointF>,
}

/// A navigation of a frame of another process to `url`, asked for by
/// `initiator`'s document (script that set its window's `location`): the
/// frame by its remote window's token, as the DOM has no document of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteNavigationRequest {
    pub target: [u8; 16],
    pub initiator: NodeId,
    pub url: String,
    pub replace: bool,
    pub referrer_policy: crate::ReferrerPolicy,
}

/// What script asks of a window of another process, which the browser
/// does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteWindowAsk {
    /// A top-level one's `close()`: its tab closes.
    Close,
    /// A top-level one's `focus()`: its tab comes to the front.
    Focus,
    /// `focus()`: its frame is the focused one of its tree, if that is the
    /// tree of the frame that asks.
    FocusFrame,
}

/// `ask` of the window of another process whose token is `target`, by
/// `initiator`'s document's script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteWindowRequest {
    pub target: [u8; 16],
    pub initiator: NodeId,
    pub ask: RemoteWindowAsk,
}

/// Who asked for a navigation (HTML's source document): a document (a
/// hyperlink's), or the realm whose script asked (`location`'s, the
/// incumbent's), whose document the DOM finds itself.
/// What a document's subresources go through, as its host gave it: the
/// browser's number for its loader (Blink's frame's `URLLoaderFactory`),
/// and the navigation that brought it, if one did (what DevTools names the
/// loader by).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DocumentLoader {
    pub loader: u64,
    pub navigation: Option<u64>,
}

/// How a document's subresources use the HTTP cache by how the document
/// was loaded, until its `load` (Blink's `DetermineFrameCacheMode`, its
/// `FetchCacheMode`): a reload past the cache bypasses it, back and forward
/// take what is stored, stale or not; a child frame's go by its parent's
/// when that one's do something special.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SubresourceCacheMode {
    #[default]
    Default,
    BypassCache,
    ForceCache,
}

#[derive(Debug, Clone, Copy)]
pub enum NavigationInitiator<'gc> {
    Document(NodeRef<'gc>),
    Context(Gc<'gc, crate::ExecutionContext>),
}

/// What a frame's navigation is, for its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FrameNavigation {
    /// To another document at `url` (resolved; HTML's navigate): the host
    /// loads it (the top-level frame's, the browser), its entry taking the
    /// current one's place if `replace`. `form_submission`: a `GET` form
    /// submitted it, which its initiator's `form-action` is asked of
    /// (a `POST` form's is [`Self::Post`]).
    To {
        url: String,
        replace: bool,
        form_submission: bool,
    },
    /// HTTP(S) `<form method="post">` navigation to `url` carrying its
    /// serialized `content_type` and `body` (separate from [`Self::To`] so
    /// non-form callers stay untouched).
    Post {
        url: String,
        replace: bool,
        content_type: String,
        body: crate::BodyData,
    },
    /// `location.reload()`, `history.go(0)`.
    Reload,
    /// Within the document, which happened (HTML's navigate to a fragment,
    /// the URL and history update steps of `pushState` and
    /// `replaceState`): its URL is `url` now, its new entry (or the
    /// current one, if `replace`) has `state` (serialized; none: `null`);
    /// `pop_state`: `popstate` fires at its window now (a fragment's). A
    /// fragment's was scrolled to as it happened (`dom_api`'s, through the
    /// frame's layout).
    SameDocument {
        url: String,
        replace: bool,
        state: Option<crate::StoredSerializedValue>,
        pop_state: bool,
    },
    /// Script opened the document (`document.open()`): its URL is `url`
    /// now if any (that of the document whose script opened it; none: as
    /// it was), which its host is told, to stop what the frame was to
    /// load.
    DocumentOpened { url: Option<String> },
    /// A hyperlink followed to `url` in a new tab (the browser's), in the
    /// background or not; a new window the page opens (`new_window`: a
    /// target no frame has, Blink's `CreateNewWindow`), else one the
    /// user's keys asked for (Blink's `OpenURL` of a link's new tab).
    NewTab {
        url: String,
        background: bool,
        new_window: bool,
    },
    /// `history.go(delta)` (and `back()`, `forward()`): the session
    /// history traverses (the browser's).
    GoToOffset(i32),
    /// `history.scrollRestoration` changed: `manual` or not.
    ScrollRestoration { manual: bool },
    /// The frame's browsing context's name is `name` now (`window.name`
    /// set: the browser keeps it, for its documents in another renderer).
    Name(String),
    /// Script called `window.close()` on a script-closable top-level
    /// browsing context: the browser closes its tab.
    Close,
    /// The window that opened a top-level one called its `focus()`: the
    /// browser brings its tab to the front.
    Focus,
    /// Script set a top-level window's `opener` to null (HTML's disowning
    /// its opener): the browser forgets who opened its tab, and tells the
    /// other processes that have it.
    Disown,
}

pub(crate) const FOCUSED_FRAME_LOCAL: u8 = 0;
pub(crate) const FOCUSED_FRAME_REMOTE: u8 = 1;
pub(crate) const FOCUSED_FRAME_ELSEWHERE: u8 = 2;

/// How the tab's authoritative focused frame relates to a local root's
/// document tree (Blink's `FocusController::FocusedFrame`).
#[derive(Debug, Clone, Copy)]
pub enum FocusedFrameState<'gc> {
    /// A local document inside this local root's subtree is the focused frame.
    Local(NodeRef<'gc>),
    /// The focused frame is a descendant of the remote `<iframe>` element
    /// `owner` in this local root's subtree.
    Remote(NodeRef<'gc>),
    /// The focused frame lives outside this local root's subtree.
    Elsewhere,
}

impl<'gc> Cx<'_, 'gc> {
    /// Whether `node` is an HTML `<iframe>`.
    pub fn is_iframe(&self, node: NodeRef<'gc>) -> bool {
        self.qualified_name(node) == Some(QualifiedName::html(names::local::IFRAME))
    }

    /// An `<iframe>` was made.
    pub(crate) fn iframe_made(&self) {
        self.see(crate::form::IFRAMES_SEEN);
    }

    /// Whether an `<iframe>` was ever made: before then, nothing is looked
    /// at as a subtree is disconnected or an attribute changes.
    #[inline]
    pub(crate) fn has_seen_iframes(&self) -> bool {
        self.has_seen(crate::form::IFRAMES_SEEN)
    }

    /// Whether an `<iframe>` or a `<base>` was ever made: before then,
    /// nothing is looked at as a subtree is disconnected.
    #[inline]
    pub(crate) fn has_seen_removal_steps(&self) -> bool {
        self.has_seen(crate::form::IFRAMES_SEEN | crate::form::BASES_SEEN)
    }

    /// Whether an `<iframe>`, or a script element that may run as it is
    /// inserted, was ever made: before then, nothing is looked at as a
    /// subtree is connected (one test of the word for both).
    #[inline]
    pub(crate) fn has_seen_connection_steps(&self) -> bool {
        self.has_seen(
            crate::form::IFRAMES_SEEN
                | crate::form::SCRIPTS_SEEN
                | crate::form::PRELOADS_SEEN
                | crate::form::BASES_SEEN
                | crate::form::AUTOFOCUS_SEEN
                | crate::form::PRAGMAS_SEEN,
        )
    }

    pub(crate) fn record_element_change(&self, change: ElementChange) {
        let state = &self.changes.frames;
        let mut changes = state.changes.take();
        changes.push(change);
        state.changes.set(changes);
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::ELEMENTS);
    }

    /// The bits a node with an `autofocus` attribute has in its bloom
    /// filter (`bloom`), from the first element given one: what
    /// `has_connection_steps` looks for. None before.
    pub(crate) fn autofocus_bloom(&self) -> Option<u32> {
        self.has_seen(crate::form::AUTOFOCUS_SEEN)
            .then(|| crate::bloom::attribute_bloom(names::local::AUTOFOCUS))
    }

    /// Whether `node` may have `connection_steps`: its name is one that
    /// has (Blink's elements that override `InsertedInto`), or it may have
    /// an `autofocus` attribute (`autofocus`: `autofocus_bloom`). Two
    /// loads tell most nodes have none, with no call.
    #[inline]
    pub(crate) fn has_connection_steps(&self, node: NodeRef<'gc>, autofocus: Option<u32>) -> bool {
        names::connected_with_more(node.qualified_name().ids().local)
            || autofocus.is_some_and(|bits| node.bloom.get() & bits == bits)
    }

    /// `node` connected, as its subtree is walked in tree order: an
    /// `<iframe>`, or a script element to prepare, recorded. Out of line:
    /// the walk stays small. Only for a node `has_connection_steps` tells
    /// may have some.
    #[inline(never)]
    pub(crate) fn connection_steps(&self, node: NodeRef<'gc>) {
        // Any namespace's (HTML's `HTMLOrSVGElement`'s).
        if self.has_seen(crate::form::AUTOFOCUS_SEEN)
            && self.kind(node) == NodeKind::Element
            && self
                .attribute_value_by_id(node, names::local::AUTOFOCUS)
                .is_some()
        {
            self.record_element_change(ElementChange::Autofocus(self.node_id(node)));
        }
        if self.is_iframe(node) {
            self.record_element_change(ElementChange::Frame(FrameOwnerChange::Inserted(
                self.node_id(node),
            )));
            // Script that inserted it made its frame and asked for its
            // document.
            self.element_asked_for_load(node, true);
        } else {
            self.script_connected(node);
            self.link_connected(node);
            self.base_changed(node);
            if self.has_seen(crate::form::PRAGMAS_SEEN) {
                self.pragma_connected(node);
            }
        }
    }

    /// `node` about to be disconnected, as its subtree is walked: an
    /// `<iframe>` recorded. Out of line: the walk stays small.
    #[inline(never)]
    pub(crate) fn frame_owner_removed(&self, node: NodeRef<'gc>) {
        if self.is_iframe(node) {
            self.record_element_change(ElementChange::Frame(FrameOwnerChange::Removed(
                self.node_id(node),
            )));
        } else {
            self.base_changed(node);
        }
    }

    /// `element`'s attribute `name` changed from `old` to `new`, and it is
    /// connected: an `<iframe>`'s `src`, `srcdoc` or `sandbox` recorded; a
    /// modulepreload link's (`script`).
    #[inline(never)]
    pub(crate) fn frame_owner_attribute_changed(
        &self,
        element: NodeRef<'gc>,
        name: QualifiedName,
        old: Option<&str>,
        new: Option<&str>,
    ) {
        if !self.is_iframe(element) {
            if name == QualifiedName::plain(names::local::HREF) {
                self.base_changed(element);
            }
            if self.has_seen(crate::form::PRAGMAS_SEEN)
                && (name == QualifiedName::plain(names::local::HTTP_EQUIV)
                    || name == QualifiedName::plain(names::local::NAME)
                    || name == QualifiedName::plain(names::local::CONTENT))
            {
                self.pragma_connected(element);
            }
            self.link_attribute_changed(element, name, old, new);
            return;
        }
        let id = self.node_id(element);
        if name == QualifiedName::plain(names::local::SRC) {
            self.record_element_change(ElementChange::Frame(FrameOwnerChange::SrcChanged(id)));
            self.element_asked_for_load(element, false);
        } else if name == QualifiedName::plain(names::local::SRCDOC) {
            self.record_element_change(ElementChange::Frame(FrameOwnerChange::SrcdocChanged(id)));
        } else if name == QualifiedName::plain(names::local::SANDBOX) {
            self.record_element_change(ElementChange::Frame(FrameOwnerChange::SandboxChanged(id)));
        } else if name == QualifiedName::plain(names::local::ALLOW)
            || name == QualifiedName::plain(names::local::ALLOWFULLSCREEN)
        {
            self.record_element_change(ElementChange::Frame(FrameOwnerChange::AllowChanged(id)));
        }
    }

    /// Whether something happened to an `<iframe>` or a script element
    /// that its steps haven't taken yet.
    pub fn has_element_changes(&self) -> bool {
        let state = &self.changes.frames;
        let changes = state.changes.take();
        let any = !changes.is_empty();
        state.changes.set(changes);
        any
    }

    /// The frame showing `document` is to navigate to `url` (HTML's
    /// Location-object navigate): recorded for the engine, which looks
    /// once the operation is over (`Microtasks::frames`).
    pub fn request_navigation(&self, document: NodeRef<'gc>, navigation: FrameNavigation) {
        self.request_navigation_from(
            document,
            NavigationInitiator::Document(document),
            navigation,
        );
    }

    /// `request_navigation`, asked for by `initiator`: a realm that isn't a
    /// window's (a worker's) stands for `document` itself.
    pub fn request_navigation_from(
        &self,
        document: NodeRef<'gc>,
        initiator: NavigationInitiator<'gc>,
        navigation: FrameNavigation,
    ) {
        self.request_navigation_with_referrer(
            document,
            initiator,
            navigation,
            crate::ReferrerPolicy::Default,
            false,
        );
    }

    /// `request_navigation_from` carrying an explicit element-level referrer
    /// policy (from `<a referrerpolicy>` / `<area referrerpolicy>`) and
    /// `noreferrer` flag (from `rel="noreferrer"`).
    pub fn request_navigation_with_referrer(
        &self,
        document: NodeRef<'gc>,
        initiator: NavigationInitiator<'gc>,
        navigation: FrameNavigation,
        referrer_policy: crate::ReferrerPolicy,
        noreferrer: bool,
    ) {
        self.request_navigation_with_scroll_offset(
            document,
            initiator,
            navigation,
            referrer_policy,
            noreferrer,
            None,
        );
    }

    /// `request_navigation_with_referrer` also recording the frame's
    /// snapshotted viewport scroll offset right before leaving the entry.
    pub fn request_navigation_with_scroll_offset(
        &self,
        document: NodeRef<'gc>,
        initiator: NavigationInitiator<'gc>,
        navigation: FrameNavigation,
        referrer_policy: crate::ReferrerPolicy,
        noreferrer: bool,
        scroll_offset: Option<gfx::PointF>,
    ) {
        let initiator = match initiator {
            NavigationInitiator::Document(initiator) => initiator,
            NavigationInitiator::Context(context) => self
                .context_window(context)
                .map_or(document, |window| self.window_document(window)),
        };
        let state = &self.changes.frames;
        let mut navigations = state.navigations.take();
        navigations.push(NavigationRequest {
            document: self.node_id(document),
            initiator: self.node_id(initiator),
            navigation,
            referrer_policy,
            noreferrer,
            scroll_offset,
        });
        state.navigations.set(navigations);
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::ELEMENTS);
    }

    /// The frame of `target`, a window of another process, is to navigate
    /// to `url`, as `initiator`'s document asked: recorded for the engine,
    /// as `request_navigation`.
    pub fn request_remote_navigation(
        &self,
        target: Gc<'gc, crate::RemoteWindow>,
        initiator: NodeRef<'gc>,
        url: String,
        replace: bool,
    ) {
        self.request_remote_navigation_with_referrer(
            target,
            initiator,
            url,
            replace,
            crate::ReferrerPolicy::Default,
        );
    }

    /// `request_remote_navigation` carrying an explicit referrer policy (for
    /// `<a referrerpolicy>` / `rel="noreferrer"` targeting a remote frame).
    pub fn request_remote_navigation_with_referrer(
        &self,
        target: Gc<'gc, crate::RemoteWindow>,
        initiator: NodeRef<'gc>,
        url: String,
        replace: bool,
        referrer_policy: crate::ReferrerPolicy,
    ) {
        // One whose frame is gone has nothing to navigate.
        let Some(target) = self.remote_window_token(target) else {
            return;
        };
        let state = &self.changes.frames;
        let mut navigations = state.remote_navigations.take();
        navigations.push(RemoteNavigationRequest {
            target,
            initiator: self.node_id(initiator),
            url,
            replace,
            referrer_policy,
        });
        state.remote_navigations.set(navigations);
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::ELEMENTS);
    }

    /// `ask` of `target`, a window of another process, as `initiator`'s
    /// document's script asked: recorded for the engine, as
    /// `request_navigation`.
    pub fn request_of_remote_window(
        &self,
        target: Gc<'gc, crate::RemoteWindow>,
        initiator: NodeRef<'gc>,
        ask: RemoteWindowAsk,
    ) {
        // One whose frame is gone has nothing to ask.
        let Some(target) = self.remote_window_token(target) else {
            return;
        };
        let state = &self.changes.frames;
        let mut requests = state.remote_window_requests.take();
        requests.push(RemoteWindowRequest {
            target,
            initiator: self.node_id(initiator),
            ask,
        });
        state.remote_window_requests.set(requests);
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::ELEMENTS);
    }

    /// What was asked of windows of other processes since the last time,
    /// in order, taken.
    pub fn take_remote_window_requests(&self) -> Vec<RemoteWindowRequest> {
        self.changes.frames.remote_window_requests.take()
    }

    /// The navigations of frames of other processes asked for since the
    /// last time, in order, taken.
    pub fn take_remote_navigation_requests(&self) -> Vec<RemoteNavigationRequest> {
        self.changes.frames.remote_navigations.take()
    }

    /// A blob URL registered or revoked: the host told after the call.
    pub fn request_blob_url(&self, request: BlobUrlRequest) {
        let state = &self.changes.frames;
        let mut requests = state.blob_urls.take();
        requests.push(request);
        state.blob_urls.set(requests);
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::ELEMENTS);
    }

    /// The blob URLs registered and revoked since the last time, in order,
    /// taken.
    pub fn take_blob_url_requests(&self) -> Vec<BlobUrlRequest> {
        self.changes.frames.blob_urls.take()
    }

    /// The navigations asked for since the last time, in order, taken.
    pub fn take_navigation_requests(&self) -> Vec<NavigationRequest> {
        self.changes.frames.navigations.take()
    }

    /// What happened to the `<iframe>`s and script elements since the last
    /// time, in order, taken.
    pub fn take_element_changes(&self) -> Vec<ElementChange> {
        self.changes.frames.changes.take()
    }

    /// `owner`'s content document (an `<iframe>`'s), if it has a browsing
    /// context.
    pub fn content_document(&self, owner: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.frame_document(self.content_frame(owner)?)
    }

    /// Whether `owner`'s (an `<iframe>`'s) browsing context's document is in
    /// another process (`remote_window`), not a content document here.
    pub fn is_remote_frame(&self, owner: NodeRef<'gc>) -> bool {
        self.remote_window(owner).is_some()
    }

    /// The `<iframe>` whose content document `document` is, if it is one.
    pub fn frame_owner(&self, document: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        self.frame_owner_element(self.frame_of_document(document)?)
    }

    /// `document`'s origin as it was decided (`commit_document_origin`), if
    /// one was.
    pub fn security_origin(&self, document: NodeRef<'gc>) -> Option<Gc<'gc, SecurityOrigin>> {
        self.document_data(document)?.into_ref().origin.get(self.gc)
    }

    /// `document`'s origin, decided now from its URL if nothing decided it
    /// (a document another has its origin from, or `document.domain` is
    /// set for, needs the object).
    fn ensure_security_origin(&self, document: NodeRef<'gc>) -> Gc<'gc, SecurityOrigin> {
        if let Some(origin) = self.security_origin(document) {
            return origin;
        }
        let origin = self.with_parsed_document_url(document, |url| url.map(url::Url::origin));
        let made = self.new_security_origin(document, origin, false);
        self.ensure_document_data(document)
            .origin
            .set(self.gc, Some(made));
        made
    }

    fn new_security_origin(
        &self,
        document: NodeRef<'gc>,
        origin: Option<url::Origin>,
        sandboxed: bool,
    ) -> Gc<'gc, SecurityOrigin> {
        self.gc.alloc_in(
            &sites::OTHER,
            SecurityOriginInit {
                document: Some(document),
                origin: LocalExternal::new(origin),
                sandboxed,
                domain: LocalExternal::new(RefCell::new(None)),
            },
        )
    }

    /// `document` is at `url` (none for one with no URL), and its origin
    /// is decided: once, as the document is made (HTML's "determine the
    /// origin"; Blink's `DocumentLoader::CalculateOrigin`, WebKit's
    /// `SecurityPolicy::determineOrigin`), from all that says what it is.
    /// `sandboxed` into an origin of its own, a new opaque one whatever
    /// else; else `source`'s, the same object (an `about:` or
    /// `javascript:` document's creator's, a document script makes with no
    /// window its maker's: `document.domain` set through either is set for
    /// both); else its URL's. Its URL changes after this (`set_document_url`)
    /// only to one of the same origin.
    pub fn commit_document_origin(
        &self,
        document: NodeRef<'gc>,
        url: Option<&str>,
        sandboxed: bool,
        source: Option<NodeRef<'gc>>,
    ) {
        debug_assert!(
            self.security_origin(document).is_none(),
            "a document's origin is decided once"
        );
        if let Some(url) = url {
            self.set_document_url(document, url);
        }
        let origin = match source.filter(|_| !sandboxed) {
            Some(source) => self.ensure_security_origin(source),
            None => {
                let origin = if sandboxed {
                    Some(url::Origin::new_opaque())
                } else {
                    self.with_parsed_document_url(document, |url| url.map(url::Url::origin))
                };
                self.new_security_origin(document, origin, sandboxed)
            }
        };
        let data = self.ensure_document_data(document);
        data.origin.set(self.gc, Some(origin));
        self.bump_web_font_context_version(data);
    }

    /// The document `document`'s origin was decided for: itself, or the
    /// one it has its origin from (and that one's, as it was then).
    pub fn origin_document(&self, document: NodeRef<'gc>) -> NodeRef<'gc> {
        match self.security_origin(document) {
            Some(origin) => origin.document.get(self.gc).expect("an origin's document"),
            None => document,
        }
    }

    /// `document`'s origin, lent: the one decided for it, or its URL's
    /// for a document nothing decided one for; none without either.
    fn with_document_origin<R>(
        &self,
        document: NodeRef<'gc>,
        f: impl FnOnce(Option<&url::Origin>) -> R,
    ) -> R {
        match self.security_origin(document) {
            Some(origin) => f(origin.into_ref().origin.as_ref()),
            None => {
                let origin =
                    self.with_parsed_document_url(document, |url| url.map(url::Url::origin));
                f(origin.as_ref())
            }
        }
    }

    /// `document`'s origin (an opaque one a new one each time: which
    /// documents have it is their `origin_document`); none for a document
    /// with no URL.
    pub fn document_origin(&self, document: NodeRef<'gc>) -> Option<url::Origin> {
        self.with_document_origin(document, |origin| match origin? {
            tuple @ url::Origin::Tuple(..) => Some(tuple.clone()),
            url::Origin::Opaque(_) => Some(url::Origin::new_opaque()),
        })
    }

    /// Whether `a` and `b` have one origin: the same object, with nothing
    /// compared (a document nothing decided one for is of its own).
    fn one_origin(&self, a: NodeRef<'gc>, b: NodeRef<'gc>) -> bool {
        match (self.security_origin(a), self.security_origin(b)) {
            (Some(a), Some(b)) => Gc::ptr_eq(a, b),
            _ => Gc::ptr_eq(a, b),
        }
    }

    /// Whether `a` and `b` are of the same origin (HTML's "same origin"):
    /// one origin, or the same tuple (an opaque one is no other's).
    pub fn same_origin(&self, a: NodeRef<'gc>, b: NodeRef<'gc>) -> bool {
        self.one_origin(a, b)
            || self.with_document_origin(a, |a| {
                self.with_document_origin(
                    b,
                    |b| matches!((a, b), (Some(a), Some(b)) if a.is_tuple() && a == b),
                )
            })
    }

    /// Whether `a` and `b` are same origin-domain (HTML's "same
    /// origin-domain"; Blink's `SecurityOrigin::IsSameOriginDomainWith`):
    /// one origin (a shared opaque one too); else neither opaque, and with
    /// `document.domain` set for both, of the same scheme and domain (the
    /// port ignored); for neither, the same tuple; for one alone, not.
    pub fn same_origin_domain(&self, a: NodeRef<'gc>, b: NodeRef<'gc>) -> bool {
        if self.one_origin(a, b) {
            return true;
        }
        self.with_document_origin(a, |origin_a| {
            self.with_document_origin(b, |origin_b| {
                let (
                    Some(url::Origin::Tuple(scheme_a, host_a, port_a)),
                    Some(url::Origin::Tuple(scheme_b, host_b, port_b)),
                ) = (origin_a, origin_b)
                else {
                    return false;
                };
                let domain = |document| self.security_origin(document);
                let (domain_a, domain_b) = (domain(a), domain(b));
                let domain_a = domain_a.as_ref().map(|origin| origin.domain.borrow());
                let domain_b = domain_b.as_ref().map(|origin| origin.domain.borrow());
                match (
                    domain_a.as_ref().and_then(|domain| domain.as_deref()),
                    domain_b.as_ref().and_then(|domain| domain.as_deref()),
                ) {
                    (Some(domain_a), Some(domain_b)) => {
                        scheme_a == scheme_b && domain_a == domain_b
                    }
                    (None, None) => scheme_a == scheme_b && host_a == host_b && port_a == port_b,
                    _ => false,
                }
            })
        })
    }

    /// Sets whether `document`'s agent cluster is origin-keyed
    /// (`window.originAgentCluster`).
    pub fn set_document_origin_agent_cluster(&self, document: NodeRef<'gc>, origin_keyed: bool) {
        self.ensure_document_data(document)
            .origin_agent_cluster
            .set(origin_keyed);
    }

    /// Whether `document`'s agent cluster is origin-keyed
    /// (`window.originAgentCluster`; Blink's
    /// `LocalDOMWindow::originAgentCluster`). Opaque origins are always
    /// origin-keyed.
    pub fn document_origin_agent_cluster(&self, document: NodeRef<'gc>) -> bool {
        if self.has_opaque_origin(document) {
            return true;
        }
        self.document_data(document)
            .is_none_or(|data| data.origin_agent_cluster.get())
    }

    /// The relaxed domain set via `document.domain` on `document`'s
    /// `origin_document`, if any.
    pub fn document_domain(&self, document: NodeRef<'gc>) -> Option<String> {
        self.security_origin(document)
            .and_then(|origin| origin.into_ref().domain.borrow().clone())
    }

    /// Whether `document`'s `origin_document` has had `document.domain` set.
    pub fn has_document_domain(&self, document: NodeRef<'gc>) -> bool {
        self.security_origin(document)
            .is_some_and(|origin| origin.into_ref().domain.borrow().is_some())
    }

    /// Sets `document`'s `origin_document`'s relaxed domain (HTML's
    /// `document.domain` setter) and records the change in `Microtasks::DOMAINS`
    /// so the engine updates affected realms' V8 security tokens synchronously
    /// before returning to script.
    pub fn set_document_domain(&self, document: NodeRef<'gc>, domain: String) {
        let origin = self.ensure_security_origin(document);
        *origin.into_ref().domain.borrow_mut() = Some(domain);
        let origin_doc = self.origin_document(document);
        self.changes
            .domain_changes
            .borrow_mut()
            .push(self.node_id(origin_doc));
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | Microtasks::DOMAINS);
    }

    /// `document`'s loader is `loader`, as its host committed it.
    pub fn set_document_loader(&self, document: NodeRef<'gc>, loader: DocumentLoader) {
        let data = self.ensure_document_data(document);
        data.loader.set(Some(loader.loader));
        data.loader_navigation.set(loader.navigation);
    }

    /// `document` was loaded by a reload past the HTTP cache (Blink's
    /// `WebFrameLoadType::kReloadBypassingCache`): its subresources go past
    /// it too, until its `load` (`subresource_cache_mode`).
    pub fn set_reloaded_past_cache(&self, document: NodeRef<'gc>) {
        self.ensure_document_data(document)
            .reloaded_past_cache
            .set(true);
    }

    /// How `document`'s subresources use the HTTP cache
    /// (`DetermineFrameCacheMode`): as usual once its `load` fired; past it
    /// for a reload that bypassed it; else its parent's, if special; else
    /// what is stored, stale or not, for a document back or forward loaded.
    pub fn subresource_cache_mode(&self, document: NodeRef<'gc>) -> SubresourceCacheMode {
        // A frame tree is fewer than u16::MAX deep.
        self.cache_mode_within(document, u16::MAX)
    }

    fn cache_mode_within(&self, document: NodeRef<'gc>, depth: u16) -> SubresourceCacheMode {
        if self.is_completely_loaded(document) {
            return SubresourceCacheMode::Default;
        }
        if self
            .document_data(document)
            .is_some_and(|data| data.reloaded_past_cache.get())
        {
            return SubresourceCacheMode::BypassCache;
        }
        let parent = self
            .frame_owner(document)
            .map(|owner| self.document_of(owner))
            .filter(|_| depth > 0);
        if let Some(parent) = parent {
            let mode = self.cache_mode_within(parent, depth.saturating_sub(1));
            if mode != SubresourceCacheMode::Default {
                return mode;
            }
        }
        let back_forward = self
            .window_of(document)
            .and_then(|window| self.navigation_timing(window))
            .is_some_and(|timing| timing.navigation_type == crate::NavigationType::BackForward);
        if back_forward {
            SubresourceCacheMode::ForceCache
        } else {
            SubresourceCacheMode::Default
        }
    }

    /// What `document`'s subresources go through: the loader its host gave
    /// it; a child frame's initial `about:blank`, which its host committed
    /// none for, goes through its creator's (Chromium's initial empty
    /// document takes its creator's factories), no navigation bringing it.
    /// None for a document its host gave none.
    pub fn document_loader(&self, document: NodeRef<'gc>) -> Option<DocumentLoader> {
        let mut at = document;
        // A frame tree is fewer than u16::MAX deep.
        for _ in 0..u16::MAX {
            if let Some(data) = self.document_data(at)
                && let Some(loader) = data.loader.get()
            {
                let navigation = data
                    .loader_navigation
                    .get()
                    .filter(|_| Gc::ptr_eq(at, document));
                return Some(DocumentLoader { loader, navigation });
            }
            if !self.is_initial_about_blank(at) {
                return None;
            }
            at = self.document_of(self.frame_owner(at)?);
        }
        None
    }

    /// HTML's "destroy a child navigable" for `owner`, as it is removed:
    /// its frame out of the tree with those below it (`detach_frame`),
    /// their documents discarded. Its content document, if it had one.
    /// (Their numbers are `detach_frame`'s to give: this is for a caller
    /// that keeps nothing by them.)
    pub fn discard_content_document(&self, owner: NodeRef<'gc>) -> Option<NodeRef<'gc>> {
        let frame = self.content_frame(owner)?;
        let document = self.frame_document(frame);
        self.detach_frame(frame);
        document
    }

    /// The content documents of the iframes in `document`, in
    /// shadow-including tree order (HTML's order of the documents a
    /// rendering update goes through).
    pub fn child_content_documents(&self, document: NodeRef<'gc>) -> Vec<NodeRef<'gc>> {
        let mut documents = Vec::new();
        if !self.has_seen_iframes() {
            return documents;
        }
        self.for_each_shadow_including_inclusive_descendant(document, |node, _| {
            documents.extend(self.content_document(node));
        });
        documents
    }

    /// The top-level document of `document`'s frame tree: up its iframes'
    /// documents.
    pub fn top_document(&self, document: NodeRef<'gc>) -> NodeRef<'gc> {
        let mut at = document;
        while let Some(owner) = self.frame_owner(at) {
            at = self.document_of(owner);
        }
        at
    }

    /// How the tab's focused frame relates to `top`'s local document tree
    /// (Blink's `FocusController::FocusedFrame`).
    pub fn focused_frame_state(&self, top: NodeRef<'gc>) -> FocusedFrameState<'gc> {
        let Some(data) = self.document_data(top) else {
            return FocusedFrameState::Local(top);
        };
        let data = data.into_ref();
        match data.focused_frame_kind.get() {
            FOCUSED_FRAME_REMOTE => data
                .focused_frame
                .get(self.gc)
                .filter(|&owner| {
                    self.is_remote_frame(owner)
                        && self.is_connected(owner)
                        && Gc::ptr_eq(self.top_document(self.document_of(owner)), top)
                })
                .map_or(FocusedFrameState::Elsewhere, FocusedFrameState::Remote),
            FOCUSED_FRAME_ELSEWHERE => FocusedFrameState::Elsewhere,
            _ => {
                // One discarded, or navigated from, is no iframe's any more.
                let document = data
                    .focused_frame
                    .get(self.gc)
                    .filter(|&document| Gc::ptr_eq(self.top_document(document), top))
                    .unwrap_or(top);
                FocusedFrameState::Local(document)
            }
        }
    }

    /// The document of the focused frame of `top`'s frame tree (Blink's
    /// `FocusController::FocusedFrame`): the one set last if a frame of the
    /// tree still shows it, else `top`.
    pub fn focused_frame(&self, top: NodeRef<'gc>) -> NodeRef<'gc> {
        match self.focused_frame_state(top) {
            FocusedFrameState::Local(document) => document,
            FocusedFrameState::Remote(_) | FocusedFrameState::Elsewhere => top,
        }
    }

    /// Whether `document` itself is the tab's focused frame (false when the
    /// focused frame is a remote descendant or in another local root).
    pub fn is_focused_frame_document(&self, document: NodeRef<'gc>) -> bool {
        let top = self.top_document(document);
        matches!(
            self.focused_frame_state(top),
            FocusedFrameState::Local(focused) if Gc::ptr_eq(focused, document)
        )
    }

    /// Whether `document` is the focused frame or an ancestor of it (HTML's
    /// "has focus steps" focus chain, including remote descendants).
    pub fn document_in_focus_chain(&self, document: NodeRef<'gc>) -> bool {
        let top = self.top_document(document);
        let mut at = match self.focused_frame_state(top) {
            FocusedFrameState::Local(focused) => Some(focused),
            FocusedFrameState::Remote(owner) => Some(self.document_of(owner)),
            FocusedFrameState::Elsewhere => None,
        };
        while let Some(doc) = at {
            if Gc::ptr_eq(doc, document) {
                return true;
            }
            at = self.frame_owner(doc).map(|owner| self.document_of(owner));
        }
        false
    }

    /// The focused frame of `top`'s frame tree shows `document` now.
    pub fn set_focused_frame(&self, top: NodeRef<'gc>, document: NodeRef<'gc>) {
        let data = self.ensure_document_data(top);
        data.focused_frame_kind.set(FOCUSED_FRAME_LOCAL);
        data.focused_frame
            .set(self.gc, (!Gc::ptr_eq(document, top)).then_some(document));
    }

    /// The focused frame of the tab is inside the remote `<iframe>` element
    /// `owner` belonging to `top`'s local tree.
    pub fn set_focused_frame_remote(&self, top: NodeRef<'gc>, owner: NodeRef<'gc>) {
        let data = self.ensure_document_data(top);
        data.focused_frame_kind.set(FOCUSED_FRAME_REMOTE);
        data.focused_frame.set(self.gc, Some(owner));
    }

    /// The focused frame of the tab is outside `top`'s local tree.
    pub fn set_focused_frame_elsewhere(&self, top: NodeRef<'gc>) {
        let data = self.ensure_document_data(top);
        data.focused_frame_kind.set(FOCUSED_FRAME_ELSEWHERE);
        data.focused_frame.set(self.gc, None);
    }

    /// `element` is one of `top`'s autofocus candidates, last, unless it
    /// is one already.
    pub fn add_autofocus_candidate(&self, top: NodeRef<'gc>, element: NodeRef<'gc>) {
        let id = self.node_id(element);
        let data = self.ensure_document_data(top);
        let mut candidates = data.autofocus_candidates.take();
        if !candidates.contains(&id) {
            candidates.push(id);
        }
        data.autofocus_candidates.set(candidates);
    }

    /// `top`'s autofocus candidates, taken.
    pub fn take_autofocus_candidates(&self, top: NodeRef<'gc>) -> Vec<NodeId> {
        self.document_data(top)
            .map(|data| data.into_ref().autofocus_candidates.take())
            .unwrap_or_default()
    }

    /// Whether `top` has autofocus candidates and hasn't processed its
    /// autofocus.
    pub fn has_autofocus_candidates(&self, top: NodeRef<'gc>) -> bool {
        self.document_data(top).is_some_and(|data| {
            let data = data.into_ref();
            let candidates = data.autofocus_candidates.take();
            let has = !candidates.is_empty();
            data.autofocus_candidates.set(candidates);
            has && !data.autofocus_processed.get()
        })
    }

    /// HTML's autofocus processed flag of `top`.
    pub fn autofocus_processed(&self, top: NodeRef<'gc>) -> bool {
        self.document_data(top)
            .is_some_and(|data| data.into_ref().autofocus_processed.get())
    }

    /// `top`'s autofocus has run: its candidates go.
    pub fn set_autofocus_processed(&self, top: NodeRef<'gc>) {
        let data = self.ensure_document_data(top);
        data.autofocus_processed.set(true);
        data.autofocus_candidates.set(Vec::new());
    }

    /// Discards `document` and every child frame's document below it
    /// (called when a local root is destroyed or torn down): its frame out
    /// of the tree, with those below it.
    pub fn discard_document(&self, document: NodeRef<'gc>) {
        match self.frame_of_document(document) {
            Some(frame) => {
                self.detach_frame(frame);
            }
            None => self.discard_one_document(document),
        }
    }

    /// `document` discarded: no longer fully active. The frames of its
    /// `<iframe>`s are the caller's to detach (`detach_frame` does both).
    pub(crate) fn discard_one_document(&self, document: NodeRef<'gc>) {
        self.changes.discarded_documents.set(true);
        self.ensure_document_data(document).discarded.set(true);
        self.release_document_images(document);
        self.abort_document_websockets(document);
        self.abort_document_event_sources(document);
        self.abort_document_broadcast_channels(document);
    }

    /// Whether a document was ever discarded (`is_discarded`).
    #[inline]
    pub fn has_discarded_documents(&self) -> bool {
        self.changes.discarded_documents.get()
    }

    /// Whether `document` was discarded (`discard_content_document`, or its
    /// iframe navigated from it): it
    /// has no browsing context, and makes none for its iframes.
    pub fn is_discarded(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.into_ref().discarded.get())
    }

    /// `document` is sandboxed by `flags` (its host's, as it committed or
    /// as its frame was made): bits the DOM keeps for its users
    /// (`sandbox_flags`); with `scripts_sandboxed`, scripting is disabled
    /// for it. (One sandboxed into an origin of its own is told so as its
    /// origin is decided: `commit_document_origin`.)
    pub fn set_sandbox(&self, document: NodeRef<'gc>, flags: u32, scripts_sandboxed: bool) {
        let data = self.ensure_document_data(document);
        data.sandbox_flags.set(flags);
        data.scripts_sandboxed.set(scripts_sandboxed);
    }

    /// Whether scripting is disabled for `document`, sandboxed so.
    pub fn scripts_sandboxed(&self, document: NodeRef<'gc>) -> bool {
        self.document_data(document)
            .is_some_and(|data| data.into_ref().scripts_sandboxed.get())
    }

    /// `document`'s sandbox flags (`set_sandbox`'s bits): none for one
    /// never sandboxed.
    pub fn sandbox_flags(&self, document: NodeRef<'gc>) -> u32 {
        self.document_data(document)
            .map_or(0, |data| data.into_ref().sandbox_flags.get())
    }

    /// Whether `document`'s origin is a new opaque one a document was
    /// sandboxed into (its own, or its source's).
    pub fn has_opaque_origin(&self, document: NodeRef<'gc>) -> bool {
        self.security_origin(document)
            .is_some_and(|origin| origin.sandboxed)
    }
}
