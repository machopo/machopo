//! An engine's records of the DOM's frames (Blink's `LocalFrame`,
//! `RemoteFrame` and `WebFrameWidgetImpl`, less what the DOM's frame tree
//! has): what a frame's host hangs on it, with what its engine does. The
//! same for each engine but for the engine's own part, a type it gives.

use std::collections::BTreeMap;

use base::SequenceNumber;
use dom::{Dom, NodeId, NodeRoot};
use elise::Persistent;

use crate::{
    DevToolsFrameToken, FrameId, FrameReplicationState, FrameToken, LocalFrameToken, PageId,
    RemoteFrameInfo, RemoteFrameInit, RemoteFrameToken,
};

/// What an engine keeps of its own with each record (Blink's
/// `ScriptController` and `WindowProxyManager`, a `LocalFrame`'s): made
/// and gone with the record.
pub trait FrameEngine {
    /// With a frame of this process: its realm.
    type Frame;
    /// With a local root.
    type Root;
    /// Whether a document of this engine can open a window here (it makes
    /// the realm of a local root asked for at once): the browser isn't
    /// asked for one where it can't.
    const OPENS_WINDOWS: bool;
}

/// Local-root / widget-level state (Blink's `WebFrameWidgetImpl` + local root
/// `LocalFrameView`).
pub struct LocalRootData<E: FrameEngine> {
    pub id: FrameId,
    /// The proxy of this subframe local root's parent in this renderer
    /// (`None` for a main-frame local root), as the browser told: its
    /// frame goes below that one's as its first document commits.
    pub remote_parent: Option<RemoteFrameToken>,
    /// Initial replicated state delivered with `CreateLocalRoot`.
    pub replication: FrameReplicationState,
    /// This frame's proxy in this renderer, which the local root takes the
    /// place of as its first document commits (taken then).
    pub replaces: Option<RemoteFrameToken>,
    /// The frame that opened this one's browsing context, as the browser
    /// told before its first document committed (taken then: the window's
    /// `opener` has it from there on).
    pub opener: Option<FrameToken>,
    /// The sandboxed frame permitted to navigate this auxiliary browsing
    /// context (HTML's "one permitted sandboxed navigator"), as the browser
    /// told before its first document committed.
    pub permitted_sandboxed_navigator: Option<FrameToken>,
    /// Its engine's own.
    pub engine: E::Root,
    /// This local root's mouse/hover/pointer state (reset on local-root commit).
    pub event_handler: crate::EventHandler,
    /// Snapshot of this local root's documents during a rendering update.
    pub rendering_documents: Option<Vec<NodeId>>,
    /// What sends the loads script asks for in this local root's subtree.
    pub load_sink: Option<Box<dyn crate::LoadSink>>,
    /// What is told of this local root's child frames and navigations.
    pub client: Option<Box<dyn crate::FrameClient>>,
    /// What answers `isInputPending()` for this local root.
    pub input_monitor: Option<Box<dyn crate::InputMonitor>>,
    /// Whether a child frame in this local root was created or detached since
    /// last asked (`EngineLocalRoot::take_frames_changed`).
    pub changed: bool,
}

/// What the engine keeps for a frame of this process, by the number the
/// DOM gave it: its realm, with that realm's document, and what its host
/// hangs on it. Where it is among the others is the DOM's (`frame_tree`).
pub struct LocalFrame<E: FrameEngine> {
    pub id: FrameId,
    /// Its engine's own: its realm.
    pub engine: E::Frame,
    /// Its realm's window's document: what the DOM's frame shows, but for
    /// the moments a frame is between two (as one is committed, or taken
    /// away), when the engine still needs the one its realm is of.
    pub document: NodeRoot,
    /// Its document is the initial `about:blank` it was made with.
    pub initial: bool,
    /// Its document's loading, the host's to start (`set_document_loader`):
    /// a new document's frame starts with none.
    pub loader: Option<Box<crate::DocumentLoader>>,
    /// The parsers of script's (`document.open()`) of the documents no
    /// frame shows that its script opened, each till `document.close()`
    /// ends it: here, so they go with the frame's document (a parser
    /// keeps its document's nodes alive, whoever holds it; one written
    /// and never closed is let go as its opener's document leaves).
    opened: Vec<(dom::NodeId, crate::document_loader::ScriptParser)>,
    /// Its navigation on its way, booked as it was asked for, till the
    /// host takes it (`ScriptEngine::take_navigation`, `take_commit_here`):
    /// the frame's, so a new document keeps it (the browser's commit of
    /// another one may come before it).
    pub navigation: Option<Pending>,
    /// Last `document.title` reported for a local root without a
    /// `DocumentLoader` (initial `about:blank` from `window.open`), and the
    /// DOM tree version when it was checked. Starts empty so an un-navigated
    /// local root without a title does not send a spurious empty title update.
    told_title: String,
    title_version: u64,
}

/// A frame's navigation on its way: one to another document its host sent
/// the browser, till the browser commits or drops it; or one to a
/// `javascript:` URL, whose empty document its host commits
/// (`FrameClient::commit_here`). One a frame: one asked for after takes
/// its place.
#[derive(Clone)]
pub enum Pending {
    Sent(crate::NavigationRequest),
    Here(url::Url),
}

/// What the engine keeps for a frame hosted in another renderer process
/// (Blink's `blink::RemoteFrame`), by the number the DOM gave it: what its
/// host draws for it. What the browser knows it by and told of it, its
/// window, and where it is among the others are the DOM's (`frame_tree`).
pub struct RemoteFrame {
    /// The number the DOM gave its frame.
    pub id: FrameId,
    pub surface_id: Option<crate::SurfaceId>,
    pub crashed: bool,
}

/// The engine's records of the DOM's frames, each table by the frame's
/// number (so in the order the frames were made): a frame of this process
/// with a realm, a proxy, and what a local root's host hangs on it.
pub struct Frames<E: FrameEngine> {
    frames: BTreeMap<FrameId, LocalFrame<E>>,
    remote_frames: BTreeMap<FrameId, RemoteFrame>,
    local_roots: BTreeMap<FrameId, LocalRootData<E>>,
    /// Last `(sandbox, container_policy)` sent to the browser per `<iframe>`
    /// owner node so `DidChangeFramePolicy` is emitted only when the parsed
    /// frame policy actually changes.
    sent_frame_policies: BTreeMap<
        NodeId,
        (
            crate::SandboxFlags,
            protocol::permissions_policy::WireContainerPolicy,
        ),
    >,
    next_fullscreen_request_id: SequenceNumber<u64>,
    pending_fullscreen_requests: BTreeMap<u64, PendingFullscreenRequest>,
    pending_fullscreen_exits: BTreeMap<u64, PendingFullscreenExit>,
    /// Latest browser-issued fullscreen generation per local frame.
    fullscreen_generations: BTreeMap<FrameId, u64>,
    next_storage_access_request_id: SequenceNumber<u64>,
    pending_storage_access_requests: BTreeMap<u64, PendingStorageAccessRequest>,
    next_permission_query_id: SequenceNumber<u64>,
    pending_permission_queries: BTreeMap<u64, PendingPermissionQuery>,
    next_clipboard_request_id: SequenceNumber<u64>,
    pending_clipboard_requests: BTreeMap<u64, PendingClipboardRequest>,
}

/// Kind of in-flight Storage Access IPC request awaiting
/// `RendererMsg::StorageAccessResult`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum StorageAccessRequestKind {
    Has,
    Request,
}

/// An in-flight `Document.hasStorageAccess()` or `requestStorageAccess()`
/// awaiting browser authorization.
pub(crate) struct PendingStorageAccessRequest {
    pub(crate) frame: FrameId,
    pub(crate) document: NodeRoot,
    pub(crate) promise: u64,
    pub(crate) kind: StorageAccessRequestKind,
}

/// What asked the browser for a permission's state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PermissionQueryKind {
    /// `permissions.query()`.
    Query,
    /// `wakeLock.request()`.
    WakeLock,
}

/// A permission's state asked of the browser, its answer
/// (`RendererMsg::PermissionStatus`) not here yet.
pub(crate) struct PendingPermissionQuery {
    pub(crate) frame: FrameId,
    pub(crate) document: NodeRoot,
    pub(crate) name: site::PermissionName,
    pub(crate) promise: u64,
    pub(crate) kind: PermissionQueryKind,
}

/// What `navigator.clipboard` asked the browser for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ClipboardRequest {
    Write,
    Read,
}

/// A clipboard request the browser hasn't answered yet
/// (`RendererMsg::ClipboardTextWritten`, `ClipboardText`).
pub(crate) struct PendingClipboardRequest {
    pub(crate) frame: FrameId,
    pub(crate) promise: u64,
    pub(crate) request: ClipboardRequest,
}

/// An in-flight `Element.requestFullscreen()` awaiting browser authorization.
pub(crate) struct PendingFullscreenRequest {
    pub(crate) frame: FrameId,
    pub(crate) document: NodeRoot,
    pub(crate) element: NodeRoot,
    pub(crate) promise: u64,
}

/// An in-flight `Document.exitFullscreen()` or removal-triggered fullscreen
/// exit awaiting browser coordination.
pub(crate) struct PendingFullscreenExit {
    pub(crate) frame: FrameId,
    pub(crate) document: NodeRoot,
    pub(crate) promise: Option<u64>,
    /// `true` when triggered by disconnecting the topmost fullscreen element
    /// while underlying elements remain: `fullscreenchange` targets `document`.
    pub(crate) target_document: bool,
}

impl<E: FrameEngine> Default for Frames<E> {
    fn default() -> Self {
        Self::new()
    }
}

impl<E: FrameEngine> Frames<E> {
    pub fn new() -> Self {
        Self {
            frames: BTreeMap::new(),
            remote_frames: BTreeMap::new(),
            local_roots: BTreeMap::new(),
            sent_frame_policies: BTreeMap::new(),
            next_fullscreen_request_id: SequenceNumber::starting_at(1),
            pending_fullscreen_requests: BTreeMap::new(),
            pending_fullscreen_exits: BTreeMap::new(),
            fullscreen_generations: BTreeMap::new(),
            next_storage_access_request_id: SequenceNumber::starting_at(1),
            pending_storage_access_requests: BTreeMap::new(),
            next_permission_query_id: SequenceNumber::starting_at(1),
            pending_permission_queries: BTreeMap::new(),
            next_clipboard_request_id: SequenceNumber::starting_at(1),
            pending_clipboard_requests: BTreeMap::new(),
        }
    }

    pub(crate) fn sent_frame_policy(
        &self,
        owner: NodeId,
    ) -> Option<&(
        crate::SandboxFlags,
        protocol::permissions_policy::WireContainerPolicy,
    )> {
        self.sent_frame_policies.get(&owner)
    }

    pub(crate) fn record_sent_frame_policy(
        &mut self,
        owner: NodeId,
        sandbox: crate::SandboxFlags,
        container_policy: protocol::permissions_policy::WireContainerPolicy,
    ) {
        self.sent_frame_policies
            .insert(owner, (sandbox, container_policy));
    }

    pub(crate) fn forget_sent_frame_policy(&mut self, owner: NodeId) {
        self.sent_frame_policies.remove(&owner);
    }

    /// The policies sent for `<iframe>`s whose frame went, forgotten: an
    /// iframe removed forgets its own, but those in a document that goes
    /// (its frame navigated, or its local root destroyed) hear nothing,
    /// and their numbers are never used again. One with no frame is not
    /// told its policy (`sync_iframe_frame_policy`), and a frame made for
    /// it is told as it is made: nothing is sent again for this, but for
    /// a remote frame taking a local one's place, whose policy the browser
    /// keeps (`swap_local_to_remote` keeps what was sent).
    pub(crate) fn forget_policies_of_frameless_owners(&mut self, dom: &Dom) {
        dom.read(|cx| {
            self.sent_frame_policies.retain(|&owner, _| {
                cx.node_by_id(owner)
                    .is_some_and(|owner| cx.content_frame(owner).is_some())
            });
        });
    }

    /// How many `<iframe>`s' sent policies it keeps (tests).
    #[doc(hidden)]
    pub fn sent_frame_policies_len(&self) -> usize {
        self.sent_frame_policies.len()
    }

    /// The documents of the main frames here of `pages`, in that order.
    pub fn main_documents_of(&self, dom: &Dom, pages: &[PageId]) -> Vec<NodeRoot> {
        let mains: Vec<FrameId> = dom.read(|cx| {
            pages
                .iter()
                .filter_map(|page| {
                    let main = cx.page_main_frame(cx.page(page.0)?)?;
                    Some(FrameId(cx.frame_id(main)))
                })
                .collect()
        });
        mains
            .into_iter()
            .filter(|&main| self.has_local_root(main))
            .filter_map(|main| Some(self.get(main)?.document.clone()))
            .collect()
    }

    /// `page` closed: its proxies go (its local roots went before), their
    /// frames out of the DOM's tree.
    pub fn close_page(&mut self, dom: &mut Dom, page: PageId) {
        let of_page: Vec<FrameId> = dom.read(|cx| {
            self.remote_frames
                .keys()
                .copied()
                .filter(|&id| crate::frame_tree::page(cx, id) == Some(page))
                .collect()
        });
        for id in of_page {
            // Gone already, if it was below one that went before it.
            let _ = self.detach_remote_id(dom, id);
        }
    }

    /// Proxy `token` taken out, its frame out of the DOM's tree: the
    /// proxies below it go with it (`Cx::detach_frame`'s list).
    pub fn detach_remote(&mut self, dom: &mut Dom, token: RemoteFrameToken) -> Option<RemoteFrame> {
        let id = self.remote(dom, token)?;
        self.detach_remote_id(dom, id)
    }

    fn detach_remote_id(&mut self, dom: &mut Dom, id: FrameId) -> Option<RemoteFrame> {
        let removed = self.remote_frames.remove(&id)?;
        let gone = dom.mutate(|cx| {
            crate::frame_tree::remote_window(cx, id)
                .map(|window| cx.detach_remote_window(window))
                .unwrap_or_default()
        });
        self.remotes_gone(&gone);
        Some(removed)
    }

    /// The proxies among `gone` taken out: frames the DOM took out of its
    /// tree, by their numbers.
    pub fn remotes_gone(&mut self, gone: &[u64]) {
        self.remote_frames.retain(|id, _| !gone.contains(&id.0));
    }

    /// A new local root of `page` (Blink's `WebLocalFrameImpl::CreateMainFrame`
    /// and `CreateLocalChild` for a frame whose parent is of another
    /// process): its frame in the DOM's tree, with no parent here, which
    /// the browser knows by `token` and DevTools by `devtools_token`, and
    /// its records, `engine` the engine's own of them. Its frame's number.
    pub fn new_local_root(
        &mut self,
        dom: &mut Dom,
        page: PageId,
        token: LocalFrameToken,
        devtools_token: crate::DevToolsFrameToken,
        engine: E::Root,
    ) -> FrameId {
        let id = dom.mutate(|cx| crate::frame_tree::new_root_frame(cx, page));
        dom.read(|cx| crate::frame_tree::set_tokens(cx, id, token.0, devtools_token));
        self.create_local_root(id, engine)
    }

    /// The records of a new local root, `id` its frame's number (the
    /// DOM's: `new_root_frame`).
    pub fn create_local_root(&mut self, id: FrameId, engine: E::Root) -> FrameId {
        self.local_roots.insert(
            id,
            LocalRootData {
                id,
                remote_parent: None,
                replaces: None,
                opener: None,
                permitted_sandboxed_navigator: None,
                replication: FrameReplicationState::default(),
                engine,
                event_handler: crate::EventHandler::default(),
                rendering_documents: None,
                load_sink: None,
                client: None,
                input_monitor: None,
                changed: false,
            },
        );
        id
    }

    /// A proxy `remote` joins the engine's.
    pub fn push_remote(&mut self, remote: RemoteFrame) {
        self.remote_frames.insert(remote.id, remote);
    }

    /// What the browser told of local root `root` as it made it. A main
    /// frame is its page's from now, unless it takes a proxy's place
    /// (`replaces`): then as its first document commits, the proxy the
    /// page's main frame until then (Blink's provisional frame).
    pub fn configure_local_root(
        &mut self,
        dom: &mut Dom,
        root: FrameId,
        is_main_frame: bool,
        remote_parent: Option<RemoteFrameToken>,
        replication: FrameReplicationState,
        replaces: Option<RemoteFrameToken>,
    ) {
        let Some(data) = self.local_root_data_mut(root) else {
            return;
        };
        data.remote_parent = remote_parent;
        data.replication = replication;
        data.replaces = replaces;
        dom.mutate(|cx| {
            if is_main_frame {
                if replaces.is_none() {
                    crate::frame_tree::set_main_frame(cx, root);
                }
            } else if let Some(frame) = cx.frame(root.0)
                && cx.frame_is_main_frame(frame)
                && let Some(page) = cx.frame_page(frame)
            {
                // Its page's first frame, taken for its main one until
                // now (`new_root_frame`).
                cx.set_page_main_frame(page, None);
            }
        });
    }

    /// Whether `frame` is the tab's top-level main frame: its page's, or
    /// a local root about to take the place of the proxy that is (before
    /// its first document commits). Out-of-process subframe local roots
    /// and same-process child iframes both return `false`.
    pub fn is_main_frame(&self, dom: &Dom, frame: FrameId) -> bool {
        let replaces = self
            .local_root_data(frame)
            .and_then(|data| data.replaces)
            .and_then(|replaces| self.remote(dom, replaces));
        dom.read(|cx| {
            crate::frame_tree::is_main_frame(cx, frame)
                || replaces.is_some_and(|replaces| crate::frame_tree::is_main_frame(cx, replaces))
        })
    }

    /// The proxy `init` tells of again, if there is one already: what the
    /// browser says of it now (its place in the tree stays what it was
    /// made with). Its window, for its name.
    pub fn update_remote_frame(
        &mut self,
        dom: &mut Dom,
        init: &RemoteFrameInit,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let id = self.remote(dom, init.token)?;
        self.remote_frames.get_mut(&id)?.crashed = false;
        dom.mutate(|cx| {
            crate::frame_tree::set_tokens(cx, id, init.token.0, init.devtools_token);
            if init.is_main_frame {
                crate::frame_tree::set_main_frame(cx, id);
            }
        });
        self.remote_window(dom, init.token)
    }

    /// The proxy the browser knows by `token`: its frame's number.
    pub fn remote(&self, dom: &Dom, token: RemoteFrameToken) -> Option<FrameId> {
        dom.read(|cx| crate::frame_tree::remote_of_token(cx, token))
    }

    /// Proxy `token`'s window.
    pub fn remote_window(
        &self,
        dom: &Dom,
        token: RemoteFrameToken,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let id = self.remote(dom, token)?;
        dom.read(|cx| {
            crate::frame_tree::remote_window(cx, id).map(|window| Persistent::new(cx.gc, window))
        })
    }

    /// The windows of the proxies.
    pub fn remote_windows(&self, dom: &Dom) -> Vec<Persistent<dom::RemoteWindow>> {
        dom.read(|cx| {
            self.remote_frames
                .keys()
                .filter_map(|&id| crate::frame_tree::remote_window(cx, id))
                .map(|window| Persistent::new(cx.gc, window))
                .collect()
        })
    }

    /// The proxy of `owner` (an `<iframe>`), if its document is in another
    /// process: what the browser knows it by.
    pub fn remote_of_owner(&self, dom: &Dom, owner: NodeId) -> Option<RemoteFrameToken> {
        dom.read(|cx| {
            let id = crate::frame_tree::remote_of_owner(cx, cx.node_by_id(owner)?)?;
            crate::frame_tree::remote_token(cx, id)
        })
    }

    /// The proxy of `owner`'s token, with the local root that embeds it.
    pub fn remote_child_of_owner(
        &self,
        dom: &Dom,
        owner: NodeId,
    ) -> Option<(RemoteFrameToken, FrameId)> {
        dom.read(|cx| {
            let id = crate::frame_tree::remote_of_owner(cx, cx.node_by_id(owner)?)?;
            Some((
                crate::frame_tree::remote_token(cx, id)?,
                crate::frame_tree::embedding_local_root(cx, id)?,
            ))
        })
    }

    /// A snapshot of proxy `token`: what the browser told of it, and where
    /// the DOM's tree has it.
    pub fn remote_info(&self, dom: &Dom, token: RemoteFrameToken) -> Option<RemoteFrameInfo> {
        let id = self.remote(dom, token)?;
        let remote = self.remote_frames.get(&id)?;
        dom.read(|cx| {
            let frame = cx.frame(id.0)?;
            Some(RemoteFrameInfo {
                token,
                devtools_token: crate::frame_tree::devtools_token(cx, id)?,
                page: crate::frame_tree::page(cx, id)?,
                parent: cx.frame_parent(frame).and_then(|parent| {
                    crate::frame_tree::frame_token(cx, FrameId(cx.frame_id(parent)))
                }),
                owner: cx.frame_owner_element(frame).map(|owner| cx.node_id(owner)),
                is_main_frame: cx.frame_is_main_frame(frame),
                surface_id: remote.surface_id,
                crashed: remote.crashed,
            })
        })
    }

    /// The proxy with frame number `id` taken out.
    pub fn remove_remote_id(&mut self, id: FrameId) -> Option<RemoteFrame> {
        self.remote_frames.remove(&id)
    }

    /// What the browser tells of proxy `token` now. Returns whether such a
    /// proxy exists.
    pub fn update_replication_state(
        &mut self,
        dom: &mut Dom,
        token: RemoteFrameToken,
        replication: &FrameReplicationState,
    ) -> bool {
        let Some(id) = self.remote(dom, token) else {
            return false;
        };
        let Some(remote) = self.remote_frames.get_mut(&id) else {
            return false;
        };
        remote.crashed = false;
        dom.mutate(|cx| {
            if let Some(window) = crate::frame_tree::remote_window(cx, id) {
                crate::frame_tree::replicate(cx, window, replication);
            }
        });
        true
    }

    /// Script opened local root `root`'s window (the browser says so as
    /// it makes one `window.open` asked for): its frame's, whatever
    /// document it shows.
    pub fn set_opened_by_script(&mut self, dom: &mut Dom, root: FrameId) {
        if !self.has_local_root(root) {
            return;
        }
        dom.mutate(|cx| {
            if let Some(frame) = cx.frame(root.0) {
                cx.set_frame_opened_by_script(frame, true);
            }
        });
    }

    /// What the browser tells of proxy `token`'s page: whether script
    /// opened it, and how long its session history is.
    pub fn set_remote_page_state(
        &self,
        dom: &mut Dom,
        token: RemoteFrameToken,
        opened_by_script: bool,
        history_length: u32,
    ) {
        if let Some(window) = self.remote_window(dom, token) {
            dom.mutate(|cx| {
                cx.set_remote_window_page_state(
                    window.get(cx.gc),
                    opened_by_script,
                    history_length,
                );
            });
        }
    }

    /// The document `frame` shows now.
    pub fn document(&self, frame: FrameId) -> Option<NodeRoot> {
        self.get(frame).map(|frame| frame.document.clone())
    }

    /// `frame`'s browsing context's name is `name` now, as the browser
    /// says: its window's.
    pub fn set_frame_name(&self, dom: &mut Dom, frame: FrameId, name: &str) {
        let Some(document) = self.document(frame) else {
            return;
        };
        dom.mutate(|cx| {
            if let Some(window) = cx.window_of(document.get(cx.gc)) {
                cx.set_window_name(window, name.to_owned());
            }
        });
    }

    /// Whether local root `root`'s frames have come or gone since this
    /// was last asked.
    pub fn take_changed(&mut self, root: FrameId) -> bool {
        self.local_root_data_mut(root)
            .is_some_and(|data| std::mem::take(&mut data.changed))
    }

    /// Local root `root`'s host from now on: none for a root not here.
    pub fn set_client(&mut self, root: FrameId, client: Box<dyn crate::FrameClient>) {
        if let Some(data) = self.local_root_data_mut(root) {
            data.client = Some(client);
        }
    }

    pub fn mark_remote_crashed(&mut self, dom: &Dom, token: RemoteFrameToken) -> bool {
        let Some(rf) = self
            .remote(dom, token)
            .and_then(|id| self.remote_frames.get_mut(&id))
        else {
            return false;
        };
        rf.crashed = true;
        rf.surface_id = None;
        true
    }

    pub fn set_remote_surface(
        &mut self,
        dom: &Dom,
        token: RemoteFrameToken,
        surface_id: Option<crate::SurfaceId>,
    ) -> bool {
        let Some(rf) = self
            .remote(dom, token)
            .and_then(|id| self.remote_frames.get_mut(&id))
        else {
            return false;
        };
        rf.surface_id = surface_id;
        if surface_id.is_some() {
            rf.crashed = false;
        }
        true
    }

    /// The proxies of the `<iframe>`s in local root `root`'s documents.
    pub fn remote_frames_of_local_root(
        &self,
        dom: &Dom,
        root: FrameId,
    ) -> Vec<crate::RemoteFrameAttachment> {
        dom.read(|cx| {
            self.remote_frames
                .values()
                .filter(|rf| crate::frame_tree::embedding_local_root(cx, rf.id) == Some(root))
                .filter_map(|rf| {
                    Some(crate::RemoteFrameAttachment {
                        token: crate::frame_tree::remote_token(cx, rf.id)?,
                        owner: cx.node_id(crate::frame_tree::owner(cx, rf.id)?),
                        surface_id: rf.surface_id,
                        crashed: rf.crashed,
                    })
                })
                .collect()
        })
    }

    pub fn has_local_root(&self, root: FrameId) -> bool {
        self.local_roots.contains_key(&root)
    }

    pub fn first_local_root(&self) -> Option<FrameId> {
        self.local_roots.keys().next().copied()
    }

    pub fn local_root_ids(&self) -> Vec<FrameId> {
        self.local_roots.keys().copied().collect()
    }

    pub fn local_roots_of_page(&self, dom: &Dom, page: PageId) -> Vec<FrameId> {
        dom.read(|cx| {
            self.local_roots
                .values()
                .filter(|r| crate::frame_tree::page(cx, r.id) == Some(page))
                .map(|r| r.id)
                .collect()
        })
    }

    pub fn local_root_data(&self, root: FrameId) -> Option<&LocalRootData<E>> {
        self.local_roots.get(&root)
    }

    pub fn local_root_data_mut(&mut self, root: FrameId) -> Option<&mut LocalRootData<E>> {
        self.local_roots.get_mut(&root)
    }

    /// The proxies' records, in the order they were made.
    pub fn remote_frames(&self) -> impl Iterator<Item = &RemoteFrame> {
        self.remote_frames.values()
    }

    pub fn local_root_datas_mut(&mut self) -> impl Iterator<Item = &mut LocalRootData<E>> {
        self.local_roots.values_mut()
    }

    /// The local roots' records, in the order they were made.
    pub fn local_root_datas(&self) -> impl Iterator<Item = &LocalRootData<E>> {
        self.local_roots.values()
    }

    /// The local root `frame` is of (itself, for one): the DOM's tree's.
    pub fn local_root_of(&self, dom: &Dom, frame: FrameId) -> Option<FrameId> {
        dom.read(|cx| crate::frame_tree::local_root(cx, frame))
    }

    /// The page `frame` is of: the DOM's tree's.
    pub fn page_of(&self, dom: &Dom, frame: FrameId) -> Option<PageId> {
        dom.read(|cx| crate::frame_tree::page(cx, frame))
    }

    /// All frames' numbers across every local root, in creation order.
    pub fn ids(&self) -> Vec<FrameId> {
        self.frames.keys().copied().collect()
    }

    /// The frames belonging to local root `root`, in creation order (`root` first).
    pub fn ids_in(&self, dom: &Dom, root: FrameId) -> Vec<FrameId> {
        dom.read(|cx| crate::frame_tree::frames_in(cx, root))
            .into_iter()
            .filter(|&frame| self.get(frame).is_some())
            .collect()
    }

    /// Local root `root`'s tree's documents in tree order, walked now:
    /// its own first, none if it shows no document.
    pub fn walk_documents_in(&self, dom: &Dom, root: FrameId) -> Vec<NodeId> {
        let Some(top) = self.get(root) else {
            return Vec::new();
        };
        dom.read(|cx| {
            crate::documents_in_tree_order(cx, top.document.get(cx.gc))
                .into_iter()
                .map(|document| cx.node_id(document))
                .collect()
        })
    }

    /// The frames of local root `root` in tree order, each with the
    /// document it shows: as the rendering update under way walked them
    /// (`LocalRootData::rendering_documents`), one whose frame went since
    /// left out; walked now with none.
    pub fn in_tree_order(&self, dom: &Dom, root: FrameId) -> Vec<(NodeId, &LocalFrame<E>)> {
        let walked;
        let documents = match self
            .local_root_data(root)
            .and_then(|data| data.rendering_documents.as_ref())
        {
            Some(documents) => documents,
            None => {
                walked = self.walk_documents_in(dom, root);
                &walked
            }
        };
        documents
            .iter()
            .filter_map(|&document| {
                let frame = self.of_document(dom, document)?;
                (self.local_root_of(dom, frame.id) == Some(root)).then_some((document, frame))
            })
            .collect()
    }

    pub fn get(&self, id: FrameId) -> Option<&LocalFrame<E>> {
        self.frames.get(&id)
    }

    pub fn get_mut(&mut self, id: FrameId) -> Option<&mut LocalFrame<E>> {
        self.frames.get_mut(&id)
    }

    /// The parser script opened for `document`, one no frame shows
    /// (`set_opened`), if it isn't closed yet.
    pub(crate) fn opened_parser(
        &mut self,
        document: dom::NodeId,
    ) -> Option<&mut crate::document_loader::ScriptParser> {
        self.frames
            .values_mut()
            .flat_map(|frame| frame.opened.iter_mut())
            .find(|(opened, _)| *opened == document)
            .map(|(_, parser)| parser)
    }

    /// The parser script opened for `document` (`set_opened`), taken out:
    /// it is closed, or opened anew.
    pub(crate) fn take_opened(
        &mut self,
        document: dom::NodeId,
    ) -> Option<crate::document_loader::ScriptParser> {
        self.frames.values_mut().find_map(|frame| {
            let at = frame
                .opened
                .iter()
                .position(|(opened, _)| *opened == document)?;
            Some(frame.opened.swap_remove(at).1)
        })
    }

    /// `parser` is the one script of `owner`'s opened for `document`, one
    /// no frame shows, in place of any it had.
    pub(crate) fn set_opened(
        &mut self,
        owner: FrameId,
        document: dom::NodeId,
        parser: crate::document_loader::ScriptParser,
    ) {
        drop(self.take_opened(document));
        // A frame of this process: a document's, that script runs in.
        if let Some(frame) = self.frames.get_mut(&owner) {
            frame.opened.push((document, parser));
        }
    }

    /// `frame`'s document reached `event` of HTML's "the end": its local
    /// root's title told first, then `event` to that local root's frame
    /// client, by what DevTools knows the frame by.
    pub fn tell_lifecycle(&mut self, dom: &Dom, frame: FrameId, event: crate::DocumentLifecycle) {
        let Some((local_root, token, document)) = self.get(frame).and_then(|shown| {
            Some((
                self.local_root_of(dom, shown.id)?,
                self.devtools_token(dom, shown.id)?,
                shown.document.clone(),
            ))
        }) else {
            return;
        };
        let is_top = self.is_main_frame(dom, frame);
        self.tell_title(local_root, dom);
        let (id, loader) = dom.read(|cx| {
            let document = document.get(cx.gc);
            (cx.node_id(document), cx.document_loader(document))
        });
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.document_lifecycle(token, is_top, id, loader, event);
        }
    }

    /// Local root `root`'s document's title told to its frame client, if it
    /// changed (`crate::document_loader::tell_title`, or directly on the
    /// initial `about:blank` document before any `DocumentLoader` exists).
    pub fn tell_title(&mut self, root: FrameId, dom: &Dom) {
        if !self.is_main_frame(dom, root) {
            return;
        }
        let Self {
            frames,
            local_roots,
            ..
        } = self;
        let Some(root_data) = local_roots.get_mut(&root) else {
            return;
        };
        let Some(client) = root_data.client.as_deref_mut() else {
            return;
        };
        let Some(frame) = frames.get_mut(&root) else {
            return;
        };
        if let Some(loader) = frame.loader.as_deref_mut() {
            crate::document_loader::tell_title(dom, loader, client);
            return;
        }
        let version = dom.read(|cx| cx.tree_version());
        if version == frame.title_version {
            return;
        }
        frame.title_version = version;
        let document = &frame.document;
        let title =
            dom.read(|cx| crate::document_title(&crate::ApiCx::new(cx), document.get(cx.gc)));
        if frame.told_title != title {
            client.title_changed(&title);
            frame.told_title = title;
        }
    }

    /// The IPC token of frame `id` (local root or child frame).
    pub fn token(&self, dom: &Dom, id: FrameId) -> Option<LocalFrameToken> {
        dom.read(|cx| crate::frame_tree::token(cx, id))
    }

    /// The stable DevTools token of frame `id` (local root or child frame).
    pub fn devtools_token(&self, dom: &Dom, id: FrameId) -> Option<DevToolsFrameToken> {
        dom.read(|cx| crate::frame_tree::devtools_token(cx, id))
    }

    /// Child frame `id` has its new document `document`: its local root's
    /// client hears of it (`FrameClient::child_document_created`).
    pub fn tell_document_created(&mut self, dom: &Dom, id: FrameId, document: NodeId) {
        let Some(root) = self.local_root_of(dom, id) else {
            return;
        };
        let Some(token) = self.devtools_token(dom, id) else {
            return;
        };
        if let Some(client) = self
            .local_root_data_mut(root)
            .and_then(|data| data.client.as_mut())
        {
            client.child_document_created(token, document);
        }
    }

    /// The frame (local root or child) whose instance token is `token`.
    pub fn of_token(&self, dom: &Dom, token: LocalFrameToken) -> Option<FrameId> {
        dom.read(|cx| crate::frame_tree::of_token(cx, token))
    }

    /// The active document of the local frame with `token` inside local root
    /// `root`, if it exists in that local root's subtree.
    pub fn document_of_token_in(
        &self,
        dom: &Dom,
        root: FrameId,
        token: LocalFrameToken,
    ) -> Option<NodeRoot> {
        let frame = self.get(self.of_token(dom, token)?)?;
        (self.local_root_of(dom, frame.id) == Some(root)).then(|| frame.document.clone())
    }

    /// The owner `<iframe>` element of the remote frame `token` attached inside
    /// local root `root`, if any.
    pub fn remote_owner_of_token_in(
        &self,
        dom: &Dom,
        root: FrameId,
        token: RemoteFrameToken,
    ) -> Option<NodeRoot> {
        let remote = self.remote(dom, token)?;
        dom.read(|cx| {
            (crate::frame_tree::embedding_local_root(cx, remote) == Some(root))
                .then(|| crate::frame_tree::owner(cx, remote).map(|owner| cx.root(owner)))?
        })
    }

    /// The owner `<iframe>` element of local or remote child frame `child`
    /// attached inside local root `root`, if any.
    pub(crate) fn owner_of_frame_token_in(
        &self,
        dom: &Dom,
        root: FrameId,
        child: FrameToken,
    ) -> Option<NodeRoot> {
        match child {
            FrameToken::Local(local) => {
                let frame = self.of_token(dom, local)?;
                (self.local_root_of(dom, frame) == Some(root))
                    .then(|| dom.read(|cx| crate::frame_tree::owner(cx, frame).map(|o| cx.root(o))))
                    .flatten()
            }
            FrameToken::Remote(remote) => self.remote_owner_of_token_in(dom, root, remote),
        }
    }

    /// The `(FrameId, active document)` of the local frame with `token` inside
    /// local root `root`, if it exists in that local root's subtree.
    pub(crate) fn frame_and_document_of_token_in(
        &self,
        dom: &Dom,
        root: FrameId,
        token: LocalFrameToken,
    ) -> Option<(FrameId, NodeRoot)> {
        let frame = self.get(self.of_token(dom, token)?)?;
        (self.local_root_of(dom, frame.id) == Some(root))
            .then(|| (frame.id, frame.document.clone()))
    }

    /// Whether `document`'s owning local root defers fullscreen events to
    /// `BeginMainFrame`.
    pub(crate) fn defers_fullscreen_events(&self, dom: &Dom, document: &NodeRoot) -> bool {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some(local_root) = self
            .of_document(dom, doc_id)
            .and_then(|frame| self.local_root_of(dom, frame.id))
        else {
            return false;
        };
        self.local_root_data(local_root)
            .and_then(|data| data.client.as_deref())
            .is_some_and(|client| client.defers_fullscreen_events_to_begin_main_frame())
    }

    /// Sends `RequestFullscreen` to the browser when a browser `FrameClient`
    /// handles fullscreen, saving the pending request under its assigned
    /// `request_id`. Returns `false` in standalone `dom_js` hosts.
    pub(crate) fn request_fullscreen(
        &mut self,
        dom: &Dom,
        document: &NodeRoot,
        element: &NodeRoot,
        promise: u64,
    ) -> bool {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((frame_id, local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                frame.id,
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return false;
        };
        let request_id = self.next_fullscreen_request_id.get_next();
        let handled = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .is_some_and(|client| client.request_fullscreen(request_id, token));
        if handled {
            self.pending_fullscreen_requests.insert(
                request_id,
                PendingFullscreenRequest {
                    frame: frame_id,
                    document: document.clone(),
                    element: element.clone(),
                    promise,
                },
            );
        }
        handled
    }

    /// Sends `ExitFullscreen` to the browser when a browser `FrameClient`
    /// handles fullscreen, saving the pending exit under its assigned
    /// `request_id`. Returns `false` in standalone `dom_js` hosts.
    pub(crate) fn exit_fullscreen(
        &mut self,
        dom: &Dom,
        document: &NodeRoot,
        promise: Option<u64>,
        exits_document: bool,
        target_document: bool,
    ) -> bool {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((frame_id, local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                frame.id,
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return false;
        };
        let request_id = self.next_fullscreen_request_id.get_next();
        let handled = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .is_some_and(|client| client.exit_fullscreen(request_id, token, exits_document));
        if handled {
            self.pending_fullscreen_exits.insert(
                request_id,
                PendingFullscreenExit {
                    frame: frame_id,
                    document: document.clone(),
                    promise,
                    target_document,
                },
            );
        }
        handled
    }

    pub(crate) fn take_fullscreen_request(
        &mut self,
        dom: &Dom,
        root: FrameId,
        token: LocalFrameToken,
        request_id: u64,
    ) -> Option<PendingFullscreenRequest> {
        let expected_frame = self.of_token(dom, token)?;
        if self.local_root_of(dom, expected_frame) != Some(root) {
            return None;
        }
        let pending = self.pending_fullscreen_requests.remove(&request_id)?;
        (pending.frame == expected_frame).then_some(pending)
    }

    pub(crate) fn take_fullscreen_exit(
        &mut self,
        dom: &Dom,
        root: FrameId,
        token: LocalFrameToken,
        request_id: u64,
    ) -> Option<PendingFullscreenExit> {
        let expected_frame = self.of_token(dom, token)?;
        if self.local_root_of(dom, expected_frame) != Some(root) {
            return None;
        }
        let pending = self.pending_fullscreen_exits.remove(&request_id)?;
        (pending.frame == expected_frame).then_some(pending)
    }

    pub(crate) fn set_fullscreen_generation(&mut self, frame: FrameId, generation: u64) {
        self.fullscreen_generations.insert(frame, generation);
    }

    pub(crate) fn clear_fullscreen_generation(&mut self, frame: FrameId) {
        self.fullscreen_generations.remove(&frame);
    }

    /// Notifies the browser that `document`'s frame became locally empty of
    /// fullscreen elements using the last recorded browser generation.
    pub(crate) fn did_exit_fullscreen_local(&mut self, dom: &Dom, document: &NodeRoot) {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some(frame_id) = self.of_document(dom, doc_id).map(|frame| frame.id) else {
            return;
        };
        let Some(generation) = self.fullscreen_generations.remove(&frame_id) else {
            return;
        };
        self.did_exit_fullscreen_local_with_gen(dom, frame_id, generation);
    }

    /// Notifies the browser that `frame_id` became locally empty of fullscreen
    /// elements under an explicit browser `generation`.
    pub(crate) fn did_exit_fullscreen_local_with_gen(
        &mut self,
        dom: &Dom,
        frame_id: FrameId,
        generation: u64,
    ) {
        let Some(local_root) = self.local_root_of(dom, frame_id) else {
            return;
        };
        let Some(token) = self.token(dom, frame_id) else {
            return;
        };
        self.fullscreen_generations.remove(&frame_id);
        if let Some(client) = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.did_exit_fullscreen_local(token, generation);
        }
    }

    /// Drains pending fullscreen enter/exit promise IDs belonging to any frame
    /// in `gone`, returning `(enter_promises_to_reject, exit_promises_to_resolve)`
    /// so callers can settle them in each frame's realm before dropping realms.
    pub(crate) fn take_pending_fullscreen_promises_for_frames(
        &mut self,
        gone: &[FrameId],
    ) -> (Vec<u64>, Vec<u64>) {
        if gone.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut reject = Vec::new();
        self.pending_fullscreen_requests.retain(|_, req| {
            if gone.contains(&req.frame) {
                reject.push(req.promise);
                false
            } else {
                true
            }
        });
        let mut resolve = Vec::new();
        self.pending_fullscreen_exits.retain(|_, req| {
            if gone.contains(&req.frame) {
                if let Some(promise) = req.promise {
                    resolve.push(promise);
                }
                false
            } else {
                true
            }
        });
        (reject, resolve)
    }

    /// Sends `HasStorageAccess` to the browser when a browser `FrameClient`
    /// is attached, saving the pending request under its assigned `request_id`.
    /// Returns `false` in standalone `dom_js` hosts.
    pub(crate) fn has_storage_access(
        &mut self,
        dom: &Dom,
        document: &NodeRoot,
        promise: u64,
    ) -> bool {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((frame_id, local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                frame.id,
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return false;
        };
        let request_id = self.next_storage_access_request_id.get_next();
        let handled = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .is_some_and(|client| client.has_storage_access(request_id, token));
        if handled {
            self.pending_storage_access_requests.insert(
                request_id,
                PendingStorageAccessRequest {
                    frame: frame_id,
                    document: document.clone(),
                    promise,
                    kind: StorageAccessRequestKind::Has,
                },
            );
        }
        handled
    }

    /// Sends `RequestStorageAccess` to the browser when a browser `FrameClient`
    /// is attached, saving the pending request under its assigned `request_id`.
    /// Returns `false` in standalone `dom_js` hosts.
    pub(crate) fn request_storage_access(
        &mut self,
        dom: &Dom,
        document: &NodeRoot,
        promise: u64,
        has_user_activation: bool,
    ) -> bool {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((frame_id, local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                frame.id,
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return false;
        };
        let request_id = self.next_storage_access_request_id.get_next();
        let handled = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .is_some_and(|client| {
                client.request_storage_access(request_id, token, has_user_activation)
            });
        if handled {
            self.pending_storage_access_requests.insert(
                request_id,
                PendingStorageAccessRequest {
                    frame: frame_id,
                    document: document.clone(),
                    promise,
                    kind: StorageAccessRequestKind::Request,
                },
            );
        }
        handled
    }

    /// Pops a pending Storage Access request matching `(root, frame, request_id)`.
    pub(crate) fn take_pending_storage_access(
        &mut self,
        dom: &Dom,
        root: FrameId,
        frame: LocalFrameToken,
        request_id: u64,
    ) -> Option<PendingStorageAccessRequest> {
        let frame_id = self.of_token(dom, frame)?;
        if self.local_root_of(dom, frame_id) != Some(root) {
            return None;
        }
        let pending = self.pending_storage_access_requests.remove(&request_id)?;
        if pending.frame != frame_id {
            self.pending_storage_access_requests
                .insert(request_id, pending);
            return None;
        }
        Some(pending)
    }

    /// Drains pending Storage Access promise IDs belonging to any frame in
    /// `gone`, returning `(has_promises, request_promises)` so callers can
    /// reject them before dropping realms.
    pub(crate) fn take_pending_storage_access_promises_for_frames(
        &mut self,
        gone: &[FrameId],
    ) -> (Vec<u64>, Vec<u64>) {
        if gone.is_empty() {
            return (Vec::new(), Vec::new());
        }
        let mut has = Vec::new();
        let mut reqs = Vec::new();
        self.pending_storage_access_requests.retain(|_, req| {
            if gone.contains(&req.frame) {
                match req.kind {
                    StorageAccessRequestKind::Has => has.push(req.promise),
                    StorageAccessRequestKind::Request => reqs.push(req.promise),
                }
                false
            } else {
                true
            }
        });
        (has, reqs)
    }

    /// Asks the browser, if a browser `FrameClient` is attached, for the
    /// state of `document`'s permission `name`, for the promise numbered
    /// `promise`. `false` in standalone `dom_js` hosts.
    pub(crate) fn query_permission(
        &mut self,
        dom: &Dom,
        document: &NodeRoot,
        name: site::PermissionName,
        promise: u64,
        kind: PermissionQueryKind,
    ) -> bool {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((frame_id, local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                frame.id,
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return false;
        };
        let request_id = self.next_permission_query_id.get_next();
        let handled = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .is_some_and(|client| client.query_permission(request_id, token, name));
        if handled {
            self.pending_permission_queries.insert(
                request_id,
                PendingPermissionQuery {
                    frame: frame_id,
                    document: document.clone(),
                    name,
                    promise,
                    kind,
                },
            );
        }
        handled
    }

    /// The query `request_id` of `frame`'s, in local root `root`, answered:
    /// taken out.
    pub(crate) fn take_pending_permission_query(
        &mut self,
        dom: &Dom,
        root: FrameId,
        frame: LocalFrameToken,
        request_id: u64,
    ) -> Option<PendingPermissionQuery> {
        let frame_id = self.of_token(dom, frame)?;
        if self.local_root_of(dom, frame_id) != Some(root)
            || self.pending_permission_queries.get(&request_id)?.frame != frame_id
        {
            return None;
        }
        self.pending_permission_queries.remove(&request_id)
    }

    /// `frame`'s document went: what it asked is nobody's now (Chrome's
    /// promises of a document that is gone never settle).
    fn clear_permission_queries_for_frame(&mut self, frame: FrameId) {
        self.pending_permission_queries
            .retain(|_, query| query.frame != frame);
    }

    /// Has `send` ask the browser, if a browser `FrameClient` is attached,
    /// for the clipboard on `document`'s behalf, for the promise numbered
    /// `promise`. `false` in standalone `dom_js` hosts.
    pub(crate) fn ask_clipboard(
        &mut self,
        dom: &Dom,
        document: &NodeRoot,
        promise: u64,
        request: ClipboardRequest,
        send: impl FnOnce(&mut dyn crate::FrameClient, u64, LocalFrameToken) -> bool,
    ) -> bool {
        let doc_id = dom.read(|cx| cx.node_id(document.get(cx.gc)));
        let Some((frame, local_root, token)) = self.of_document(dom, doc_id).and_then(|frame| {
            Some((
                frame.id,
                self.local_root_of(dom, frame.id)?,
                self.token(dom, frame.id)?,
            ))
        }) else {
            return false;
        };
        let request_id = self.next_clipboard_request_id.get_next();
        let handled = self
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .is_some_and(|client| send(client.as_mut(), request_id, token));
        if handled {
            self.pending_clipboard_requests.insert(
                request_id,
                PendingClipboardRequest {
                    frame,
                    promise,
                    request,
                },
            );
        }
        handled
    }

    /// The `request` `request_id` of `frame`'s, in local root `root`,
    /// answered: taken out.
    pub(crate) fn take_pending_clipboard_request(
        &mut self,
        dom: &Dom,
        root: FrameId,
        frame: LocalFrameToken,
        request_id: u64,
        request: ClipboardRequest,
    ) -> Option<PendingClipboardRequest> {
        let frame_id = self.of_token(dom, frame)?;
        let pending = self.pending_clipboard_requests.get(&request_id)?;
        if self.local_root_of(dom, frame_id) != Some(root)
            || pending.frame != frame_id
            || pending.request != request
        {
            return None;
        }
        self.pending_clipboard_requests.remove(&request_id)
    }

    /// `frame`'s document went: what it asked is nobody's now.
    fn clear_clipboard_requests_for_frame(&mut self, frame: FrameId) {
        self.pending_clipboard_requests
            .retain(|_, request| request.frame != frame);
    }

    fn clear_storage_access_for_frame(&mut self, frame: FrameId) {
        self.pending_storage_access_requests
            .retain(|_, req| req.frame != frame);
    }

    fn clear_fullscreen_for_frame(&mut self, frame: FrameId) {
        self.pending_fullscreen_requests
            .retain(|_, req| req.frame != frame);
        self.pending_fullscreen_exits
            .retain(|_, req| req.frame != frame);
        self.fullscreen_generations.remove(&frame);
    }

    /// Whether any local frame inside local root `root` currently has queued
    /// fullscreen events awaiting `BeginMainFrame`.
    pub fn has_pending_fullscreen_events_in(&self, dom: &Dom, root: FrameId) -> bool {
        dom.read(|cx| {
            self.frames.values().any(|frame| {
                crate::frame_tree::local_root(cx, frame.id) == Some(root)
                    && cx.has_pending_fullscreen_events(frame.document.get(cx.gc))
            })
        })
    }

    /// All frames across all local roots, in creation order.
    pub fn iter(&self) -> impl Iterator<Item = &LocalFrame<E>> {
        self.frames.values()
    }

    /// `Cx::forget_loaded_sheets` of `origin` in every frame's document.
    pub fn forget_loaded_sheets(&self, dom: &mut Dom, origin: &url::Origin) {
        dom.mutate(|cx| {
            for frame in self.iter() {
                cx.forget_loaded_sheets(frame.document.get(cx.gc), origin);
            }
        });
    }

    /// The frames belonging to local root `root`, in creation order.
    pub fn iter_in(&self, dom: &Dom, root: FrameId) -> impl Iterator<Item = &LocalFrame<E>> {
        self.ids_in(dom, root)
            .into_iter()
            .filter_map(|frame| self.get(frame))
    }

    /// The document each frame here shows, with the frame, whether it is
    /// of local root `root`, and what DevTools knows the frame by: for a
    /// caller that cannot read the DOM as it asks (it has lent it).
    pub fn shown_documents(
        &self,
        dom: &Dom,
        root: FrameId,
    ) -> Vec<(NodeId, FrameId, bool, Option<DevToolsFrameToken>)> {
        dom.read(|cx| {
            self.frames
                .values()
                .filter_map(|frame| {
                    let document = crate::frame_tree::document(cx, frame.id)?;
                    let in_root = crate::frame_tree::local_root(cx, frame.id) == Some(root);
                    let token = crate::frame_tree::devtools_token(cx, frame.id);
                    Some((cx.node_id(document), frame.id, in_root, token))
                })
                .collect()
        })
    }

    /// The images queued to fetch for local root `root`'s frames'
    /// documents (and those no frame here shows), sent through `root`'s
    /// load sink, each as its document's frame's; those of the other
    /// local roots' stay queued in the DOM.
    pub fn send_image_fetches(&mut self, dom: &mut Dom, root: FrameId) {
        let Some(mut sink) = self
            .local_root_data_mut(root)
            .and_then(|data| data.load_sink.take())
        else {
            return;
        };
        // Which frame shows each document, read before the DOM is lent to
        // the sending (which asks of each fetch's document).
        let shown = self.shown_documents(dom, root);
        let root_token = self.devtools_token(dom, root);
        let frame_of = |document| shown.iter().find(|(shown, ..)| *shown == document);
        crate::send_image_fetches_for(
            dom,
            sink.as_mut(),
            |document| frame_of(document).is_none_or(|&(_, _, in_root, _)| in_root),
            &|document| {
                let (frame, token) = frame_of(document)
                    .map_or((root, root_token), |&(_, frame, _, token)| (frame, token));
                (
                    frame,
                    token.map(|token| token.to_string()),
                    self.get(frame).map(|frame| frame.document.clone()),
                )
            },
        );
        if let Some(data) = self.local_root_data_mut(root) {
            data.load_sink = Some(sink);
        }
    }

    /// The players of the media elements' loads that are queued, each made
    /// by the load sink of its document's frame's local root. One whose
    /// document no frame here shows (any more) fails, as one the sink makes
    /// no player for.
    pub fn send_media_loads(&mut self, dom: &mut Dom) {
        for load in dom.take_media_loads() {
            let player = self.create_media_player(dom, &load);
            dom.mutate(|cx| cx.media_player_made(&load, player));
        }
    }

    fn create_media_player(
        &mut self,
        dom: &Dom,
        load: &dom::MediaLoad,
    ) -> Option<Box<dyn dom::MediaPlayer>> {
        let shown = self.of_document(dom, load.document)?;
        let (frame, document) = (shown.id, shown.document.clone());
        let root = self.local_root_of(dom, frame)?;
        let token = self.devtools_token(dom, frame);
        let (mut origin, request_origin) = crate::engine::load_origin(
            dom,
            load.document,
            token.map(|token| token.to_string()),
            Some(&document),
            &dom::LoadInitiator::Element(load.element),
        );
        origin.referrer = dom.read(|cx| {
            let document = cx.node_by_id(load.document)?;
            crate::fetch::document_referrer_url(cx, document)
        });
        origin.referrer_policy = load.referrer_policy;
        origin.upgrade_if_insecure = load.upgrade_if_insecure;
        self.local_root_data_mut(root)?
            .load_sink
            .as_mut()?
            .create_media_player(frame, load, request_origin.as_deref(), &origin)
    }

    /// The scripts queued to fetch for local root `root`'s frames'
    /// documents, sent through `root`'s load sink; those of the other
    /// local roots' stay queued.
    pub fn send_script_fetches(&mut self, dom: &mut Dom, root: FrameId) {
        let Some(mut sink) = self
            .local_root_data_mut(root)
            .and_then(|data| data.load_sink.take())
        else {
            return;
        };
        let shown = self.shown_documents(dom, root);
        let frame_of = |document| {
            shown
                .iter()
                .find(|&&(shown, _, in_root, _)| shown == document && in_root)
                .and_then(|&(_, frame, _, token)| Some((self.get(frame)?, token)))
        };
        crate::send_script_fetches_for(
            dom,
            sink.as_mut(),
            |document| frame_of(document).is_some(),
            &|document| {
                let (frame, token) = frame_of(document)?;
                Some((
                    frame.id,
                    token.map(|token| token.to_string()),
                    Some(frame.document.clone()),
                ))
            },
        );
        if let Some(data) = self.local_root_data_mut(root) {
            data.load_sink = Some(sink);
        }
    }

    /// The sheets of the `<link>`s of local root `root`'s frames not asked
    /// for yet, asked for now through `root`'s load sink, matched against
    /// `root`'s layout, `layout`.
    pub fn send_sheet_fetches(
        &mut self,
        dom: &mut Dom,
        mut layout: Option<&mut dyn crate::FrameLayout>,
        root: FrameId,
    ) {
        let Some(mut sink) = self
            .local_root_data_mut(root)
            .and_then(|data| data.load_sink.take())
        else {
            return;
        };
        let documents: Vec<(FrameId, Option<DevToolsFrameToken>, NodeRoot)> = self
            .iter_in(dom, root)
            .map(|frame| {
                (
                    frame.id,
                    self.devtools_token(dom, frame.id),
                    frame.document.clone(),
                )
            })
            .collect();
        for (frame, token, document) in documents {
            crate::send_sheet_fetches(
                dom,
                layout.as_deref_mut(),
                sink.as_mut(),
                frame,
                token,
                &document,
            );
        }
        if let Some(data) = self.local_root_data_mut(root) {
            data.load_sink = Some(sink);
        }
    }

    /// The frame whose active document is `document`.
    pub fn of_document(&self, dom: &Dom, document: NodeId) -> Option<&LocalFrame<E>> {
        let frame = dom.read(|cx| crate::frame_tree::of_document_id(cx, document))?;
        self.get(frame)
    }

    pub fn of_document_mut(&mut self, dom: &Dom, document: NodeId) -> Option<&mut LocalFrame<E>> {
        let frame = dom.read(|cx| crate::frame_tree::of_document_id(cx, document))?;
        self.get_mut(frame)
    }

    /// `frame`'s realm and document are these now (a new one's, or one it
    /// navigated to): keeps its existing navigation, and its modules if the
    /// realm stayed (the initial `about:blank`'s window reused).
    pub fn set(&mut self, mut frame: LocalFrame<E>) -> Option<E::Frame> {
        self.clear_fullscreen_for_frame(frame.id);
        self.clear_storage_access_for_frame(frame.id);
        self.clear_permission_queries_for_frame(frame.id);
        self.clear_clipboard_requests_for_frame(frame.id);
        match self.frames.get_mut(&frame.id) {
            Some(old) => {
                frame.navigation = old.navigation.take();
                Some(std::mem::replace(old, frame).engine)
            }
            None => {
                self.frames.insert(frame.id, frame);
                None
            }
        }
    }

    /// The records of `gone` taken out, of this process's frames (which
    /// are given back, for their realms) and of the proxies: the frames
    /// the DOM took out of its tree below local root `root`
    /// (`Cx::detach_frame`'s list). `root`'s client hears of those of
    /// `direct`, the ones that were children of the frame whose document
    /// went, by what the browser knows each by (read before the DOM took
    /// them out): the browser takes what is below each with it.
    pub fn take_gone(
        &mut self,
        root: FrameId,
        direct: &[(FrameId, FrameToken)],
        gone: &[FrameId],
    ) -> Vec<LocalFrame<E>> {
        let removed = self.remove_ids(gone);
        let removed_remotes: Vec<RemoteFrame> = in_order(gone)
            .into_iter()
            .filter_map(|id| self.remote_frames.remove(&id))
            .collect();
        let Some(data) = self.local_root_data_mut(root) else {
            return removed;
        };
        if !removed.is_empty() || !removed_remotes.is_empty() {
            data.changed = true;
        }
        if let Some(client) = &mut data.client {
            for (_, token) in direct {
                client.frame_detached(*token);
            }
        }
        removed
    }

    /// Removes local root `root` and every frame (and proxy) that goes
    /// with it, returning its `LocalRootData` and all removed local frames:
    /// before the DOM takes its frame out of the tree, which says which.
    pub fn remove_local_root(
        &mut self,
        dom: &Dom,
        root: FrameId,
    ) -> Option<(LocalRootData<E>, Vec<LocalFrame<E>>)> {
        let data = self.local_roots.remove(&root)?;
        let gone = dom.read(|cx| crate::frame_tree::with_below(cx, root));
        let removed = self.remove_ids(&gone);
        self.remote_frames.retain(|id, _| !gone.contains(id));
        Some((data, removed))
    }

    /// The records of `gone` taken out: the frames the DOM took out of its
    /// tree (`Cx::detach_frame`'s list).
    fn remove_ids(&mut self, gone: &[FrameId]) -> Vec<LocalFrame<E>> {
        for &id in gone {
            self.clear_fullscreen_for_frame(id);
            self.clear_storage_access_for_frame(id);
            self.clear_permission_queries_for_frame(id);
            self.clear_clipboard_requests_for_frame(id);
        }
        in_order(gone)
            .into_iter()
            .filter_map(|id| self.frames.remove(&id))
            .collect()
    }
}

/// `frames` in the order they were made (their numbers'): the order
/// their records are taken out in, whatever order the tree gave them in.
fn in_order(frames: &[FrameId]) -> Vec<FrameId> {
    let mut frames = frames.to_vec();
    frames.sort_unstable();
    frames
}

impl<E: FrameEngine> LocalFrame<E> {
    pub fn new(id: FrameId, engine: E::Frame, document: NodeRoot, initial: bool) -> Self {
        Self {
            id,
            engine,
            document,
            initial,
            loader: None,
            opened: Vec::new(),
            navigation: None,
            told_title: String::new(),
            title_version: 0,
        }
    }
}
