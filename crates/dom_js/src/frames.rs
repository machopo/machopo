//! The engine's pages, local roots, and browsing contexts (Blink's
//! `blink::Page`, `WebFrameWidgetImpl` / local root `LocalFrame`, and child
//! `LocalFrame`s, each with its `LocalWindowProxy`'s context): each local root
//! owns a subtree of frames (itself plus a child frame for each connected
//! `<iframe>`), its own `EventHandler`, `LoadSink`, `FrameClient`,
//! `StorageHost`, `InputMonitor`, and V8 inspector `context_group`.

use std::collections::BTreeMap;

use base::SequenceNumber;
use dom::{Dom, NodeId, NodeRoot, Window};
use dom_api::{
    ChildNavigation, DevToolsFrameToken, FrameId, FrameReplicationState, FrameRequest, FrameToken,
    LocalFrameToken, PageId, RemoteFrameInfo, RemoteFrameInit, RemoteFrameToken,
};
use elise::Persistent;

use crate::frame_tree;
use crate::state::Scope;
use crate::window::create_window_realm;

/// Local-root / widget-level state (Blink's `WebFrameWidgetImpl` + local root
/// `LocalFrameView`).
pub(crate) struct LocalRootData {
    pub(crate) id: FrameId,
    /// The proxy of this subframe local root's parent in this renderer
    /// (`None` for a main-frame local root), as the browser told: its
    /// frame goes below that one's as its first document commits.
    pub(crate) remote_parent: Option<RemoteFrameToken>,
    /// Initial replicated state delivered with `CreateLocalRoot`.
    pub(crate) replication: FrameReplicationState,
    /// This frame's proxy in this renderer, which the local root takes the
    /// place of as its first document commits (taken then).
    pub(crate) replaces: Option<RemoteFrameToken>,
    /// The frame that opened this one's browsing context, as the browser
    /// told before its first document committed (taken then: the window's
    /// `opener` has it from there on).
    pub(crate) opener: Option<FrameToken>,
    /// Script opened its page, as the browser told before its first
    /// document committed: that document's window is one script may close.
    pub(crate) opened_by_script: bool,
    pub(crate) context_group: i32,
    /// This local root's mouse/hover/pointer state (reset on local-root commit).
    pub(crate) event_handler: dom_api::EventHandler,
    /// Snapshot of this local root's documents during a rendering update.
    pub(crate) rendering_documents: Option<Vec<NodeId>>,
    /// Queued host requests when no `LoadSink` is installed.
    pub(crate) requests: Vec<FrameRequest>,
    /// What sends the loads script asks for in this local root's subtree.
    pub(crate) load_sink: Option<Box<dyn dom_api::LoadSink>>,
    /// What is told of this local root's child frames and navigations.
    pub(crate) client: Option<Box<dyn dom_api::FrameClient>>,
    /// What opens `localStorage` / `sessionStorage` for this local root.
    pub(crate) storage_host: Option<Box<dyn dom_api::StorageHost>>,
    /// What answers `isInputPending()` for this local root.
    pub(crate) input_monitor: Option<Box<dyn dom_api::InputMonitor>>,
    /// Whether a child frame in this local root was created or detached since
    /// last asked (`EngineLocalRoot::take_frames_changed`).
    pub(crate) changed: bool,
}

/// What the engine keeps for a frame of this process, by the number the
/// DOM gave it: its realm, with that realm's document, and what its host
/// hangs on it. Where it is among the others is the DOM's (`frame_tree`).
pub(crate) struct Frame {
    pub(crate) id: FrameId,
    pub(crate) context: v8::Global<v8::Context>,
    /// Its realm's window's document: what the DOM's frame shows, but for
    /// the moments a frame is between two (as one is committed, or taken
    /// away), when the engine still needs the one its realm is of.
    pub(crate) document: NodeRoot,
    /// Its document is the initial `about:blank` it was made with.
    pub(crate) initial: bool,
    /// Its realm's modules, from its first module script (`modules`).
    pub(crate) modules: Option<Box<crate::modules::RealmModules>>,
    /// Its document's loading, the host's to start (`set_document_loader`):
    /// a new document's frame starts with none.
    pub(crate) loader: Option<Box<dom_api::DocumentLoader>>,
    /// Its navigation on its way, booked as it was asked for, till the
    /// host takes it (`ScriptEngine::take_navigation`, `take_commit_here`):
    /// the frame's, so a new document keeps it (the browser's commit of
    /// another one may come before it).
    pub(crate) navigation: Option<Pending>,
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
pub(crate) enum Pending {
    Sent(dom_api::NavigationRequest),
    Here(url::Url),
}

/// `frame`'s navigation on its way taken, if `pick` picks it: a child
/// frame's no longer delays its parent's `load`.
pub(crate) fn take_pending(
    state: &mut crate::state::State,
    frame: FrameId,
    pick: impl FnOnce(&Pending) -> bool,
) -> Option<Pending> {
    let child = state
        .dom
        .read(|cx| frame_tree::local_parent(cx, frame).is_some());
    let found = state.frames.get_mut(frame)?;
    let pending = found.navigation.take_if(|pending| pick(pending))?;
    if child {
        let document = found.document.clone();
        state
            .dom
            .mutate(|cx| cx.set_frame_navigating(document.get(cx.gc), false));
    }
    Some(pending)
}

/// What the engine keeps for a frame hosted in another renderer process
/// (Blink's `blink::RemoteFrame`), by the number the DOM gave it: what its
/// host draws for it. What the browser knows it by and told of it, its
/// window, and where it is among the others are the DOM's (`frame_tree`).
pub(crate) struct RemoteFrame {
    /// The number the DOM gave its frame.
    pub(crate) id: FrameId,
    pub(crate) surface_id: Option<dom_api::SurfaceId>,
    pub(crate) crashed: bool,
}

/// The engine's records of the DOM's frames, each table by the frame's
/// number (so in the order the frames were made): a frame of this process
/// with a realm, a proxy, and what a local root's host hangs on it.
pub(crate) struct Frames {
    frames: BTreeMap<FrameId, Frame>,
    remote_frames: BTreeMap<FrameId, RemoteFrame>,
    local_roots: BTreeMap<FrameId, LocalRootData>,
    context_groups: SequenceNumber<i32>,
    /// The opaque origins made, numbered.
    opaque: u64,
}

impl Frames {
    pub(crate) fn new() -> Self {
        Self {
            frames: BTreeMap::new(),
            remote_frames: BTreeMap::new(),
            local_roots: BTreeMap::new(),
            context_groups: SequenceNumber::starting_at(1),
            opaque: 0,
        }
    }

    /// The documents of the main frames here of `pages`, in that order.
    pub(crate) fn main_documents_of(&self, dom: &Dom, pages: &[PageId]) -> Vec<NodeRoot> {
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
    pub(crate) fn close_page(&mut self, dom: &mut Dom, page: PageId) {
        let of_page: Vec<FrameId> = dom.read(|cx| {
            self.remote_frames
                .keys()
                .copied()
                .filter(|&id| frame_tree::page(cx, id) == Some(page))
                .collect()
        });
        for id in of_page {
            // Gone already, if it was below one that went before it.
            let _ = self.detach_remote_id(dom, id);
        }
    }

    /// Proxy `token` taken out, its frame out of the DOM's tree: the
    /// proxies below it go with it (`Cx::detach_frame`'s list).
    pub(crate) fn detach_remote(
        &mut self,
        dom: &mut Dom,
        token: RemoteFrameToken,
    ) -> Option<RemoteFrame> {
        let id = self.remote(dom, token)?;
        self.detach_remote_id(dom, id)
    }

    fn detach_remote_id(&mut self, dom: &mut Dom, id: FrameId) -> Option<RemoteFrame> {
        let removed = self.remote_frames.remove(&id)?;
        let gone = dom.mutate(|cx| {
            frame_tree::remote_window(cx, id)
                .map(|window| cx.detach_remote_window(window))
                .unwrap_or_default()
        });
        self.remotes_gone(&gone);
        Some(removed)
    }

    /// The proxies among `gone` taken out: frames the DOM took out of its
    /// tree, by their numbers.
    pub(crate) fn remotes_gone(&mut self, gone: &[u64]) {
        self.remote_frames.retain(|id, _| !gone.contains(&id.0));
    }

    /// The records of a new local root, `id` its frame's number (the
    /// DOM's: `new_root_frame`).
    pub(crate) fn create_local_root(&mut self, id: FrameId) -> FrameId {
        let context_group = self.context_groups.get_next();
        self.local_roots.insert(
            id,
            LocalRootData {
                id,
                remote_parent: None,
                replaces: None,
                opener: None,
                opened_by_script: false,
                replication: FrameReplicationState::default(),
                context_group,
                event_handler: dom_api::EventHandler::default(),
                rendering_documents: None,
                requests: Vec::new(),
                load_sink: None,
                client: None,
                storage_host: None,
                input_monitor: None,
                changed: false,
            },
        );
        id
    }

    /// A proxy `remote` joins the engine's.
    pub(crate) fn push_remote(&mut self, remote: RemoteFrame) {
        self.remote_frames.insert(remote.id, remote);
    }

    /// What the browser told of local root `root` as it made it. A main
    /// frame is its page's from now, unless it takes a proxy's place
    /// (`replaces`): then as its first document commits, the proxy the
    /// page's main frame until then (Blink's provisional frame).
    pub(crate) fn configure_local_root(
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
                    frame_tree::set_main_frame(cx, root);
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
    pub(crate) fn is_main_frame(&self, dom: &Dom, frame: FrameId) -> bool {
        let replaces = self
            .local_root_data(frame)
            .and_then(|data| data.replaces)
            .and_then(|replaces| self.remote(dom, replaces));
        dom.read(|cx| {
            frame_tree::is_main_frame(cx, frame)
                || replaces.is_some_and(|replaces| frame_tree::is_main_frame(cx, replaces))
        })
    }

    /// The proxy `init` tells of again, if there is one already: what the
    /// browser says of it now (its place in the tree stays what it was
    /// made with). Its window, for its name.
    fn update_remote_frame(
        &mut self,
        dom: &mut Dom,
        init: &RemoteFrameInit,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let id = self.remote(dom, init.token)?;
        self.remote_frames.get_mut(&id)?.crashed = false;
        dom.mutate(|cx| {
            frame_tree::set_tokens(cx, id, init.token.0, init.devtools_token);
            frame_tree::set_replicated_sandbox(cx, id, init.replication.sandbox);
            if init.is_main_frame {
                frame_tree::set_main_frame(cx, id);
            }
        });
        self.remote_window(dom, init.token)
    }

    /// The proxy the browser knows by `token`: its frame's number.
    pub(crate) fn remote(&self, dom: &Dom, token: RemoteFrameToken) -> Option<FrameId> {
        dom.read(|cx| frame_tree::remote_of_token(cx, token))
    }

    /// Proxy `token`'s window.
    pub(crate) fn remote_window(
        &self,
        dom: &Dom,
        token: RemoteFrameToken,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let id = self.remote(dom, token)?;
        dom.read(|cx| {
            frame_tree::remote_window(cx, id).map(|window| Persistent::new(cx.gc, window))
        })
    }

    /// The windows of the proxies.
    pub(crate) fn remote_windows(&self, dom: &Dom) -> Vec<Persistent<dom::RemoteWindow>> {
        dom.read(|cx| {
            self.remote_frames
                .keys()
                .filter_map(|&id| frame_tree::remote_window(cx, id))
                .map(|window| Persistent::new(cx.gc, window))
                .collect()
        })
    }

    /// The proxy of `owner` (an `<iframe>`), if its document is in another
    /// process: what the browser knows it by.
    pub(crate) fn remote_of_owner(&self, dom: &Dom, owner: NodeId) -> Option<RemoteFrameToken> {
        dom.read(|cx| {
            let id = frame_tree::remote_of_owner(cx, cx.node_by_id(owner)?)?;
            frame_tree::remote_token(cx, id)
        })
    }

    /// The proxy of `owner`'s token, with the local root that embeds it.
    pub(crate) fn remote_child_of_owner(
        &self,
        dom: &Dom,
        owner: NodeId,
    ) -> Option<(RemoteFrameToken, FrameId)> {
        dom.read(|cx| {
            let id = frame_tree::remote_of_owner(cx, cx.node_by_id(owner)?)?;
            Some((
                frame_tree::remote_token(cx, id)?,
                frame_tree::embedding_local_root(cx, id)?,
            ))
        })
    }

    /// A snapshot of proxy `token`: what the browser told of it, and where
    /// the DOM's tree has it.
    pub(crate) fn remote_info(
        &self,
        dom: &Dom,
        token: RemoteFrameToken,
    ) -> Option<RemoteFrameInfo> {
        let id = self.remote(dom, token)?;
        let remote = self.remote_frames.get(&id)?;
        dom.read(|cx| {
            let frame = cx.frame(id.0)?;
            Some(RemoteFrameInfo {
                token,
                devtools_token: frame_tree::devtools_token(cx, id)?,
                page: frame_tree::page(cx, id)?,
                parent: cx
                    .frame_parent(frame)
                    .and_then(|parent| frame_tree::frame_token(cx, FrameId(cx.frame_id(parent)))),
                owner: cx.frame_owner_element(frame).map(|owner| cx.node_id(owner)),
                is_main_frame: cx.frame_is_main_frame(frame),
                surface_id: remote.surface_id,
                crashed: remote.crashed,
            })
        })
    }

    /// The proxy with frame number `id` taken out.
    pub(crate) fn remove_remote_id(&mut self, id: FrameId) -> Option<RemoteFrame> {
        self.remote_frames.remove(&id)
    }

    /// What the browser tells of proxy `token` now. Its window, for its
    /// name and origin.
    pub(crate) fn update_replication_state(
        &mut self,
        dom: &mut Dom,
        token: RemoteFrameToken,
        replication: &FrameReplicationState,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let id = self.remote(dom, token)?;
        self.remote_frames.get_mut(&id)?.crashed = false;
        dom.mutate(|cx| frame_tree::set_replicated_sandbox(cx, id, replication.sandbox));
        self.remote_window(dom, token)
    }

    pub(crate) fn mark_remote_crashed(&mut self, dom: &Dom, token: RemoteFrameToken) -> bool {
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

    pub(crate) fn set_remote_surface(
        &mut self,
        dom: &Dom,
        token: RemoteFrameToken,
        surface_id: Option<dom_api::SurfaceId>,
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
    pub(crate) fn remote_frames_of_local_root(
        &self,
        dom: &Dom,
        root: FrameId,
    ) -> Vec<dom_api::RemoteFrameAttachment> {
        dom.read(|cx| {
            self.remote_frames
                .values()
                .filter(|rf| frame_tree::embedding_local_root(cx, rf.id) == Some(root))
                .filter_map(|rf| {
                    Some(dom_api::RemoteFrameAttachment {
                        token: frame_tree::remote_token(cx, rf.id)?,
                        owner: cx.node_id(frame_tree::owner(cx, rf.id)?),
                        surface_id: rf.surface_id,
                        crashed: rf.crashed,
                    })
                })
                .collect()
        })
    }

    pub(crate) fn has_local_root(&self, root: FrameId) -> bool {
        self.local_roots.contains_key(&root)
    }

    pub(crate) fn first_local_root(&self) -> Option<FrameId> {
        self.local_roots.keys().next().copied()
    }

    pub(crate) fn local_root_ids(&self) -> Vec<FrameId> {
        self.local_roots.keys().copied().collect()
    }

    pub(crate) fn local_roots_of_page(&self, dom: &Dom, page: PageId) -> Vec<FrameId> {
        dom.read(|cx| {
            self.local_roots
                .values()
                .filter(|r| frame_tree::page(cx, r.id) == Some(page))
                .map(|r| r.id)
                .collect()
        })
    }

    pub(crate) fn local_root_data(&self, root: FrameId) -> Option<&LocalRootData> {
        self.local_roots.get(&root)
    }

    pub(crate) fn local_root_data_mut(&mut self, root: FrameId) -> Option<&mut LocalRootData> {
        self.local_roots.get_mut(&root)
    }

    pub(crate) fn root_of_context_group(&self, group: i32) -> Option<FrameId> {
        self.local_roots
            .values()
            .find(|r| r.context_group == group)
            .map(|r| r.id)
    }

    /// The local root `frame` is of (itself, for one): the DOM's tree's.
    pub(crate) fn local_root_of(&self, dom: &Dom, frame: FrameId) -> Option<FrameId> {
        dom.read(|cx| frame_tree::local_root(cx, frame))
    }

    /// The page `frame` is of: the DOM's tree's.
    pub(crate) fn page_of(&self, dom: &Dom, frame: FrameId) -> Option<PageId> {
        dom.read(|cx| frame_tree::page(cx, frame))
    }

    pub(crate) fn context_group_of(&self, dom: &Dom, frame: FrameId) -> Option<i32> {
        let root = self.local_root_of(dom, frame)?;
        self.local_root_data(root).map(|data| data.context_group)
    }

    /// All frames' numbers across every local root, in creation order.
    pub(crate) fn ids(&self) -> Vec<FrameId> {
        self.frames.keys().copied().collect()
    }

    /// The frames belonging to local root `root`, in creation order (`root` first).
    pub(crate) fn ids_in(&self, dom: &Dom, root: FrameId) -> Vec<FrameId> {
        dom.read(|cx| frame_tree::frames_in(cx, root))
            .into_iter()
            .filter(|&frame| self.get(frame).is_some())
            .collect()
    }

    pub(crate) fn get(&self, id: FrameId) -> Option<&Frame> {
        self.frames.get(&id)
    }

    pub(crate) fn get_mut(&mut self, id: FrameId) -> Option<&mut Frame> {
        self.frames.get_mut(&id)
    }

    /// Local root `root`'s document's title told to its frame client, if it
    /// changed (`dom_api::document_loader::tell_title`, or directly on the
    /// initial `about:blank` document before any `DocumentLoader` exists).
    pub(crate) fn tell_title(&mut self, root: FrameId, dom: &Dom) {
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
            dom_api::document_loader::tell_title(dom, loader, client);
            return;
        }
        let version = dom.read(|cx| cx.tree_version());
        if version == frame.title_version {
            return;
        }
        frame.title_version = version;
        let document = &frame.document;
        let title =
            dom.read(|cx| dom_api::document_title(&dom_api::ApiCx::new(cx), document.get(cx.gc)));
        if frame.told_title != title {
            client.title_changed(&title);
            frame.told_title = title;
        }
    }

    /// The IPC token of frame `id` (local root or child frame).
    pub(crate) fn token(&self, dom: &Dom, id: FrameId) -> Option<LocalFrameToken> {
        dom.read(|cx| frame_tree::token(cx, id))
    }

    /// The stable DevTools token of frame `id` (local root or child frame).
    pub(crate) fn devtools_token(&self, dom: &Dom, id: FrameId) -> Option<DevToolsFrameToken> {
        dom.read(|cx| frame_tree::devtools_token(cx, id))
    }

    /// Child frame `id` has its new document `document`: its local root's
    /// client hears of it (`FrameClient::child_document_created`).
    pub(crate) fn tell_document_created(&mut self, dom: &Dom, id: FrameId, document: NodeId) {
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
    pub(crate) fn of_token(&self, dom: &Dom, token: LocalFrameToken) -> Option<FrameId> {
        dom.read(|cx| frame_tree::of_token(cx, token))
    }

    /// The active document of the local frame with `token` inside local root
    /// `root`, if it exists in that local root's subtree.
    pub(crate) fn document_of_token_in(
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
    pub(crate) fn remote_owner_of_token_in(
        &self,
        dom: &Dom,
        root: FrameId,
        token: RemoteFrameToken,
    ) -> Option<NodeRoot> {
        let remote = self.remote(dom, token)?;
        dom.read(|cx| {
            (frame_tree::embedding_local_root(cx, remote) == Some(root))
                .then(|| frame_tree::owner(cx, remote).map(|owner| cx.root(owner)))?
        })
    }

    /// All frames across all local roots, in creation order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Frame> {
        self.frames.values()
    }

    /// The frames belonging to local root `root`, in creation order.
    pub(crate) fn iter_in(&self, dom: &Dom, root: FrameId) -> impl Iterator<Item = &Frame> {
        self.ids_in(dom, root)
            .into_iter()
            .filter_map(|frame| self.get(frame))
    }

    /// The document each frame here shows, with the frame, whether it is
    /// of local root `root`, and what DevTools knows the frame by: for a
    /// caller that cannot read the DOM as it asks (it has lent it).
    pub(crate) fn shown_documents(
        &self,
        dom: &Dom,
        root: FrameId,
    ) -> Vec<(NodeId, FrameId, bool, Option<DevToolsFrameToken>)> {
        dom.read(|cx| {
            self.frames
                .values()
                .filter_map(|frame| {
                    let document = frame_tree::document(cx, frame.id)?;
                    let in_root = frame_tree::local_root(cx, frame.id) == Some(root);
                    let token = frame_tree::devtools_token(cx, frame.id);
                    Some((cx.node_id(document), frame.id, in_root, token))
                })
                .collect()
        })
    }

    /// The frame whose active document is `document`.
    pub(crate) fn of_document(&self, dom: &Dom, document: NodeId) -> Option<&Frame> {
        let frame = dom.read(|cx| frame_tree::of_document_id(cx, document))?;
        self.get(frame)
    }

    pub(crate) fn of_document_mut(&mut self, dom: &Dom, document: NodeId) -> Option<&mut Frame> {
        let frame = dom.read(|cx| frame_tree::of_document_id(cx, document))?;
        self.get_mut(frame)
    }

    /// `frame`'s realm and document are these now (a new one's, or one it
    /// navigated to): keeps its existing navigation, and its modules if the
    /// realm stayed (the initial `about:blank`'s window reused).
    pub(crate) fn set(&mut self, mut frame: Frame) {
        match self.frames.get_mut(&frame.id) {
            Some(old) => {
                frame.navigation = old.navigation.take();
                if old.context == frame.context {
                    frame.modules = old.modules.take();
                }
                *old = frame;
            }
            None => {
                self.frames.insert(frame.id, frame);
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
    pub(crate) fn take_gone(
        &mut self,
        root: FrameId,
        direct: &[(FrameId, FrameToken)],
        gone: &[FrameId],
    ) -> Vec<Frame> {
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
    pub(crate) fn remove_local_root(
        &mut self,
        dom: &Dom,
        root: FrameId,
    ) -> Option<(LocalRootData, Vec<Frame>)> {
        let data = self.local_roots.remove(&root)?;
        let gone = dom.read(|cx| frame_tree::with_below(cx, root));
        let removed = self.remove_ids(&gone);
        self.remote_frames.retain(|id, _| !gone.contains(id));
        Some((data, removed))
    }

    /// The records of `gone` taken out: the frames the DOM took out of its
    /// tree (`Cx::detach_frame`'s list).
    fn remove_ids(&mut self, gone: &[FrameId]) -> Vec<Frame> {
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

impl Frame {
    pub(crate) fn new(
        id: FrameId,
        context: v8::Global<v8::Context>,
        document: NodeRoot,
        initial: bool,
    ) -> Self {
        Self {
            id,
            context,
            document,
            initial,
            modules: None,
            loader: None,
            navigation: None,
            told_title: String::new(),
            title_version: 0,
        }
    }
}

/// The document of `context`'s window, with its id.
pub(crate) fn window_document(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
) -> (NodeRoot, NodeId) {
    let global = context.global(scope.scope());
    let (state, mut no_gc) = scope.state();
    state.dom.read(|cx| {
        let window = no_gc
            .unwrap::<Window>(cx.gc, global)
            .expect("a realm's window");
        let document = cx.window_document(window);
        (cx.root(document), cx.node_id(document))
    })
}

/// The local root owning the currently entered V8 context, if any.
fn current_local_root(scope: &mut Scope<'_, '_, '_>) -> Option<FrameId> {
    let global = {
        let s = scope.scope();
        s.get_current_context().global(s)
    };
    let (state, mut no_gc) = scope.state();
    let doc = state.dom.read(|cx| {
        no_gc
            .unwrap::<Window>(cx.gc, global)
            .map(|window| cx.node_id(cx.window_document(window)))
    })?;
    state
        .frames
        .of_document(&state.dom, doc)
        .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id))
}

/// HTML's "create a new child navigable" for `owner`: a realm whose global
/// is a window of a new HTML document at `about:blank`, its time origin
/// now, the child of the frame showing `owner`'s document; the host told.
/// None if no frame shows that document.
pub(crate) fn create_child(scope: &mut Scope<'_, '_, '_>, owner: &NodeRoot) -> Option<NodeRoot> {
    let (parent, local_root, context_group) = {
        let (state, _) = scope.state();
        let document = state
            .dom
            .read(|cx| cx.node_id(cx.document_of(owner.get(cx.gc))));
        let parent = state.frames.of_document(&state.dom, document)?.id;
        let local_root = state.frames.local_root_of(&state.dom, parent)?;
        let context_group = state.frames.local_root_data(local_root)?.context_group;
        (parent, local_root, context_group)
    };
    // Script on the stack made it, not the parser (Blink's
    // `is_created_by_script`), before any of its own realm's.
    let created_by_script = v8::StackTrace::current_stack_trace(scope.scope(), 1)
        .is_some_and(|stack| stack.get_frame_count() > 0);
    // Its initial `about:blank`'s realm has its creator's capability.
    let cross_origin_isolated = {
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            dom_api::document_cross_origin_isolated(cx, cx.document_of(owner.get(cx.gc)))
        })
    };
    let context = create_window_realm(scope.scope(), "about:blank", None, cross_origin_isolated);
    // Sandboxed by its iframe's flags and its parent's document's, its
    // initial `about:blank` too (the browser adds the parent's to what it
    // is told: the iframe's alone).
    let (own_sandbox, sandbox) = {
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            let owner = owner.get(cx.gc);
            let own = dom_api::iframe_sandbox(cx, owner);
            (
                own,
                own | dom_api::document_sandbox(cx, cx.document_of(owner)),
            )
        })
    };
    let opaque = sandbox.contains(dom_api::SandboxFlags::ORIGIN);
    let parent_has_domain = !opaque && {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.has_document_domain(cx.document_of(owner.get(cx.gc))))
    };
    // Its initial `about:blank`'s origin, its parent's; a new opaque one
    // sandboxed so. If the parent has set `document.domain`, keep V8's default
    // unique token so cross-realm checks go through `same_origin_domain`.
    if opaque {
        set_origin_token(scope, context, None);
    } else if parent_has_domain {
        context.use_default_security_token();
    } else {
        let parent_context = {
            let (state, _) = scope.state();
            state.frames.get(parent).map(|frame| frame.context.clone())
        };
        if let Some(parent_context) = parent_context {
            let token =
                v8::Local::new(scope.scope(), parent_context).get_security_token(scope.scope());
            context.set_security_token(token);
        }
    }
    let global = v8::Global::new(scope.scope(), context);
    let (document, document_id) = window_document(scope, context);
    // Its frame, the last child of its iframe's document's: its number is
    // what its records here go by.
    let id = new_child_frame(scope, owner);
    let token = dom_api::new_frame_token();
    let devtools_token = DevToolsFrameToken(token.0);
    // The browser's frame tree and DevTools have it at once, before its
    // realm (Blink's `LocalFrame` constructor tells `frameAttached`
    // before the frame's context is made), with the stack of the script
    // that made it if DevTools wants it (taken now, as Blink's
    // `FrameAttachedToParent` takes its own).
    let stack = scope
        .state()
        .0
        .dom
        .frame_stacks_wanted()
        .then(|| crate::state::capture_stack(scope))
        .flatten();
    {
        let (state, _) = scope.state_mut();
        // Its name, its iframe's now (HTML gives the attribute to the
        // navigable as it is made alone).
        let name = state.dom.read(|cx| {
            cx.attribute_value_by_id(owner.get(cx.gc), dom::names::local::NAME)
                .map(|name| name.borrow().to_string())
                .unwrap_or_default()
        });
        let parent_token = state.frames.token(&state.dom, parent);
        let parent_devtools = state.frames.devtools_token(&state.dom, parent);
        if let (Some(parent_token), Some(parent_devtools)) = (parent_token, parent_devtools)
            && let Some(client) = state
                .frames
                .local_root_data_mut(local_root)
                .and_then(|data| data.client.as_mut())
        {
            client.child_frame_created(
                &dom_api::ChildFrameMade {
                    parent: parent_token,
                    parent_devtools,
                    frame: token,
                    name: &name,
                    created_by_script,
                    stack: stack.as_deref(),
                    sandbox: own_sandbox,
                },
                &state.dom,
            );
        }
    }
    // The inspector hears of it, of its parent's origin, in its local root's
    // context group.
    let parent_document = {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.root(cx.document_of(owner.get(cx.gc))))
    };
    crate::devtools::realm_created(
        scope,
        context,
        context_group,
        false,
        Some(devtools_token),
        &parent_document,
    );
    let (state, _) = scope.state_mut();
    // Its page (whose focus and visibility are its window's) is its
    // parent's.
    state.dom.mutate(|cx| {
        let doc = document.get(cx.gc);
        let window = cx.window_of(doc).expect("a realm's window");
        let parent_doc = cx.document_of(owner.get(cx.gc));
        cx.set_initial_about_blank(doc);
        if !opaque {
            cx.set_origin_source(doc, parent_doc);
        }
        dom_api::set_document_sandbox(cx, doc, sandbox);
        cx.set_document_origin_agent_cluster(
            doc,
            opaque || cx.document_origin_agent_cluster(parent_doc),
        );
        // Its browsing context's name: its iframe's `name` attribute as made.
        let name = cx
            .attribute_value_by_id(owner.get(cx.gc), dom::names::local::NAME)
            .map(|name| name.borrow().to_string())
            .unwrap_or_default();
        cx.set_window_name(window, name);
    });
    state
        .dom
        .read(|cx| frame_tree::set_tokens(cx, id, token.0, devtools_token));
    state
        .frames
        .set(Frame::new(id, global, document.clone(), true));
    if let Some(data) = state.frames.local_root_data_mut(local_root) {
        data.changed = true;
    }
    // Its local root's layout is told at once for what script reads of it next.
    if let Some(mut layout) = state.layouts.lend_root(local_root) {
        let (parent_document, owner_id) = state.dom.read(|cx| {
            let owner = owner.get(cx.gc);
            (cx.node_id(cx.document_of(owner)), cx.node_id(owner))
        });
        layout.child_frame_created(id, parent_document, owner_id, document.clone(), document_id);
        state.layouts.restore_root(local_root, Some(layout));
    }
    Some(document)
}

/// Top-level documents of the pages related to `document`'s (those of its
/// browsing context group; Blink's `Page::RelatedPages`), its own page's
/// not among them, in the order the pages were made.
pub(crate) fn related_top_documents(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
) -> Vec<NodeRoot> {
    let (state, _) = scope.state();
    let related: Vec<PageId> = state.dom.read(|cx| {
        let Some(page) = cx.document_page(document.get(cx.gc)) else {
            return Vec::new();
        };
        // A closed page has no related pages.
        if cx.page(cx.page_id(page)).is_none() {
            return Vec::new();
        }
        cx.pages()
            .into_iter()
            .filter(|&other| {
                cx.page_group(other) == cx.page_group(page) && cx.page_id(other) != cx.page_id(page)
            })
            .map(|other| PageId(cx.page_id(other)))
            .collect()
    });
    state.frames.main_documents_of(&state.dom, &related)
}

/// The windows of the main frames that are proxies here
/// (`ScriptHost::related_remote_windows`): each renderer serves one
/// browsing instance, so every page it knows is related to any document's.
/// A document's own page's is among them, which a name finds in its tree
/// first.
pub(crate) fn related_remote_windows(
    scope: &mut Scope<'_, '_, '_>,
    _document: &NodeRoot,
) -> Vec<Persistent<dom::RemoteWindow>> {
    let (state, _) = scope.state();
    state.dom.read(|cx| {
        state
            .frames
            .remote_frames
            .values()
            .filter(|rf| frame_tree::is_main_frame(cx, rf.id))
            .filter_map(|rf| frame_tree::remote_window(cx, rf.id))
            .map(|window| Persistent::new(cx.gc, window))
            .collect()
    })
}

/// HTML's window open steps' new top-level traversable, which script of
/// `opener` (a document) asked for (`ScriptHost::open_window`): its local
/// root's host asks the browser (`FrameClient::create_new_window`), and a
/// window that opened in this renderer becomes a new `PageId` + local root
/// immediately, its initial `about:blank` of `opener`'s origin (opaque if
/// `opener`'s propagated sandbox says so), its opener `opener`'s window, and
/// its Browser-registered `initial_loader` attached to the document.
pub(crate) fn open_window(
    scope: &mut Scope<'_, '_, '_>,
    opener: &NodeRoot,
    asked: &dom_api::WindowOpen<'_>,
) -> dom_api::OpenedWindow {
    let (opener_frame, page) = {
        let (state, _) = scope.state_mut();
        let opener_id = state.dom.read(|cx| cx.node_id(opener.get(cx.gc)));
        let Some((frame, local_root)) = state
            .frames
            .of_document(&state.dom, opener_id)
            .and_then(|frame| Some((frame.id, state.frames.local_root_of(&state.dom, frame.id)?)))
        else {
            return dom_api::OpenedWindow::Blocked;
        };
        let Some(token) = state.frames.token(&state.dom, frame) else {
            return dom_api::OpenedWindow::Blocked;
        };
        let Some(client) = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        else {
            return dom_api::OpenedWindow::Blocked;
        };
        let made = client.create_new_window(&dom_api::NewWindowAsked {
            opener: token,
            url: asked.url,
            name: asked.name,
            user_gesture: asked.user_gesture,
            noopener: asked.noopener,
        });
        match made {
            dom_api::NewWindow::Blocked => return dom_api::OpenedWindow::Blocked,
            dom_api::NewWindow::Ignored => return dom_api::OpenedWindow::Ignored,
            dom_api::NewWindow::Opened(page) => (frame, page),
        }
    };
    let dom_api::OpenedPage {
        local_token,
        devtools_token,
        frame_client,
        load_sink,
        storage_host,
        initial_loader,
        focused,
        hidden,
    } = *page;
    let (root, context_group) = {
        let (state, _) = scope.state_mut();
        // Of its opener's browsing context group (Blink's
        // `Page::RelatedPages`).
        let opener_page = state.frames.page_of(&state.dom, opener_frame);
        let page_id = state.dom.mutate(|cx| {
            let related = opener_page.and_then(|page| cx.page(page.0));
            PageId(cx.page_id(cx.create_page(related, focused, hidden)))
        });
        let root = new_root_frame(&mut state.dom, page_id);
        state
            .dom
            .read(|cx| frame_tree::set_tokens(cx, root, local_token.0, devtools_token));
        let root = state.frames.create_local_root(root);
        let context_group = state
            .frames
            .local_root_data(root)
            .expect("local root just created")
            .context_group;
        if let Some(data) = state.frames.local_root_data_mut(root) {
            data.client = Some(frame_client);
            data.load_sink = Some(load_sink);
            data.storage_host = Some(storage_host);
        }
        (root, context_group)
    };
    // Its initial `about:blank`'s realm has its opener's capability.
    let cross_origin_isolated = {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| dom_api::document_cross_origin_isolated(cx, opener.get(cx.gc)))
    };
    let context = create_window_realm(scope.scope(), "about:blank", None, cross_origin_isolated);
    // Sandboxed as its opener's document is, if that lets its windows be
    // (the browser works out the same).
    let sandbox = {
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            let sandbox = dom_api::document_sandbox(cx, opener.get(cx.gc));
            if sandbox.contains(dom_api::SandboxFlags::PROPAGATES_TO_AUXILIARY_BROWSING_CONTEXTS) {
                sandbox
            } else {
                dom_api::SandboxFlags::NONE
            }
        })
    };
    // Its opener's document's origin; a new opaque one sandboxed so.
    if sandbox.contains(dom_api::SandboxFlags::ORIGIN) {
        set_origin_token(scope, context, None);
    } else {
        let opener_has_domain = {
            let (state, _) = scope.state();
            state
                .dom
                .read(|cx| cx.has_document_domain(opener.get(cx.gc)))
        };
        if opener_has_domain {
            context.use_default_security_token();
        } else {
            let opener_context = {
                let (state, _) = scope.state();
                state
                    .frames
                    .get(opener_frame)
                    .map(|frame| frame.context.clone())
            };
            if let Some(opener_context) = opener_context {
                let opener_context = v8::Local::new(scope.scope(), opener_context);
                context.set_security_token(opener_context.get_security_token(scope.scope()));
            }
        }
    }
    let global = v8::Global::new(scope.scope(), context);
    let (document, _) = window_document(scope, context);
    {
        let context_scope = &mut v8::ContextScope::new(scope.scope(), context);
        let mut inner = crate::state::scope(context_scope).expect("the engine's DOM");
        crate::devtools::realm_created(
            &mut inner,
            context,
            context_group,
            true,
            Some(devtools_token),
            &document,
        );
        if inner.state().0.web_tests {
            let global_obj = context.global(inner.scope());
            crate::engine::install_test_runner(inner.scope(), global_obj);
        }
    }
    let (state, _) = scope.state_mut();
    state.dom.mutate(|cx| {
        let doc = document.get(cx.gc);
        if let Some(shown) = cx.frame(root.0) {
            cx.set_frame_document(shown, doc);
        }
        let window = cx.window_of(doc).expect("a realm's window");
        cx.set_initial_about_blank(doc);
        let opener_doc = opener.get(cx.gc);
        cx.set_origin_source(doc, opener_doc);
        dom_api::set_document_sandbox(cx, doc, sandbox);
        cx.set_document_origin_agent_cluster(
            doc,
            sandbox.contains(dom_api::SandboxFlags::ORIGIN)
                || cx.document_origin_agent_cluster(opener_doc),
        );
        cx.set_window_opener(window, cx.window_of(opener.get(cx.gc)).map(Into::into));
        cx.set_window_name(window, asked.name.to_owned());
        cx.set_window_opened_by_script(window, true);
        if let Some(loader) = initial_loader {
            cx.set_document_loader(
                doc,
                dom::DocumentLoader {
                    loader,
                    navigation: None,
                },
            );
        }
    });
    state
        .frames
        .set(Frame::new(root, global, document.clone(), true));
    dom_api::OpenedWindow::Opened(document)
}

/// `owner`'s iframe's `sandbox` flags are `sandbox` now: the host told
/// of its local or remote frame, if it has one.
pub(crate) fn frame_policy_changed(
    scope: &mut Scope<'_, '_, '_>,
    owner: &NodeRoot,
    sandbox: dom_api::SandboxFlags,
) {
    let (state, _) = scope.state_mut();
    let (owner_id, document) = state.dom.read(|cx| {
        let owner = owner.get(cx.gc);
        (
            cx.node_id(owner),
            cx.content_document(owner)
                .map(|document| cx.node_id(document)),
        )
    });
    if let Some((id, local_root)) = document
        .and_then(|document| state.frames.of_document(&state.dom, document))
        .and_then(|frame| Some((frame.id, state.frames.local_root_of(&state.dom, frame.id)?)))
    {
        let Some(token) = state.frames.token(&state.dom, id) else {
            return;
        };
        if let Some(client) = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
        {
            client.frame_policy_changed(FrameToken::Local(token), sandbox);
        }
        return;
    }
    if let Some((remote_token, local_root)) =
        state.frames.remote_child_of_owner(&state.dom, owner_id)
        && let Some(client) = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
    {
        client.frame_policy_changed(FrameToken::Remote(remote_token), sandbox);
    }
}

pub(crate) fn navigate_child(
    scope: &mut Scope<'_, '_, '_>,
    owner: &NodeRoot,
    navigation: ChildNavigation,
) -> Option<url::Url> {
    let stack = scope
        .state()
        .0
        .dom
        .request_stacks_wanted()
        .then(|| crate::state::capture_stack(scope))
        .flatten();
    let (state, _) = scope.state_mut();
    let (owner_id, owner_doc_id, document, has_user_activation) = state.dom.read(|cx| {
        let owner = owner.get(cx.gc);
        let owner_document = cx.document_of(owner);
        (
            cx.node_id(owner),
            cx.node_id(owner_document),
            cx.content_document(owner)
                .map(|document| cx.node_id(document)),
            cx.window_of(owner_document)
                .is_some_and(|window| cx.has_transient_activation(window)),
        )
    });
    if let Some(frame) =
        document.and_then(|document| state.frames.of_document(&state.dom, document))
    {
        let (id, initial, frame_document) = (frame.id, frame.initial, frame.document.clone());
        let local_root = state.frames.local_root_of(&state.dom, id)?;
        let parent = state.dom.read(|cx| frame_tree::local_parent(cx, id));
        let here = state
            .dom
            .read(|cx| dom_api::child_navigation_here(cx, frame_document.get(cx.gc), &navigation));
        let token = state.frames.token(&state.dom, id);
        let asked = dom_api::ChildNavigationAsked {
            frame: token.map(FrameToken::Local),
            parent: parent.and_then(|parent| state.frames.token(&state.dom, parent)),
            owner,
            document: Some(&frame_document),
            initial,
            navigation: &navigation,
            here: here.is_some(),
            stack: stack.as_deref(),
            has_user_activation,
        };
        let begin_id = state
            .frames
            .local_root_data_mut(local_root)
            .and_then(|data| data.client.as_mut())
            .and_then(|client| client.navigate_child(&asked, &state.dom));
        if let Some(begin_id) = begin_id {
            let parent_document = parent
                .and_then(|parent| state.frames.get(parent))
                .map(|parent| parent.document.clone());
            let url = match &navigation {
                dom_api::ChildNavigation::Src(src) => src.as_str(),
                dom_api::ChildNavigation::Srcdoc(_) => "about:srcdoc",
                dom_api::ChildNavigation::AboutBlank => "about:blank",
            };
            let request = parent_document.map(|parent_document| {
                state.dom.mutate(|cx| {
                    cx.set_frame_navigating(frame_document.get(cx.gc), true);
                    dom_api::NavigationRequest::new(
                        cx,
                        begin_id,
                        Some(owner.get(cx.gc)),
                        parent_document.get(cx.gc),
                        Some(url),
                    )
                })
            });
            if let Some(found) = state.frames.get_mut(id) {
                found.navigation = request.map(Pending::Sent);
            }
            return None;
        }
        return match here? {
            dom_api::NavigationHere::Fragment(url) => Some(url),
            dom_api::NavigationHere::JavaScript(url) => {
                state
                    .dom
                    .mutate(|cx| cx.set_frame_navigating(frame_document.get(cx.gc), true));
                if let Some(found) = state.frames.get_mut(id) {
                    found.navigation = Some(Pending::Here(url));
                }
                if let (Some(token), Some(client)) = (
                    token,
                    state
                        .frames
                        .local_root_data_mut(local_root)
                        .and_then(|data| data.client.as_mut()),
                ) {
                    client.commit_here(token);
                }
                None
            }
        };
    }

    // Remote `<iframe>` navigation: send `BeginNavigation` with
    // `FrameToken::Remote(remote_token)` and let the browser drive it.
    let (remote_token, local_root) = state.frames.remote_child_of_owner(&state.dom, owner_id)?;
    let parent_token = state
        .frames
        .of_document(&state.dom, owner_doc_id)
        .and_then(|parent| state.frames.token(&state.dom, parent.id));
    let asked = dom_api::ChildNavigationAsked {
        frame: Some(FrameToken::Remote(remote_token)),
        parent: parent_token,
        owner,
        document: None,
        initial: false,
        navigation: &navigation,
        here: false,
        stack: stack.as_deref(),
        has_user_activation,
    };
    if let Some(client) = state
        .frames
        .local_root_data_mut(local_root)
        .and_then(|data| data.client.as_mut())
    {
        let _ = client.navigate_child(&asked, &state.dom);
    }
    None
}

/// The frame showing `document` navigated, or is to (`FrameNavigation`),
/// as the frame showing `initiator` asked: the host told, its local root's
/// client at once (`FrameClient::navigate`), then booked on the frame.
pub(crate) fn navigate(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    initiator: &NodeRoot,
    navigation: dom::FrameNavigation,
) {
    let (state, _) = scope.state_mut();
    let (id, by, has_user_activation) = state.dom.read(|cx| {
        let initiator = initiator.get(cx.gc);
        (
            cx.node_id(document.get(cx.gc)),
            cx.node_id(initiator),
            cx.window_of(initiator)
                .is_some_and(|window| cx.has_transient_activation(window)),
        )
    });
    let Some((frame, local_root)) = state
        .frames
        .of_document(&state.dom, id)
        .and_then(|f| Some((f.id, state.frames.local_root_of(&state.dom, f.id)?)))
    else {
        return;
    };
    let is_top = state.frames.is_main_frame(&state.dom, frame);
    let initiator_document = initiator.clone();
    let initiator = match state.frames.of_document(&state.dom, by) {
        Some(initiator) => initiator.id,
        None if matches!(navigation, dom::FrameNavigation::To { .. }) => return,
        None => frame,
    };
    let asked = dom_api::NavigationAsked {
        frame: state.frames.token(&state.dom, frame),
        initiator: state.frames.token(&state.dom, initiator),
        top: is_top,
        document,
        navigation: &navigation,
        has_user_activation,
    };
    let begin_id = state
        .frames
        .local_root_data_mut(local_root)
        .and_then(|data| data.client.as_mut())
        .and_then(|client| client.navigate(&asked, &state.dom));
    if let Some(begin_id) = begin_id {
        let url = match &navigation {
            dom::FrameNavigation::To { url, .. } => Some(url.as_str()),
            _ => None,
        };
        let child = !is_top;
        let request = state.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            if child {
                cx.set_frame_navigating(document, true);
            }
            dom_api::NavigationRequest::new(
                cx,
                begin_id,
                cx.frame_owner(document).filter(|_| child),
                initiator_document.get(cx.gc),
                url,
            )
        });
        if let Some(found) = state.frames.get_mut(frame) {
            found.navigation = Some(Pending::Sent(request));
        }
    }
}

/// A blob URL of the realm of the frame showing `document`: the host told.
pub(crate) fn register_blob_url(
    scope: &mut Scope<'_, '_, '_>,
    document: Option<&NodeRoot>,
    url: &str,
    data: &dom::BlobData,
) {
    let (state, _) = scope.state_mut();
    // A worker's global's: its host's.
    let Some(document) = document else {
        if let Some(host) = state.caches.worker_global_host.as_deref() {
            host.register_blob_url(url, data);
        }
        return;
    };
    let (id, loader) = state.dom.read(|cx| {
        let document = document.get(cx.gc);
        (cx.node_id(document), cx.document_loader(document))
    });
    let Some((frame, local_root)) = state
        .frames
        .of_document(&state.dom, id)
        .and_then(|frame| Some((frame.id, state.frames.local_root_of(&state.dom, frame.id)?)))
    else {
        return;
    };
    // Through no loader the browser takes none: the URL stands for nothing,
    // as one its document never had.
    let Some(loader) = loader.map(|loader| loader.loader) else {
        return;
    };
    let Some(root_data) = state.frames.local_root_data_mut(local_root) else {
        return;
    };
    match &root_data.load_sink {
        Some(sink) => sink.register_blob_url(frame, loader, url, data),
        None => root_data.requests.push(FrameRequest::RegisterBlobUrl {
            frame,
            loader,
            url: url.to_owned(),
            data: data.clone(),
        }),
    }
}

/// The `localStorage` or `sessionStorage` (`kind`) of the frame showing
/// `document`, which its local root's storage host opens, waiting for the
/// browser; none without one, or for a document no frame shows.
pub(crate) fn open_storage_area(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    kind: dom::StorageKind,
) -> Option<dom_api::OpenedStorageArea> {
    let (state, _) = scope.state();
    let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let frame = state.frames.of_document(&state.dom, id)?;
    let token = state.frames.token(&state.dom, frame.id)?;
    let host = state
        .frames
        .local_root_data(state.frames.local_root_of(&state.dom, frame.id)?)?
        .storage_host
        .as_ref()?;
    host.open_storage_area(token, kind)
}

/// `call` on the cookies of `document` at its cookie URL `url`, by the
/// host's cookie host, which waits for the browser; none without one.
pub(crate) fn cookie_call(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    url: &str,
    call: dom_api::CookieCall,
) -> dom_api::CookieReply {
    let (state, _) = scope.state();
    let loader = state.dom.read(|cx| cx.document_loader(document.get(cx.gc)));
    match (&state.cookie_host, loader) {
        (Some(host), Some(loader)) => call.on(host.as_ref(), loader.loader, url),
        _ => dom_api::CookieReply::None,
    }
}

/// What the operation changed in Web Storage, and the cookies script set:
/// the hosts told, in order; then the windows given `storage` listeners
/// get their areas.
pub(crate) fn send_storage_changes(scope: &mut Scope<'_, '_, '_>) {
    let calling_root = current_local_root(scope);
    let (state, _) = scope.state_mut();
    let (changes, cookies) = state
        .dom
        .mutate(|cx| (cx.take_storage_changes(), cx.take_cookie_writes()));
    if !changes.is_empty() {
        let host = calling_root
            .and_then(|root| state.frames.local_root_data(root))
            .and_then(|data| data.storage_host.as_deref())
            .or_else(|| {
                state
                    .frames
                    .local_roots
                    .values()
                    .find_map(|data| data.storage_host.as_deref())
            });
        if let Some(host) = host {
            for change in changes {
                host.storage_changed(change);
            }
        }
    }
    if let Some(host) = &state.cookie_host {
        for write in cookies {
            // Through its document's loader: none, no cookies.
            let loader = state.dom.read(|cx| {
                cx.node_by_id(write.document)
                    .and_then(|document| cx.document_loader(document))
            });
            if let Some(loader) = loader {
                host.set_cookie(loader.loader, &write.url, &write.line);
            }
        }
    }
    dom_api::open_for_listeners(&mut crate::listeners::Host { scope });
}

/// A blob URL revoked: the host told through the calling local root's sink
/// (or first available local root).
pub(crate) fn revoke_blob_url(scope: &mut Scope<'_, '_, '_>, url: &str) {
    let calling_root = current_local_root(scope);
    let (state, _) = scope.state_mut();
    // A worker's: its host's.
    if let Some(host) = state.caches.worker_global_host.as_deref() {
        host.revoke_blob_url(url);
        return;
    }
    let target = calling_root.or_else(|| state.frames.first_local_root());
    let Some(root_data) = target.and_then(|root| state.frames.local_root_data_mut(root)) else {
        return;
    };
    match &root_data.load_sink {
        Some(sink) => sink.revoke_blob_url(url),
        None => root_data.requests.push(FrameRequest::RevokeBlobUrl {
            url: url.to_owned(),
        }),
    }
}

/// The `fetch()`es and aborts the operation asked for, handed to each owning
/// local root's load sink before the call returns.
pub(crate) fn send_fetches(scope: &mut Scope<'_, '_, '_>) {
    let (state, _) = scope.state_mut();
    // A worker's: sent by its host now.
    if let Some(host) = state.caches.worker_global_host.as_deref() {
        for fetch in state.dom.mutate(|cx| cx.take_fetch_requests()) {
            match fetch {
                dom::FetchHostRequest::Start(request) => host.start_fetch(&request),
                dom::FetchHostRequest::Cancel(id) => host.cancel_fetch(id),
            }
        }
        return;
    }
    let fetches = state.dom.mutate(|cx| cx.take_fetch_requests());
    for fetch in fetches {
        match fetch {
            dom::FetchHostRequest::Start(request) => {
                let Some(document) = request.document else {
                    continue;
                };
                let Some((frame, local_root, devtools_token)) = state
                    .frames
                    .of_document(&state.dom, document)
                    .and_then(|f| {
                        Some((
                            f.id,
                            state.frames.local_root_of(&state.dom, f.id)?,
                            state.frames.devtools_token(&state.dom, f.id)?,
                        ))
                    })
                else {
                    continue;
                };
                if state
                    .frames
                    .local_root_data(local_root)
                    .is_none_or(|data| data.load_sink.is_none())
                {
                    continue;
                }
                let (loader, document_url, cache_mode) = state.dom.read(|cx| {
                    let document = cx.node_by_id(document);
                    (
                        document.and_then(|document| cx.document_loader(document)),
                        document
                            .and_then(|document| cx.document_url(document))
                            .map(|url| url.to_str().to_string()),
                        document
                            .map(|document| cx.subresource_cache_mode(document))
                            .unwrap_or_default(),
                    )
                });
                let origin = dom_api::FetchOrigin {
                    loader,
                    frame_token: Some(devtools_token.to_string()),
                    document_url,
                    cache_mode,
                    stack: state
                        .dom
                        .take_request_stack(dom::StackAsker::Fetch(request.id)),
                    ..dom_api::FetchOrigin::default()
                };
                let sent = state
                    .frames
                    .local_root_data_mut(local_root)
                    .and_then(|data| data.load_sink.as_mut())
                    .and_then(|sink| sink.start_fetch(frame, &request, &origin));
                if let Some(request_id) = sent {
                    state.dom.note_fetch_sent(
                        request_id,
                        dom::SentFetch {
                            fetch: request.id,
                            document,
                            url: request.url,
                        },
                    );
                }
            }
            dom::FetchHostRequest::Cancel(id) => {
                if let Some(request_id) = state.dom.request_of_fetch(id) {
                    let sent = state.dom.take_sent_fetch(request_id);
                    let root = sent
                        .and_then(|sent| state.frames.of_document(&state.dom, sent.document))
                        .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id));
                    if let Some(sink) = root
                        .and_then(|root| state.frames.local_root_data_mut(root))
                        .and_then(|data| data.load_sink.as_mut())
                    {
                        sink.cancel_fetch(request_id);
                    } else if let Some(sink) = state
                        .frames
                        .local_roots
                        .values_mut()
                        .find_map(|data| data.load_sink.as_mut())
                    {
                        sink.cancel_fetch(request_id);
                    }
                }
            }
        }
    }
}

/// The images queued to fetch for local root `root`'s subtree (or detached
/// documents shown in no local root), sent through `root`'s load sink; fetches
/// belonging to other local roots remain queued in the DOM.
pub(crate) fn send_image_fetches(state: &mut crate::state::State, root: FrameId) {
    let Some(mut sink) = state
        .frames
        .local_root_data_mut(root)
        .and_then(|data| data.load_sink.take())
    else {
        return;
    };
    let frames = &state.frames;
    // Which frame shows each document, read before the DOM is lent to
    // the sending (which asks of each fetch's document).
    let shown = frames.shown_documents(&state.dom, root);
    let root_token = frames.devtools_token(&state.dom, root);
    let frame_of = |document| shown.iter().find(|(shown, ..)| *shown == document);
    dom_api::send_image_fetches_for(
        &mut state.dom,
        sink.as_mut(),
        |document| frame_of(document).is_none_or(|&(_, _, in_root, _)| in_root),
        &|document| {
            let (frame, token) = frame_of(document)
                .map_or((root, root_token), |&(_, frame, _, token)| (frame, token));
            (
                frame,
                token.map(|token| token.to_string()),
                frames.get(frame).map(|frame| frame.document.clone()),
            )
        },
    );
    if let Some(data) = state.frames.local_root_data_mut(root) {
        data.load_sink = Some(sink);
    }
}

/// Sends queued image fetches for every local root through its own load sink.
pub(crate) fn send_all_image_fetches(state: &mut crate::state::State) {
    for root in state.frames.local_root_ids() {
        send_image_fetches(state, root);
    }
}

/// The scripts queued to fetch for local root `root`'s subtree, sent through
/// `root`'s load sink; fetches belonging to other local roots remain queued.
pub(crate) fn send_script_fetches(state: &mut crate::state::State, root: FrameId) {
    let Some(mut sink) = state
        .frames
        .local_root_data_mut(root)
        .and_then(|data| data.load_sink.take())
    else {
        return;
    };
    let frames = &state.frames;
    let shown = frames.shown_documents(&state.dom, root);
    let frame_of = |document| {
        shown
            .iter()
            .find(|&&(shown, _, in_root, _)| shown == document && in_root)
            .and_then(|&(_, frame, _, token)| Some((frames.get(frame)?, token)))
    };
    dom_api::send_script_fetches_for(
        &mut state.dom,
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
    if let Some(data) = state.frames.local_root_data_mut(root) {
        data.load_sink = Some(sink);
    }
}

/// Sends queued script fetches for every local root through its own load sink.
pub(crate) fn send_all_script_fetches(state: &mut crate::state::State) {
    for root in state.frames.local_root_ids() {
        send_script_fetches(state, root);
    }
}

/// `frame`'s document reached `event` of HTML's "the end": its local root's
/// title told first, then `event` to that local root's frame client.
pub(crate) fn tell_lifecycle(
    state: &mut crate::state::State,
    frame: FrameId,
    event: dom_api::DocumentLifecycle,
) {
    let Some((local_root, token, document)) = state.frames.get(frame).and_then(|f| {
        Some((
            state.frames.local_root_of(&state.dom, f.id)?,
            state.frames.devtools_token(&state.dom, f.id)?,
            f.document.clone(),
        ))
    }) else {
        return;
    };
    let is_top = state.frames.is_main_frame(&state.dom, frame);
    state.frames.tell_title(local_root, &state.dom);
    let (id, loader) = state.dom.read(|cx| {
        let document = document.get(cx.gc);
        (cx.node_id(document), cx.document_loader(document))
    });
    if let Some(client) = state
        .frames
        .local_root_data_mut(local_root)
        .and_then(|data| data.client.as_mut())
    {
        client.document_lifecycle(token, is_top, id, loader, event);
    }
}

/// The sheets of the `<link>`s of local root `root`'s frames not asked for
/// yet, asked for now through `root`'s load sink, matched against `root`'s
/// layout.
pub(crate) fn send_sheet_fetches(state: &mut crate::state::State, root: FrameId) {
    let Some(mut sink) = state
        .frames
        .local_root_data_mut(root)
        .and_then(|data| data.load_sink.take())
    else {
        return;
    };
    let documents: Vec<(FrameId, Option<String>, NodeRoot)> = state
        .frames
        .iter_in(&state.dom, root)
        .map(|frame| {
            (
                frame.id,
                state
                    .frames
                    .devtools_token(&state.dom, frame.id)
                    .map(|token| token.to_string()),
                frame.document.clone(),
            )
        })
        .collect();
    let mut layout = state.layouts.lend_root(root);
    for (frame, token, document) in documents {
        dom_api::send_sheet_fetches(
            &mut state.dom,
            layout.as_deref_mut(),
            sink.as_mut(),
            frame,
            token,
            &document,
        );
    }
    state.layouts.restore_root(root, layout);
    if let Some(data) = state.frames.local_root_data_mut(root) {
        data.load_sink = Some(sink);
    }
}

/// Child frame `document`'s, its iframe removed, unloads, then those in it
/// (`ScriptHost::unload_child`).
pub(crate) fn unload_child(scope: &mut Scope<'_, '_, '_>, document: &NodeRoot) {
    let frame = {
        let (state, _) = scope.state();
        let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        state
            .frames
            .of_document(&state.dom, id)
            .map(|frame| frame.id)
    };
    if let Some(frame) = frame {
        unload_frame(scope, frame);
    }
}

fn unload_frame(scope: &mut Scope<'_, '_, '_>, frame: FrameId) {
    let found = {
        let (state, _) = scope.state();
        state.frames.get(frame).map(|found| {
            let discarded = state
                .dom
                .read(|cx| cx.is_discarded(found.document.get(cx.gc)));
            (
                found.context.clone(),
                found.document.clone(),
                found.initial || discarded,
            )
        })
    };
    let Some((context, document, quiet)) = found else {
        return;
    };
    change_unload_counter(scope, &document, true);
    if !quiet {
        let context = v8::Local::new(scope.scope(), &context);
        let scope = &mut v8::ContextScope::new(scope.scope(), context);
        let mut scope = crate::state::scope(scope).expect("the engine's DOM");
        dom_api::unload_document(&mut crate::listeners::Host { scope: &mut scope }, &document);
    }
    let children: Vec<FrameId> = {
        let (state, _) = scope.state();
        state.dom.read(|cx| frame_tree::local_children(cx, frame))
    };
    for child in children {
        unload_frame(scope, child);
    }
    change_unload_counter(scope, &document, false);
}

/// `document`'s unload counter one more (`unloading`), or one fewer.
pub(crate) fn change_unload_counter(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    unloading: bool,
) {
    let (state, _) = scope.state_mut();
    state
        .dom
        .mutate(|cx| cx.change_unload_counter(document.get(cx.gc), unloading));
}

/// The number of a new frame of `page` with no parent here (a local
/// root's), its main frame if it had none.
pub(crate) fn new_root_frame(dom: &mut Dom, page: PageId) -> FrameId {
    dom.mutate(|cx| {
        let page = cx.page(page.0);
        let frame = cx.create_frame(page);
        // A page's first frame is its main frame until its host says
        // which is (`Frames::configure_local_root`): a page script
        // opened has no other.
        if let Some(page) = page
            && cx.page_main_frame(page).is_none()
        {
            cx.set_page_main_frame(page, Some(frame));
        }
        FrameId(cx.frame_id(frame))
    })
}

/// The number of a new frame for `owner` (an `<iframe>`), the last child
/// of its document's.
fn new_child_frame(scope: &mut Scope<'_, '_, '_>, owner: &NodeRoot) -> FrameId {
    let (state, _) = scope.state_mut();
    state
        .dom
        .mutate(|cx| FrameId(cx.frame_id(cx.create_child_frame(owner.get(cx.gc)))))
}

/// The frames the DOM took out of its tree (`gone`, `Cx::detach_frame`'s
/// list) below local root `local_root`, out of the engine's tables too:
/// their workers terminated, the openers that were their windows cleared,
/// their loads' host told, and their realms gone for the inspector.
/// `local_root`'s client hears of those of `direct` (`Frames::take_gone`).
fn frames_gone(
    scope: &mut Scope<'_, '_, '_>,
    local_root: FrameId,
    direct: &[(FrameId, FrameToken)],
    gone: &[FrameId],
) {
    let (state, _) = scope.state_mut();
    let removed = state.frames.take_gone(local_root, direct, gone);
    terminate_workers(state, removed.iter().map(|frame| &frame.document));
    clear_openers_to(state, removed.iter().map(|frame| &frame.document));
    if let Some(sink) = state
        .frames
        .local_root_data(local_root)
        .and_then(|data| data.load_sink.as_ref())
    {
        for removed in &removed {
            sink.frame_gone(removed.id);
        }
    }
    reset_detached_tokens(scope.scope(), &removed);
    for removed in &removed {
        crate::devtools::realm_destroyed(scope.scope(), &removed.context);
    }
}

/// A child frame of `parent` went with its iframe, and those below it:
/// `gone`, the frames the DOM took out of its tree, its own first, which
/// the browser knows by `token`.
pub(crate) fn discard_child(
    scope: &mut Scope<'_, '_, '_>,
    parent: FrameId,
    token: Option<FrameToken>,
    gone: &[FrameId],
) {
    let (state, _) = scope.state_mut();
    let Some(&frame) = gone.first() else {
        return;
    };
    let Some(local_root) = state.frames.local_root_of(&state.dom, parent) else {
        return;
    };
    let direct: Vec<_> = token.map(|token| (frame, token)).into_iter().collect();
    frames_gone(scope, local_root, &direct, gone);
    // No longer shown: its local root's layout drops its view of it.
    let (state, _) = scope.state_mut();
    if let Some(mut layout) = state.layouts.lend_root(local_root) {
        layout.child_frame_removed(frame);
        state.layouts.restore_root(local_root, Some(layout));
    }
}

/// Remote frame `frame`, of an `<iframe>` in `parent`'s document, went with
/// its iframe (the DOM took it out of its tree): its proxy's record goes,
/// and the browser hears through `parent`'s local root's client
/// (`FrameClient::frame_detached(FrameToken::Remote(..))`).
pub(crate) fn discard_remote_child(
    scope: &mut Scope<'_, '_, '_>,
    parent: FrameId,
    frame: FrameId,
    token: Option<FrameToken>,
) {
    let (state, _) = scope.state_mut();
    if state.frames.remove_remote_id(frame).is_none() {
        return;
    }
    if let Some(local_root) = state.frames.local_root_of(&state.dom, parent)
        && let Some(data) = state.frames.local_root_data_mut(local_root)
    {
        data.changed = true;
        if let (Some(client), Some(token)) = (data.client.as_mut(), token) {
            client.frame_detached(token);
        }
    }
}

/// The dedicated workers of `documents`' windows, terminated: their
/// documents gone (HTML terminates a discarded document's workers, Blink's
/// `DedicatedWorker::ContextDestroyed`); their `Worker`s get nothing more.
pub(crate) fn terminate_workers<'a>(
    state: &mut crate::state::State,
    documents: impl IntoIterator<Item = &'a NodeRoot>,
) {
    let crate::state::State { caches, dom, .. } = state;
    let host = caches.worker_host.as_deref();
    dom.mutate(|cx| {
        for document in documents {
            let Some(window) = cx.window_of(document.get(cx.gc)) else {
                continue;
            };
            for worker in cx.context_workers(cx.window_context(window)) {
                if let Some(host) = host {
                    host.terminate_worker(cx.worker_id(worker));
                }
                cx.terminate_worker_object(worker);
            }
        }
    });
}

/// A window of this engine, rooted: one of a frame here, or a proxy's.
pub(crate) enum WindowRoot {
    Local(NodeRoot),
    Remote(Persistent<dom::RemoteWindow>),
}

impl WindowRoot {
    pub(crate) fn get<'gc>(&self, cx: &dom::Cx<'_, 'gc>) -> Option<dom::DomWindow<'gc>> {
        match self {
            Self::Local(document) => cx.window_of(document.get(cx.gc)).map(Into::into),
            Self::Remote(window) => Some(window.get(cx.gc).into()),
        }
    }
}

/// The window of the frame the browser names `token` here, if it has one.
pub(crate) fn window_of_token(
    state: &crate::state::State,
    token: FrameToken,
) -> Option<WindowRoot> {
    match token {
        FrameToken::Local(local) => state
            .frames
            .of_token(&state.dom, local)
            .and_then(|id| state.frames.get(id))
            .map(|frame| WindowRoot::Local(frame.document.clone())),
        FrameToken::Remote(remote) => state
            .frames
            .remote_window(&state.dom, remote)
            .map(WindowRoot::Remote),
    }
}

/// Every window whose `opener` is `before` has `after` as it instead (a
/// browsing context's window changed: its document went to another
/// process, or came from one): the top-level windows here, and the
/// proxies'.
pub(crate) fn retarget_openers(
    state: &mut crate::state::State,
    before: &WindowRoot,
    after: &WindowRoot,
) {
    let tops: Vec<NodeRoot> = state
        .frames
        .iter()
        .filter(|existing| state.frames.is_main_frame(&state.dom, existing.id))
        .map(|existing| existing.document.clone())
        .collect();
    let remotes = state.frames.remote_windows(&state.dom);
    state.dom.mutate(|cx| {
        let (Some(before), Some(after)) = (before.get(cx), after.get(cx)) else {
            return;
        };
        for top in &tops {
            if let Some(top) = cx.window_of(top.get(cx.gc))
                && cx
                    .window_opener(top)
                    .is_some_and(|opener| opener.ptr_eq(before))
            {
                cx.set_window_opener(top, Some(after));
            }
        }
        for remote in &remotes {
            let remote = remote.get(cx.gc);
            if cx
                .remote_window_opener(remote)
                .is_some_and(|opener| opener.ptr_eq(before))
            {
                cx.set_remote_window_opener(remote, Some(after));
            }
        }
    });
}

/// `Frame::SetOpener`, as the browser tells: `frame`'s opener is `opener`
/// (`ScriptEngine::set_frame_opener`).
pub(crate) fn set_frame_opener(
    state: &mut crate::state::State,
    frame: FrameToken,
    opener: Option<FrameToken>,
) {
    // A local root with no document yet: its first one's window takes it.
    if let FrameToken::Local(local) = frame
        && let Some(id) = state.frames.of_token(&state.dom, local)
        && state.frames.get(id).is_none_or(|frame| frame.initial)
        && let Some(data) = state.frames.local_root_data_mut(id)
    {
        data.opener = opener;
    }
    let target = window_of_token(state, frame);
    let opener = opener.and_then(|opener| window_of_token(state, opener));
    state.dom.mutate(|cx| {
        let opener = opener.as_ref().and_then(|opener| opener.get(cx));
        match target.as_ref().and_then(|target| target.get(cx)) {
            Some(dom::DomWindow::Local(window)) => cx.set_window_opener(window, opener),
            Some(dom::DomWindow::Remote(window)) => cx.set_remote_window_opener(window, opener),
            None => {}
        }
    });
}

/// Clears `opener` on surviving top-level windows whose `opener` pointed at
/// any of the removed `documents`' windows, and clears `opener` on the removed
/// windows themselves, so discarded windows and documents are not kept alive
/// by `Member<Window>` GC edges.
pub(crate) fn clear_openers_to<'a>(
    state: &mut crate::state::State,
    documents: impl IntoIterator<Item = &'a NodeRoot>,
) {
    let surviving_tops: Vec<NodeRoot> = state
        .frames
        .iter()
        .filter(|existing| state.frames.is_main_frame(&state.dom, existing.id))
        .map(|existing| existing.document.clone())
        .collect();
    let remotes = state.frames.remote_windows(&state.dom);
    state.dom.mutate(|cx| {
        let removed_windows: Vec<_> = documents
            .into_iter()
            .filter_map(|doc| cx.window_of(doc.get(cx.gc)))
            .collect();
        if removed_windows.is_empty() {
            return;
        }
        for &gone in &removed_windows {
            cx.set_window_opener(gone, None);
        }
        for top in &surviving_tops {
            if let Some(top) = cx.window_of(top.get(cx.gc))
                && cx.window_opener(top).is_some_and(|opener| {
                    removed_windows
                        .iter()
                        .any(|&gone| opener.ptr_eq(gone.into()))
                })
            {
                cx.set_window_opener(top, None);
            }
        }
        for remote in &remotes {
            let remote = remote.get(cx.gc);
            if cx.remote_window_opener(remote).is_some_and(|opener| {
                removed_windows
                    .iter()
                    .any(|&gone| opener.ptr_eq(gone.into()))
            }) {
                cx.set_remote_window_opener(remote, None);
            }
        }
    });
}

/// The frames inside child frame `frame`'s document, as it navigates to
/// another (Blink's `FrameLoader::DetachChildren`): gone as a removed
/// iframe's are, `frame` itself kept.
pub(crate) fn discard_descendants(scope: &mut Scope<'_, '_, '_>, frame: FrameId) {
    let (state, _) = scope.state_mut();
    let Some(local_root) = state.frames.local_root_of(&state.dom, frame) else {
        return;
    };
    let (direct, gone) = state.dom.mutate(|cx| {
        let mut gone = Vec::new();
        let children = cx.frame(frame.0).map(|frame| cx.frame_children(frame));
        let children = children.unwrap_or_default();
        let direct = frame_tree::children_tokens(cx, frame);
        for child in children {
            gone.extend(cx.detach_frame(child).into_iter().map(FrameId));
        }
        (direct, gone)
    });
    frames_gone(scope, local_root, &direct, &gone);
}

/// A replicated origin as its serialization: `null` for an opaque one, or
/// one that isn't an origin's parts.
pub(crate) fn replicated_origin(replication: &FrameReplicationState) -> String {
    match &replication.origin {
        dom_api::ReplicatedOrigin::Opaque => "null".to_owned(),
        dom_api::ReplicatedOrigin::Tuple { scheme, host, port } => {
            match url::Url::parse(&format!("{scheme}://{host}:{port}")).map(|url| url.origin()) {
                Ok(origin @ url::Origin::Tuple(..)) => origin.ascii_serialization(),
                _ => "null".to_owned(),
            }
        }
    }
}

/// A proxy for a frame of another process the browser tells of
/// (`CreateRemoteFrame`; Blink's `RemoteFrame` made by
/// `WebRemoteFrameImpl::CreateForPortalOrFencedFrame` and its kin): its
/// window, a child of its parent's if that is a proxy too (after the
/// sibling the browser names, first if none), and its global proxy. One it
/// told of before only takes what it says now.
pub(crate) fn create_remote_frame(scope: &mut Scope<'_, '_, '_>, init: RemoteFrameInit) {
    let (state, _) = scope.state_mut();
    let crate::state::State { frames, dom, .. } = &mut *state;
    if let Some(window) = frames.update_remote_frame(dom, &init) {
        let name = init.replication.name.clone();
        let origin = replicated_origin(&init.replication);
        state.dom.mutate(|cx| {
            cx.set_remote_window_name(window.get(cx.gc), name);
            cx.set_remote_window_origin(window.get(cx.gc), origin);
        });
        return;
    }
    let parent = match init.parent {
        Some(FrameToken::Remote(parent)) => state.frames.remote_window(&state.dom, parent),
        _ => None,
    };
    // The sibling before it: a proxy's window, or a local root's document's.
    let previous_remote = match init.previous_sibling {
        Some(FrameToken::Remote(previous)) => state.frames.remote_window(&state.dom, previous),
        _ => None,
    };
    let previous_local = match init.previous_sibling {
        Some(FrameToken::Local(previous)) => state
            .frames
            .of_token(&state.dom, previous)
            .and_then(|id| state.frames.get(id))
            .map(|frame| frame.document.clone()),
        _ => None,
    };
    let (window, id) = state.dom.mutate(|cx| {
        let parent = match &parent {
            Some(parent) => {
                let parent = parent.get(cx.gc);
                let previous = match (&previous_remote, &previous_local) {
                    (Some(previous), _) => Some(previous.get(cx.gc).into()),
                    (None, Some(previous)) => cx.window_of(previous.get(cx.gc)).map(Into::into),
                    (None, None) => None,
                };
                dom::RemoteWindowParent::Remote { parent, previous }
            }
            None => dom::RemoteWindowParent::Top(cx.page(init.page.0)),
        };
        let window = cx.create_remote_window(init.token.0, init.replication.name.clone(), parent);
        cx.set_remote_window_origin(window, replicated_origin(&init.replication));
        let id = frame_tree::of_remote_window(cx, window);
        if let Some(id) = id {
            frame_tree::set_tokens(cx, id, init.token.0, init.devtools_token);
            frame_tree::set_replicated_sandbox(cx, id, init.replication.sandbox);
            if init.is_main_frame {
                frame_tree::set_main_frame(cx, id);
            }
        }
        (Persistent::new(cx.gc, window), id)
    });
    let Some(id) = id else {
        return;
    };
    crate::window::create_remote_window_proxy(scope.scope(), &window, None);
    let (state, _) = scope.state_mut();
    state.frames.push_remote(RemoteFrame {
        id,
        surface_id: None,
        crashed: false,
    });
}

/// Swaps an existing local child frame `local_token` in place into a
/// `RemoteFrame` proxy `remote_token` (Chromium's `LocalFrame::Swap` ->
/// `RemoteFrame`), preserving the owner `<iframe>` element, unloading and
/// discarding the old local subtree (without reporting `DidDetachFrame` back
/// to the browser), removing its child layout `FrameView`, and binding the
/// new proxy to the `<iframe>`.
pub(crate) fn swap_local_to_remote(
    scope: &mut Scope<'_, '_, '_>,
    local_token: LocalFrameToken,
    remote_token: RemoteFrameToken,
    replication: FrameReplicationState,
) -> Option<FrameId> {
    let frame_id = {
        let (state, _) = scope.state();
        let id = state.frames.of_token(&state.dom, local_token)?;
        state.frames.get(id)?;
        state.dom.read(|cx| {
            frame_tree::local_parent(cx, id)?;
            frame_tree::owner(cx, id).map(|_| ())
        })?;
        id
    };
    unload_frame(scope, frame_id);

    let (state, _) = scope.state_mut();
    // Re-check after unload handlers ran (script may have removed the iframe).
    let (local_root, owner, devtools_token, context) = {
        let frame = state.frames.get(frame_id)?;
        let (local_root, owner) = state.dom.read(|cx| {
            frame_tree::local_parent(cx, frame_id)?;
            Some((
                frame_tree::local_root(cx, frame_id)?,
                cx.root(frame_tree::owner(cx, frame_id)?),
            ))
        })?;
        (
            local_root,
            owner,
            state.frames.devtools_token(&state.dom, frame_id)?,
            frame.context.clone(),
        )
    };
    // What the realm's script finds by name stays its own window's, as
    // when its frame navigates on within the process: a function of the
    // document that left still finds that document's elements.
    let leaving = v8::Local::new(scope.scope(), &context);
    crate::window_properties::detached(scope, leaving);
    // Its browsing context's global proxy, which stays its window's as the
    // document goes to another process (HTML's `WindowProxy`; Blink's
    // `LocalFrame::Swap` hands the global proxies on to the `RemoteFrame`).
    let proxy = v8::Local::new(scope.scope(), &context).global(scope.scope());
    let (state, _) = scope.state_mut();
    // Its frame out of the tree, with those below it: their records here
    // go by the DOM's list.
    let gone: Vec<FrameId> = state.dom.mutate(|cx| {
        cx.frame(frame_id.0)
            .map(|frame| cx.detach_frame(frame))
            .unwrap_or_default()
            .into_iter()
            .map(FrameId)
            .collect()
    });
    // The browser swapped it: nothing of it is told back.
    frames_gone(scope, local_root, &[], &gone);
    let (state, _) = scope.state_mut();
    let (window, id) = state.dom.mutate(|cx| {
        let owner_ref = owner.get(cx.gc);
        let window = cx.create_remote_window(
            remote_token.0,
            replication.name.clone(),
            dom::RemoteWindowParent::Owner(owner_ref),
        );
        cx.set_remote_window_origin(window, replicated_origin(&replication));
        let id = frame_tree::of_remote_window(cx, window);
        if let Some(id) = id {
            // DevTools knows it by what it knew the frame it replaces by.
            frame_tree::set_tokens(cx, id, remote_token.0, devtools_token);
            frame_tree::set_replicated_sandbox(cx, id, replication.sandbox);
        }
        (Persistent::new(cx.gc, window), id)
    });
    let id = id?;
    if let Some(mut layout) = state.layouts.lend_root(local_root) {
        layout.child_frame_removed(frame_id);
        state.layouts.restore_root(local_root, Some(layout));
    }
    crate::window::create_remote_window_proxy(scope.scope(), &window, Some(proxy));

    let (state, _) = scope.state_mut();
    state.frames.push_remote(RemoteFrame {
        id,
        surface_id: None,
        crashed: false,
    });
    if let Some(data) = state.frames.local_root_data_mut(local_root) {
        data.changed = true;
    }
    Some(frame_id)
}

/// Swaps a `RemoteFrame` proxy `remote_token` attached to an `<iframe>` in
/// place back into a fresh local child frame with browser-assigned
/// `new_local` and `devtools_token` (without reporting `DidCreateChildFrame`
/// back to the browser).
pub(crate) fn swap_remote_to_local(
    scope: &mut Scope<'_, '_, '_>,
    remote_token: RemoteFrameToken,
    new_local: LocalFrameToken,
    devtools_token: DevToolsFrameToken,
    sandbox: dom_api::SandboxFlags,
) -> Option<FrameId> {
    let (owner, local_root, parent_id, context_group, replicated_name, proxy) = {
        let (state, mut no_gc) = scope.state_mut();
        let existing = state.frames.remote(&state.dom, remote_token)?;
        let owner = state
            .dom
            .read(|cx| frame_tree::owner(cx, existing).map(|owner| cx.root(owner)))?;
        let window = state.frames.remote_window(&state.dom, remote_token)?;
        let (connected, owner_doc_id) = state.dom.read(|cx| {
            let owner = owner.get(cx.gc);
            (cx.is_connected(owner), cx.node_id(cx.document_of(owner)))
        });
        if !connected {
            let _ = state.frames.detach_remote(&mut state.dom, remote_token);
            return None;
        }
        let parent_frame = state.frames.of_document(&state.dom, owner_doc_id)?;
        let parent_id = parent_frame.id;
        let local_root = state.frames.local_root_of(&state.dom, parent_id)?;
        let context_group = state.frames.local_root_data(local_root)?.context_group;
        // Its global proxy, which the new realm is made with: the window
        // the page holds stays the same object as its document comes back
        // to this process.
        let (proxy, replicated_name) = state.dom.read(|cx| {
            let window = window.get(cx.gc);
            (
                no_gc.wrapper(cx.object_wrapper_edge(window.into())),
                cx.remote_window_name(window),
            )
        });
        state.frames.detach_remote(&mut state.dom, remote_token)?;
        (
            owner,
            local_root,
            parent_id,
            context_group,
            replicated_name,
            proxy,
        )
    };

    // Its initial `about:blank`'s realm has its parent's capability.
    let cross_origin_isolated = {
        let (state, _) = scope.state();
        state.dom.read(|cx| {
            dom_api::document_cross_origin_isolated(cx, cx.document_of(owner.get(cx.gc)))
        })
    };
    let context = create_window_realm(scope.scope(), "about:blank", proxy, cross_origin_isolated);
    let combined_sandbox = {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| sandbox | dom_api::document_sandbox(cx, cx.document_of(owner.get(cx.gc))))
    };
    let opaque = combined_sandbox.contains(dom_api::SandboxFlags::ORIGIN);
    let parent_has_domain = !opaque && {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.has_document_domain(cx.document_of(owner.get(cx.gc))))
    };
    if opaque {
        set_origin_token(scope, context, None);
    } else if parent_has_domain {
        context.use_default_security_token();
    } else {
        let parent_context = {
            let (state, _) = scope.state();
            state
                .frames
                .get(parent_id)
                .map(|frame| frame.context.clone())
        };
        if let Some(parent_context) = parent_context {
            let token =
                v8::Local::new(scope.scope(), parent_context).get_security_token(scope.scope());
            context.set_security_token(token);
        }
    }
    let global = v8::Global::new(scope.scope(), context);
    let (document, document_id) = window_document(scope, context);
    let id = new_child_frame(scope, &owner);

    let parent_document = {
        let (state, _) = scope.state();
        state
            .dom
            .read(|cx| cx.root(cx.document_of(owner.get(cx.gc))))
    };
    crate::devtools::realm_created(
        scope,
        context,
        context_group,
        false,
        Some(devtools_token),
        &parent_document,
    );

    let (state, _) = scope.state_mut();
    let (parent_doc_id, owner_id) = state.dom.mutate(|cx| {
        let doc = document.get(cx.gc);
        let owner_ref = owner.get(cx.gc);
        let window = cx.window_of(doc).expect("a realm's window");
        let parent_doc = cx.document_of(owner_ref);
        cx.set_initial_about_blank(doc);
        if !opaque {
            cx.set_origin_source(doc, parent_doc);
        }
        dom_api::set_document_sandbox(cx, doc, combined_sandbox);
        cx.set_document_origin_agent_cluster(
            doc,
            opaque || cx.document_origin_agent_cluster(parent_doc),
        );
        cx.set_window_name(window, replicated_name);
        dom_api::fill_initial_about_blank(cx, doc);
        if let Some(shown) = cx.frame(id.0) {
            cx.set_frame_document(shown, doc);
        }
        (cx.node_id(parent_doc), cx.node_id(owner_ref))
    });
    state
        .dom
        .read(|cx| frame_tree::set_tokens(cx, id, new_local.0, devtools_token));
    state
        .frames
        .set(Frame::new(id, global, document.clone(), true));
    if let Some(data) = state.frames.local_root_data_mut(local_root) {
        data.changed = true;
    }
    if let Some(mut layout) = state.layouts.lend_root(local_root) {
        layout.child_frame_created(id, parent_doc_id, owner_id, document, document_id);
        state.layouts.restore_root(local_root, Some(layout));
    }
    Some(id)
}

/// Deletes `remote_token` (browser-driven `DeleteRemoteFrame`), clearing any
/// owner element's remote flag without sending `DidDetachFrame`.
pub(crate) fn delete_remote_frame(
    state: &mut crate::state::State,
    remote_token: RemoteFrameToken,
) -> bool {
    // The local root that embeds it, before it is out of the tree.
    let local_root = state
        .frames
        .remote(&state.dom, remote_token)
        .and_then(|remote| {
            state
                .dom
                .read(|cx| frame_tree::embedding_local_root(cx, remote))
        });
    if state
        .frames
        .detach_remote(&mut state.dom, remote_token)
        .is_none()
    {
        return false;
    }
    if let Some(local_root) = local_root
        && let Some(data) = state.frames.local_root_data_mut(local_root)
    {
        data.changed = true;
    }
    true
}

/// Reports that the local frame showing `document` took focus in its local
/// root (`FrameClient::did_focus_frame`, Blink's
/// `LocalFrameHost::DidFocusFrame`).
pub(crate) fn did_focus_frame(scope: &mut Scope<'_, '_, '_>, document: &NodeRoot) {
    let (state, _) = scope.state_mut();
    let doc_id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let Some((local_root, token)) =
        state
            .frames
            .of_document(&state.dom, doc_id)
            .and_then(|frame| {
                Some((
                    state.frames.local_root_of(&state.dom, frame.id)?,
                    state.frames.token(&state.dom, frame.id)?,
                ))
            })
    else {
        return;
    };
    if let Some(client) = state
        .frames
        .local_root_data_mut(local_root)
        .and_then(|data| data.client.as_mut())
    {
        client.did_focus_frame(token);
    }
}

/// Reports that user input activated the frame showing `document`
/// (`FrameClient::did_notify_user_activation`), to its local root's client.
pub(crate) fn notify_user_activation(scope: &mut Scope<'_, '_, '_>, document: &NodeRoot) {
    let (state, _) = scope.state_mut();
    let doc_id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let Some(local_root) = state
        .frames
        .of_document(&state.dom, doc_id)
        .and_then(|frame| state.frames.local_root_of(&state.dom, frame.id))
    else {
        return;
    };
    if let Some(client) = state
        .frames
        .local_root_data_mut(local_root)
        .and_then(|data| data.client.as_mut())
    {
        client.did_notify_user_activation();
    }
}

/// Reports that the parent focused remote child `<iframe>` `owner`
/// (`FrameClient::focus_remote_frame`).
pub(crate) fn focus_remote_frame(scope: &mut Scope<'_, '_, '_>, owner: &NodeRoot) {
    let (state, _) = scope.state_mut();
    let owner_id = state.dom.read(|cx| cx.node_id(owner.get(cx.gc)));
    let Some((token, local_root)) = state.frames.remote_child_of_owner(&state.dom, owner_id) else {
        return;
    };
    if let Some(client) = state
        .frames
        .local_root_data_mut(local_root)
        .and_then(|data| data.client.as_mut())
    {
        client.focus_remote_frame(token);
    }
}

/// Resets detached frames' realms to V8's default (unique) security token once
/// they leave `state.frames`, so a later `document.domain` change on a shared
/// origin document never leaves a stale matching token on a detached realm.
pub(crate) fn reset_detached_tokens(scope: &mut v8::PinScope<'_, '_>, removed: &[Frame]) {
    for frame in removed {
        v8::Local::new(scope, &frame.context).use_default_security_token();
    }
}

/// Updates the V8 security token of every active realm whose origin document
/// had `document.domain` set (Blink's `LocalWindowProxy::UpdateSecurityOrigin`):
/// resets each to V8's default (unique) token so subsequent cross-realm checks
/// go through `CrossOrigin::may_access` and `dom_api::same_origin_domain`.
pub(crate) fn update_domain_tokens(scope: &mut Scope<'_, '_, '_>) {
    let contexts: Vec<v8::Global<v8::Context>> = {
        let (state, _) = scope.state();
        let changed = state.dom.take_domain_changes();
        if changed.is_empty() {
            return;
        }
        state.dom.read(|cx| {
            state
                .frames
                .iter()
                .filter(|frame| {
                    let origin_id = cx.node_id(cx.origin_document(frame.document.get(cx.gc)));
                    changed.contains(&origin_id)
                })
                .map(|frame| frame.context.clone())
                .collect()
        })
    };
    let v8_scope = scope.scope();
    for context in contexts {
        v8::Local::new(v8_scope, &context).use_default_security_token();
    }
}

/// A realm's V8 security token: its document's origin, so that realms of
/// the same origin reach each other's objects and the others get a
/// `TypeError` from V8's access check.
pub(crate) fn set_security_token(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
    url: &str,
    parent: Option<&v8::Global<v8::Context>>,
    parent_has_domain: bool,
) {
    let inherits = url.starts_with("about:");
    if inherits && let Some(parent) = parent {
        if parent_has_domain {
            context.use_default_security_token();
        } else {
            let parent = v8::Local::new(scope.scope(), parent);
            let token = parent.get_security_token(scope.scope());
            context.set_security_token(token);
        }
        return;
    }
    set_origin_token(
        scope,
        context,
        url::Url::parse(url).ok().map(|url| url.origin()),
    );
}

/// `context`'s security token: `origin`'s (a new one for an opaque
/// origin, as for none).
pub(crate) fn set_origin_token(
    scope: &mut Scope<'_, '_, '_>,
    context: v8::Local<'_, v8::Context>,
    origin: Option<url::Origin>,
) {
    let text = match origin {
        Some(origin) if origin.is_tuple() => origin.ascii_serialization(),
        // An opaque origin's text has a space, which no tuple origin's has.
        _ => {
            let (state, _) = scope.state_mut();
            state.frames.opaque = state.frames.opaque.saturating_add(1);
            format!("opaque {}", state.frames.opaque)
        }
    };
    let scope = scope.scope();
    let token = v8::String::new_from_utf8(scope, text.as_bytes(), v8::NewStringType::Internalized)
        .expect("a string V8 can hold");
    context.set_security_token(token.into());
}

/// `script` run in the realm of the frame `document` is the active
/// document of (HTML's "run a classic script").
pub(crate) fn run_classic_script(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
    script: &dom_api::ClassicScript<'_>,
) {
    if crate::listeners::stopped(scope.scope()) {
        return;
    }
    let realm = {
        let (state, _) = scope.state();
        let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
        state
            .frames
            .of_document(&state.dom, id)
            .map(|frame| frame.context.clone())
    };
    let Some(realm) = realm else {
        return;
    };
    let scope = scope.scope();
    let context = v8::Local::new(scope, &realm);
    let scope = &mut v8::ContextScope::new(scope, context);
    let global = context.global(scope);
    v8::tc_scope!(let scope, scope);
    let (Some(source), Some(name)) = (
        v8::String::new(scope, script.source),
        v8::String::new(scope, script.url),
    ) else {
        return;
    };
    let line_offset = i32::try_from(script.line.saturating_sub(1)).unwrap_or(i32::MAX);
    let options =
        bindings::script_options(scope, import_base_url(script), Some(credentials_of(script)));
    let origin = v8::ScriptOrigin::new(
        scope,
        name.into(),
        line_offset,
        0,
        !script.muted,
        0,
        None,
        false,
        false,
        false,
        options,
    );
    let span = trace_event::trace_event!("EvaluateScript");
    let ran =
        v8::Script::compile(scope, source, Some(&origin)).and_then(|script| script.run(scope));
    drop(span);
    if ran.is_none() {
        crate::listeners::report_caught(scope, crate::listeners::ReportAt::Global(global));
    }
}

/// The base URL a classic script's `import()` resolves against.
pub(crate) fn import_base_url<'a>(script: &dom_api::ClassicScript<'a>) -> &'a str {
    if script.muted {
        "about:blank"
    } else {
        script.base_url.unwrap_or(script.url)
    }
}

/// A classic script's fetch options' credentials mode.
pub(crate) fn credentials_of(script: &dom_api::ClassicScript<'_>) -> &'static str {
    if script.use_credentials {
        "include"
    } else {
        "same-origin"
    }
}
