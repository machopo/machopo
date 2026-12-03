//! The engine's pages, local roots, and browsing contexts (Blink's
//! `blink::Page`, `WebFrameWidgetImpl` / local root `LocalFrame`, and child
//! `LocalFrame`s, each with its `LocalWindowProxy`'s context): each local root
//! owns a subtree of frames (itself plus a child frame for each connected
//! `<iframe>`), its own `EventHandler`, `LoadSink`, `FrameClient`,
//! `StorageHost`, `InputMonitor`, and V8 inspector `context_group`.

use base::SequenceNumber;
use dom::{Dom, NodeId, NodeRoot, Window};
use dom_api::{
    ChildNavigation, DevToolsFrameToken, FrameId, FrameReplicationState, FrameRequest, FrameToken,
    LocalFrameToken, PageId, RemoteFrameInfo, RemoteFrameInit, RemoteFrameToken,
};
use elise::Persistent;

use crate::state::Scope;
use crate::window::create_window_realm;

/// Page-level state shared across all local roots belonging to one page
/// (Blink's `blink::Page`).
pub(crate) struct PageData {
    pub(crate) id: PageId,
    /// Pages in the same browsing context group that may find each other by
    /// name (HTML's related browsing contexts; Blink's `Page::RelatedPages`).
    pub(crate) related: u64,
    /// Whether the page has system focus (each new window starts with it).
    pub(crate) focused: bool,
    /// Whether the page is hidden (`visibilityState`: each new window starts with it).
    pub(crate) hidden: bool,
}

/// Local-root / widget-level state (Blink's `WebFrameWidgetImpl` + local root
/// `LocalFrameView`).
pub(crate) struct LocalRootData {
    pub(crate) id: FrameId,
    pub(crate) page: PageId,
    pub(crate) local_token: LocalFrameToken,
    pub(crate) devtools_token: DevToolsFrameToken,
    /// Whether this local root is the tab's top-level main frame (vs. an
    /// out-of-process subframe local root).
    pub(crate) is_main_frame: bool,
    /// Remote proxy token of this subframe local root's parent in this
    /// renderer (`None` for a main-frame local root).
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

/// A browsing context: its realm, its active document, its owning local root
/// and page, and its parent/iframe (none for a local root).
pub(crate) struct Frame {
    pub(crate) id: FrameId,
    pub(crate) local_root: FrameId,
    pub(crate) page: PageId,
    /// Its IPC instance token (the browser's for a local root, freshly drawn
    /// for a child iframe).
    pub(crate) token: LocalFrameToken,
    /// Its stable DevTools frame token.
    pub(crate) devtools_token: DevToolsFrameToken,
    pub(crate) context: v8::Global<v8::Context>,
    pub(crate) document: NodeRoot,
    document_id: NodeId,
    pub(crate) parent: Option<FrameId>,
    pub(crate) owner: Option<NodeRoot>,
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
    let found = state.frames.get_mut(frame)?;
    let pending = found.navigation.take_if(|pending| pick(pending))?;
    if found.parent.is_some() {
        let document = found.document.clone();
        state
            .dom
            .mutate(|cx| cx.set_frame_navigating(document.get(cx.gc), false));
    }
    Some(pending)
}

/// A remote browsing-context proxy representing a frame hosted in another
/// renderer process (Blink's `blink::RemoteFrame`).
pub(crate) struct RemoteFrame {
    pub(crate) token: RemoteFrameToken,
    pub(crate) devtools_token: DevToolsFrameToken,
    pub(crate) page: PageId,
    /// Owning local root when this proxy is attached to an `<iframe>` inside a
    /// local document of this renderer; `None` for ancestor/sibling proxies.
    pub(crate) local_root: Option<FrameId>,
    pub(crate) parent: Option<FrameToken>,
    pub(crate) owner: Option<NodeRoot>,
    pub(crate) owner_id: Option<NodeId>,
    pub(crate) is_main_frame: bool,
    pub(crate) replication: FrameReplicationState,
    pub(crate) surface_id: Option<dom_api::SurfaceId>,
    pub(crate) crashed: bool,
    /// Its window, which script reaches (`dom::RemoteWindow`): where it is
    /// among the windows is the DOM's to tell, `parent` above only names
    /// what the browser said, for the proxies that go with a local frame.
    pub(crate) window: Persistent<dom::RemoteWindow>,
}

impl RemoteFrame {
    pub(crate) fn info(&self) -> RemoteFrameInfo {
        RemoteFrameInfo {
            token: self.token,
            devtools_token: self.devtools_token,
            page: self.page,
            parent: self.parent,
            owner: self.owner_id,
            is_main_frame: self.is_main_frame,
            replication: self.replication.clone(),
            surface_id: self.surface_id,
            crashed: self.crashed,
        }
    }
}

pub(crate) struct Frames {
    frames: Vec<Frame>,
    remote_frames: Vec<RemoteFrame>,
    pages: Vec<PageData>,
    local_roots: Vec<LocalRootData>,
    page_ids: SequenceNumber<u64>,
    frame_ids: SequenceNumber<u64>,
    context_groups: SequenceNumber<i32>,
    /// Numbers groups of related pages (`PageData::related`).
    related_groups: SequenceNumber<u64>,
    /// The opaque origins made, numbered.
    opaque: u64,
}

impl Frames {
    pub(crate) fn new() -> Self {
        Self {
            frames: Vec::new(),
            remote_frames: Vec::new(),
            pages: Vec::new(),
            local_roots: Vec::new(),
            page_ids: SequenceNumber::starting_at(1),
            frame_ids: SequenceNumber::starting_at(1),
            context_groups: SequenceNumber::starting_at(1),
            related_groups: SequenceNumber::starting_at(1),
            opaque: 0,
        }
    }

    pub(crate) fn create_page(&mut self) -> PageId {
        let id = PageId(self.page_ids.get_next());
        let related = self.related_groups.get_next();
        self.pages.push(PageData {
            id,
            related,
            focused: false,
            hidden: false,
        });
        id
    }

    /// Creates a page opened by script in `opener_frame`, joining the opener's
    /// related-page group (`Blink`'s `Page::RelatedPages`).
    pub(crate) fn create_opened_page(
        &mut self,
        opener_frame: FrameId,
        focused: bool,
        hidden: bool,
    ) -> PageId {
        let related = self
            .page_of(opener_frame)
            .and_then(|page| self.page(page))
            .map(|page| page.related)
            .unwrap_or_else(|| self.related_groups.get_next());
        let id = PageId(self.page_ids.get_next());
        self.pages.push(PageData {
            id,
            related,
            focused,
            hidden,
        });
        id
    }

    /// Top-level documents of pages related to the page showing `document`
    /// (`PageData::related`), excluding `document`'s own page, in creation
    /// order.
    pub(crate) fn related_top_documents(&self, document: NodeId) -> Vec<NodeRoot> {
        let Some(page_id) = self
            .of_document(document)
            .and_then(|frame| self.page_of(frame.id))
        else {
            return Vec::new();
        };
        let Some(related) = self.page(page_id).map(|page| page.related) else {
            return Vec::new();
        };
        self.pages
            .iter()
            .filter(|other| other.related == related && other.id != page_id)
            .flat_map(|other| {
                self.local_roots
                    .iter()
                    .filter(move |root| root.page == other.id && root.is_main_frame)
                    .filter_map(|root| Some(self.get(root.id)?.document.clone()))
            })
            .collect()
    }

    pub(crate) fn close_page(&mut self, page: PageId) {
        self.pages.retain(|p| p.id != page);
        self.remote_frames.retain(|rf| rf.page != page);
    }

    pub(crate) fn page(&self, page: PageId) -> Option<&PageData> {
        self.pages.iter().find(|p| p.id == page)
    }

    pub(crate) fn page_mut(&mut self, page: PageId) -> Option<&mut PageData> {
        self.pages.iter_mut().find(|p| p.id == page)
    }

    pub(crate) fn create_local_root(
        &mut self,
        page: PageId,
        local_token: LocalFrameToken,
        devtools_token: DevToolsFrameToken,
    ) -> FrameId {
        let id = FrameId(self.frame_ids.get_next());
        let context_group = self.context_groups.get_next();
        self.local_roots.push(LocalRootData {
            id,
            page,
            local_token,
            devtools_token,
            is_main_frame: true,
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
        });
        id
    }

    /// A proxy `remote` joins the engine's.
    pub(crate) fn push_remote(&mut self, remote: RemoteFrame) {
        self.remote_frames.push(remote);
    }

    pub(crate) fn configure_local_root(
        &mut self,
        root: FrameId,
        is_main_frame: bool,
        remote_parent: Option<RemoteFrameToken>,
        replication: FrameReplicationState,
        replaces: Option<RemoteFrameToken>,
    ) {
        if let Some(data) = self.local_root_data_mut(root) {
            data.is_main_frame = is_main_frame;
            data.remote_parent = remote_parent;
            data.replication = replication;
            data.replaces = replaces;
        }
    }

    /// Whether `frame` is the tab's top-level main frame (a local root with
    /// `is_main_frame == true`). Out-of-process subframe local roots and
    /// same-process child iframes both return `false`.
    pub(crate) fn is_main_frame(&self, frame: FrameId) -> bool {
        self.local_root_data(frame)
            .is_some_and(|data| data.is_main_frame)
    }

    /// The proxy `init` tells of again, if there is one already: what the
    /// browser says of it now. Its window, for its name.
    fn update_remote_frame(
        &mut self,
        init: &RemoteFrameInit,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let existing = self
            .remote_frames
            .iter_mut()
            .find(|rf| rf.token == init.token)?;
        existing.devtools_token = init.devtools_token;
        existing.page = init.page;
        existing.parent = init.parent;
        existing.is_main_frame = init.is_main_frame;
        existing.replication = init.replication.clone();
        existing.crashed = false;
        Some(existing.window.clone())
    }

    pub(crate) fn remote(&self, token: RemoteFrameToken) -> Option<&RemoteFrame> {
        self.remote_frames.iter().find(|rf| rf.token == token)
    }

    pub(crate) fn remote_of_owner(&self, owner: NodeId) -> Option<&RemoteFrame> {
        self.remote_frames
            .iter()
            .find(|rf| rf.owner_id == Some(owner))
    }

    pub(crate) fn remove_remote(&mut self, token: RemoteFrameToken) -> Option<RemoteFrame> {
        let pos = self.remote_frames.iter().position(|rf| rf.token == token)?;
        Some(self.remote_frames.remove(pos))
    }

    pub(crate) fn update_replication_state(
        &mut self,
        token: RemoteFrameToken,
        replication: FrameReplicationState,
    ) -> Option<Persistent<dom::RemoteWindow>> {
        let rf = self.remote_frames.iter_mut().find(|rf| rf.token == token)?;
        rf.replication = replication;
        rf.crashed = false;
        Some(rf.window.clone())
    }

    pub(crate) fn mark_remote_crashed(&mut self, token: RemoteFrameToken) -> bool {
        let Some(rf) = self.remote_frames.iter_mut().find(|rf| rf.token == token) else {
            return false;
        };
        rf.crashed = true;
        rf.surface_id = None;
        true
    }

    pub(crate) fn set_remote_surface(
        &mut self,
        token: RemoteFrameToken,
        surface_id: Option<dom_api::SurfaceId>,
    ) -> bool {
        let Some(rf) = self.remote_frames.iter_mut().find(|rf| rf.token == token) else {
            return false;
        };
        rf.surface_id = surface_id;
        if surface_id.is_some() {
            rf.crashed = false;
        }
        true
    }

    pub(crate) fn remote_frames_of_local_root(
        &self,
        root: FrameId,
    ) -> Vec<dom_api::RemoteFrameAttachment> {
        self.remote_frames
            .iter()
            .filter_map(|rf| {
                (rf.local_root == Some(root)).then_some(dom_api::RemoteFrameAttachment {
                    token: rf.token,
                    owner: rf.owner_id?,
                    surface_id: rf.surface_id,
                    crashed: rf.crashed,
                })
            })
            .collect()
    }

    pub(crate) fn has_local_root(&self, root: FrameId) -> bool {
        self.local_roots.iter().any(|r| r.id == root)
    }

    pub(crate) fn first_local_root(&self) -> Option<FrameId> {
        self.local_roots.first().map(|r| r.id)
    }

    pub(crate) fn local_root_ids(&self) -> Vec<FrameId> {
        self.local_roots.iter().map(|r| r.id).collect()
    }

    pub(crate) fn local_roots_of_page(&self, page: PageId) -> Vec<FrameId> {
        self.local_roots
            .iter()
            .filter(|r| r.page == page)
            .map(|r| r.id)
            .collect()
    }

    pub(crate) fn local_root_data(&self, root: FrameId) -> Option<&LocalRootData> {
        self.local_roots.iter().find(|r| r.id == root)
    }

    pub(crate) fn local_root_data_mut(&mut self, root: FrameId) -> Option<&mut LocalRootData> {
        self.local_roots.iter_mut().find(|r| r.id == root)
    }

    pub(crate) fn root_of_context_group(&self, group: i32) -> Option<FrameId> {
        self.local_roots
            .iter()
            .find(|r| r.context_group == group)
            .map(|r| r.id)
    }

    pub(crate) fn local_root_of(&self, frame: FrameId) -> Option<FrameId> {
        if self.has_local_root(frame) {
            return Some(frame);
        }
        self.get(frame).map(|frame| frame.local_root)
    }

    pub(crate) fn page_of(&self, frame: FrameId) -> Option<PageId> {
        if let Some(root) = self.local_root_data(frame) {
            return Some(root.page);
        }
        self.get(frame).map(|frame| frame.page)
    }

    pub(crate) fn context_group_of(&self, frame: FrameId) -> Option<i32> {
        let root = self.local_root_of(frame)?;
        self.local_root_data(root).map(|data| data.context_group)
    }

    /// All frames' numbers across every local root, in creation order.
    pub(crate) fn ids(&self) -> Vec<FrameId> {
        let mut ids: Vec<FrameId> = self.frames.iter().map(|frame| frame.id).collect();
        ids.sort_unstable();
        ids
    }

    /// The frames belonging to local root `root`, in creation order (`root` first).
    pub(crate) fn ids_in(&self, root: FrameId) -> Vec<FrameId> {
        let mut ids: Vec<FrameId> = self
            .frames
            .iter()
            .filter(|frame| frame.local_root == root)
            .map(|frame| frame.id)
            .collect();
        ids.sort_unstable();
        ids
    }

    pub(crate) fn get(&self, id: FrameId) -> Option<&Frame> {
        self.frames.iter().find(|frame| frame.id == id)
    }

    pub(crate) fn get_mut(&mut self, id: FrameId) -> Option<&mut Frame> {
        self.frames.iter_mut().find(|frame| frame.id == id)
    }

    /// Local root `root`'s document's title told to its frame client, if it
    /// changed (`dom_api::document_loader::tell_title`, or directly on the
    /// initial `about:blank` document before any `DocumentLoader` exists).
    pub(crate) fn tell_title(&mut self, root: FrameId, dom: &Dom) {
        let Self {
            frames,
            local_roots,
            ..
        } = self;
        let Some(root_data) = local_roots.iter_mut().find(|r| r.id == root) else {
            return;
        };
        if !root_data.is_main_frame {
            return;
        }
        let Some(client) = root_data.client.as_deref_mut() else {
            return;
        };
        let Some(frame) = frames.iter_mut().find(|frame| frame.id == root) else {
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
    pub(crate) fn token(&self, id: FrameId) -> Option<LocalFrameToken> {
        if let Some(root) = self.local_root_data(id) {
            return Some(root.local_token);
        }
        self.get(id).map(|frame| frame.token)
    }

    /// The stable DevTools token of frame `id` (local root or child frame).
    pub(crate) fn devtools_token(&self, id: FrameId) -> Option<DevToolsFrameToken> {
        if let Some(root) = self.local_root_data(id) {
            return Some(root.devtools_token);
        }
        self.get(id).map(|frame| frame.devtools_token)
    }

    /// Child frame `id` has its new document `document`: its local root's
    /// client hears of it (`FrameClient::child_document_created`).
    pub(crate) fn tell_document_created(&mut self, id: FrameId, document: NodeId) {
        let Some(root) = self.local_root_of(id) else {
            return;
        };
        let Some(token) = self.devtools_token(id) else {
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
    pub(crate) fn of_token(&self, token: LocalFrameToken) -> Option<FrameId> {
        if let Some(root) = self.local_roots.iter().find(|r| r.local_token == token) {
            return Some(root.id);
        }
        self.frames
            .iter()
            .find(|frame| frame.token == token)
            .map(|frame| frame.id)
    }

    /// The active document of the local frame with `token` inside local root
    /// `root`, if it exists in that local root's subtree.
    pub(crate) fn document_of_token_in(
        &self,
        root: FrameId,
        token: LocalFrameToken,
    ) -> Option<NodeRoot> {
        self.frames
            .iter()
            .find(|frame| frame.local_root == root && frame.token == token)
            .map(|frame| frame.document.clone())
    }

    /// The owner `<iframe>` element of the remote frame `token` attached inside
    /// local root `root`, if any.
    pub(crate) fn remote_owner_of_token_in(
        &self,
        root: FrameId,
        token: RemoteFrameToken,
    ) -> Option<NodeRoot> {
        self.remote_frames
            .iter()
            .find(|rf| rf.local_root == Some(root) && rf.token == token)
            .and_then(|rf| rf.owner.clone())
    }

    /// All frames across all local roots, in creation order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = &Frame> {
        self.frames.iter()
    }

    /// The frames belonging to local root `root`, in creation order.
    pub(crate) fn iter_in(&self, root: FrameId) -> impl Iterator<Item = &Frame> {
        self.frames
            .iter()
            .filter(move |frame| frame.local_root == root)
    }

    /// The frame whose active document is `document`.
    pub(crate) fn of_document(&self, document: NodeId) -> Option<&Frame> {
        self.frames
            .iter()
            .find(|frame| frame.document_id == document)
    }

    pub(crate) fn of_document_mut(&mut self, document: NodeId) -> Option<&mut Frame> {
        self.frames
            .iter_mut()
            .find(|frame| frame.document_id == document)
    }

    /// `frame`'s realm and document are these now (a new one's, or one it
    /// navigated to): keeps its existing navigation, and its modules if the
    /// realm stayed (the initial `about:blank`'s window reused).
    pub(crate) fn set(&mut self, mut frame: Frame) {
        match self.frames.iter_mut().find(|old| old.id == frame.id) {
            Some(old) => {
                frame.token = old.token;
                frame.devtools_token = old.devtools_token;
                frame.navigation = old.navigation.take();
                if old.context == frame.context {
                    frame.modules = old.modules.take();
                }
                *old = frame;
            }
            None => self.frames.push(frame),
        }
    }

    /// Local root `root`'s child frames (both local and remote proxies owned
    /// within `root`'s documents) gone when `root` commits a new document:
    /// `root`'s client is told of its direct detached children, leaving all
    /// other local roots untouched. Returns the removed local frames so the
    /// caller can reset their detached security tokens.
    pub(crate) fn clear_children(&mut self, root: FrameId) -> Vec<Frame> {
        let root_token = self.token(root);
        let (removed, kept): (Vec<Frame>, Vec<Frame>) = std::mem::take(&mut self.frames)
            .into_iter()
            .partition(|frame| frame.local_root == root && frame.id != root);
        self.frames = kept;
        let (removed_remotes, kept_remotes): (Vec<RemoteFrame>, Vec<RemoteFrame>) =
            std::mem::take(&mut self.remote_frames)
                .into_iter()
                .partition(|rf| rf.local_root == Some(root));
        self.remote_frames = kept_remotes;
        let direct_remotes: Vec<RemoteFrameToken> = root_token
            .map(|tok| {
                removed_remotes
                    .iter()
                    .filter(|rf| rf.parent == Some(FrameToken::Local(tok)))
                    .map(|rf| rf.token)
                    .collect()
            })
            .unwrap_or_default();
        self.tell_removed(root, &removed, &direct_remotes, root);
        removed
    }

    /// Removes local root `root` and every frame (and owned remote proxy) in
    /// its subtree, returning its `LocalRootData` and all removed local frames.
    pub(crate) fn remove_local_root(
        &mut self,
        root: FrameId,
    ) -> Option<(LocalRootData, Vec<Frame>)> {
        let index = self.local_roots.iter().position(|r| r.id == root)?;
        let data = self.local_roots.remove(index);
        let (removed, kept): (Vec<Frame>, Vec<Frame>) = std::mem::take(&mut self.frames)
            .into_iter()
            .partition(|frame| frame.local_root == root);
        self.frames = kept;
        self.remote_frames.retain(|rf| rf.local_root != Some(root));
        Some((data, removed))
    }

    /// `root`'s host told of `removed` (and direct remote children
    /// `direct_remotes`), the frames that were in `parent`'s document: its
    /// client at once, once for each direct child of `parent`; its `changed`
    /// flag set.
    fn tell_removed(
        &mut self,
        root: FrameId,
        removed: &[Frame],
        direct_remotes: &[RemoteFrameToken],
        parent: FrameId,
    ) {
        let Some(data) = self.local_root_data_mut(root) else {
            return;
        };
        if !removed.is_empty() || !direct_remotes.is_empty() {
            data.changed = true;
        }
        if let Some(client) = &mut data.client {
            for child in removed.iter().filter(|frame| frame.parent == Some(parent)) {
                client.frame_detached(FrameToken::Local(child.token));
            }
            for &remote in direct_remotes {
                client.frame_detached(FrameToken::Remote(remote));
            }
        }
    }

    /// Removes all `RemoteFrame`s whose `parent` is one of `parent_tokens`
    /// (local frames being detached or swapped out), returning them so the
    /// caller can clear DOM remote flags and notify the browser where needed.
    fn remove_remote_children_of(&mut self, parent_tokens: &[LocalFrameToken]) -> Vec<RemoteFrame> {
        if parent_tokens.is_empty() {
            return Vec::new();
        }
        let (removed, kept): (Vec<RemoteFrame>, Vec<RemoteFrame>) =
            std::mem::take(&mut self.remote_frames)
                .into_iter()
                .partition(|rf| {
                    rf.parent
                        .and_then(FrameToken::as_local)
                        .is_some_and(|parent| parent_tokens.contains(&parent))
                });
        self.remote_frames = kept;
        removed
    }

    fn next_id(&mut self) -> FrameId {
        FrameId(self.frame_ids.get_next())
    }

    /// `frame` and the frames in it, gone: taken out.
    fn remove(&mut self, frame: FrameId) -> Vec<Frame> {
        self.remove_below(frame, true)
    }

    /// The frames inside `frame`'s document, taken out (and those inside
    /// theirs): `frame` itself stays.
    fn remove_descendants(&mut self, frame: FrameId) -> Vec<Frame> {
        self.remove_below(frame, false)
    }

    /// `frame` (if `with_it`) and every frame below it, taken out.
    fn remove_below(&mut self, frame: FrameId, with_it: bool) -> Vec<Frame> {
        let mut gone = vec![frame];
        let mut at = 0;
        while let Some(&parent) = gone.get(at) {
            gone.extend(
                self.frames
                    .iter()
                    .filter(|frame| frame.parent == Some(parent))
                    .map(|frame| frame.id),
            );
            at = at.saturating_add(1);
        }
        if !with_it {
            gone.remove(0);
        }
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.frames)
            .into_iter()
            .partition(|frame| gone.contains(&frame.id));
        self.frames = kept;
        removed
    }
}

impl Frame {
    #[expect(clippy::too_many_arguments, reason = "internal frame record fields")]
    pub(crate) fn new(
        id: FrameId,
        local_root: FrameId,
        page: PageId,
        token: LocalFrameToken,
        devtools_token: DevToolsFrameToken,
        context: v8::Global<v8::Context>,
        document: NodeRoot,
        document_id: NodeId,
        parent: Option<FrameId>,
        owner: Option<NodeRoot>,
        initial: bool,
    ) -> Self {
        Self {
            id,
            local_root,
            page,
            token,
            devtools_token,
            context,
            document,
            document_id,
            parent,
            owner,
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
    state.frames.of_document(doc).map(|frame| frame.local_root)
}

/// HTML's "create a new child navigable" for `owner`: a realm whose global
/// is a window of a new HTML document at `about:blank`, its time origin
/// now, the child of the frame showing `owner`'s document; the host told.
/// None if no frame shows that document.
pub(crate) fn create_child(scope: &mut Scope<'_, '_, '_>, owner: &NodeRoot) -> Option<NodeRoot> {
    let (parent, local_root, page, context_group) = {
        let (state, _) = scope.state();
        let document = state
            .dom
            .read(|cx| cx.node_id(cx.document_of(owner.get(cx.gc))));
        let parent_frame = state.frames.of_document(document)?;
        let context_group = state
            .frames
            .local_root_data(parent_frame.local_root)?
            .context_group;
        (
            parent_frame.id,
            parent_frame.local_root,
            parent_frame.page,
            context_group,
        )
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
    let id = scope.state_mut().0.frames.next_id();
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
        let parent_token = state.frames.token(parent);
        let parent_devtools = state.frames.devtools_token(parent);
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
    // The page's system focus, visibility, and page id, inherited from its
    // parent / page.
    state.dom.mutate(|cx| {
        let doc = document.get(cx.gc);
        cx.set_document_page(doc, page.0);
        let window = cx.window_of(doc).expect("a realm's window");
        let parent_doc = cx.document_of(owner.get(cx.gc));
        let parent = cx.window_of(parent_doc);
        let focused = parent.is_some_and(|parent| cx.page_focused(parent));
        cx.set_page_focused(window, focused);
        cx.set_page_hidden(window, parent.is_some_and(|parent| cx.page_hidden(parent)));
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
    state.frames.set(Frame::new(
        id,
        local_root,
        page,
        token,
        devtools_token,
        global,
        document.clone(),
        document_id,
        Some(parent),
        Some(owner.clone()),
        true,
    ));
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

/// The DOM told `page`'s browsing context group (its related pages',
/// `PageData::related`): its windows' agent clusters are of it.
pub(crate) fn tell_page_group(state: &crate::state::State, page: PageId) {
    if let Some(data) = state.frames.page(page) {
        let group = data.related;
        state.dom.read(|cx| cx.set_page_group(page.0, group));
    }
}

/// Top-level documents of pages related to `document`'s
/// (`Frames::related_top_documents`).
pub(crate) fn related_top_documents(
    scope: &mut Scope<'_, '_, '_>,
    document: &NodeRoot,
) -> Vec<NodeRoot> {
    let (state, _) = scope.state();
    let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    state.frames.related_top_documents(id)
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
    state
        .frames
        .remote_frames
        .iter()
        .filter(|rf| rf.is_main_frame)
        .map(|rf| rf.window.clone())
        .collect()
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
            .of_document(opener_id)
            .map(|frame| (frame.id, frame.local_root))
        else {
            return dom_api::OpenedWindow::Blocked;
        };
        let Some(token) = state.frames.token(frame) else {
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
    let (page_id, root, context_group) = {
        let (state, _) = scope.state_mut();
        let page_id = state
            .frames
            .create_opened_page(opener_frame, focused, hidden);
        tell_page_group(state, page_id);
        let root = state
            .frames
            .create_local_root(page_id, local_token, devtools_token);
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
        (page_id, root, context_group)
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
    let (document, document_id) = window_document(scope, context);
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
        cx.set_document_page(doc, page_id.0);
        let window = cx.window_of(doc).expect("a realm's window");
        cx.set_page_focused(window, focused);
        cx.set_page_hidden(window, hidden);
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
    state.frames.set(Frame::new(
        root,
        root,
        page_id,
        local_token,
        devtools_token,
        global,
        document.clone(),
        document_id,
        None,
        None,
        true,
    ));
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
        .and_then(|document| state.frames.of_document(document))
        .map(|frame| (frame.id, frame.local_root))
    {
        let Some(token) = state.frames.token(id) else {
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
    if let Some((remote_token, local_root)) = state
        .frames
        .remote_of_owner(owner_id)
        .and_then(|rf| Some((rf.token, rf.local_root?)))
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
    if let Some(frame) = document.and_then(|document| state.frames.of_document(document)) {
        let (id, local_root, parent, initial, frame_document) = (
            frame.id,
            frame.local_root,
            frame.parent,
            frame.initial,
            frame.document.clone(),
        );
        let here = state
            .dom
            .read(|cx| dom_api::child_navigation_here(cx, frame_document.get(cx.gc), &navigation));
        let token = state.frames.token(id);
        let asked = dom_api::ChildNavigationAsked {
            frame: token.map(FrameToken::Local),
            parent: parent.and_then(|parent| state.frames.token(parent)),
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
    let (remote_token, local_root) = state
        .frames
        .remote_of_owner(owner_id)
        .and_then(|rf| Some((rf.token, rf.local_root?)))?;
    let parent_token = state
        .frames
        .of_document(owner_doc_id)
        .map(|parent| parent.token);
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
    let Some((frame, local_root)) = state.frames.of_document(id).map(|f| (f.id, f.local_root))
    else {
        return;
    };
    let is_top = state.frames.is_main_frame(frame);
    let initiator_document = initiator.clone();
    let initiator = match state.frames.of_document(by) {
        Some(initiator) => initiator.id,
        None if matches!(navigation, dom::FrameNavigation::To { .. }) => return,
        None => frame,
    };
    let asked = dom_api::NavigationAsked {
        frame: state.frames.token(frame),
        initiator: state.frames.token(initiator),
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
        .of_document(id)
        .map(|frame| (frame.id, frame.local_root))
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
    let frame = state.frames.of_document(id)?;
    let token = frame.token;
    let host = state
        .frames
        .local_root_data(frame.local_root)?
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
                    .iter()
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
                    .of_document(document)
                    .map(|f| (f.id, f.local_root, f.devtools_token))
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
                        .and_then(|sent| state.frames.of_document(sent.document))
                        .map(|frame| frame.local_root);
                    if let Some(sink) = root
                        .and_then(|root| state.frames.local_root_data_mut(root))
                        .and_then(|data| data.load_sink.as_mut())
                    {
                        sink.cancel_fetch(request_id);
                    } else if let Some(sink) = state
                        .frames
                        .local_roots
                        .iter_mut()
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
    dom_api::send_image_fetches_for(
        &mut state.dom,
        sink.as_mut(),
        |document| match frames.of_document(document) {
            Some(frame) => frame.local_root == root,
            None => true,
        },
        &|document| {
            let frame = frames.of_document(document).map_or(root, |frame| frame.id);
            (
                frame,
                frames.devtools_token(frame).map(|token| token.to_string()),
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
    dom_api::send_script_fetches_for(
        &mut state.dom,
        sink.as_mut(),
        |document| {
            frames
                .of_document(document)
                .is_some_and(|frame| frame.local_root == root)
        },
        &|document| {
            let frame = frames.of_document(document)?;
            if frame.local_root != root {
                return None;
            }
            Some((
                frame.id,
                Some(frame.devtools_token.to_string()),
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
    let Some((local_root, token, document)) = state
        .frames
        .get(frame)
        .map(|f| (f.local_root, f.devtools_token, f.document.clone()))
    else {
        return;
    };
    let is_top = state.frames.is_main_frame(frame);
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
        .iter_in(root)
        .map(|frame| {
            (
                frame.id,
                Some(frame.devtools_token.to_string()),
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
        state.frames.of_document(id).map(|frame| frame.id)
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
        state
            .frames
            .iter()
            .filter(|child| child.parent == Some(frame))
            .map(|child| child.id)
            .collect()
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

pub(crate) fn discard_child(scope: &mut Scope<'_, '_, '_>, document: &NodeRoot) {
    let (state, _) = scope.state_mut();
    let id = state.dom.read(|cx| cx.node_id(document.get(cx.gc)));
    let Some((frame, local_root, parent)) = state
        .frames
        .of_document(id)
        .filter(|frame| frame.parent.is_some())
        .map(|frame| (frame.id, frame.local_root, frame.parent))
    else {
        return;
    };
    let removed = state.frames.remove(frame);
    let removed_tokens: Vec<LocalFrameToken> = removed.iter().map(|f| f.token).collect();
    let removed_remotes = state.frames.remove_remote_children_of(&removed_tokens);
    state.dom.mutate(|cx| {
        for rf in &removed_remotes {
            cx.detach_remote_window(rf.window.get(cx.gc));
        }
    });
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
    state
        .frames
        .tell_removed(local_root, &removed, &[], parent.unwrap_or(local_root));
    // No longer shown: its local root's layout drops its view of it.
    if let Some(mut layout) = state.layouts.lend_root(local_root) {
        layout.child_frame_removed(frame);
        state.layouts.restore_root(local_root, Some(layout));
    }
    // Their realms have gone for the inspector too.
    reset_detached_tokens(scope.scope(), &removed);
    for removed in &removed {
        crate::devtools::realm_destroyed(scope.scope(), &removed.context);
    }
}

/// An `<iframe>` hosting an out-of-process `RemoteFrame` was removed from the
/// DOM: drop its proxy entry and notify the browser via
/// `FrameClient::frame_detached(FrameToken::Remote(..))`.
pub(crate) fn discard_remote_child(scope: &mut Scope<'_, '_, '_>, owner: &NodeRoot) {
    let (state, _) = scope.state_mut();
    let owner_id = state.dom.read(|cx| cx.node_id(owner.get(cx.gc)));
    let Some(token) = state.frames.remote_of_owner(owner_id).map(|rf| rf.token) else {
        return;
    };
    let Some(removed) = state.frames.remove_remote(token) else {
        return;
    };
    if let Some(local_root) = removed.local_root
        && let Some(data) = state.frames.local_root_data_mut(local_root)
    {
        data.changed = true;
        if let Some(client) = data.client.as_mut() {
            client.frame_detached(FrameToken::Remote(removed.token));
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
            .of_token(local)
            .and_then(|id| state.frames.get(id))
            .map(|frame| WindowRoot::Local(frame.document.clone())),
        FrameToken::Remote(remote) => state
            .frames
            .remote(remote)
            .map(|rf| WindowRoot::Remote(rf.window.clone())),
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
        .filter(|existing| state.frames.is_main_frame(existing.id))
        .map(|existing| existing.document.clone())
        .collect();
    let remotes: Vec<Persistent<dom::RemoteWindow>> = state
        .frames
        .remote_frames
        .iter()
        .map(|rf| rf.window.clone())
        .collect();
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
        && let Some(id) = state.frames.of_token(local)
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
        .filter(|existing| state.frames.is_main_frame(existing.id))
        .map(|existing| existing.document.clone())
        .collect();
    let remotes: Vec<Persistent<dom::RemoteWindow>> = state
        .frames
        .remote_frames
        .iter()
        .map(|rf| rf.window.clone())
        .collect();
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
    let Some(local_root) = state.frames.local_root_of(frame) else {
        return;
    };
    let frame_token = state.frames.token(frame);
    let removed = state.frames.remove_descendants(frame);
    let mut parent_tokens: Vec<LocalFrameToken> = removed.iter().map(|f| f.token).collect();
    if let Some(tok) = frame_token {
        parent_tokens.push(tok);
    }
    let removed_remotes = state.frames.remove_remote_children_of(&parent_tokens);
    state.dom.mutate(|cx| {
        for rf in &removed_remotes {
            cx.detach_remote_window(rf.window.get(cx.gc));
        }
    });
    let direct_remotes: Vec<RemoteFrameToken> = frame_token
        .map(|tok| {
            removed_remotes
                .iter()
                .filter(|rf| rf.parent == Some(FrameToken::Local(tok)))
                .map(|rf| rf.token)
                .collect()
        })
        .unwrap_or_default();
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
    state
        .frames
        .tell_removed(local_root, &removed, &direct_remotes, frame);
    reset_detached_tokens(scope.scope(), &removed);
    for removed in &removed {
        crate::devtools::realm_destroyed(scope.scope(), &removed.context);
    }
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
    if let Some(window) = state.frames.update_remote_frame(&init) {
        let name = init.replication.name.clone();
        let origin = replicated_origin(&init.replication);
        state.dom.mutate(|cx| {
            cx.set_remote_window_name(window.get(cx.gc), name);
            cx.set_remote_window_origin(window.get(cx.gc), origin);
        });
        return;
    }
    let parent = match init.parent {
        Some(FrameToken::Remote(parent)) => state.frames.remote(parent).map(|rf| rf.window.clone()),
        _ => None,
    };
    // The sibling before it: a proxy's window, or a local root's document's.
    let previous_remote = match init.previous_sibling {
        Some(FrameToken::Remote(previous)) => {
            state.frames.remote(previous).map(|rf| rf.window.clone())
        }
        _ => None,
    };
    let previous_local = match init.previous_sibling {
        Some(FrameToken::Local(previous)) => state
            .frames
            .of_token(previous)
            .and_then(|id| state.frames.get(id))
            .map(|frame| frame.document.clone()),
        _ => None,
    };
    let window = state.dom.mutate(|cx| {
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
            None => dom::RemoteWindowParent::None,
        };
        let window = cx.create_remote_window(init.token.0, init.replication.name.clone(), parent);
        cx.set_remote_window_origin(window, replicated_origin(&init.replication));
        Persistent::new(cx.gc, window)
    });
    crate::window::create_remote_window_proxy(scope.scope(), &window, None);
    let (state, _) = scope.state_mut();
    state.frames.remote_frames.push(RemoteFrame {
        token: init.token,
        devtools_token: init.devtools_token,
        page: init.page,
        local_root: None,
        parent: init.parent,
        owner: None,
        owner_id: None,
        is_main_frame: init.is_main_frame,
        replication: init.replication,
        surface_id: None,
        crashed: false,
        window,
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
        let id = state.frames.of_token(local_token)?;
        let frame = state.frames.get(id)?;
        if frame.parent.is_none() || frame.owner.is_none() {
            return None;
        }
        id
    };
    unload_frame(scope, frame_id);

    let (state, _) = scope.state_mut();
    // Re-check after unload handlers ran (script may have removed the iframe).
    let (local_root, page, parent_id, owner, devtools_token, context) = {
        let frame = state.frames.get(frame_id)?;
        (
            frame.local_root,
            frame.page,
            frame.parent?,
            frame.owner.clone()?,
            frame.devtools_token,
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
    let parent_token = state.frames.token(parent_id)?;
    let removed = state.frames.remove(frame_id);
    let removed_tokens: Vec<LocalFrameToken> = removed.iter().map(|f| f.token).collect();
    let removed_remotes = state.frames.remove_remote_children_of(&removed_tokens);
    let (owner_id, window) = state.dom.mutate(|cx| {
        for rf in &removed_remotes {
            cx.detach_remote_window(rf.window.get(cx.gc));
        }
        let owner_ref = owner.get(cx.gc);
        let _ = cx.discard_content_document(owner_ref);
        let window = cx.create_remote_window(
            remote_token.0,
            replication.name.clone(),
            dom::RemoteWindowParent::Owner(owner_ref),
        );
        cx.set_remote_window_origin(window, replicated_origin(&replication));
        (cx.node_id(owner_ref), Persistent::new(cx.gc, window))
    });
    terminate_workers(state, removed.iter().map(|f| &f.document));
    clear_openers_to(state, removed.iter().map(|f| &f.document));
    if let Some(sink) = state
        .frames
        .local_root_data(local_root)
        .and_then(|data| data.load_sink.as_ref())
    {
        for removed in &removed {
            sink.frame_gone(removed.id);
        }
    }
    if let Some(mut layout) = state.layouts.lend_root(local_root) {
        layout.child_frame_removed(frame_id);
        state.layouts.restore_root(local_root, Some(layout));
    }
    reset_detached_tokens(scope.scope(), &removed);
    for removed in &removed {
        crate::devtools::realm_destroyed(scope.scope(), &removed.context);
    }
    crate::window::create_remote_window_proxy(scope.scope(), &window, Some(proxy));

    let (state, _) = scope.state_mut();
    state.frames.remote_frames.push(RemoteFrame {
        token: remote_token,
        devtools_token,
        page,
        local_root: Some(local_root),
        parent: Some(FrameToken::Local(parent_token)),
        owner: Some(owner),
        owner_id: Some(owner_id),
        is_main_frame: false,
        replication,
        surface_id: None,
        crashed: false,
        window,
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
    let (owner, page, local_root, parent_id, context_group, replicated_name, proxy) = {
        let (state, mut no_gc) = scope.state_mut();
        let existing = state.frames.remote(remote_token)?;
        let owner = existing.owner.clone()?;
        let window = existing.window.clone();
        let (connected, owner_doc_id) = state.dom.read(|cx| {
            let owner = owner.get(cx.gc);
            (cx.is_connected(owner), cx.node_id(cx.document_of(owner)))
        });
        if !connected {
            let _ = state.frames.remove_remote(remote_token);
            state
                .dom
                .mutate(|cx| cx.detach_remote_window(window.get(cx.gc)));
            return None;
        }
        let parent_frame = state.frames.of_document(owner_doc_id)?;
        let parent_id = parent_frame.id;
        let local_root = parent_frame.local_root;
        let page = parent_frame.page;
        let context_group = state.frames.local_root_data(local_root)?.context_group;
        let removed = state.frames.remove_remote(remote_token)?;
        // Its global proxy, which the new realm is made with: the window
        // the page holds stays the same object as its document comes back
        // to this process.
        let proxy = state.dom.mutate(|cx| {
            let window = window.get(cx.gc);
            let proxy = no_gc.wrapper(cx.object_wrapper_edge(window.into()));
            cx.detach_remote_window(window);
            proxy
        });
        (
            owner,
            page,
            local_root,
            parent_id,
            context_group,
            removed.replication.name,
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
    let id = scope.state_mut().0.frames.next_id();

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
        cx.set_document_page(doc, page.0);
        let window = cx.window_of(doc).expect("a realm's window");
        let parent_doc = cx.document_of(owner_ref);
        let parent_win = cx.window_of(parent_doc);
        cx.set_page_focused(window, parent_win.is_some_and(|w| cx.page_focused(w)));
        cx.set_page_hidden(window, parent_win.is_some_and(|w| cx.page_hidden(w)));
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
        cx.set_content_document(owner_ref, Some(doc));
        (cx.node_id(parent_doc), cx.node_id(owner_ref))
    });
    state.frames.set(Frame::new(
        id,
        local_root,
        page,
        new_local,
        devtools_token,
        global,
        document.clone(),
        document_id,
        Some(parent_id),
        Some(owner),
        true,
    ));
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
    let Some(removed) = state.frames.remove_remote(remote_token) else {
        return false;
    };
    state
        .dom
        .mutate(|cx| cx.detach_remote_window(removed.window.get(cx.gc)));
    if let Some(local_root) = removed.local_root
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
    let Some((local_root, token)) = state
        .frames
        .of_document(doc_id)
        .map(|frame| (frame.local_root, frame.token))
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
        .of_document(doc_id)
        .map(|frame| frame.local_root)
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
    let Some((local_root, token)) = state
        .frames
        .remote_of_owner(owner_id)
        .and_then(|rf| Some((rf.local_root?, rf.token)))
    else {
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
            .of_document(id)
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
