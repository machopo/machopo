//! A tab's frames as the browser knows them (Chromium's `FrameTree` and
//! its `FrameTreeNode`s): the main frame, and each child frame its
//! renderer told of, with its parent and children, by token. The renderer
//! makes a child frame on its own (script reads its window next) and tells
//! of it after (`RendererHostMsg::DidCreateChildFrame`); a frame goes only
//! as the renderer tells (`DidDetachFrame`, the frames in it with it), or
//! with the renderer itself. What the renderer tells is checked: a message
//! the tree can't take is a bad message (`BadMessageReason`). Each frame
//! has its navigation on its way, if one is (`NavigationRequest`, which
//! goes with it), and what the browser knows of its document.

use std::collections::HashMap;
use std::rc::Rc;
use std::time::Instant;

use base::AtomicSequenceNumber;
use net::cross_origin_opener_policy::CrossOriginOpenerPolicy;
use net::policy_container::PolicyContainer;
use protocol::permissions_policy::WireContainerPolicy;
use protocol::renderer::{FocusedFrameTarget, FrameReplicationState, VisualProperties};
use protocol::sandbox::SandboxFlags;
use protocol::viz::{FrameSinkId, SurfaceId};
use protocol::{
    BoundedFrameName, DevToolsFrameToken, FrameToken, LocalFrameToken, RemoteFrameToken,
};
use site::permissions_policy::{ParsedDeclaration, PermissionsPolicy};
use site::{Site, SiteForCookies, StorageKey};

use crate::bad_message::BadMessageReason;
use crate::frame_lifecycle::{
    FrameLifecycle, OwnerChildResolution, RetiredFrameToken, classify_owner_child_local,
    classify_owner_child_remote,
};
use crate::navigation_controller::HistoryPlace;
use crate::navigation_request::{BeginSource, DocumentLoad, NavigationRequest};
use crate::render_process_host::{LoaderParams, RendererHandle, RendererId};
use crate::site_instance::SiteInstance;

/// Maximum combined `srcdoc` byte size retained across all child frames of one
/// tab (64 MiB).
pub const MAX_TAB_SRCDOC_BYTES: usize = 64 << 20;

/// Browser-side stable identifier for a node in a [`FrameTree`] (Chromium's
/// `FrameTreeNode::frame_tree_node_id`). Globally unique across the browser
/// process and unchanged across renderer swaps or crashes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FrameTreeNodeId(u64);

static FRAME_TREE_NODE_IDS: AtomicSequenceNumber<u64> = AtomicSequenceNumber::<u64>::starting_at(1);

impl FrameTreeNodeId {
    pub(crate) fn new() -> Self {
        Self(FRAME_TREE_NODE_IDS.get_next())
    }
}

/// One renderer-side instance of a [`FrameTreeNode`] (Chromium's
/// `RenderFrameHostImpl`): its `SiteInstance`, IPC handle, local frame and
/// local-root tokens, optional Viz `FrameSinkId` (present iff this frame owns
/// a `LocalRootWidget`), and crash state.
#[derive(Clone)]
pub(crate) struct FrameHost {
    pub(crate) site_instance: Rc<SiteInstance>,
    pub(crate) handle: RendererHandle,
    pub(crate) local_token: LocalFrameToken,
    pub(crate) local_root: LocalFrameToken,
    pub(crate) frame_sink_id: Option<FrameSinkId>,
    /// Visual properties allocated by the browser for an out-of-process
    /// subframe local root (including its 128-bit `EmbedToken` and
    /// `parent_sequence_number`).
    pub(crate) visual_properties: Option<VisualProperties>,
    pub(crate) crashed: bool,
    /// How its renderer ended, once `crashed`: kept here, as the renderer's
    /// host may be gone by the time the frame's DevTools target is told
    /// of it (Chromium hands the frame's agent host the
    /// `ChildProcessTerminationInfo` as the process exits).
    pub(crate) exit: Option<crate::ChildProcessTerminationInfo>,
}

impl FrameHost {
    pub(crate) fn new_local_root(
        site_instance: Rc<SiteInstance>,
        handle: RendererHandle,
        local_root: LocalFrameToken,
        frame_sink_id: FrameSinkId,
    ) -> Self {
        Self {
            site_instance,
            handle,
            local_token: local_root,
            local_root,
            frame_sink_id: Some(frame_sink_id),
            visual_properties: None,
            crashed: false,
            exit: None,
        }
    }

    pub(crate) fn with_visual_properties(mut self, visual_properties: VisualProperties) -> Self {
        self.visual_properties = Some(visual_properties);
        self
    }

    pub(crate) fn surface_id(&self) -> Option<SurfaceId> {
        Some(SurfaceId {
            frame_sink_id: self.frame_sink_id?,
            local_surface_id: self.visual_properties?.local_surface_id,
        })
    }

    /// A same-process child frame hosted inside this host's `LocalRootWidget`.
    pub(crate) fn child(&self, local_token: LocalFrameToken) -> Self {
        Self {
            site_instance: Rc::clone(&self.site_instance),
            handle: self.handle.clone(),
            local_token,
            local_root: self.local_root,
            frame_sink_id: None,
            visual_properties: None,
            crashed: false,
            exit: None,
        }
    }

    pub(crate) fn renderer_id(&self) -> RendererId {
        self.handle.id()
    }

    pub(crate) fn is_local_root(&self) -> bool {
        self.local_token == self.local_root
    }

    #[cfg(test)]
    pub(crate) fn detached_for_testing(renderer_id: u64, local_token: LocalFrameToken) -> Self {
        Self::channel_for_testing(renderer_id, local_token).0
    }

    #[cfg(test)]
    pub(crate) fn channel_for_testing(
        renderer_id: u64,
        local_token: LocalFrameToken,
    ) -> (Self, renderer::RendererReceiver) {
        let (handle, receiver) = RendererHandle::channel_for_testing(renderer_id, local_token);
        (
            Self {
                site_instance: SiteInstance::for_testing(RendererId(renderer_id)),
                handle,
                local_token,
                local_root: local_token,
                frame_sink_id: Some(FrameSinkId {
                    client_id: 1,
                    sink_id: 1,
                }),
                visual_properties: None,
                crashed: false,
                exit: None,
            },
            receiver,
        )
    }
}

/// Latest CSS-space content-box geometry, visible intersection slice, and
/// `scrolling="no"` state reported by the parent renderer for a cross-process
/// child `<iframe>`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct ChildReportedGeometry {
    pub(crate) size: gfx::SizeF,
    pub(crate) viewport_intersection: gfx::RectF,
    pub(crate) visible: bool,
    pub(crate) scrolling_disabled: bool,
}

/// A remote proxy for a [`FrameTreeNode`] hosted inside another renderer
/// process (Chromium's `RenderFrameProxyHost`).
#[derive(Clone)]
pub(crate) struct RemoteFrameProxy {
    pub(crate) token: RemoteFrameToken,
    pub(crate) site_instance: Rc<SiteInstance>,
}

/// Result of looking up a `LocalFrameToken` sent by `renderer`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LocalLookup {
    /// Matches the node's active `current` host in `renderer`.
    Current(FrameTreeNodeId),
    /// Matches the node's pending `speculative` host in `renderer`.
    Speculative(FrameTreeNodeId),
    /// Recently swapped out from a still-live renderer (in-flight message
    /// racing with `SwapLocalToRemote`); ignore without killing the renderer.
    Retired,
}

/// Information about a node detached by [`FrameTree::remove_subtree`] or
/// [`FrameTree::remove_children_of`], allowing the caller to tear down
/// cross-process local roots, remote proxies, and pending history navigations
/// cleanly.
pub(crate) struct RemovedNode {
    pub(crate) id: FrameTreeNodeId,
    pub(crate) current: FrameHost,
    pub(crate) speculative: Option<FrameHost>,
    pub(crate) proxies: HashMap<RendererId, RemoteFrameProxy>,
    pub(crate) pending_navigations: Vec<u64>,
    /// The embedding ancestor local root's `(renderer_id, frame_sink_id)`
    /// captured before detachment, so the caller can revoke embed authorization
    /// and unregister Viz `FrameSinkHierarchy`.
    pub(crate) parent_embedder: Option<(RendererId, FrameSinkId)>,
    /// The browser-assigned `(renderer, loader)` of the node's committed
    /// document, if one was registered on this node.
    pub(crate) current_loader: Option<(RendererId, u64)>,
}

/// A frame of the tree: its parent (none for the main frame) and its
/// child frames, in the order they were made; its active and speculative
/// hosts, remote proxies, tokens, document, and navigation.
struct FrameTreeNode {
    parent: Option<FrameTreeNodeId>,
    children: Vec<FrameTreeNodeId>,
    /// DevTools/CDP frame identity: stable across renderer swaps.
    devtools_token: DevToolsFrameToken,
    /// Currently active renderer-side instance (`current_frame_host_`).
    current: FrameHost,
    /// Pending cross-process instance created on response commit and promoted
    /// atomically on `DidCommitNavigation` (`speculative_render_frame_host_`).
    speculative: Option<FrameHost>,
    /// Remote proxies representing this node in other renderer processes
    /// participating in the tab (`proxy_hosts_`).
    proxies: HashMap<RendererId, RemoteFrameProxy>,
    /// Its place in the tab's session history (`unique_name`): empty for
    /// the main frame.
    unique_name: String,
    /// Its browsing context's name (`window.name`), as its renderer last
    /// told (`FrameTreeNode::frame_name`, replicated to the renderers):
    /// its next document's in another renderer has it.
    name: BoundedFrameName,
    /// Its document's URL, as the renderer last committed one the browser
    /// loaded (a failed one's for an error page); none before (its initial
    /// `about:blank`). The `about:` documents a child frame's renderer
    /// commits itself aren't told.
    url: Option<String>,
    /// It committed a document not at `about:blank` (Chromium's
    /// `has_committed_real_load`): till then its next document takes its
    /// place in the session history, as one replacing its initial
    /// `about:blank` does.
    committed_real_load: bool,
    /// Where its document is in the session history, as it last committed
    /// one (Chromium's `nav_entry_id`, `last_committed_frame_entry`): none
    /// before, or for one with no place there.
    history_place: Option<HistoryPlace>,
    /// Its document's origin: its URL's, or the one it has from another
    /// document (an `about:blank`'s initiator's, an `about:srcdoc`'s
    /// parent's, a child frame's initial `about:blank`'s parent's); an
    /// error page's is opaque.
    origin: url::Origin,
    /// What its document's storage is kept by: its origin, the main
    /// frame's site, and whether a frame of another site is between them
    /// (`RenderFrameHostImpl::storage_key_`, worked out as it commits).
    storage_key: StorageKey,
    /// Its document may open local files: it is one (not an error page), or
    /// has its origin from one (Blink's `SecurityOrigin::
    /// CanLoadLocalResources`), as its origin. (A local file's origin is
    /// opaque, which doesn't say it is one.)
    local: bool,
    /// Its iframe's `srcdoc`, as the renderer last told
    /// (`DidChangeSrcDoc`): what its `about:srcdoc` documents are.
    srcdoc: String,
    /// What its next document is sandboxed by (Chromium's
    /// `pending_frame_policy_`): its iframe's `sandbox` flags as the
    /// renderer last told, with its parent's document's.
    pending_sandbox: SandboxFlags,
    /// What its document is sandboxed by, as it last committed one (its
    /// initial `about:blank`: `pending_sandbox` as it was made).
    sandbox: SandboxFlags,
    /// Pending container permissions policy parsed from `<iframe allow>`
    /// (Chromium's `pending_frame_policy_.container_policy`), snapshotted when
    /// a navigation begins and applied to the next committed document.
    pending_container_policy: Vec<ParsedDeclaration>,
    /// Authoritative Permissions Policy of the currently committed document
    /// (W3C Permissions Policy §7, Chromium's `RenderFrameHostImpl::permissions_policy_`).
    permissions_policy: PermissionsPolicy,
    /// Its document's policy container, as it last committed one
    /// (Chromium's `RenderFrameHostImpl::policy_container_host`): its
    /// opener policy a main frame's only, a child frame's always none. A
    /// child frame's initial `about:blank` has its parent's; a popup's, its
    /// opener's (`set_initial_origin`).
    policy_container: PolicyContainer,
    /// The navigations the browser sent the renderer to commit and it
    /// hasn't reported committing, oldest first (Chromium's
    /// `navigation_requests_`): a commit reported is one of them.
    committing: Vec<Committing>,
    navigation: Option<NavigationRequest>,
    /// The load of the document last sent to commit, while its body still
    /// comes: it stops as another commits or the frame goes.
    document_load: Option<DocumentLoad>,
    /// Latest parent-reported CSS geometry for this child frame when hosted
    /// out-of-process.
    child_reported_geometry: Option<ChildReportedGeometry>,
    /// Latest browser-assigned navigation id committed on this node (`None`
    /// before the first non-renderer commit).
    last_committed_navigation_id: Option<u64>,
    /// Which of its documents it shows, one more at each commit, the
    /// renderer's own too (Chromium tells a document by its
    /// `DocumentToken`): what a navigation's checks found of a document as
    /// it started goes to it only while it is still the one shown.
    document_sequence: u64,
    /// The `(renderer, loader)` granted for this node's currently committed
    /// document (or initial `window.open` `about:blank`), used to release
    /// `SharedWorker` client ownership when replaced or detached.
    current_loader: Option<(RendererId, u64)>,
    /// Authoritative Reporting API v1 source registered in `NetworkContext`
    /// for this node's currently committed document (if any).
    reporting_source: Option<net::ReportingSourceId>,
    /// Whether `DidFinishLoad` has been observed for
    /// `last_committed_navigation_id`.
    finished_load: bool,
    /// What its parent's renderer was last told of its loading
    /// (`RemoteFrameLoading`), for which proxy: none while it has no proxy
    /// there, or since a new one was made (which starts as loading there).
    told_loading: Option<(RemoteFrameToken, bool)>,
    /// Authoritative per-document Storage Access activation bit (W3C Storage
    /// Access API, Chromium's `RenderFrameHostImpl` storage access grant).
    has_storage_access: bool,
    /// The user acted in its document, or in a frame below it, as their
    /// renderers told (Chromium's `HasStickyUserActivation`).
    user_activated: bool,
    /// They had in the document before, and it counts for this one too
    /// (Chromium's `has_received_user_gesture_before_nav`).
    user_activated_before: bool,
}

/// A navigation sent to commit: which host (`local_token`) it was sent to,
/// and its document's URL, origin, and sandbox flags.
#[derive(Debug)]
struct Committing {
    navigation_id: u64,
    local_token: LocalFrameToken,
    url: String,
    origin: CommittedOrigin,
    sandbox: SandboxFlags,
    policy_container: PolicyContainer,
    permissions_policy: PermissionsPolicy,
    loader: Option<(RendererId, u64)>,
    reporting_source: Option<net::ReportingSourceId>,
    has_storage_access: bool,
    /// Its `CommitNavigation`'s `user_activated`.
    user_activated: bool,
    /// The commit as the browser's request of the renderer it was sent to:
    /// its failure names it by this.
    request: Option<(RendererId, u64)>,
    /// The renderer's request it answers (`BeginNavigation`), kept till
    /// the commit is answered: told the navigation was dropped if the
    /// commit fails, as it may have waited for it in another renderer
    /// (forgotten as it commits; let go of with the entry, it hears the
    /// request failed).
    begin: Option<BeginSource>,
    /// When it was sent: the renderer counts as not responding if it
    /// hasn't answered long after.
    sent_at: Instant,
}

/// A commit the renderer it was sent to won't answer (`take_failed_commit`):
/// which navigation, to which host, and the renderer's request it was to
/// answer.
pub(crate) struct FailedCommit {
    pub(crate) frame: FrameTreeNodeId,
    pub(crate) navigation_id: u64,
    pub(crate) local_token: LocalFrameToken,
    pub(crate) begin: Option<BeginSource>,
}

/// The frame isn't in the tree: it went.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct FrameGone;

/// A frame's document's Content Security Policies after its `<meta>`
/// added some, for its loader's policy container
/// (`FrameTree::add_content_security_policies`).
pub(crate) struct AddedPolicies {
    pub(crate) renderer: RendererId,
    pub(crate) loader: u64,
    pub(crate) policies: std::sync::Arc<[site::csp::Policy]>,
}

/// A document's origin, and whether it may open local files.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CommittedOrigin {
    pub(crate) origin: url::Origin,
    pub(crate) local: bool,
}

/// `origin` as a request's initiator says it: `null` for an opaque one.
pub(crate) fn serialize_origin(origin: &url::Origin) -> String {
    match origin {
        origin @ url::Origin::Tuple(..) => origin.ascii_serialization(),
        url::Origin::Opaque(_) => "null".to_owned(),
    }
}

impl CommittedOrigin {
    /// One of no other document's origin, that opens no local files (an
    /// error page's).
    pub(crate) fn opaque() -> Self {
        Self {
            // `about:blank`'s: a new opaque one.
            origin: url::Origin::new_opaque(),
            local: false,
        }
    }
}

impl FrameTreeNode {
    fn new(
        parent: Option<FrameTreeNodeId>,
        devtools_token: DevToolsFrameToken,
        current: FrameHost,
        unique_name: String,
        origin: CommittedOrigin,
        storage_key: StorageKey,
    ) -> Self {
        let permissions_policy =
            PermissionsPolicy::create_from_parent(None, &[], Vec::new(), origin.origin.clone());
        Self {
            parent,
            children: Vec::new(),
            devtools_token,
            current,
            speculative: None,
            proxies: HashMap::new(),
            unique_name,
            name: BoundedFrameName::new(),
            url: None,
            committed_real_load: false,
            history_place: None,
            origin: origin.origin,
            storage_key,
            local: origin.local,
            srcdoc: String::new(),
            pending_sandbox: SandboxFlags::NONE,
            sandbox: SandboxFlags::NONE,
            pending_container_policy: Vec::new(),
            permissions_policy,
            policy_container: PolicyContainer::default(),
            committing: Vec::new(),
            navigation: None,
            document_load: None,
            child_reported_geometry: None,
            last_committed_navigation_id: None,
            document_sequence: 0,
            current_loader: None,
            reporting_source: None,
            finished_load: false,
            told_loading: None,
            has_storage_access: false,
            user_activated: false,
            user_activated_before: false,
        }
    }

    fn is_loading(&self) -> bool {
        if self.current.crashed {
            return false;
        }
        self.navigation.is_some()
            || !self.committing.is_empty()
            || self.speculative.is_some()
            || (self.current.is_local_root()
                && self.last_committed_navigation_id.is_some()
                && !self.finished_load)
    }

    fn replication_state(&self) -> FrameReplicationState {
        FrameReplicationState {
            name: self.name.clone(),
            user_activated: self.user_activated || self.user_activated_before,
        }
    }
}

/// The tree of a tab's frames, the main frame its root.
pub struct FrameTree {
    root: FrameTreeNodeId,
    /// The main frame node, stored inline so root accesses are infallible
    /// without `unwrap`/`expect` or a hash lookup.
    root_node: FrameTreeNode,
    /// Non-root descendant nodes keyed by their stable [`FrameTreeNodeId`].
    descendants: HashMap<FrameTreeNodeId, FrameTreeNode>,
    /// Reverse index from a renderer's `LocalFrameToken` (active `current` or
    /// pending `speculative`) to its tree node.
    by_local: HashMap<LocalFrameToken, FrameTreeNodeId>,
    /// Reverse index from `(renderer, RemoteFrameToken)` to the proxied node.
    by_remote: HashMap<(RendererId, RemoteFrameToken), FrameTreeNodeId>,
    /// Per-renderer bounded retirement sets (`RetiredSet`) for swapped-out,
    /// detached, and retired-parent `LocalFrameToken`s and `RemoteFrameToken`s,
    /// reclaimed on monotonic `AckFrameLifecycleEpoch` barriers.
    lifecycle: FrameLifecycle,
    /// Browser-authoritative focused frame for this tab (Chromium's
    /// `FrameTree::focused_frame_tree_node_id_`). Always refers to a node in
    /// the tree; defaults to `root`.
    focused_frame: FrameTreeNodeId,
    /// Total UTF-8 byte length of `srcdoc` markup currently retained across
    /// all descendant nodes in this tab (capped at [`MAX_TAB_SRCDOC_BYTES`]).
    total_srcdoc_bytes: usize,
}

impl FrameTree {
    /// A tree of the main frame alone, with node id `root`, stable DevTools
    /// token `devtools_token`, and initial main-frame [`FrameHost`].
    pub(crate) fn new_with_host(
        root: FrameTreeNodeId,
        devtools_token: DevToolsFrameToken,
        host: FrameHost,
    ) -> Self {
        let local_token = host.local_token;
        let origin = CommittedOrigin::opaque();
        let storage_key = StorageKey::first_party(&origin.origin);
        let root_node = FrameTreeNode::new(
            None,
            devtools_token,
            host,
            String::new(),
            origin,
            storage_key,
        );
        let mut by_local = HashMap::new();
        by_local.insert(local_token, root);
        Self {
            root,
            root_node,
            descendants: HashMap::new(),
            by_local,
            by_remote: HashMap::new(),
            lifecycle: FrameLifecycle::default(),
            focused_frame: root,
            total_srcdoc_bytes: 0,
        }
    }

    /// A tree of the main frame alone backed by a detached test host, for
    /// unit tests that exercise tree logic without launching a renderer.
    #[cfg(test)]
    pub fn new(devtools_token: DevToolsFrameToken, local_token: LocalFrameToken) -> Self {
        Self::new_with_host(
            FrameTreeNodeId::new(),
            devtools_token,
            FrameHost::detached_for_testing(1, local_token),
        )
    }

    fn node(&self, frame: FrameTreeNodeId) -> Option<&FrameTreeNode> {
        if frame == self.root {
            Some(&self.root_node)
        } else {
            self.descendants.get(&frame)
        }
    }

    fn node_mut(&mut self, frame: FrameTreeNodeId) -> Option<&mut FrameTreeNode> {
        if frame == self.root {
            Some(&mut self.root_node)
        } else {
            self.descendants.get_mut(&frame)
        }
    }

    fn all_nodes(&self) -> impl Iterator<Item = (FrameTreeNodeId, &FrameTreeNode)> {
        std::iter::once((self.root, &self.root_node))
            .chain(self.descendants.iter().map(|(&id, node)| (id, node)))
    }

    /// The main frame's node id.
    pub fn root(&self) -> FrameTreeNodeId {
        self.root
    }

    /// The tab's currently focused frame (`FrameTree::focused_frame_tree_node_id_`).
    pub fn focused_frame(&self) -> FrameTreeNodeId {
        self.focused_frame
    }

    /// Sets the tab's focused frame if `frame` exists in the tree.
    pub(crate) fn set_focused_frame(&mut self, frame: FrameTreeNodeId) -> bool {
        if !self.contains(frame) {
            return false;
        }
        self.focused_frame = frame;
        true
    }

    /// The live local root currently hosting [`Self::focused_frame`], falling
    /// back to the main local root if the focused frame or its local root is
    /// crashed or missing.
    pub(crate) fn focused_local_root(&self) -> LocalFrameToken {
        self.host(self.focused_frame)
            .filter(|host| !host.crashed)
            .map(|host| host.local_root)
            .filter(|&lr| self.live_local_root_host(lr).is_some())
            .unwrap_or_else(|| self.root_local_token())
    }

    /// Whether `node` is equal to `subtree_root` or a descendant of it.
    pub(crate) fn is_in_subtree(
        &self,
        node: FrameTreeNodeId,
        subtree_root: FrameTreeNodeId,
    ) -> bool {
        std::iter::successors(Some(node), |&id| self.parent(id)).any(|id| id == subtree_root)
    }

    /// Computes how [`Self::focused_frame`] relates to `local_root` (matching
    /// `RendererMsg::SetFocusedFrame`):
    /// - `Local(token)` if `focused_frame`'s live active host belongs to
    ///   `local_root`;
    /// - `Remote(proxy_token)` if `focused_frame` is inside a cross-process
    ///   descendant embedded by a frame belonging to `local_root` (checking
    ///   `parent.current.local_root == local_root` so A-B-A dual local roots
    ///   in the same renderer never conflate their proxies);
    /// - `Elsewhere` otherwise.
    pub(crate) fn focused_target_for_local_root(
        &self,
        local_root: LocalFrameToken,
    ) -> FocusedFrameTarget {
        let focused = self.focused_frame;
        if let Some(node) = self.node(focused)
            && !node.current.crashed
            && node.current.local_root == local_root
        {
            return FocusedFrameTarget::Local(node.current.local_token);
        }
        let mut child_id = focused;
        while let Some(parent_id) = self.parent(child_id) {
            if let Some(parent) = self.node(parent_id)
                && !parent.current.crashed
                && parent.current.local_root == local_root
                && let Some(proxy) = self.proxy(child_id, parent.current.renderer_id())
            {
                return FocusedFrameTarget::Remote(proxy.token);
            }
            child_id = parent_id;
        }
        FocusedFrameTarget::Elsewhere
    }

    /// The main frame's active [`FrameHost`].
    pub(crate) fn root_host(&self) -> &FrameHost {
        &self.root_node.current
    }

    /// Mutable borrow of the main frame's active [`FrameHost`].
    pub(crate) fn root_host_mut(&mut self) -> &mut FrameHost {
        &mut self.root_node.current
    }

    /// The main frame's stable DevTools token (target id).
    pub fn root_devtools_token(&self) -> DevToolsFrameToken {
        self.root_node.devtools_token
    }

    /// The main frame's current renderer-side local-root token.
    pub fn root_local_token(&self) -> LocalFrameToken {
        self.root_node.current.local_token
    }

    /// `frame`'s active [`FrameHost`], if it is in the tree.
    pub(crate) fn host(&self, frame: FrameTreeNodeId) -> Option<&FrameHost> {
        self.node(frame).map(|node| &node.current)
    }

    /// Mutable borrow of `frame`'s active [`FrameHost`], if it is in the tree.
    pub(crate) fn host_mut(&mut self, frame: FrameTreeNodeId) -> Option<&mut FrameHost> {
        self.node_mut(frame).map(|node| &mut node.current)
    }

    /// `frame`'s pending speculative [`FrameHost`], if any.
    pub(crate) fn speculative_host(&self, frame: FrameTreeNodeId) -> Option<&FrameHost> {
        self.node(frame).and_then(|node| node.speculative.as_ref())
    }

    /// The renderer currently hosting `frame`'s active (`current`) document.
    pub fn renderer_id(&self, frame: FrameTreeNodeId) -> Option<RendererId> {
        self.host(frame).map(FrameHost::renderer_id)
    }

    /// The Viz `FrameSinkId` owned by `frame`'s active (`current`) host when
    /// it is a local root.
    pub fn frame_sink_id(&self, frame: FrameTreeNodeId) -> Option<FrameSinkId> {
        self.host(frame).and_then(|host| host.frame_sink_id)
    }

    /// Whether `frame`'s active (`current`) host has crashed.
    pub fn is_crashed(&self, frame: FrameTreeNodeId) -> bool {
        self.host(frame).is_some_and(|host| host.crashed)
    }

    /// Whether `frame` currently has a pending `speculative` host.
    pub fn has_speculative(&self, frame: FrameTreeNodeId) -> bool {
        self.speculative_host(frame).is_some()
    }

    /// Whether `frame` has a remote proxy inside `renderer`.
    pub fn has_proxy_in(&self, frame: FrameTreeNodeId, renderer: RendererId) -> bool {
        self.proxy(frame, renderer).is_some()
    }

    /// What `renderer` knows `frame` by, if it has a proxy of it.
    pub fn proxy_token_in(
        &self,
        frame: FrameTreeNodeId,
        renderer: RendererId,
    ) -> Option<RemoteFrameToken> {
        self.proxy(frame, renderer).map(|proxy| proxy.token)
    }

    /// Installs `host` in `frame`'s `speculative` slot, replacing and
    /// returning any prior speculative host (updating `by_local` and dropping
    /// stale committing records for the replaced speculative host).
    pub(crate) fn set_speculative_host(
        &mut self,
        frame: FrameTreeNodeId,
        host: FrameHost,
    ) -> Option<FrameHost> {
        let new_token = host.local_token;
        let replaced = {
            let node = self.node_mut(frame)?;
            let old = node.speculative.replace(host);
            if let Some(old_host) = &old {
                node.committing
                    .retain(|sent| sent.local_token != old_host.local_token);
            }
            old
        };
        if let Some(old_host) = &replaced {
            self.by_local.remove(&old_host.local_token);
        }
        self.by_local.insert(new_token, frame);
        replaced
    }

    /// Navigation ids currently in `frame`'s `committing` queue for `local_token`.
    pub(crate) fn committing_ids_for(
        &self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
    ) -> Vec<u64> {
        self.node(frame).map_or_else(Vec::new, |node| {
            node.committing
                .iter()
                .filter(|sent| sent.local_token == local_token)
                .map(|sent| sent.navigation_id)
                .collect()
        })
    }

    /// Clears `frame`'s `committing` entries for `local_token` and returns
    /// their navigation ids so `NavigationController` can stop them.
    pub(crate) fn take_committing_ids_for(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
    ) -> Vec<u64> {
        let Some(node) = self.node_mut(frame) else {
            return Vec::new();
        };
        let mut ids = Vec::new();
        node.committing.retain(|sent| {
            if sent.local_token == local_token {
                ids.push(sent.navigation_id);
                false
            } else {
                true
            }
        });
        ids
    }

    /// Discards `frame`'s pending `speculative` host (e.g. if it crashed or
    /// was superseded before committing), leaving `current` intact.
    pub(crate) fn take_speculative_host(&mut self, frame: FrameTreeNodeId) -> Option<FrameHost> {
        let old = {
            let node = self.node_mut(frame)?;
            let old = node.speculative.take()?;
            node.committing
                .retain(|sent| sent.local_token != old.local_token);
            old
        };
        self.by_local.remove(&old.local_token);
        Some(old)
    }

    /// Marks `token` (belonging to `renderer` for `node`) as recently swapped
    /// out via `SwapLocalToRemote` so racing in-flight messages from `renderer`
    /// do not trigger bad messages and live parent-owned child operations can
    /// still resolve `node` until `SwapLocalToRemote` takes effect.
    pub(crate) fn retire_child_token_at(
        &mut self,
        renderer: RendererId,
        token: LocalFrameToken,
        node: Option<FrameTreeNodeId>,
        epoch: Option<u64>,
    ) -> Result<u64, protocol::retirement::RetiredOverflow> {
        self.lifecycle.retire_local(renderer, token, node, epoch)
    }

    #[cfg(test)]
    pub(crate) fn retire_child_token(
        &mut self,
        renderer: RendererId,
        token: LocalFrameToken,
        node: FrameTreeNodeId,
    ) {
        let _ = self
            .lifecycle
            .retire_local(renderer, token, Some(node), None);
    }

    /// Marks `(renderer, remote)` as recently removed via `SwapRemoteToLocal`
    /// or `DeleteRemoteFrame` so late in-flight parent/focus messages do not
    /// trigger false bad messages (Race A).
    pub(crate) fn retire_remote_token_at(
        &mut self,
        renderer: RendererId,
        remote: RemoteFrameToken,
        node: Option<FrameTreeNodeId>,
        epoch: Option<u64>,
    ) -> Result<u64, protocol::retirement::RetiredOverflow> {
        self.lifecycle.retire_remote(renderer, remote, node, epoch)
    }

    /// Atomically retires a batch of `(RetiredFrameToken, Option<FrameTreeNodeId>)`
    /// entries under `renderer` at `epoch` (Race C).
    pub(crate) fn retire_batch_at<I>(
        &mut self,
        renderer: RendererId,
        items: I,
        epoch: Option<u64>,
    ) -> Result<Option<u64>, protocol::retirement::RetiredOverflow>
    where
        I: IntoIterator<Item = (RetiredFrameToken, Option<FrameTreeNodeId>)>,
    {
        self.lifecycle.retire_batch(renderer, items, epoch)
    }

    /// Retires every detached node's non-crashed `current` local token,
    /// `speculative` local token, and `proxies` remote tokens grouped per
    /// renderer (Race C). Returns `(renderer -> issued_epoch)` for each
    /// renderer that received a retirement batch, plus any renderers whose
    /// `RetiredSet` overflowed.
    pub(crate) fn retire_removed_nodes(
        &mut self,
        removed: &[RemovedNode],
        mut alloc_epoch: impl FnMut(RendererId) -> Option<u64>,
    ) -> (HashMap<RendererId, u64>, Vec<RendererId>) {
        let mut per_renderer: HashMap<
            RendererId,
            Vec<(RetiredFrameToken, Option<FrameTreeNodeId>)>,
        > = HashMap::new();
        for node in removed {
            if !node.current.crashed {
                per_renderer
                    .entry(node.current.renderer_id())
                    .or_default()
                    .push((RetiredFrameToken::Local(node.current.local_token), None));
            }
            if let Some(spec) = &node.speculative
                && !spec.crashed
            {
                per_renderer
                    .entry(spec.renderer_id())
                    .or_default()
                    .push((RetiredFrameToken::Local(spec.local_token), None));
            }
            for (&proxy_renderer, proxy) in &node.proxies {
                per_renderer
                    .entry(proxy_renderer)
                    .or_default()
                    .push((RetiredFrameToken::Remote(proxy.token), None));
            }
        }
        let mut issued = HashMap::new();
        let mut overflowed = Vec::new();
        for (renderer, tokens) in per_renderer {
            let epoch = alloc_epoch(renderer);
            match self.lifecycle.retire_batch(renderer, tokens, epoch) {
                Ok(Some(e)) => {
                    issued.insert(renderer, e);
                }
                Ok(None) => {}
                Err(_) => overflowed.push(renderer),
            }
        }
        (issued, overflowed)
    }

    /// Whether `(renderer, remote)` was recently retired via
    /// `SwapRemoteToLocal` or `DeleteRemoteFrame`.
    pub(crate) fn is_retired_remote_token(
        &self,
        renderer: RendererId,
        remote: RemoteFrameToken,
    ) -> bool {
        self.lifecycle.is_retired_remote(renderer, remote)
    }

    /// Reclaims all retired frame tokens for `renderer` with epoch `<= epoch`
    /// after `RenderProcessHosts` has validated `epoch` against the renderer's
    /// global issued epoch.
    pub(crate) fn ack_frame_lifecycle_epoch(&mut self, renderer: RendererId, epoch: u64) -> usize {
        self.lifecycle.ack_up_to(renderer, epoch)
    }

    /// Strictly validates and applies an epoch ack when no outer
    /// `RenderProcessHosts` entry is present.
    pub(crate) fn ack_frame_lifecycle_epoch_strict(
        &mut self,
        renderer: RendererId,
        epoch: u64,
    ) -> Result<usize, protocol::retirement::InvalidAck> {
        self.lifecycle.ack_strict(renderer, epoch)
    }

    /// Drops retired frame tokens owned by `renderer` (called only when
    /// `renderer` has permanently crashed or exited).
    pub(crate) fn clear_retired_tokens_for(&mut self, renderer: RendererId) {
        self.lifecycle.clear_renderer(renderer);
    }

    /// Replicated state (`name`, `origin`, `sandbox`) of `frame`.
    pub(crate) fn replication_state(
        &self,
        frame: FrameTreeNodeId,
    ) -> Option<FrameReplicationState> {
        self.node(frame).map(FrameTreeNode::replication_state)
    }

    /// The proxy for `frame` hosted in `renderer`, if any.
    pub(crate) fn proxy(
        &self,
        frame: FrameTreeNodeId,
        renderer: RendererId,
    ) -> Option<&RemoteFrameProxy> {
        self.node(frame)?.proxies.get(&renderer)
    }

    /// Every remote proxy currently representing `frame` in other renderers.
    pub(crate) fn proxies(&self, frame: FrameTreeNodeId) -> Vec<(RendererId, RemoteFrameProxy)> {
        self.node(frame).map_or_else(Vec::new, |node| {
            node.proxies
                .iter()
                .map(|(&renderer, proxy)| (renderer, proxy.clone()))
                .collect()
        })
    }

    /// Registers `proxy` for `frame` inside `renderer`, updating `by_remote`.
    pub(crate) fn insert_proxy(
        &mut self,
        frame: FrameTreeNodeId,
        renderer: RendererId,
        proxy: RemoteFrameProxy,
    ) -> Option<RemoteFrameProxy> {
        let token = proxy.token;
        let replaced = self.node_mut(frame)?.proxies.insert(renderer, proxy);
        if let Some(old) = &replaced {
            self.by_remote.remove(&(renderer, old.token));
        }
        self.by_remote.insert((renderer, token), frame);
        replaced
    }

    /// Removes `frame`'s proxy from `renderer`, updating `by_remote`.
    pub(crate) fn remove_proxy(
        &mut self,
        frame: FrameTreeNodeId,
        renderer: RendererId,
    ) -> Option<RemoteFrameProxy> {
        let removed = self.node_mut(frame)?.proxies.remove(&renderer)?;
        self.by_remote.remove(&(renderer, removed.token));
        Some(removed)
    }

    /// Removes every proxy held inside `renderer` across the whole tree,
    /// returning the removed proxies so the caller can send
    /// `DeleteRemoteFrame` if `renderer` is still alive.
    pub(crate) fn remove_all_proxies_for(&mut self, renderer: RendererId) -> Vec<RemoteFrameProxy> {
        let mut removed = Vec::new();
        if let Some(proxy) = self.root_node.proxies.remove(&renderer) {
            self.by_remote.remove(&(renderer, proxy.token));
            removed.push(proxy);
        }
        for node in self.descendants.values_mut() {
            if let Some(proxy) = node.proxies.remove(&renderer) {
                self.by_remote.remove(&(renderer, proxy.token));
                removed.push(proxy);
            }
        }
        removed
    }

    /// Every remote proxy across the whole tree (with its hosting renderer),
    /// used when tearing down or replacing the entire tree.
    pub(crate) fn all_proxies(&self) -> Vec<(RendererId, RemoteFrameProxy)> {
        let mut out = Vec::new();
        for (_, node) in self.all_nodes() {
            for (&renderer, proxy) in &node.proxies {
                out.push((renderer, proxy.clone()));
            }
        }
        out
    }

    /// Ancestors of `frame` ordered top-down from root to `frame`'s direct
    /// parent (excluding `frame` itself).
    pub(crate) fn ancestors_top_down(&self, frame: FrameTreeNodeId) -> Vec<FrameTreeNodeId> {
        let mut ancestors: Vec<FrameTreeNodeId> = self.ancestors(frame).map(|(id, _)| id).collect();
        ancestors.reverse();
        ancestors
    }

    /// Whether `renderer` currently hosts any live (`!crashed`) node's
    /// `current` or `speculative` frame in this tab.
    pub(crate) fn has_live_renderer(&self, renderer: RendererId) -> bool {
        self.all_nodes().any(|(_, node)| {
            (node.current.renderer_id() == renderer && !node.current.crashed)
                || node
                    .speculative
                    .as_ref()
                    .is_some_and(|spec| spec.renderer_id() == renderer && !spec.crashed)
        })
    }

    /// Whether `renderer` currently hosts any node's `current` or
    /// `speculative` frame in this tab (live or crashed).
    pub(crate) fn has_renderer(&self, renderer: RendererId) -> bool {
        self.all_nodes().any(|(_, node)| {
            node.current.renderer_id() == renderer
                || node
                    .speculative
                    .as_ref()
                    .is_some_and(|spec| spec.renderer_id() == renderer)
        })
    }

    /// Every active (`current` or `speculative`) local root in this tree
    /// (the main frame plus any out-of-process child local roots).
    pub(crate) fn distinct_local_roots(&self) -> Vec<FrameHost> {
        let mut roots = Vec::new();
        for (_, node) in self.all_nodes() {
            if node.current.is_local_root() {
                roots.push(node.current.clone());
            }
            if let Some(spec) = &node.speculative
                && spec.is_local_root()
            {
                roots.push(spec.clone());
            }
        }
        roots
    }

    /// Every non-crashed `current` local root in this tree (excluding
    /// uncommitted speculative hosts).
    pub(crate) fn live_current_local_roots(&self) -> Vec<FrameHost> {
        self.all_nodes()
            .filter(|(_, node)| node.current.is_local_root() && !node.current.crashed)
            .map(|(_, node)| node.current.clone())
            .collect()
    }

    /// Returns the live `current` [`FrameHost`] for `local_root`, if it is a
    /// non-crashed local root in this tree.
    pub(crate) fn live_local_root_host(&self, local_root: LocalFrameToken) -> Option<&FrameHost> {
        let node_id = *self.by_local.get(&local_root)?;
        let node = self.node(node_id)?;
        (node.current.local_token == local_root
            && node.current.is_local_root()
            && !node.current.crashed)
            .then_some(&node.current)
    }

    /// Returns the live `current` [`FrameHost`] owning `(renderer, sink)`, if
    /// it is still a non-crashed local root in this tree.
    pub(crate) fn live_local_root_for_sink(
        &self,
        renderer: RendererId,
        sink: FrameSinkId,
    ) -> Option<&FrameHost> {
        self.all_nodes().find_map(|(_, node)| {
            (node.current.is_local_root()
                && !node.current.crashed
                && node.current.renderer_id() == renderer
                && node.current.frame_sink_id == Some(sink))
            .then_some(&node.current)
        })
    }

    /// The live local roots below the main frame's that show something in
    /// the tab now, as far as the browser was told: the frame embedding
    /// one says its `<iframe>` has a box in view, or hasn't said yet.
    pub(crate) fn shown_child_local_roots(&self) -> Vec<LocalFrameToken> {
        self.descendants
            .values()
            .filter(|node| {
                node.current.is_local_root()
                    && !node.current.crashed
                    && node.child_reported_geometry.is_none_or(|geometry| {
                        geometry.visible && !geometry.viewport_intersection.is_empty()
                    })
            })
            .map(|node| node.current.local_root)
            .collect()
    }

    /// Maps a Viz `FrameSinkId` to its owning live `current` local root.
    pub(crate) fn local_root_for_sink(&self, sink: FrameSinkId) -> Option<LocalFrameToken> {
        self.all_nodes().find_map(|(_, node)| {
            (node.current.is_local_root()
                && !node.current.crashed
                && node.current.frame_sink_id == Some(sink))
            .then_some(node.current.local_root)
        })
    }

    /// Returns the live parent local root embedding `child_root`, used to
    /// bubble unconsumed wheel scroll deltas up the frame tree (`C -> B -> A`,
    /// or `B -> A` when embedded inside a same-origin child of `A`). Returns
    /// `None` for the main local root or when the parent local root is not live.
    pub(crate) fn parent_local_root(&self, child_root: LocalFrameToken) -> Option<LocalFrameToken> {
        let node_id = *self.by_local.get(&child_root)?;
        let node = self.node(node_id)?;
        if node.current.local_token != child_root || !node.current.is_local_root() {
            return None;
        }
        let parent_id = node.parent?;
        let parent = self.node(parent_id)?;
        if parent.current.crashed {
            return None;
        }
        let parent_root = parent.current.local_root;
        (parent_root != child_root && self.live_local_root_host(parent_root).is_some())
            .then_some(parent_root)
    }

    /// The live parent local root and the `RemoteFrameToken` representing
    /// `child_root` inside that parent's renderer, if `child_root` is a
    /// non-main local root whose parent frame is live and uncrashed.
    pub(crate) fn parent_local_root_and_proxy(
        &self,
        child_root: LocalFrameToken,
    ) -> Option<(LocalFrameToken, RemoteFrameToken)> {
        let node_id = *self.by_local.get(&child_root)?;
        let node = self.node(node_id)?;
        if node.current.local_token != child_root || !node.current.is_local_root() {
            return None;
        }
        let parent_id = node.parent?;
        let parent = self.node(parent_id)?;
        if parent.current.crashed {
            return None;
        }
        let parent_root = parent.current.local_root;
        if parent_root == child_root || self.live_local_root_host(parent_root).is_none() {
            return None;
        }
        let proxy = self.proxy(node_id, parent.current.renderer_id())?;
        Some((parent_root, proxy.token))
    }

    /// Resolves `remote` reported by `parent_local_root` (e.g. from
    /// `RendererHostMsg::HitTestResult`) to the child's live local root,
    /// verifying that `parent_local_root` actually hosts the child's parent
    /// frame (blocking cross-local-root token spoofing).
    pub(crate) fn remote_child_local_root(
        &self,
        parent_local_root: LocalFrameToken,
        remote: RemoteFrameToken,
    ) -> Option<LocalFrameToken> {
        let parent_renderer = self.live_local_root_host(parent_local_root)?.renderer_id();
        let child_id = self.node_of_remote(parent_renderer, remote)?;
        let child = self.node(child_id)?;
        let owner_parent = self.node(child.parent?)?;
        if owner_parent.current.local_root != parent_local_root || owner_parent.current.crashed {
            return None;
        }
        (child.current.is_local_root() && !child.current.crashed)
            .then_some(child.current.local_root)
    }

    /// Resolves the sending local root for a message from `renderer`. When
    /// `routed_root` is provided, verifies it is a live current local root
    /// owned by `renderer`. When `None` (direct single-root callers), falls
    /// back to the main local root if owned by `renderer`, or the unique live
    /// local root owned by `renderer`.
    pub(crate) fn resolve_sender_local_root(
        &self,
        renderer: RendererId,
        routed_root: Option<LocalFrameToken>,
    ) -> Option<LocalFrameToken> {
        if let Some(root) = routed_root {
            return self
                .live_local_root_host(root)
                .filter(|host| host.renderer_id() == renderer)
                .map(|host| host.local_root);
        }
        if !self.root_host().crashed && self.root_host().renderer_id() == renderer {
            return Some(self.root_local_token());
        }
        let mut found = None;
        for (_, node) in self.all_nodes() {
            if node.current.is_local_root()
                && !node.current.crashed
                && node.current.renderer_id() == renderer
            {
                if found.is_some() {
                    return None;
                }
                found = Some(node.current.local_root);
            }
        }
        found
    }

    /// Returns the `local_root` of `node`'s current or speculative host whose
    /// local token is `local`, if any.
    pub(crate) fn host_local_root_of(
        &self,
        node: FrameTreeNodeId,
        local: LocalFrameToken,
    ) -> Option<LocalFrameToken> {
        let node = self.node(node)?;
        if node.current.local_token == local {
            return Some(node.current.local_root);
        }
        node.speculative
            .as_ref()
            .filter(|spec| spec.local_token == local)
            .map(|spec| spec.local_root)
    }

    /// Looks up `local` verifying that `renderer` owns that local frame (or
    /// owned it before a recent `SwapLocalToRemote`). Returns `None` if the
    /// token is unknown or belongs to a different renderer (spoofing).
    pub(crate) fn lookup_local(
        &self,
        renderer: RendererId,
        local: LocalFrameToken,
    ) -> Option<LocalLookup> {
        if let Some(&node_id) = self.by_local.get(&local)
            && let Some(node) = self.node(node_id)
        {
            if node.current.local_token == local {
                return (node.current.renderer_id() == renderer)
                    .then_some(LocalLookup::Current(node_id));
            }
            if let Some(spec) = &node.speculative
                && spec.local_token == local
            {
                return (spec.renderer_id() == renderer)
                    .then_some(LocalLookup::Speculative(node_id));
            }
        }
        if self.lifecycle.is_retired_local(renderer, local) {
            return Some(LocalLookup::Retired);
        }
        None
    }

    /// Resolves a retired child `LocalFrameToken` owned by `renderer` to its
    /// still-live `FrameTreeNodeId` iff `renderer` still owns the node's parent
    /// frame (`current`) and still holds a remote proxy for that node (the
    /// transient window after `SwapLocalToRemote` is sent and before `renderer`
    /// processes it). Returns `None` once the node is detached, its parent
    /// leaves `renderer`, or the child swaps back to a local frame in
    /// `renderer`.
    pub(crate) fn live_swapped_child(
        &self,
        renderer: RendererId,
        local: LocalFrameToken,
    ) -> Option<FrameTreeNodeId> {
        let node_id = self.lifecycle.retired_local_alias(renderer, local)??;
        let node = self.node(node_id)?;
        let parent_id = node.parent?;
        let parent = self.node(parent_id)?;
        if parent.current.renderer_id() != renderer {
            return None;
        }
        node.proxies.contains_key(&renderer).then_some(node_id)
    }

    /// Resolves a retired child `RemoteFrameToken` owned by `renderer` (Race A:
    /// `SwapRemoteToLocal` in flight) to its still-live `FrameTreeNodeId` iff
    /// `renderer` still owns the node's parent frame (`current`). Returns `None`
    /// once the node is detached or its parent leaves `renderer`.
    pub(crate) fn live_swapped_remote_child(
        &self,
        renderer: RendererId,
        remote: RemoteFrameToken,
    ) -> Option<FrameTreeNodeId> {
        let node_id = self.lifecycle.retired_remote_alias(renderer, remote)??;
        let node = self.node(node_id)?;
        let parent_id = node.parent?;
        let parent = self.node(parent_id)?;
        (parent.current.renderer_id() == renderer).then_some(node_id)
    }

    /// Resolves a `RemoteFrameToken` sent by `renderer` to the proxied node.
    pub(crate) fn node_of_remote(
        &self,
        renderer: RendererId,
        remote: RemoteFrameToken,
    ) -> Option<FrameTreeNodeId> {
        self.by_remote.get(&(renderer, remote)).copied()
    }

    /// Whether `node_id`'s parent (if any) has its `current` host in `renderer`.
    /// Main frame (`parent == None`) returns `true` so callers can keep
    /// reporting specific main-frame errors (`DetachMainFrame` /
    /// `SrcdocOfUnknownFrame` / `FramePolicyOfUnknownFrame`).
    pub(crate) fn parent_owned_by_renderer(
        &self,
        node_id: FrameTreeNodeId,
        renderer: RendererId,
    ) -> bool {
        let Some(node) = self.node(node_id) else {
            return false;
        };
        match node.parent {
            None => true,
            Some(parent_id) => self
                .node(parent_id)
                .is_some_and(|parent| parent.current.renderer_id() == renderer),
        }
    }

    /// Classifies `token` sent by `renderer` for owner-only child operations
    /// (`DidChangeFramePolicy`, `DidChangeSrcDoc`, `DidDetachFrame`) across
    /// active, same-parent `Speculative` (Race B), and retired `Local`/`Remote`
    /// (Race A) tokens.
    pub(crate) fn classify_owner_child_token(
        &self,
        renderer: RendererId,
        token: FrameToken,
    ) -> OwnerChildResolution {
        match token {
            FrameToken::Local(local) => match self.lookup_local(renderer, local) {
                Some(LocalLookup::Current(node_id)) => classify_owner_child_local(
                    Some((node_id, self.parent_owned_by_renderer(node_id, renderer))),
                    None,
                    None,
                ),
                Some(LocalLookup::Speculative(node_id)) => {
                    // Race B: allow same-parent `SwapRemoteToLocal` speculative
                    // children while still refusing out-of-process speculative
                    // local roots addressing themselves.
                    let parent_owned =
                        self.node(node_id)
                            .and_then(|node| node.parent)
                            .is_some_and(|parent_id| {
                                self.node(parent_id)
                                    .is_some_and(|parent| parent.current.renderer_id() == renderer)
                            });
                    classify_owner_child_local(None, Some((node_id, parent_owned)), None)
                }
                Some(LocalLookup::Retired) => classify_owner_child_local(
                    None,
                    None,
                    Some(self.live_swapped_child(renderer, local)),
                ),
                None => OwnerChildResolution::Unknown,
            },
            FrameToken::Remote(remote) => {
                if let Some(node_id) = self.node_of_remote(renderer, remote) {
                    let parent_owned =
                        self.node(node_id)
                            .and_then(|node| node.parent)
                            .is_some_and(|parent_id| {
                                self.node(parent_id)
                                    .is_some_and(|parent| parent.current.renderer_id() == renderer)
                            });
                    return classify_owner_child_remote(Some((node_id, parent_owned)), None);
                }
                if self.lifecycle.is_retired_remote(renderer, remote) {
                    return classify_owner_child_remote(
                        None,
                        Some(self.live_swapped_remote_child(renderer, remote)),
                    );
                }
                OwnerChildResolution::Unknown
            }
        }
    }

    /// Resolves `token` sent by `renderer` for owner-only child operations
    /// (`DidChangeFramePolicy`, `DidChangeSrcDoc`, `DidDetachFrame`):
    ///
    /// - `Local`: accepts `Current`, same-parent `Speculative` (Race B), or a
    ///   `Retired` token still aliasing a live swapped-out child owned by
    ///   `renderer` ([`Self::live_swapped_child`]; silently returning `Ok(None)`
    ///   once the child is detached or no longer proxied in `renderer`).
    /// - `Remote`: accepts live proxies whose parent is in `renderer`, or a
    ///   `Retired` remote token from `SwapRemoteToLocal` / `DeleteRemoteFrame`
    ///   (Race A: resolving live swapped children or returning `Ok(None)` once
    ///   detached).
    pub(crate) fn resolve_owner_child_token(
        &self,
        renderer: RendererId,
        token: FrameToken,
        unknown_reason: BadMessageReason,
    ) -> Result<Option<FrameTreeNodeId>, BadMessageReason> {
        self.classify_owner_child_token(renderer, token)
            .into_target(unknown_reason)
    }

    /// `frame`'s DevTools token, if it is in the tree.
    pub fn devtools_token(&self, frame: FrameTreeNodeId) -> Option<DevToolsFrameToken> {
        self.node(frame).map(|node| node.devtools_token)
    }

    /// `frame`'s current renderer-side local token, if it is in the tree.
    pub fn local_token(&self, frame: FrameTreeNodeId) -> Option<LocalFrameToken> {
        self.node(frame).map(|node| node.current.local_token)
    }

    /// The URL of the page that a renderer has local root `local` of: of the one that takes
    /// the main frame's place, if it is that one's and was sent it, though the renderer has
    /// yet to say that it did.
    pub(crate) fn page_url_at(&self, local: LocalFrameToken) -> Option<&str> {
        let root = self.node(self.root)?;
        let speculative = root.speculative.as_ref();
        if speculative.is_some_and(|host| host.local_token == local) {
            let mut sent = root.committing.iter().rev();
            return Some(&sent.find(|sent| sent.local_token == local)?.url);
        }
        root.url.as_deref()
    }

    /// The tree node currently bound to `local`, if any.
    pub fn node_of_local(&self, local: LocalFrameToken) -> Option<FrameTreeNodeId> {
        self.by_local.get(&local).copied()
    }

    /// The node whose DevTools token is `token`: a frame keeps it as its
    /// documents change renderer.
    pub(crate) fn node_of_devtools(&self, token: DevToolsFrameToken) -> Option<FrameTreeNodeId> {
        self.all_nodes()
            .find_map(|(id, node)| (node.devtools_token == token).then_some(id))
    }

    /// The DevTools token of the tree node currently bound to `local`, if any.
    pub fn devtools_token_of_local(&self, local: LocalFrameToken) -> Option<DevToolsFrameToken> {
        self.devtools_token(self.node_of_local(local)?)
    }

    /// Every frame's node id, in no order.
    pub(crate) fn frames(&self) -> Vec<FrameTreeNodeId> {
        self.all_nodes().map(|(id, _)| id).collect()
    }

    /// Returns `root` followed by all of its descendants in breadth-first
    /// order, or an empty vector if `root` is no longer in the tree.
    pub(crate) fn subtree(&self, root: FrameTreeNodeId) -> Vec<FrameTreeNodeId> {
        if self.node(root).is_none() {
            return Vec::new();
        }
        let mut nodes = vec![root];
        let mut index = 0;
        while let Some(&frame) = nodes.get(index) {
            index = index.saturating_add(1);
            nodes.extend_from_slice(self.children(frame));
        }
        nodes
    }

    /// Records that `DidFinishLoad` arrived for `navigation_id`, marking the
    /// matching frame's latest committed document as loaded.
    /// The frame it is, if `renderer` (and `local_root`, when routed) has that
    /// document: another's word of it (a renderer the frame left since, a
    /// different local root in the same process, or one that never had it)
    /// marks nothing.
    pub(crate) fn mark_navigation_loaded(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        navigation_id: u64,
    ) -> Option<FrameTreeNodeId> {
        let root = self.root;
        let (id, node) = std::iter::once((root, &mut self.root_node))
            .chain(self.descendants.iter_mut().map(|(&id, node)| (id, node)))
            .find(|(_, node)| node.last_committed_navigation_id == Some(navigation_id))?;
        if node.current.renderer_id() != renderer
            || local_root.is_some_and(|routed| routed != node.current.local_root)
        {
            return None;
        }
        node.finished_load = true;
        Some(id)
    }

    /// Whether `navigation_id` is the latest committed navigation of the main
    /// frame, owned by `renderer` and (when routed) its current main local root.
    pub fn is_committed_main_navigation(
        &self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        navigation_id: u64,
    ) -> bool {
        self.root_node.current.renderer_id() == renderer
            && local_root.is_none_or(|routed| routed == self.root_node.current.local_root)
            && self.root_node.last_committed_navigation_id == Some(navigation_id)
    }

    /// Whether `frame` is loading (Chromium's `FrameTreeNode::IsLoading`):
    /// a navigation of it on its way, or its document committed and not
    /// loaded yet (a local root's: a child frame in its parent's process
    /// isn't told of here, its parent's document waits for it itself). Not
    /// one whose renderer is gone.
    #[cfg(test)]
    pub(crate) fn is_loading(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame).is_some_and(FrameTreeNode::is_loading)
    }

    /// The proxy of each child frame in its parent's renderer whose
    /// loading that renderer hasn't been told as it is now, with it: marked
    /// told.
    pub(crate) fn take_untold_loading(&mut self) -> Vec<(FrameHost, RemoteFrameToken, bool)> {
        let mut untold = Vec::new();
        let ids: Vec<FrameTreeNodeId> = self.descendants.keys().copied().collect();
        for id in ids {
            let Some(parent) = self
                .node(id)
                .and_then(|node| node.parent)
                .and_then(|parent| self.host(parent))
                .cloned()
            else {
                continue;
            };
            let Some(node) = self.descendants.get_mut(&id) else {
                continue;
            };
            let Some(proxy) = node
                .proxies
                .get(&parent.renderer_id())
                .map(|proxy| proxy.token)
            else {
                node.told_loading = None;
                continue;
            };
            let now = (proxy, node.is_loading());
            if node.told_loading != Some(now) {
                node.told_loading = Some(now);
                untold.push((parent, now.0, now.1));
            }
        }
        untold
    }

    /// Maximum depth of the frame tree (0 when only the main frame exists).
    pub(crate) fn max_depth(&self) -> usize {
        let mut max_depth = 0usize;
        let mut stack = vec![(self.root, 0usize)];
        while let Some((id, depth)) = stack.pop() {
            max_depth = max_depth.max(depth);
            if let Some(node) = self.node(id) {
                let next_depth = depth.saturating_add(1);
                for &child in &node.children {
                    stack.push((child, next_depth));
                }
            }
        }
        max_depth
    }

    /// Whether any live non-root frame still has a pending navigation, an
    /// uncommitted/speculative commit, or a committed out-of-process document
    /// awaiting its `DidFinishLoad`.
    pub(crate) fn has_pending_subframe_loads(&self) -> bool {
        self.descendants.values().any(FrameTreeNode::is_loading)
    }

    /// Whether `frame` is one of the tree's.
    pub fn contains(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame).is_some()
    }

    /// `frame`'s parent: none for the main frame, or a frame not in the
    /// tree.
    pub fn parent(&self, frame: FrameTreeNodeId) -> Option<FrameTreeNodeId> {
        self.node(frame)?.parent
    }

    /// `frame`'s child frames, in the order they were made.
    pub fn children(&self, frame: FrameTreeNodeId) -> &[FrameTreeNodeId] {
        self.node(frame)
            .map_or(&[], |node| node.children.as_slice())
    }

    /// `frame`'s document's URL, as the browser knows it: none for a frame
    /// not in the tree, or before one the browser loaded commits.
    pub fn url(&self, frame: FrameTreeNodeId) -> Option<&str> {
        self.node(frame)?.url.as_deref()
    }

    /// Authoritative candidate referrer URL for a navigation initiated by
    /// `frame` (W3C Referrer Policy §8.3): `None` when `frame`'s origin is
    /// opaque (e.g. a sandboxed iframe without `allow-same-origin`), otherwise
    /// its last committed URL, walking up through `parent` whenever a document
    /// is `about:srcdoc`.
    pub fn referrer_url(&self, frame: FrameTreeNodeId) -> Option<String> {
        if !self.node(frame)?.origin.is_tuple() {
            return None;
        }
        let mut current = Some(frame);
        while let Some(id) = current {
            let node = self.node(id)?;
            if let Some(url) = node.url.as_deref()
                && crate::loader::about_path(url) != Some("srcdoc")
            {
                return Some(url.to_owned());
            }
            current = node.parent;
        }
        None
    }

    /// Authoritative candidate referrer URL for whichever live frame currently
    /// owns `(renderer, loader)` (used by browser-initiated `SharedWorker`
    /// main-script fetches).
    pub fn referrer_url_for_loader(&self, renderer: RendererId, loader: u64) -> Option<String> {
        let target = Some((renderer, loader));
        if self.root_node.current_loader == target {
            return self.referrer_url(self.root);
        }
        let (&id, _) = self
            .descendants
            .iter()
            .find(|(_, node)| node.current_loader == target)?;
        self.referrer_url(id)
    }

    /// Where `frame`'s document is in the session history, as it last
    /// committed one.
    pub(crate) fn history_place(&self, frame: FrameTreeNodeId) -> Option<HistoryPlace> {
        self.node(frame)?.history_place
    }

    /// `frame`'s document, just committed, is at `place` in the session
    /// history.
    pub(crate) fn set_history_place(
        &mut self,
        frame: FrameTreeNodeId,
        place: Option<HistoryPlace>,
    ) {
        if let Some(node) = self.node_mut(frame) {
            node.history_place = place;
        }
    }

    /// `frame`'s document's opener policy, as it last committed one: none
    /// for a frame the tree doesn't have.
    pub fn opener_policy(&self, frame: FrameTreeNodeId) -> CrossOriginOpenerPolicy {
        self.policy_container(frame).opener_policy
    }

    /// The isolated group the tree's browsing instance is of, as its main
    /// frame's document has it (Chromium's `WebExposedIsolationInfo`): that
    /// document's origin if its opener policy is `same-origin-plus-COEP`,
    /// none otherwise. Its child frames' documents are of the same.
    pub(crate) fn isolation(&self) -> Option<url::Origin> {
        (self.opener_policy(self.root) == CrossOriginOpenerPolicy::SameOriginPlusCoep)
            .then(|| self.root_node.origin.clone())
    }

    /// `frame`'s document's policy container, as it last committed one: an
    /// empty one for a frame the tree doesn't have.
    pub fn policy_container(&self, frame: FrameTreeNodeId) -> PolicyContainer {
        self.node(frame)
            .map_or_else(PolicyContainer::default, |node| {
                node.policy_container.clone()
            })
    }

    /// Which of its documents `frame` shows (`document_sequence`): none for
    /// a frame not in the tree.
    pub(crate) fn document_sequence(&self, frame: FrameTreeNodeId) -> Option<u64> {
        self.node(frame).map(|node| node.document_sequence)
    }

    /// Whether `frame` committed a document not at `about:blank`: a frame
    /// not in the tree hasn't.
    pub fn has_committed_real_load(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame)
            .is_some_and(|node| node.committed_real_load)
    }

    /// Whether `frame`'s document may open local files (a navigation it
    /// asks for to a `file:` URL): it is one, or has its origin from one.
    pub fn may_open_local_files(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame).is_some_and(|node| node.local)
    }

    /// `frame`'s place in the tab's session history, which a frame of a
    /// later document at the same place has too (Chromium's unique name):
    /// empty for the main frame.
    pub fn unique_name(&self, frame: FrameTreeNodeId) -> Option<&str> {
        self.node(frame).map(|node| node.unique_name.as_str())
    }

    /// Every frame's unique name.
    pub(crate) fn unique_names(&self) -> impl Iterator<Item = &str> {
        self.all_nodes().map(|(_, node)| node.unique_name.as_str())
    }

    /// The origin of every frame's document.
    pub(crate) fn origins(&self) -> impl Iterator<Item = &url::Origin> {
        self.all_nodes().map(|(_, node)| &node.origin)
    }

    /// `frame`'s document's origin, as the browser knows it.
    pub fn origin(&self, frame: FrameTreeNodeId) -> Option<&url::Origin> {
        self.node(frame).map(|node| &node.origin)
    }

    /// What `frame`'s document's storage is kept by.
    pub fn storage_key(&self, frame: FrameTreeNodeId) -> Option<&StorageKey> {
        self.node(frame).map(|node| &node.storage_key)
    }

    /// The key of a document of `origin` in `frame`, in the frames it is in
    /// as they are (`RenderFrameHostImpl::CalculateStorageKey`): the
    /// frames above it keep their documents while it has one, as a frame
    /// whose document goes takes the frames in it with it.
    fn storage_key_in(&self, frame: Option<FrameTreeNodeId>, origin: &url::Origin) -> StorageKey {
        let ancestors = std::iter::successors(frame, |&at| self.node(at)?.parent)
            .filter_map(|at| self.node(at).map(|node| &node.origin));
        StorageKey::of_frame(origin, ancestors)
    }

    /// The params of the loader for a document of `origin` that `frame`
    /// commits, its subresources' (Chromium's `URLLoaderFactoryParams`:
    /// `request_initiator_origin_lock`, and the `IsolationInfo` of the
    /// frame): the site it is first party to, by the frames it is in as
    /// they are now, the top-level frame's site, and its own.
    pub(crate) fn loader_params(
        &self,
        frame: FrameTreeNodeId,
        origin: &url::Origin,
    ) -> LoaderParams {
        let ancestors: Vec<&url::Origin> =
            self.ancestors(frame).map(|(_, origin)| origin).collect();
        let top = ancestors.last().copied().unwrap_or(origin);
        let site_for_cookies = SiteForCookies::of_frame(origin, ancestors.iter().copied());
        let top_frame_site = Site::of(top);
        let frame_site = Site::of(origin);
        // The main frame's document's own; a child frame's, the main
        // frame's if of its origin (Chromium's "Set embedded documents'
        // cross-origin-opener-policy from their top level").
        let root_policy = self.opener_policy(self.root);
        let opener_policy = if frame == self.root || top == origin {
            root_policy
        } else {
            CrossOriginOpenerPolicy::UnsafeNone
        };
        let storage_key = StorageKey::of_frame(origin, ancestors.iter().copied());
        let permissions_policy =
            std::sync::Arc::new(self.permissions_policy(frame).cloned().unwrap_or_else(|| {
                PermissionsPolicy::create_from_parent(None, &[], Vec::new(), origin.clone())
            }));
        LoaderParams {
            isolation: self.isolation(),
            // Its embedder policy, the frame's document's as it is now: a
            // document committing has its own (its caller's to set).
            policy_container: PolicyContainer {
                opener_policy,
                ..self.policy_container(frame)
            },
            permissions_policy,
            top_level_origin: top.is_tuple().then(|| top.clone()),
            top_level_credentials: None,
            // A top-level document of its own: a child frame's commit
            // counts it under its top-level document's instead.
            top_frame: net::TopFrameId::unique(),
            reporting_source: None,
            document_url: String::new(),
            reporting_target: None,
            origin: origin.clone(),
            storage_key,
            trusted: protocol::network::TrustedParams {
                site_for_cookies: site_for_cookies.site().map(Site::serialize),
                top_frame_site: (!top_frame_site.is_opaque()).then(|| top_frame_site.serialize()),
                frame_site: (!frame_site.is_opaque()).then(|| frame_site.serialize()),
                initiator: Some(serialize_origin(origin)),
                is_main_frame_navigation: false,
                has_user_activation: false,
                has_storage_access: false,
                embedder_policy: Default::default(),
                referrer: None,
                referrer_policy: Default::default(),
            },
        }
    }

    /// The trusted params of `frame`'s navigation to `url`, which the frame
    /// `initiator` asked for (none: the browser's own, the address typed):
    /// a main frame's is first party to `url`'s site, its top-level site
    /// (as each hop's, which the network service works out); a child
    /// frame's, to its parent's site for cookies, in the frames as they
    /// are now (Chromium's `NavigationRequest` computes its
    /// `IsolationInfo` from the parent's).
    pub(crate) fn navigation_params(
        &self,
        frame: FrameTreeNodeId,
        url: &str,
        initiator: Option<FrameTreeNodeId>,
    ) -> protocol::network::TrustedParams {
        let initiator = initiator
            .and_then(|initiator| self.node(initiator))
            .map(|node| serialize_origin(&node.origin));
        let parent = self.node(frame).and_then(|node| node.parent);
        let Some(parent) = parent.and_then(|parent| self.node(parent).map(|node| (parent, node)))
        else {
            let site = url::Url::parse(url).map_or_else(
                |_| {
                    Site::of(
                        // `about:blank`'s: a new opaque one.
                        &url::Origin::new_opaque(),
                    )
                },
                |url| Site::of_url(&url),
            );
            let site_for_cookies = SiteForCookies::of_site(site.clone());
            return protocol::network::TrustedParams {
                site_for_cookies: site_for_cookies.site().map(Site::serialize),
                top_frame_site: (!site.is_opaque()).then(|| site.serialize()),
                // Its URL's at each hop, as the network service works out.
                frame_site: None,
                initiator,
                is_main_frame_navigation: true,
                has_user_activation: false,
                has_storage_access: false,
                embedder_policy: Default::default(),
                referrer: None,
                referrer_policy: Default::default(),
            };
        };
        let (parent, parent_node) = parent;
        let mut params = self.loader_params(parent, &parent_node.origin).trusted;
        params.initiator = initiator;
        // Not the parent's: the frame's, its URL's at each hop.
        params.frame_site = None;
        // Child iframe navigations never inherit the parent's Storage Access.
        params.has_storage_access = false;
        params
    }

    /// `frame`'s ancestors and the origins of their documents, its
    /// parent's first, the top-level frame's last (none for the main
    /// frame): those a response in it would be shown in, as they last
    /// committed (Chromium's `GetLastCommittedOrigin` of each).
    pub(crate) fn ancestor_origins(
        &self,
        frame: FrameTreeNodeId,
    ) -> Vec<(FrameTreeNodeId, url::Origin)> {
        self.ancestors(frame)
            .map(|(at, origin)| (at, origin.clone()))
            .collect()
    }

    /// `frame`'s ancestors and their documents' origins, its parent's
    /// first.
    fn ancestors(
        &self,
        frame: FrameTreeNodeId,
    ) -> impl Iterator<Item = (FrameTreeNodeId, &url::Origin)> {
        let parent = self.node(frame).and_then(|node| node.parent);
        std::iter::successors(parent, |&at| self.node(at)?.parent)
            .filter_map(|at| self.node(at).map(|node| (at, &node.origin)))
    }

    /// `frame`'s document's origin and whether it may open local files,
    /// for a document that has them from it.
    pub(crate) fn committed_origin(&self, frame: FrameTreeNodeId) -> Option<CommittedOrigin> {
        let node = self.node(frame)?;
        Some(CommittedOrigin {
            origin: node.origin.clone(),
            local: node.local,
        })
    }

    /// `frame`'s iframe's `srcdoc`, as the renderer last told.
    pub fn srcdoc(&self, frame: FrameTreeNodeId) -> Option<&str> {
        self.node(frame).map(|node| node.srcdoc.as_str())
    }

    /// Combined byte length of `srcdoc` markup retained across all child
    /// frames in this tab.
    pub fn total_srcdoc_bytes(&self) -> usize {
        self.total_srcdoc_bytes
    }

    /// `frame`'s iframe's `srcdoc` is `srcdoc` now (`DidChangeSrcDoc`). A
    /// frame the tree doesn't have, or the main frame (which has no
    /// iframe), is a bad message. If accepting `srcdoc` would push this tab
    /// past [`MAX_TAB_SRCDOC_BYTES`], clears `frame`'s stored `srcdoc` so the
    /// subsequent `about:srcdoc` navigation commits an empty same-origin
    /// document.
    pub(crate) fn set_srcdoc(
        &mut self,
        frame: FrameTreeNodeId,
        srcdoc: &str,
    ) -> Result<(), BadMessageReason> {
        let Some(old_len) = self
            .node(frame)
            .filter(|node| node.parent.is_some())
            .map(|node| node.srcdoc.len())
        else {
            return Err(BadMessageReason::SrcdocOfUnknownFrame);
        };
        let without_old = self.total_srcdoc_bytes.saturating_sub(old_len);
        let Some(next_total) = without_old
            .checked_add(srcdoc.len())
            .filter(|&total| total <= MAX_TAB_SRCDOC_BYTES)
        else {
            tracing::warn!(
                bytes = srcdoc.len(),
                current = without_old,
                limit = MAX_TAB_SRCDOC_BYTES,
                "tab srcdoc budget exceeded; clearing iframe srcdoc"
            );
            if let Some(node) = self.node_mut(frame) {
                node.srcdoc.clear();
                node.srcdoc.shrink_to_fit();
            }
            self.total_srcdoc_bytes = without_old;
            return Ok(());
        };
        if let Some(node) = self.node_mut(frame) {
            if srcdoc.is_empty() {
                node.srcdoc.clear();
                node.srcdoc.shrink_to_fit();
            } else {
                srcdoc.clone_into(&mut node.srcdoc);
                if node.srcdoc.capacity() > srcdoc.len().saturating_mul(2) {
                    node.srcdoc.shrink_to_fit();
                }
            }
        }
        self.total_srcdoc_bytes = next_total;
        Ok(())
    }

    /// `frame`'s iframe's `sandbox` flags and parsed `<iframe allow>` container
    /// policy are now `sandbox` and `container_policy`
    /// (`DidChangeFramePolicy`; Chromium's `SetPendingFramePolicy`): with
    /// its parent's document's sandbox flags, what its next document commits
    /// with. A frame the tree doesn't have, the main frame (which has no
    /// iframe), or an invalid container policy is a bad message.
    pub(crate) fn set_frame_policy(
        &mut self,
        frame: FrameTreeNodeId,
        sandbox: SandboxFlags,
        container_policy: &WireContainerPolicy,
    ) -> Result<(), BadMessageReason> {
        let (parent_sandbox, parent_origin) = self
            .node(frame)
            .and_then(|node| node.parent)
            .and_then(|parent| self.node(parent))
            .map(|parent| (parent.sandbox, parent.origin.clone()))
            .ok_or(BadMessageReason::FramePolicyOfUnknownFrame)?;
        let parsed_container_policy = container_policy
            .to_site(&parent_origin)
            .map_err(|_| BadMessageReason::InvalidFramePolicy)?;
        let node = self
            .node_mut(frame)
            .ok_or(BadMessageReason::FramePolicyOfUnknownFrame)?;
        node.pending_sandbox = sandbox | parent_sandbox;
        node.pending_container_policy = parsed_container_policy;
        Ok(())
    }

    /// Gives `frame`'s committed document `policies` as its Content
    /// Security Policies, as a response's headers would have.
    #[cfg(test)]
    pub(crate) fn set_content_security_policies_for_testing(
        &mut self,
        frame: FrameTreeNodeId,
        policies: std::sync::Arc<[site::csp::Policy]>,
    ) {
        if let Some(node) = self.node_mut(frame) {
            node.policy_container.content_security_policies = policies;
        }
    }

    /// Adds the policies `frame`'s committed document's `<meta>` gave it
    /// (`DidAddContentSecurityPolicies`; Chromium's
    /// `PolicyContainerHost::AddContentSecurityPolicies`) and returns the
    /// document's policies now, with its current `(renderer, loader)` pair
    /// so the loader's policy container stays in sync. They are parsed
    /// here, as enforced `<meta>` policies of the document the browser
    /// committed: all the renderer says is their text. More than a
    /// document carries is the policy that refuses everything, as in the
    /// renderer. A text that is more than one policy's is a bad message.
    pub(crate) fn add_content_security_policies(
        &mut self,
        frame: FrameTreeNodeId,
        wire: &protocol::content_security_policy::WireMetaContentSecurityPolicies,
    ) -> Result<Option<AddedPolicies>, BadMessageReason> {
        use site::csp::{Policy, SelfSource};
        let Some(node) = self.node_mut(frame) else {
            return Ok(None);
        };
        let self_source = match node.url.as_deref().map(url::Url::parse) {
            Some(Ok(url)) => SelfSource::of_document(&url, &node.origin),
            _ => SelfSource::of_origin(&node.origin),
        };
        let given = wire
            .to_site(&self_source)
            .ok_or(BadMessageReason::InvalidContentSecurityPolicy)?;
        let current = &node.policy_container.content_security_policies;
        let added = if wire.and_deny_all {
            site::csp::deny_all_once(current, &self_source)
        } else {
            site::csp::added_by_meta(current, given, &self_source).0
        };
        let policies: std::sync::Arc<[Policy]> = current
            .iter()
            .cloned()
            .chain(added.into_iter().map(Policy::without_errors))
            .collect();
        node.policy_container.content_security_policies = std::sync::Arc::clone(&policies);
        let added_insecure = site::csp::insecure_requests_policy_of(&policies);
        node.policy_container.insecure_requests_policy |= added_insecure;
        if added_insecure.upgrades_insecure_requests()
            && let Some(host) = node
                .url
                .as_deref()
                .and_then(|raw| url::Url::parse(raw).ok())
                .and_then(|url| site::mixed_content::UpgradeInsecureNavigationHost::from_url(&url))
        {
            node.policy_container.upgrade_insecure_navigations_set =
                site::mixed_content::merge_upgrade_insecure_navigations(
                    &node.policy_container.upgrade_insecure_navigations_set,
                    [host],
                );
        }
        Ok(node.current_loader.map(|(renderer, loader)| AddedPolicies {
            renderer,
            loader,
            policies,
        }))
    }

    /// Updates `frame`'s committed document's referrer policy in place
    /// (`DidUpdateReferrerPolicy`; Chromium's
    /// `PolicyContainerHost::SetReferrerPolicy`) and returns its current
    /// `(renderer, loader)` pair so the loader's policy container stays in sync.
    pub(crate) fn set_referrer_policy(
        &mut self,
        frame: FrameTreeNodeId,
        policy: protocol::network::ReferrerPolicy,
    ) -> Option<(RendererId, u64)> {
        let node = self.node_mut(frame)?;
        node.policy_container.referrer_policy = policy;
        node.current_loader
    }

    /// What `frame`'s next document is sandboxed by (its pending flags);
    /// none for a frame the tree doesn't have.
    pub(crate) fn pending_sandbox(&self, frame: FrameTreeNodeId) -> SandboxFlags {
        self.node(frame)
            .map_or(SandboxFlags::NONE, |node| node.pending_sandbox)
    }

    /// Pending container permissions policy (`<iframe allow>`) for `frame`'s
    /// next navigation.
    pub(crate) fn pending_container_policy(&self, frame: FrameTreeNodeId) -> &[ParsedDeclaration] {
        self.node(frame)
            .map_or(&[], |node| node.pending_container_policy.as_slice())
    }

    /// Authoritative Permissions Policy of `frame`'s currently committed
    /// document.
    pub fn permissions_policy(&self, frame: FrameTreeNodeId) -> Option<&PermissionsPolicy> {
        self.node(frame).map(|node| &node.permissions_policy)
    }

    /// Top-level document's committed tuple origin, or `None` when opaque.
    pub(crate) fn top_level_origin(&self) -> Option<url::Origin> {
        self.node(self.root)
            .and_then(|root| root.origin.is_tuple().then(|| root.origin.clone()))
    }

    /// What `frame`'s document is sandboxed by, as it last committed; none
    /// for a frame the tree doesn't have.
    pub fn sandbox(&self, frame: FrameTreeNodeId) -> SandboxFlags {
        self.node(frame)
            .map_or(SandboxFlags::NONE, |node| node.sandbox)
    }

    /// Whether `frame` is `ancestor` or below it.
    pub(crate) fn is_within(&self, frame: FrameTreeNodeId, ancestor: FrameTreeNodeId) -> bool {
        std::iter::successors(Some(frame), |&at| self.node(at)?.parent).any(|at| at == ancestor)
    }

    /// What the main frame's next documents are sandboxed by: a new tab's,
    /// its opener's flags (Chromium's `CreateNewWindow` gives the new main
    /// frame's pending frame policy the opener's), for each of its
    /// documents from now on.
    pub(crate) fn set_main_frame_sandbox(&mut self, sandbox: SandboxFlags) {
        self.root_node.pending_sandbox = sandbox;
    }

    /// `frame`'s navigation on its way.
    pub(crate) fn navigation(&self, frame: FrameTreeNodeId) -> Option<&NavigationRequest> {
        self.node(frame)?.navigation.as_ref()
    }

    /// Whether another document is to come in `frame`: a navigation of it is
    /// on its way, or was sent to commit.
    pub(crate) fn is_navigating(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame)
            .is_some_and(|node| node.navigation.is_some() || !node.committing.is_empty())
    }

    /// The URL of `frame`'s navigation `navigation_id` while it is on its
    /// way, or sent to commit and not yet reported committed: none once it
    /// has committed, or stopped, or another took its place, or the frame
    /// went.
    pub(crate) fn uncommitted_url(
        &self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) -> Option<&str> {
        let node = self.node(frame)?;
        if let Some(navigation) = node.navigation.as_ref().filter(|n| n.id == navigation_id) {
            return Some(&navigation.url);
        }
        node.committing
            .iter()
            .find(|sent| sent.navigation_id == navigation_id)
            .map(|sent| sent.url.as_str())
    }

    /// The frame whose navigation on its way is `(renderer, begin_id)`
    /// (`BeginNavigation`'s), and the browser's number for it. Scoped by
    /// `renderer` so concurrent navigations from different processes never
    /// collide on `begin_id`.
    pub(crate) fn navigation_of_begin_id(
        &self,
        renderer: RendererId,
        begin_id: u64,
    ) -> Option<(FrameTreeNodeId, u64)> {
        self.all_nodes().find_map(|(frame, node)| {
            node.navigation
                .as_ref()
                .filter(|navigation| {
                    navigation
                        .begin
                        .as_ref()
                        .is_some_and(|begin| begin.renderer == renderer && begin.id == begin_id)
                })
                .map(|navigation| (frame, navigation.id))
        })
    }

    /// The numbers (`BeginNavigation`'s) of the navigations on their way
    /// that `renderer` began and that wait for the task that asked for them
    /// to end (their cancellation window).
    pub(crate) fn begin_ids_in_cancellation_window(&self, renderer: RendererId) -> Vec<u64> {
        self.all_nodes()
            .filter_map(|(_, node)| {
                let navigation = node.navigation.as_ref()?;
                let begin = navigation.begin.as_ref()?;
                (navigation.cancellation_window && begin.renderer == renderer).then_some(begin.id)
            })
            .collect()
    }

    /// The frames' navigations ready to commit but held
    /// (`NavigationRequest::held`).
    pub fn held_navigations(&self) -> Vec<(FrameTreeNodeId, u64)> {
        self.all_nodes()
            .filter_map(|(frame, node)| {
                let navigation = node.navigation.as_ref()?;
                navigation.held.is_some().then_some((frame, navigation.id))
            })
            .collect()
    }

    /// `frame`'s navigation on its way, if it is `navigation_id`.
    pub(crate) fn navigation_mut(
        &mut self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) -> Option<&mut NavigationRequest> {
        self.node_mut(frame)?
            .navigation
            .as_mut()
            .filter(|navigation| navigation.id == navigation_id)
    }

    /// `frame`'s navigation is `navigation` now: the one before, which it
    /// replaces, returned (its load stops as it goes). An error for a frame
    /// not in the tree (it went), `navigation` going with it.
    pub(crate) fn set_navigation(
        &mut self,
        frame: FrameTreeNodeId,
        navigation: NavigationRequest,
    ) -> Result<Option<NavigationRequest>, FrameGone> {
        match self.node_mut(frame) {
            Some(node) => Ok(node.navigation.replace(navigation)),
            None => Err(FrameGone),
        }
    }

    /// `frame`'s navigation taken out, whichever it is: another takes its
    /// place.
    pub(crate) fn take_any_navigation(
        &mut self,
        frame: FrameTreeNodeId,
    ) -> Option<NavigationRequest> {
        self.node_mut(frame)?.navigation.take()
    }

    /// `frame`'s navigation taken out, if it is `navigation_id`: it is
    /// over.
    pub(crate) fn take_navigation(
        &mut self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) -> Option<NavigationRequest> {
        self.node_mut(frame)?
            .navigation
            .take_if(|navigation| navigation.id == navigation_id)
    }

    /// Records that `navigation_id` was sent to `local_token` on `frame`
    /// (`current` or `speculative`), at `url`, of `origin`, sandboxed by
    /// `sandbox`, with policy container `policy_container`.
    #[expect(
        clippy::too_many_arguments,
        reason = "committing a navigation records frame, local token, id, url, origin, sandbox, and policy container"
    )]
    pub(crate) fn committing_on(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
        url: &str,
        origin: CommittedOrigin,
        sandbox: SandboxFlags,
        policy_container: PolicyContainer,
    ) {
        let default_policy = {
            let parent_policy = self
                .node(frame)
                .and_then(|node| node.parent)
                .and_then(|parent| self.node(parent))
                .map(|parent| &parent.permissions_policy);
            let container = self.pending_container_policy(frame);
            PermissionsPolicy::create_from_parent(
                parent_policy,
                container,
                Vec::new(),
                origin.origin.clone(),
            )
        };
        if let Some(node) = self.node_mut(frame) {
            node.committing.push(Committing {
                navigation_id,
                local_token,
                url: url.to_owned(),
                origin,
                sandbox,
                policy_container,
                permissions_policy: default_policy,
                loader: None,
                reporting_source: None,
                has_storage_access: false,
                user_activated: false,
                request: None,
                begin: None,
                sent_at: Instant::now(),
            });
        }
    }

    /// The renderers the tab's frames wait on to commit, and since when
    /// each commit has waited.
    pub(crate) fn commit_waits(&self) -> impl Iterator<Item = (RendererId, Instant)> + '_ {
        self.all_nodes().flat_map(|(_, node)| {
            node.committing.iter().filter_map(|sent| {
                let (renderer, _) = sent.request?;
                Some((renderer, sent.sent_at))
            })
        })
    }

    /// Records, for an already recorded committing navigation entry on
    /// `frame`, its commit's number as `renderer`'s request, and the
    /// renderer's request (`begin`) it answers.
    pub(crate) fn set_committing_request(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
        request: (RendererId, u64),
        begin: Option<BeginSource>,
    ) {
        if let Some(node) = self.node_mut(frame)
            && let Some(entry) =
                node.committing.iter_mut().rev().find(|sent| {
                    sent.navigation_id == navigation_id && sent.local_token == local_token
                })
        {
            entry.request = Some(request);
            entry.begin = begin;
        }
    }

    /// The committing entry whose commit is `renderer`'s request `id`,
    /// taken out: the renderer won't answer it. None if there is none (it
    /// committed, or went another way, since).
    pub(crate) fn take_failed_commit(
        &mut self,
        renderer: RendererId,
        id: u64,
    ) -> Option<FailedCommit> {
        let frame = self.all_nodes().find_map(|(frame, node)| {
            node.committing
                .iter()
                .any(|sent| sent.request == Some((renderer, id)))
                .then_some(frame)
        })?;
        let node = self.node_mut(frame)?;
        let at = node
            .committing
            .iter()
            .position(|sent| sent.request == Some((renderer, id)))?;
        let sent = node.committing.remove(at);
        Some(FailedCommit {
            frame,
            navigation_id: sent.navigation_id,
            local_token: sent.local_token,
            begin: sent.begin,
        })
    }

    /// Records the browser-computed [`PermissionsPolicy`] for an already
    /// recorded committing navigation entry on `frame`.
    pub(crate) fn set_committing_permissions_policy(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
        permissions_policy: PermissionsPolicy,
    ) {
        if let Some(node) = self.node_mut(frame)
            && let Some(entry) =
                node.committing.iter_mut().rev().find(|sent| {
                    sent.navigation_id == navigation_id && sent.local_token == local_token
                })
        {
            entry.permissions_policy = permissions_policy;
        }
    }

    /// Associates a browser-registered `(renderer, loader)` and optional
    /// reporting source with an already recorded committing navigation entry on
    /// `frame`.
    pub(crate) fn set_committing_loader(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
        renderer: RendererId,
        loader: u64,
        reporting_source: Option<net::ReportingSourceId>,
    ) {
        if let Some(node) = self.node_mut(frame)
            && let Some(entry) =
                node.committing.iter_mut().rev().find(|sent| {
                    sent.navigation_id == navigation_id && sent.local_token == local_token
                })
        {
            entry.loader = Some((renderer, loader));
            entry.reporting_source = reporting_source;
        }
    }

    /// Returns the Reporting API v1 source registered for `frame`'s currently
    /// committed document, if any.
    pub(crate) fn reporting_source(
        &self,
        frame: FrameTreeNodeId,
    ) -> Option<net::ReportingSourceId> {
        self.node(frame)?.reporting_source
    }

    /// Records the initial browser-registered loader for a script-opened
    /// window's root `about:blank` document.
    pub(crate) fn set_initial_loader(&mut self, renderer: RendererId, loader: u64) {
        self.root_node.current_loader = Some((renderer, loader));
    }

    /// Returns the `(renderer, loader)` currently committed on `frame`, if any.
    pub(crate) fn current_loader(&self, frame: FrameTreeNodeId) -> Option<(RendererId, u64)> {
        self.node(frame)?.current_loader
    }

    /// Whether `frame`'s currently committed document is in a first-party
    /// cookie context (non-opaque origin and every ancestor is same-site).
    pub(crate) fn is_first_party_for_cookies(&self, frame: FrameTreeNodeId) -> bool {
        let Some(node) = self.node(frame) else {
            return false;
        };
        if !node.origin.is_tuple() {
            return false;
        }
        let ancestors: Vec<&url::Origin> =
            self.ancestors(frame).map(|(_, origin)| origin).collect();
        SiteForCookies::of_frame(&node.origin, ancestors.iter().copied())
            .site()
            .is_some()
    }

    /// Whether `frame`'s currently committed document holds an active
    /// per-document Storage Access grant.
    pub fn has_storage_access(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame).is_some_and(|node| node.has_storage_access)
    }

    /// Updates `frame`'s currently committed document Storage Access bit.
    pub(crate) fn set_has_storage_access(&mut self, frame: FrameTreeNodeId, granted: bool) {
        if let Some(node) = self.node_mut(frame) {
            node.has_storage_access = granted;
        }
    }

    /// Records the initial per-document Storage Access activation bit on an
    /// already recorded committing navigation entry on `frame`.
    pub(crate) fn set_committing_storage_access(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
        has_storage_access: bool,
    ) {
        if let Some(node) = self.node_mut(frame)
            && let Some(entry) =
                node.committing.iter_mut().rev().find(|sent| {
                    sent.navigation_id == navigation_id && sent.local_token == local_token
                })
        {
            entry.has_storage_access = has_storage_access;
        }
    }

    /// The frames that the user's acting in `frame` activates (HTML's
    /// activation notification steps): those around it, itself, and those
    /// below it of its document's origin.
    pub(crate) fn reached_by_user_activation(
        &self,
        frame: FrameTreeNodeId,
    ) -> Vec<FrameTreeNodeId> {
        let mut reached = self.ancestors_top_down(frame);
        let mut below = self.subtree(frame);
        below.retain(|&below| self.origin(below) == self.origin(frame));
        reached.extend(below);
        reached
    }

    /// `frame` is activated: whether its `replication_state` changed.
    pub(crate) fn set_user_activated(&mut self, frame: FrameTreeNodeId) -> bool {
        let known = self.ever_user_activated(frame);
        if let Some(node) = self.node_mut(frame) {
            node.user_activated = true;
        }
        !known
    }

    /// Whether the user acted in the document `frame` shows, or where that
    /// reaches it.
    pub(crate) fn user_activated(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame).is_some_and(|node| node.user_activated)
    }

    /// Whether they did there, or before in a document this one goes on from.
    pub fn ever_user_activated(&self, frame: FrameTreeNodeId) -> bool {
        self.node(frame)
            .is_some_and(|node| node.user_activated || node.user_activated_before)
    }

    /// The commit just sent to `frame` says the user acted before it.
    pub(crate) fn set_committing_user_activated(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
        user_activated: bool,
    ) {
        if let Some(node) = self.node_mut(frame)
            && let Some(entry) =
                node.committing.iter_mut().rev().find(|sent| {
                    sent.navigation_id == navigation_id && sent.local_token == local_token
                })
        {
            entry.user_activated = user_activated;
        }
    }

    /// Clears `has_storage_access` on every child frame (and pending commit)
    /// whose `(embedded_site, top_level_site)` matches, returning every
    /// affected `(renderer, loader)` so the caller can clear `LoaderParams`.
    pub(crate) fn clear_storage_access_for_site(
        &mut self,
        embedded_site: &Site,
        top_level_site: &Site,
    ) -> Vec<(RendererId, u64)> {
        if Site::of(&self.root_node.origin) != *top_level_site {
            return Vec::new();
        }
        let mut loaders = Vec::new();
        for node in self.descendants.values_mut() {
            if Site::of(&node.origin) == *embedded_site {
                node.has_storage_access = false;
                if let Some(loader) = node.current_loader {
                    loaders.push(loader);
                }
            }
            for entry in &mut node.committing {
                if Site::of(&entry.origin.origin) == *embedded_site {
                    entry.has_storage_access = false;
                    if let Some(loader) = entry.loader {
                        loaders.push(loader);
                    }
                }
            }
        }
        loaders
    }

    /// Clears `has_storage_access` on every child frame (and pending commit) in
    /// this tab, returning every affected `(renderer, loader)`.
    pub(crate) fn clear_all_storage_access(&mut self) -> Vec<(RendererId, u64)> {
        let mut loaders = Vec::new();
        for node in self.descendants.values_mut() {
            if node.has_storage_access {
                node.has_storage_access = false;
                if let Some(loader) = node.current_loader {
                    loaders.push(loader);
                }
            }
            for entry in &mut node.committing {
                if entry.has_storage_access {
                    entry.has_storage_access = false;
                    if let Some(loader) = entry.loader {
                        loaders.push(loader);
                    }
                }
            }
        }
        loaders
    }

    /// Convenience wrapper recording a commit sent to `frame`'s `current` host.
    #[cfg(test)]
    pub(crate) fn committing(
        &mut self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: &str,
        origin: CommittedOrigin,
        sandbox: SandboxFlags,
        policy_container: PolicyContainer,
    ) {
        if let Some(local_token) = self.local_token(frame) {
            self.committing_on(
                frame,
                local_token,
                navigation_id,
                url,
                origin,
                sandbox,
                policy_container,
            );
        }
    }

    /// `load` is that of the document `frame` was last sent to commit,
    /// whose body still comes; it goes if the frame has.
    pub(crate) fn set_document_load(&mut self, frame: FrameTreeNodeId, load: DocumentLoad) {
        if let Some(node) = self.node_mut(frame) {
            node.document_load = Some(load);
        }
    }

    /// `frame`'s document's load taken out, whichever it is: another
    /// document commits.
    pub(crate) fn take_any_document_load(
        &mut self,
        frame: FrameTreeNodeId,
    ) -> Option<DocumentLoad> {
        self.node_mut(frame)?.document_load.take()
    }

    /// `frame`'s document's load taken out, if it is navigation
    /// `navigation_id`'s: it ended.
    pub(crate) fn take_document_load(
        &mut self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
    ) -> Option<DocumentLoad> {
        self.node_mut(frame)?
            .document_load
            .take_if(|load| load.navigation_id() == navigation_id)
    }

    /// `frame`'s host `local_token` (`current` or `speculative`) committed
    /// navigation `navigation_id` at `url` (`DidCommitNavigation`).
    ///
    /// - If `local_token` matches `node.speculative`, atomically promotes
    ///   `speculative` into `current` (removing the old `current`'s token from
    ///   `by_local` and clearing stale committing entries) and returns
    ///   `Ok(Some(old_current))` so the caller can swap or release the old
    ///   host.
    /// - If `local_token` matches `node.current`, commits in place (draining
    ///   only older committing entries for `local_token` so any concurrent
    ///   `speculative` commit stays intact) and returns `Ok(None)`.
    pub(crate) fn did_commit_on(
        &mut self,
        frame: FrameTreeNodeId,
        local_token: LocalFrameToken,
        navigation_id: u64,
        url: &str,
    ) -> Result<Option<FrameHost>, BadMessageReason> {
        let is_speculative = {
            let Some(node) = self.node(frame) else {
                return Err(BadMessageReason::CommitOfUnknownFrame);
            };
            if node.current.local_token == local_token {
                false
            } else if node
                .speculative
                .as_ref()
                .is_some_and(|spec| spec.local_token == local_token)
            {
                true
            } else {
                return Err(BadMessageReason::CommitOfUnknownFrame);
            }
        };

        let (
            origin,
            sandbox,
            policy_container,
            permissions_policy,
            committed_loader,
            committed_reporting_source,
            committed_storage_access,
            user_activated_before,
            parent,
        ) = {
            let Some(node) = self.node_mut(frame) else {
                return Err(BadMessageReason::CommitOfUnknownFrame);
            };
            let (
                origin,
                sandbox,
                policy_container,
                permissions_policy,
                committed_loader,
                committed_reporting_source,
                committed_storage_access,
                user_activated_before,
            ) = if navigation_id == protocol::renderer::RENDERER_COMMIT {
                let javascript = url
                    .split_once(':')
                    .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("javascript"));
                if is_speculative || node.parent.is_none() || !javascript {
                    return Err(BadMessageReason::CommitOfNoNavigation);
                }
                // A `javascript:` URL's document is sandboxed as the one it
                // replaces, and has its policy container and permissions
                // policy (Chromium's frame keeps its `PolicyContainerHost`).
                (
                    CommittedOrigin::opaque(),
                    node.sandbox,
                    node.policy_container.clone(),
                    node.permissions_policy.clone(),
                    None,
                    None,
                    false,
                    node.user_activated_before,
                )
            } else {
                let Some(at) = node.committing.iter().position(|sent| {
                    sent.navigation_id == navigation_id && sent.local_token == local_token
                }) else {
                    return Err(BadMessageReason::CommitOfNoNavigation);
                };
                if node.committing.get(at).is_some_and(|sent| sent.url != url) {
                    return Err(BadMessageReason::CommitOfAnotherUrl);
                }
                let mut sent = node.committing.remove(at);
                // What the renderer asked for commits: the commit
                // answered it, or its frame goes with the swap.
                if let Some(begin) = sent.begin.take() {
                    begin.commits();
                }
                if is_speculative {
                    // The speculative host is taking over: discard any
                    // uncommitted navigations for the old host as well as
                    // older skipped commits for `local_token`, while
                    // preserving newer commits already queued on the same
                    // reused speculative host (`SwapRemoteToLocal` followed
                    // immediately by another same-process navigation).
                    let mut idx = 0usize;
                    node.committing.retain(|entry| {
                        let keep = idx >= at && entry.local_token == local_token;
                        idx = idx.saturating_add(1);
                        keep
                    });
                } else {
                    // Drop entries sent to this same host before `at`, while
                    // keeping any concurrent speculative host's commit intact.
                    let mut idx = 0usize;
                    node.committing.retain(|entry| {
                        let keep = idx >= at || entry.local_token != local_token;
                        idx = idx.saturating_add(1);
                        keep
                    });
                }
                (
                    sent.origin,
                    sent.sandbox,
                    sent.policy_container,
                    sent.permissions_policy,
                    sent.loader,
                    sent.reporting_source,
                    sent.has_storage_access,
                    sent.user_activated,
                )
            };
            (
                origin,
                sandbox,
                policy_container,
                permissions_policy,
                committed_loader,
                committed_reporting_source,
                committed_storage_access,
                user_activated_before,
                node.parent,
            )
        };

        let storage_key = self.storage_key_in(parent, &origin.origin);
        let replaced = {
            let Some(node) = self.node_mut(frame) else {
                return Err(BadMessageReason::CommitOfUnknownFrame);
            };
            let replaced = if is_speculative {
                node.speculative
                    .take()
                    .map(|spec| std::mem::replace(&mut node.current, spec))
            } else {
                None
            };
            node.origin = origin.origin;
            node.storage_key = storage_key;
            node.local = origin.local;
            node.sandbox = sandbox;
            node.policy_container = policy_container;
            node.permissions_policy = permissions_policy;
            node.url = Some(url.to_owned());
            node.committed_real_load |= crate::loader::about_path(url) != Some("blank");
            node.current_loader = committed_loader;
            node.reporting_source = committed_reporting_source;
            node.has_storage_access = committed_storage_access;
            // Its window has no activation yet.
            node.user_activated = false;
            node.user_activated_before = user_activated_before;
            // Only compared for equality: wrapping past 2^64 commits of a
            // frame would need it to show that one again to matter.
            node.document_sequence = node.document_sequence.wrapping_add(1);
            if navigation_id != protocol::renderer::RENDERER_COMMIT {
                node.last_committed_navigation_id = Some(navigation_id);
                node.finished_load = false;
            }
            replaced
        };
        if let Some(old) = &replaced {
            self.by_local.remove(&old.local_token);
        }
        Ok(replaced)
    }

    /// Convenience wrapper committing on `frame`'s `current` host.
    #[cfg(test)]
    pub(crate) fn did_commit(
        &mut self,
        frame: FrameTreeNodeId,
        navigation_id: u64,
        url: &str,
    ) -> Result<(), BadMessageReason> {
        let Some(local_token) = self.local_token(frame) else {
            return Err(BadMessageReason::CommitOfUnknownFrame);
        };
        self.did_commit_on(frame, local_token, navigation_id, url)
            .map(|_| ())
    }

    /// `frame`'s document navigated within itself to `url`
    /// (`DidCommitSameDocumentNavigation`): its URL now. A frame the tree
    /// doesn't have, or a URL its document can't have without loading
    /// another (`can_have_url_rewritten`, against the URL the tree has;
    /// before any, its initial `about:blank`), is a bad message.
    pub(crate) fn did_commit_same_document(
        &mut self,
        frame: FrameTreeNodeId,
        url: &str,
    ) -> Result<(), BadMessageReason> {
        let Some(node) = self.node_mut(frame) else {
            return Err(BadMessageReason::SameDocumentOfUnknownFrame);
        };
        let current = node.url.as_deref().unwrap_or("about:blank");
        let rewritable = match (url::Url::parse(current), url::Url::parse(url)) {
            (Ok(current), Ok(target)) => can_have_url_rewritten(&current, &target),
            _ => false,
        };
        if !rewritable {
            return Err(BadMessageReason::SameDocumentToAnotherUrl);
        }
        node.url = Some(url.to_owned());
        Ok(())
    }

    /// Whether this tree has a frame whose committed origin equals `origin`
    /// and whose URL (ignoring fragment) equals `url`.
    pub(crate) fn has_document_with_origin_and_url(&self, origin: &url::Origin, url: &str) -> bool {
        let target = url.split('#').next();
        self.all_nodes().any(|(_, other)| {
            other.origin == *origin
                && other.url.as_deref().and_then(|u| u.split('#').next()) == target
        })
    }

    /// Script opened `frame`'s document, which takes `url`, that of the
    /// document whose script opened it (`DidOpenDocumentInputStream`): its
    /// URL now. A frame the tree doesn't have, or a URL of another origin
    /// than the frame's document's, is a bad message. `about:blank` and
    /// `about:srcdoc` name no origin, and load nothing of another's. Any
    /// other URL when either the URL or the frame's document has an opaque
    /// origin (such as `file:`, `data:`, a built-in page, or a sandboxed
    /// document) must match a document of the frame's exact origin in this
    /// tree (or a peer tab checked by `peer_matches`), less its fragment.
    #[cfg(test)]
    pub(crate) fn did_open_document(
        &mut self,
        frame: FrameTreeNodeId,
        url: &str,
    ) -> Result<(), BadMessageReason> {
        self.did_open_document_with_peer_check(frame, url, |_| false)
    }

    /// As [`did_open_document`](Self::did_open_document), additionally
    /// consulting `peer_matches` for opaque-origin documents (such as a
    /// sandboxed opener calling `document.open()` on its initial `about:blank`
    /// popup in another tab).
    pub(crate) fn did_open_document_with_peer_check(
        &mut self,
        frame: FrameTreeNodeId,
        url: &str,
        peer_matches: impl FnOnce(&url::Origin) -> bool,
    ) -> Result<(), BadMessageReason> {
        let Some(origin) = self.origin(frame) else {
            return Err(BadMessageReason::DocumentOpenedInUnknownFrame);
        };
        let named = url::Url::parse(url).ok().map(|url| url.origin());
        let same_origin = match named {
            _ if matches!(crate::loader::about_path(url), Some("blank" | "srcdoc")) => true,
            Some(named) if named.is_tuple() && origin.is_tuple() => named == *origin,
            Some(_) => self.has_document_with_origin_and_url(origin, url) || peer_matches(origin),
            None => false,
        };
        if !same_origin {
            return Err(BadMessageReason::DocumentOpenedAtAnotherOrigin);
        }
        if let Some(node) = self.node_mut(frame) {
            node.url = Some(url.to_owned());
        }
        Ok(())
    }

    /// `frame`'s navigation taken out, if a page asked for it: script
    /// that opens the frame's document stops it, not one the user asked
    /// for.
    pub(crate) fn take_renderer_navigation(
        &mut self,
        frame: FrameTreeNodeId,
    ) -> Option<NavigationRequest> {
        self.node_mut(frame)?
            .navigation
            .take_if(|navigation| navigation.renderer_initiated)
    }

    /// Takes `frame`'s pending navigation unless it is a session-history
    /// traversal (`FrameLoadType::BackForward`), matching HTML's
    /// `window.stop()` semantics.
    pub(crate) fn take_non_traversal_navigation(
        &mut self,
        frame: FrameTreeNodeId,
    ) -> Option<NavigationRequest> {
        self.node_mut(frame)?.navigation.take_if(|navigation| {
            navigation.commit_params.navigation_type()
                != protocol::renderer::FrameLoadType::BackForward
        })
    }

    /// How many frames there are, the main frame's included.
    pub fn len(&self) -> usize {
        1usize.saturating_add(self.descendants.len())
    }

    /// Never: the main frame is always there.
    pub fn is_empty(&self) -> bool {
        false
    }

    /// `frame` was made by `renderer` as the last child of `parent`
    /// (`FrameTreeNode::AddChild`), inheriting `parent`'s active `FrameHost`.
    /// Returns `Ok(None)` if `parent` was just swapped out (`LocalLookup::Retired`),
    /// `Err(FrameParentUnknown)` if `parent` is unknown or owned by another
    /// renderer, or `Err(FrameTokenInUse)` if `frame` is already in use.
    #[expect(
        clippy::too_many_arguments,
        reason = "creating a child frame carries renderer, parent, token, name, script flag, sandbox, and container policy"
    )]
    pub(crate) fn add_child_from(
        &mut self,
        renderer: RendererId,
        parent: LocalFrameToken,
        frame: LocalFrameToken,
        name: &BoundedFrameName,
        created_by_script: bool,
        sandbox: SandboxFlags,
        container_policy: &WireContainerPolicy,
    ) -> Result<Option<FrameTreeNodeId>, BadMessageReason> {
        if self.by_local.contains_key(&frame) || self.lifecycle.contains_retired_local(frame) {
            return Err(BadMessageReason::FrameTokenInUse);
        }
        let parent_id = match self.lookup_local(renderer, parent) {
            Some(LocalLookup::Current(parent_id)) => parent_id,
            Some(LocalLookup::Retired | LocalLookup::Speculative(_)) => return Ok(None),
            None => {
                return Err(BadMessageReason::FrameParentUnknown);
            }
        };
        let parsed_container_policy = {
            let Some(parent_node) = self.node(parent_id) else {
                return Err(BadMessageReason::FrameParentUnknown);
            };
            container_policy
                .to_site(&parent_node.origin)
                .map_err(|_| BadMessageReason::InvalidFramePolicy)?
        };
        let unique_name =
            crate::unique_name::for_new_child(self, parent_id, name, created_by_script);
        let id = FrameTreeNodeId::new();
        let top = (self.root_node.origin.clone(), self.opener_policy(self.root));
        let (child_host, origin, sandbox, policy_container, permissions_policy) = {
            let Some(node) = self.node_mut(parent_id) else {
                return Err(BadMessageReason::FrameParentUnknown);
            };
            node.children.push(id);
            let child_host = node.current.child(frame);
            // Its initial `about:blank` has its parent's origin.
            let origin = CommittedOrigin {
                origin: node.origin.clone(),
                local: node.local,
            };
            // Sandboxed by its iframe's flags and its parent's, its initial
            // `about:blank` too (whose origin is then an opaque one).
            let sandbox = sandbox | node.sandbox;
            let origin = if sandbox.contains(SandboxFlags::ORIGIN) {
                CommittedOrigin::opaque()
            } else {
                origin
            };
            // Its initial `about:blank` has its parent's policy container
            // (HTML's "create a new child navigable": its creator's): its
            // opener policy, the top-level document's if of its origin
            // (as a child frame's document's is), else none.
            let (top_origin, top_policy) = top;
            let policy_container = PolicyContainer {
                opener_policy: if origin.origin == top_origin {
                    top_policy
                } else {
                    CrossOriginOpenerPolicy::UnsafeNone
                },
                ..node.policy_container.clone()
            };
            let permissions_policy = PermissionsPolicy::create_from_parent(
                Some(&node.permissions_policy),
                &parsed_container_policy,
                Vec::new(),
                origin.origin.clone(),
            );
            (
                child_host,
                origin,
                sandbox,
                policy_container,
                permissions_policy,
            )
        };
        let storage_key = self.storage_key_in(Some(parent_id), &origin.origin);
        // Same-process child frames share the same 128-bit identity for DevTools.
        let devtools_token = DevToolsFrameToken(frame.0);
        let mut child = FrameTreeNode::new(
            Some(parent_id),
            devtools_token,
            child_host,
            unique_name,
            origin,
            storage_key,
        );
        // Its browsing context's name is its container's `name` as it is
        // made (`FrameTreeNode`'s `frame_name`): what the other renderers'
        // proxies of it are found by, before its renderer tells of another.
        child.name = name.clone();
        child.pending_sandbox = sandbox;
        child.sandbox = sandbox;
        child.pending_container_policy = parsed_container_policy;
        child.permissions_policy = permissions_policy;
        child.policy_container = policy_container;
        self.descendants.insert(id, child);
        self.by_local.insert(frame, id);
        Ok(Some(id))
    }

    /// `frame` was made, the last child of `parent`
    /// (`FrameTreeNode::AddChild`), named `name`, by script running if
    /// `created_by_script`: its unique name comes of them. A parent the
    /// tree doesn't have, or a local token one of its frames has already,
    /// is a bad message.
    #[cfg(test)]
    pub fn add_child(
        &mut self,
        parent: LocalFrameToken,
        frame: LocalFrameToken,
        name: &str,
        created_by_script: bool,
        sandbox: SandboxFlags,
    ) -> Result<FrameTreeNodeId, BadMessageReason> {
        let renderer = self
            .node_of_local(parent)
            .and_then(|id| self.host(id))
            .map_or_else(|| self.root_host().renderer_id(), FrameHost::renderer_id);
        let bounded_name = protocol::bounded_frame_name(name);
        match self.add_child_from(
            renderer,
            parent,
            frame,
            &bounded_name,
            created_by_script,
            sandbox,
            &WireContainerPolicy::empty(),
        )? {
            Some(id) => Ok(id),
            None => Err(BadMessageReason::FrameParentUnknown),
        }
    }

    /// Detaches `frame` and every descendant below it
    /// (`RenderFrameHostImpl::Detach`), clearing `by_local` and `by_remote`
    /// entries and returning the detached nodes so the caller can tear down
    /// any out-of-process local roots and remote proxies.
    pub(crate) fn remove_subtree(
        &mut self,
        frame: FrameTreeNodeId,
    ) -> Result<Vec<RemovedNode>, BadMessageReason> {
        if frame == self.root {
            return Err(BadMessageReason::DetachMainFrame);
        }
        let Some(parent) = self.descendants.get(&frame).and_then(|node| node.parent) else {
            return Err(BadMessageReason::DetachUnknownFrame);
        };
        let parent_embedder = self.local_root_sink_of(parent);
        if let Some(parent) = self.node_mut(parent) {
            parent.children.retain(|child| *child != frame);
        }
        Ok(self.detach_nodes(vec![(frame, parent_embedder)]))
    }

    /// Detaches every descendant below `frame` while keeping `frame` itself in
    /// the tree (used when `frame` promotes a cross-process speculative host or
    /// its child renderer crashes and nested descendants must be torn down).
    pub(crate) fn remove_children_of(&mut self, frame: FrameTreeNodeId) -> Vec<RemovedNode> {
        let parent_embedder = self.local_root_sink_of(frame);
        let Some(children) = self
            .node_mut(frame)
            .map(|node| std::mem::take(&mut node.children))
        else {
            return Vec::new();
        };
        let gone = children
            .into_iter()
            .map(|child| (child, parent_embedder))
            .collect();
        self.detach_nodes(gone)
    }

    /// Walks up from `frame` to its enclosing local root and returns that local
    /// root's `(renderer_id, frame_sink_id)`, if it currently holds a live Viz
    /// sink.
    pub(crate) fn local_root_sink_of(
        &self,
        mut frame: FrameTreeNodeId,
    ) -> Option<(RendererId, FrameSinkId)> {
        loop {
            let node = self.node(frame)?;
            if node.current.is_local_root() {
                return Some((node.current.renderer_id(), node.current.frame_sink_id?));
            }
            frame = node.parent?;
        }
    }

    pub(crate) fn child_reported_geometry(
        &self,
        frame: FrameTreeNodeId,
    ) -> Option<ChildReportedGeometry> {
        self.node(frame)?.child_reported_geometry
    }

    pub(crate) fn set_child_reported_geometry(
        &mut self,
        frame: FrameTreeNodeId,
        geometry: Option<ChildReportedGeometry>,
    ) {
        if let Some(node) = self.node_mut(frame) {
            node.child_reported_geometry = geometry;
        }
    }

    pub(crate) fn speculative_host_mut(
        &mut self,
        frame: FrameTreeNodeId,
    ) -> Option<&mut FrameHost> {
        self.node_mut(frame)?.speculative.as_mut()
    }

    fn detach_nodes(
        &mut self,
        mut gone: Vec<(FrameTreeNodeId, Option<(RendererId, FrameSinkId)>)>,
    ) -> Vec<RemovedNode> {
        let mut removed = Vec::new();
        while let Some((at, parent_embedder)) = gone.pop() {
            if let Some(node) = self.descendants.remove(&at) {
                self.total_srcdoc_bytes = self.total_srcdoc_bytes.saturating_sub(node.srcdoc.len());
                let child_embedder = if node.current.is_local_root() {
                    node.current
                        .frame_sink_id
                        .map(|sink| (node.current.renderer_id(), sink))
                } else {
                    parent_embedder
                };
                self.by_local.remove(&node.current.local_token);
                if let Some(spec) = &node.speculative {
                    self.by_local.remove(&spec.local_token);
                }
                for (&renderer, proxy) in &node.proxies {
                    self.by_remote.remove(&(renderer, proxy.token));
                }
                let mut pending_navigations: Vec<u64> = node
                    .committing
                    .iter()
                    .map(|sent| sent.navigation_id)
                    .collect();
                if let Some(nav) = &node.navigation {
                    pending_navigations.push(nav.id);
                }
                gone.extend(
                    node.children
                        .into_iter()
                        .map(|child| (child, child_embedder)),
                );
                removed.push(RemovedNode {
                    id: at,
                    current: node.current,
                    speculative: node.speculative,
                    proxies: node.proxies,
                    pending_navigations,
                    parent_embedder,
                    current_loader: node.current_loader,
                });
            }
        }
        if !self.contains(self.focused_frame) {
            self.focused_frame = self.root;
        }
        removed
    }

    /// `frame` has gone, and the frames in it with it
    /// (`RenderFrameHostImpl::Detach`), their navigations stopped. A frame
    /// the tree doesn't have, or the main frame (Chromium's
    /// `RFH_DETACH_MAIN_FRAME`), is a bad message.
    #[cfg(test)]
    pub fn remove(&mut self, frame: FrameTreeNodeId) -> Result<(), BadMessageReason> {
        self.remove_subtree(frame).map(|_| ())
    }

    /// The main frame alone again, showing nothing: its renderer has gone
    /// (`RenderFrameHostImpl::ResetChildren`). Keeps the main frame's node id,
    /// stable DevTools token, current host, pending sandbox flags, and any
    /// browser-initiated navigation on its way.
    pub fn reset(&mut self) {
        let host = self.root_node.current.clone();
        self.reset_with_host(host);
    }

    /// `frame`'s browsing context's name (`window.name`).
    pub fn name(&self, frame: FrameTreeNodeId) -> Option<&str> {
        self.node(frame).map(|node| node.name.as_str())
    }

    /// `frame`'s bounded browsing context name (`window.name`).
    pub(crate) fn bounded_name(&self, frame: FrameTreeNodeId) -> Option<&BoundedFrameName> {
        self.node(frame).map(|node| &node.name)
    }

    /// `frame`'s browsing context is named `name` now. False for a frame
    /// the tree doesn't have.
    pub(crate) fn set_name(&mut self, frame: FrameTreeNodeId, name: BoundedFrameName) -> bool {
        let Some(node) = self.node_mut(frame) else {
            return false;
        };
        node.name = name;
        true
    }

    /// The main frame's initial `about:blank` is of `origin` (a new
    /// window's, its opener's document's; HTML's creator origin), has the
    /// policy container `policy_container` (its opener's document's, with
    /// the opener policy its opener's top-level document's has it give a
    /// popup, or none), and is sandboxed by what its documents are to be
    /// (`set_main_frame_sandbox`, first), an opaque origin's if that says
    /// so: before anything has committed in it.
    pub(crate) fn set_initial_origin(
        &mut self,
        origin: CommittedOrigin,
        policy_container: PolicyContainer,
    ) {
        let node = &mut self.root_node;
        node.policy_container = policy_container;
        node.sandbox = node.pending_sandbox;
        let origin = if node.sandbox.contains(SandboxFlags::ORIGIN) {
            CommittedOrigin::opaque()
        } else {
            origin
        };
        node.storage_key = StorageKey::first_party(&origin.origin);
        node.permissions_policy =
            PermissionsPolicy::create_from_parent(None, &[], Vec::new(), origin.origin.clone());
        node.origin = origin.origin;
        node.local = origin.local;
    }

    /// Like [`reset`](Self::reset), replacing the main frame's [`FrameHost`]
    /// with `host` (a swap or relaunch into a new local root) and clearing all
    /// descendants, proxies, and retired child tokens.
    pub(crate) fn reset_with_host(&mut self, host: FrameHost) {
        let navigation = self.root_node.navigation.take();
        let pending_sandbox = self.root_node.pending_sandbox;
        let name = std::mem::take(&mut self.root_node.name);
        let devtools_token = self.root_node.devtools_token;
        let local_token = host.local_token;
        self.descendants.clear();
        self.total_srcdoc_bytes = 0;
        self.by_local.clear();
        self.by_remote.clear();
        self.lifecycle.clear_all();
        self.focused_frame = self.root;
        let origin = CommittedOrigin::opaque();
        let storage_key = StorageKey::first_party(&origin.origin);
        let mut root = FrameTreeNode::new(
            None,
            devtools_token,
            host,
            String::new(),
            origin,
            storage_key,
        );
        root.pending_sandbox = pending_sandbox;
        root.navigation = navigation;
        // Its browsing context's name goes on across renderer swaps
        // (Chromium's `FrameTreeNode` outlives its renderer).
        root.name = name;
        self.root_node = root;
        self.by_local.insert(local_token, self.root);
    }

    /// Like [`reset`](Self::reset), replacing the main frame's renderer-side
    /// local token with `local_token` (for unit tests without a real host).
    #[cfg(test)]
    pub fn reset_with_local_token(&mut self, local_token: LocalFrameToken) {
        let mut host = self.root_node.current.clone();
        host.local_token = local_token;
        host.local_root = local_token;
        self.reset_with_host(host);
    }
}

/// HTML's "can have its URL rewritten": a document at `document` may take
/// `target` as its URL without loading another (the renderer checks the
/// same, Blink's `CanChangeToUrlForHistoryApi`; the browser checks what it
/// is told): the same scheme, credentials, host and port; a web page's any
/// path and query; a local file's its path; any other's only its fragment.
pub(crate) fn can_have_url_rewritten(document: &url::Url, target: &url::Url) -> bool {
    if document.scheme() != target.scheme()
        || document.username() != target.username()
        || document.password() != target.password()
        || document.host() != target.host()
        || document.port() != target.port()
    {
        return false;
    }
    if matches!(target.scheme(), "http" | "https") {
        return true;
    }
    if target.scheme() == "file" {
        return document.path() == target.path();
    }
    document.path() == target.path() && document.query() == target.query()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A policy container of `opener_policy` alone.
    fn opener(opener_policy: CrossOriginOpenerPolicy) -> PolicyContainer {
        PolicyContainer {
            opener_policy,
            ..PolicyContainer::default()
        }
    }

    fn local(n: u8) -> LocalFrameToken {
        LocalFrameToken([n; 16])
    }

    fn tree() -> (FrameTree, FrameTreeNodeId) {
        let tree = FrameTree::new(DevToolsFrameToken([0xAA; 16]), local(0));
        let root = tree.root();
        (tree, root)
    }

    fn tree_with(root_local: LocalFrameToken) -> (FrameTree, FrameTreeNodeId) {
        let tree = FrameTree::new(DevToolsFrameToken([0xBB; 16]), root_local);
        let root = tree.root();
        (tree, root)
    }

    fn add(
        tree: &mut FrameTree,
        parent: FrameTreeNodeId,
        frame: u8,
        name: &str,
        created_by_script: bool,
        sandbox: SandboxFlags,
    ) -> Result<FrameTreeNodeId, BadMessageReason> {
        let parent_local = tree.local_token(parent).unwrap_or(local(99));
        tree.add_child(parent_local, local(frame), name, created_by_script, sandbox)
    }

    /// `frame` commits navigation `id`'s document at `url`, of `url`'s
    /// origin.
    fn commit_at(tree: &mut FrameTree, frame: FrameTreeNodeId, id: u64, url: &str) {
        let origin = CommittedOrigin {
            origin: url::Url::parse(url).unwrap().origin(),
            local: false,
        };
        tree.committing(
            frame,
            id,
            url,
            origin,
            protocol::sandbox::SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.did_commit(frame, id, url).unwrap();
    }

    /// A main frame's document's opener policy is as it committed it (the
    /// one sent with it, not a later one's still committing), none for its
    /// initial `about:blank` or a popup's as its opener's is handed it; it
    /// goes with the renderer that showed it.
    #[test]
    fn a_documents_opener_policy_is_as_it_committed() {
        let (mut tree, root) = tree();
        assert_eq!(
            tree.opener_policy(root),
            CrossOriginOpenerPolicy::UnsafeNone
        );
        let web = |url: &str| CommittedOrigin {
            origin: url::Url::parse(url).unwrap().origin(),
            local: false,
        };
        tree.committing(
            root,
            1,
            "https://a.test/",
            web("https://a.test/"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::SameOrigin),
        );
        tree.committing(
            root,
            2,
            "https://b.test/",
            web("https://b.test/"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::NoopenerAllowPopups),
        );
        assert_eq!(
            tree.opener_policy(root),
            CrossOriginOpenerPolicy::UnsafeNone,
            "not yet"
        );
        tree.did_commit(root, 1, "https://a.test/").unwrap();
        assert_eq!(
            tree.opener_policy(root),
            CrossOriginOpenerPolicy::SameOrigin
        );
        tree.did_commit(root, 2, "https://b.test/").unwrap();
        assert_eq!(
            tree.opener_policy(root),
            CrossOriginOpenerPolicy::NoopenerAllowPopups
        );
        commit_at(&mut tree, root, 3, "https://c.test/");
        assert_eq!(
            tree.opener_policy(root),
            CrossOriginOpenerPolicy::UnsafeNone
        );
        // A frame the tree doesn't have has none.
        assert_eq!(
            tree.opener_policy(FrameTreeNodeId(999_999)),
            CrossOriginOpenerPolicy::UnsafeNone
        );

        let (mut popup, popup_root) = tree_with(local(5));
        popup.set_initial_origin(
            web("https://a.test/"),
            opener(CrossOriginOpenerPolicy::SameOriginAllowPopups),
        );
        assert_eq!(
            popup.opener_policy(popup_root),
            CrossOriginOpenerPolicy::SameOriginAllowPopups
        );
        // Its renderer gone, the main frame shows nothing: none.
        popup.reset();
        assert_eq!(
            popup.opener_policy(popup_root),
            CrossOriginOpenerPolicy::UnsafeNone
        );
    }

    /// A child frame's sandbox flags are its iframe's with its parent's
    /// document's, as it is made (its initial `about:blank` of an opaque
    /// origin with the origin flag) and as its iframe's change, for its
    /// next document; the parent's count as its document committed them.
    /// The main frame's are no iframe's: changing them is a bad message.
    #[test]
    fn a_frames_sandbox_flags_are_its_iframes_and_its_parents() {
        use protocol::sandbox::{SandboxFlags, parse};
        let (mut tree, root) = tree();
        commit_at(&mut tree, root, 1, "https://a.example/");
        let scripts = parse("allow-same-origin").flags;
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.sandbox(f1), SandboxFlags::NONE);
        assert!(tree.origin(f1).unwrap().is_tuple());
        let all = parse("").flags;
        let f2 = add(&mut tree, root, 2, "", false, all).unwrap();
        assert!(!tree.origin(f2).unwrap().is_tuple());
        // Its own document's, as it committed; then its child's.
        tree.committing(
            f1,
            2,
            "https://a.example/child",
            CommittedOrigin {
                origin: url::Url::parse("https://a.example/").unwrap().origin(),
                local: false,
            },
            scripts,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.did_commit(f1, 2, "https://a.example/child").unwrap();
        let f3 = add(&mut tree, f1, 3, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.sandbox(f3), scripts);
        let forms = parse("allow-same-origin allow-scripts").flags;
        let empty = WireContainerPolicy::empty();
        tree.set_frame_policy(f3, forms, &empty).unwrap();
        assert_eq!(tree.pending_sandbox(f3), forms | scripts);
        assert_eq!(tree.sandbox(f3), scripts, "the next document's");
        tree.set_frame_policy(f1, SandboxFlags::NONE, &empty)
            .unwrap();
        assert_eq!(tree.pending_sandbox(f1), SandboxFlags::NONE);
        assert_eq!(
            tree.set_frame_policy(root, all, &empty),
            Err(BadMessageReason::FramePolicyOfUnknownFrame)
        );
        assert_eq!(
            tree.set_frame_policy(FrameTreeNodeId(999_999), all, &empty),
            Err(BadMessageReason::FramePolicyOfUnknownFrame)
        );
    }

    /// Each frame's storage key is worked out as its document commits, and
    /// as it is made (its initial `about:blank`'s, of its parent's origin):
    /// of the main frame's site, and a third party's below a frame of
    /// another site. The main frame alone again has an opaque one.
    #[test]
    fn each_frames_storage_key_is_of_the_frames_it_is_in() {
        let (mut tree, root) = tree();
        assert!(tree.storage_key(root).unwrap().is_third_party());
        commit_at(&mut tree, root, 1, "https://a.example/");
        let main = tree.storage_key(root).unwrap().clone();
        assert_eq!(
            main,
            StorageKey::first_party(&url::Url::parse("https://a.example/").unwrap().origin())
        );
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.storage_key(f1), Some(&main));
        commit_at(&mut tree, f1, 2, "https://b.example/");
        let child = tree.storage_key(f1).unwrap();
        assert!(child.is_third_party());
        assert_eq!(child.top_level_site(), main.top_level_site());
        // `a.example` again, in `b.example`: a third party's.
        let f2 = add(&mut tree, f1, 2, "", false, SandboxFlags::NONE).unwrap();
        commit_at(&mut tree, f2, 3, "https://www.a.example/");
        let grandchild = tree.storage_key(f2).unwrap();
        assert!(grandchild.is_third_party());
        assert_eq!(grandchild.top_level_site(), main.top_level_site());
        // Of the main frame's site, in it directly: first party.
        let f3 = add(&mut tree, root, 3, "", false, SandboxFlags::NONE).unwrap();
        commit_at(&mut tree, f3, 4, "https://www.a.example/");
        assert!(!tree.storage_key(f3).unwrap().is_third_party());
        assert_eq!(tree.storage_key(FrameTreeNodeId(999_999)), None);
        tree.reset();
        assert!(tree.storage_key(root).unwrap().is_third_party());
    }

    /// A loader's params: the document's origin, the site it is first
    /// party to (none below a frame of another site), the top-level frame's
    /// site, by the frames it is in as it commits, and its own site.
    #[test]
    fn a_loaders_params_are_of_the_frames_its_document_is_in() {
        let origin = |url: &str| url::Url::parse(url).unwrap().origin();
        let sites = |params: &LoaderParams| {
            (
                params.trusted.site_for_cookies.clone(),
                params.trusted.top_frame_site.clone(),
            )
        };
        let a = || Some("https://a.example".to_owned());
        let (mut tree, root) = tree();
        commit_at(&mut tree, root, 1, "https://a.example/");
        let main = tree.loader_params(root, &origin("https://www.a.example/"));
        assert_eq!(main.origin, origin("https://www.a.example/"));
        assert_eq!(sites(&main), (a(), a()));
        // Its requests' initiator is its document's origin, none a
        // navigation's.
        assert_eq!(
            main.trusted.initiator.as_deref(),
            Some("https://www.a.example")
        );
        assert!(!main.trusted.is_main_frame_navigation);
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(
            sites(&tree.loader_params(f1, &origin("https://sub.a.example/"))),
            (a(), a())
        );
        let third = tree.loader_params(f1, &origin("https://b.example/"));
        assert_eq!(sites(&third), (None, a()));
        // Its own site, not the top-level frame's.
        assert_eq!(
            third.trusted.frame_site.as_deref(),
            Some("https://b.example")
        );
        assert_eq!(main.trusted.frame_site, a());
        // `a.example` in `b.example` in `a.example`: no site's first party.
        commit_at(&mut tree, f1, 2, "https://b.example/");
        let f2 = add(&mut tree, f1, 2, "", false, SandboxFlags::NONE).unwrap();
        let below = tree.loader_params(f2, &origin("https://a.example/"));
        assert_eq!(below.trusted.site_for_cookies, None);
        // An opaque top-level frame: no site; its initiator `null`.
        let opaque = tree.loader_params(root, &url::Url::parse("data:,").unwrap().origin());
        assert_eq!(sites(&opaque), (None, None));
        assert_eq!(opaque.trusted.frame_site, None);
        assert_eq!(opaque.trusted.initiator.as_deref(), Some("null"));
    }

    /// A navigation's trusted params: a main frame's, first party to its
    /// URL's site, which is its top-level site; a child frame's, its
    /// parent's; the initiator the frame that asked for it, none for the
    /// browser's own; no frame site (its URL's at each hop).
    #[test]
    fn a_navigations_params_are_of_its_frame_and_initiator() {
        let (mut tree, root) = tree();
        commit_at(&mut tree, root, 1, "https://a.example/");
        let main = tree.navigation_params(root, "https://www.b.example/x", None);
        assert_eq!(main.site_for_cookies.as_deref(), Some("https://b.example"));
        assert_eq!(main.top_frame_site.as_deref(), Some("https://b.example"));
        assert_eq!(main.initiator, None);
        assert!(main.is_main_frame_navigation);
        assert_eq!(main.frame_site, None);
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        commit_at(&mut tree, f1, 2, "https://c.example/");
        let asked = tree.navigation_params(root, "https://b.example/", Some(f1));
        assert_eq!(asked.initiator.as_deref(), Some("https://c.example"));
        let child = tree.navigation_params(f1, "https://d.example/", Some(root));
        assert_eq!(child.site_for_cookies.as_deref(), Some("https://a.example"));
        assert_eq!(child.top_frame_site.as_deref(), Some("https://a.example"));
        assert_eq!(child.initiator.as_deref(), Some("https://a.example"));
        assert!(!child.is_main_frame_navigation);
        // Not its parent's.
        assert_eq!(child.frame_site, None);
    }

    /// Child frames hang from the frame they were made in, in the order
    /// they were made; a frame removed takes the frames in it with it.
    #[test]
    fn frames_come_and_go_with_the_frames_in_them() {
        let (mut tree, root) = tree();
        assert_eq!(tree.root(), root);
        assert_eq!(tree.len(), 1);
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let f2 = add(&mut tree, root, 2, "", false, SandboxFlags::NONE).unwrap();
        let f3 = add(&mut tree, f1, 3, "", false, SandboxFlags::NONE).unwrap();
        let f4 = add(&mut tree, f3, 4, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.children(root), [f1, f2]);
        assert_eq!(tree.children(f1), [f3]);
        assert_eq!(tree.parent(f4), Some(f3));
        assert_eq!(tree.parent(root), None);
        assert_eq!(tree.len(), 5);
        tree.remove(f1).unwrap();
        assert_eq!(tree.children(root), [f2]);
        for (gone, tok) in [(f1, 1), (f3, 3), (f4, 4)] {
            assert!(!tree.contains(gone), "{gone:?}");
            assert_eq!(tree.node_of_local(local(tok)), None);
        }
        assert_eq!(tree.len(), 2);
        // Gone, its local token may be made again as a new node.
        let f1_again = add(&mut tree, f2, 1, "", false, SandboxFlags::NONE).unwrap();
        assert_ne!(f1_again, f1);
        assert_eq!(tree.parent(f1_again), Some(f2));
        tree.reset();
        assert_eq!(tree.len(), 1);
        assert!(tree.children(root).is_empty());
        assert!(!tree.contains(f2));
        assert_eq!(tree.node_of_local(local(2)), None);
    }

    /// A frame's document is what the renderer reports committing; it may
    /// open local files if the browser sent it a local one to commit. A
    /// new child frame's initial `about:blank` may if its parent may.
    #[test]
    fn a_frames_document_is_what_it_committed() {
        let (mut tree, root) = tree();
        assert_eq!(tree.url(root), None);
        assert!(!tree.may_open_local_files(root));
        let local_origin = CommittedOrigin {
            origin: url::Url::parse("file:///a.html").unwrap().origin(),
            local: true,
        };
        tree.committing(
            root,
            1,
            "file:///a.html",
            local_origin,
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.did_commit(root, 1, "file:///a.html").unwrap();
        assert_eq!(tree.url(root), Some("file:///a.html"));
        assert!(tree.may_open_local_files(root));
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        assert!(tree.may_open_local_files(f1), "its parent's");
        assert_eq!(tree.url(f1), None);
        let parents = tree.committed_origin(root).unwrap();
        tree.committing(
            f1,
            2,
            "file:///b.html",
            parents,
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.did_commit(f1, 2, "file:///b.html").unwrap();
        assert!(tree.may_open_local_files(f1), "as sent");
        let web = url::Url::parse("https://a.test/").unwrap().origin();
        let committed = CommittedOrigin {
            origin: web.clone(),
            local: false,
        };
        tree.committing(
            root,
            4,
            "https://a.test/",
            committed,
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.did_commit(root, 4, "https://a.test/").unwrap();
        assert!(!tree.may_open_local_files(root));
        assert_eq!(tree.origin(root), Some(&web));
        assert_ne!(tree.origin(f1), Some(&web), "a local file's");
        let f2 = add(&mut tree, root, 2, "", false, SandboxFlags::NONE).unwrap();
        assert!(!tree.may_open_local_files(f2), "its parent's");
        assert_eq!(tree.origin(f2), Some(&web), "its parent's");
        // Its iframe's `srcdoc`, a child frame's alone.
        assert_eq!(tree.srcdoc(f2), Some(""));
        tree.set_srcdoc(f2, "<p>x").unwrap();
        assert_eq!(tree.srcdoc(f2), Some("<p>x"));
        for frame in [root, FrameTreeNodeId(999_999)] {
            assert_eq!(
                tree.set_srcdoc(frame, "y"),
                Err(BadMessageReason::SrcdocOfUnknownFrame)
            );
        }
        assert_eq!(
            tree.did_commit(FrameTreeNodeId(999_999), 5, "https://a.test/"),
            Err(BadMessageReason::CommitOfUnknownFrame)
        );
        // Its first document not at `about:blank`, whatever comes after.
        assert!(!tree.has_committed_real_load(f2));
        commit(&mut tree, f2, 6, "about:blank#x");
        assert!(!tree.has_committed_real_load(f2));
        commit(&mut tree, f2, 7, "about:srcdoc");
        assert!(tree.has_committed_real_load(f2));
        commit(&mut tree, f2, 8, "about:blank");
        assert!(tree.has_committed_real_load(f2));
        tree.reset();
        assert_eq!(tree.url(root), None);
    }

    /// A commit reported is one the browser sent the frame, at the URL it
    /// sent (those sent before it go: the renderer dropped them), or a
    /// child frame's own `javascript:` URL's, of an opaque origin;
    /// anything else is a bad message.
    #[test]
    fn a_commit_is_one_the_browser_sent() {
        let (mut tree, root) = tree();
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let web = |url: &str| CommittedOrigin {
            origin: url::Url::parse(url).unwrap().origin(),
            local: false,
        };
        tree.committing(
            root,
            1,
            "https://a.test/",
            web("https://a.test/"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.committing(
            root,
            2,
            "https://b.test/",
            web("https://b.test/"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        assert_eq!(
            tree.did_commit(root, 3, "https://a.test/"),
            Err(BadMessageReason::CommitOfNoNavigation)
        );
        assert_eq!(
            tree.did_commit(f1, 1, "https://a.test/"),
            Err(BadMessageReason::CommitOfNoNavigation),
            "another frame's"
        );
        assert_eq!(
            tree.did_commit(root, 2, "https://a.test/"),
            Err(BadMessageReason::CommitOfAnotherUrl)
        );
        tree.did_commit(root, 2, "https://b.test/").unwrap();
        assert_eq!(tree.url(root), Some("https://b.test/"));
        assert!(tree.origin(root).is_some_and(|origin| origin.is_tuple()));
        for (id, url) in [(1, "https://a.test/"), (2, "https://b.test/")] {
            assert_eq!(
                tree.did_commit(root, id, url),
                Err(BadMessageReason::CommitOfNoNavigation),
                "{id}: gone"
            );
        }
        // The renderer's own: a child frame's `javascript:` URL alone.
        let renderer = protocol::renderer::RENDERER_COMMIT;
        for (frame, url) in [(root, "javascript:1"), (f1, "https://a.test/")] {
            assert_eq!(
                tree.did_commit(frame, renderer, url),
                Err(BadMessageReason::CommitOfNoNavigation),
                "{url}"
            );
        }
        tree.did_commit(f1, renderer, "JavaScript:1").unwrap();
        assert!(tree.origin(f1).is_some_and(|origin| !origin.is_tuple()));
    }

    /// Which document a frame shows is one more at each commit, the
    /// renderer's own too; not at a navigation within it, nor at a commit
    /// refused. A frame not in the tree shows none.
    #[test]
    fn a_frames_document_sequence_counts_its_commits() {
        let (mut tree, root) = tree();
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.document_sequence(f1), Some(0));
        tree.did_commit(f1, protocol::renderer::RENDERER_COMMIT, "javascript:1")
            .unwrap();
        assert_eq!(tree.document_sequence(f1), Some(1), "the renderer's own");
        commit(&mut tree, f1, 1, "https://a.test/");
        assert_eq!(tree.document_sequence(f1), Some(2));
        tree.did_commit_same_document(f1, "https://a.test/#x")
            .unwrap();
        assert_eq!(tree.document_sequence(f1), Some(2), "within it");
        assert!(tree.did_commit(f1, 9, "https://a.test/").is_err());
        assert_eq!(tree.document_sequence(f1), Some(2), "refused");
        assert_eq!(tree.document_sequence(root), Some(0), "another frame's");
        assert_eq!(tree.document_sequence(FrameTreeNodeId(999_999)), None);
    }

    /// Acting in a frame reaches those around it, whatever their origin, and
    /// those below it of its own; the other renderers are to be told of each
    /// once.
    #[test]
    fn the_frames_a_user_acts_in() {
        let (mut tree, root) = tree();
        let mut child = |parent, frame, url| {
            let child = add(&mut tree, parent, frame, "", false, SandboxFlags::NONE).unwrap();
            commit_at(&mut tree, child, u64::from(frame), url);
            child
        };
        let a = child(root, 1, "https://a.test/");
        let beside = child(root, 2, "https://a.test/");
        let b = child(a, 3, "https://b.test/");
        let same = child(b, 4, "https://a.test/");
        let activated = |tree: &FrameTree| {
            [root, a, beside, b, same]
                .map(|frame| tree.replication_state(frame).unwrap().user_activated)
        };
        assert_eq!(activated(&tree), [false; 5]);
        assert_eq!(tree.reached_by_user_activation(a), [root, a, same]);
        assert_eq!(tree.reached_by_user_activation(b), [root, a, b]);
        assert_eq!(tree.reached_by_user_activation(beside), [root, beside]);
        assert!(tree.set_user_activated(b));
        assert!(!tree.set_user_activated(b), "known already");
        assert_eq!(activated(&tree), [false, false, false, true, false]);
        assert!(tree.user_activated(b) && !tree.user_activated(a));
    }

    /// A new document hasn't been acted in; the browser says whether the user's
    /// acting before counts for it. A document its renderer makes itself in
    /// that one's place has what it had.
    #[test]
    fn what_goes_on_of_a_users_acting() {
        let (mut tree, root) = tree();
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        assert!(tree.set_user_activated(f1));
        commit(&mut tree, f1, 1, "https://a.test/");
        assert!(!tree.user_activated(f1) && !tree.ever_user_activated(f1));

        for (id, activated) in [(2, true), (3, false), (4, true)] {
            tree.committing(
                f1,
                id,
                "https://a.test/",
                CommittedOrigin::opaque(),
                protocol::sandbox::SandboxFlags::NONE,
                opener(CrossOriginOpenerPolicy::UnsafeNone),
            );
            tree.set_committing_user_activated(f1, local(1), id, activated);
            tree.did_commit(f1, id, "https://a.test/").unwrap();
            assert_eq!(tree.ever_user_activated(f1), activated, "{id}");
            assert!(!tree.user_activated(f1), "{id}");
            let told = tree.replication_state(f1).unwrap().user_activated;
            assert_eq!(told, activated, "{id}");
        }
        assert!(!tree.set_user_activated(f1), "known already");
        assert!(tree.user_activated(f1));
        tree.did_commit(f1, protocol::renderer::RENDERER_COMMIT, "javascript:1")
            .unwrap();
        assert!(!tree.user_activated(f1) && tree.ever_user_activated(f1));
    }

    /// The browser sent `frame` navigation `id` to commit at `url`, of an
    /// opaque origin, and the renderer committed it.
    fn commit(tree: &mut FrameTree, frame: FrameTreeNodeId, id: u64, url: &str) {
        tree.committing(
            frame,
            id,
            url,
            CommittedOrigin::opaque(),
            protocol::sandbox::SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.did_commit(frame, id, url).unwrap();
    }

    /// A frame's document within itself takes what HTML lets it: any path
    /// and query of a web page's origin, a local file's fragment and
    /// query, another URL's fragment alone (an initial `about:blank`'s as
    /// `about:blank`'s); anything else, and a frame not there, is a bad
    /// message, which leaves its URL as it was.
    #[test]
    fn a_document_navigates_within_itself_as_html_lets_it() {
        let (mut tree, root) = tree();
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let cases = [
            (f1, "about:blank#x", true),
            (f1, "about:blank?q", false),
            (root, "about:blank", true),
        ];
        for (frame, url, ok) in cases {
            assert_eq!(
                tree.did_commit_same_document(frame, url).is_ok(),
                ok,
                "{url}"
            );
        }
        commit(&mut tree, root, 1, "https://a.test/p?q#f");
        commit(&mut tree, f1, 2, "file:///d/f.html");
        let missing = FrameTreeNodeId(999_999);
        let cases = [
            (root, "https://a.test/other?r", true),
            (root, "https://b.test/other", false),
            (root, "http://a.test/other", false),
            (root, "https://u@a.test/other", false),
            (root, "https://a.test:8443/other", false),
            (f1, "file:///d/f.html?x#y", true),
            (f1, "file:///d/g.html", false),
            (missing, "https://a.test/", false),
        ];
        for (frame, url, ok) in cases {
            assert_eq!(
                tree.did_commit_same_document(frame, url).is_ok(),
                ok,
                "{url}"
            );
        }
        assert_eq!(tree.url(root), Some("https://a.test/other?r"));
        assert_eq!(tree.url(f1), Some("file:///d/f.html?x#y"));
        assert_eq!(
            tree.did_commit_same_document(missing, "https://a.test/"),
            Err(BadMessageReason::SameDocumentOfUnknownFrame)
        );
        assert_eq!(
            tree.did_commit_same_document(root, "https://b.test/"),
            Err(BadMessageReason::SameDocumentToAnotherUrl)
        );
        commit(&mut tree, f1, 3, "data:text/html,x");
        assert!(
            tree.did_commit_same_document(f1, "data:text/html,x#f")
                .is_ok()
        );
        assert!(
            tree.did_commit_same_document(f1, "data:text/html,y")
                .is_err()
        );
    }

    /// A document script opened takes a URL of its own origin: one that
    /// names an origin, the frame's; `about:blank` and `about:srcdoc`,
    /// which name none; any other that names none only if a document of
    /// the frame's origin in the tree is at it, whatever its fragment.
    #[test]
    fn a_document_opened_takes_a_url_of_its_origin() {
        let (mut tree, root) = tree();
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let f2 = add(&mut tree, root, 2, "", false, SandboxFlags::NONE).unwrap();
        commit(&mut tree, root, 1, "https://a.test/p?q#f");
        commit(&mut tree, f1, 2, "file:///d/f.html#top");
        tree.node_mut(root).unwrap().origin = url::Url::parse("https://a.test/").unwrap().origin();
        // `f2`: its initial `about:blank`, of `f1`'s origin.
        let files = tree.origin(f1).unwrap().clone();
        tree.node_mut(f2).unwrap().origin = files;
        let cases = [
            (root, "https://a.test/other?r", true),
            (root, "blob:https://a.test/0123", true),
            (root, "about:blank", true),
            (root, "about:srcdoc", true),
            (root, "https://b.test/", false),
            (root, "http://a.test/", false),
            (root, "file:///d/f.html", false),
            (root, "about:demo", false),
            (root, "not a url", false),
            (f2, "file:///d/f.html", true),
            (f2, "file:///d/f.html#other", true),
            (f2, "file:///d/g.html", false),
            (f2, "https://a.test/", false),
        ];
        for (frame, url, ok) in cases {
            let expected = if ok {
                Ok(())
            } else {
                Err(BadMessageReason::DocumentOpenedAtAnotherOrigin)
            };
            assert_eq!(tree.did_open_document(frame, url), expected, "{url}");
            if ok {
                assert_eq!(tree.url(frame), Some(url));
            }
        }
        assert_eq!(
            tree.url(root),
            Some("about:srcdoc"),
            "one refused leaves it"
        );
        assert_eq!(
            tree.did_open_document(FrameTreeNodeId(999_999), "about:blank"),
            Err(BadMessageReason::DocumentOpenedInUnknownFrame)
        );
    }

    /// An opaque sandboxed document whose URL has a tuple scheme (e.g. an HTTP
    /// page with `CSP: sandbox allow-scripts`) may call `document.open()` on
    /// itself or on a peer tab's initial `about:blank` popup that inherited
    /// its exact opaque origin, while forged URLs or mismatched opaque origins
    /// are rejected.
    #[test]
    fn did_open_document_allows_same_opaque_origin_tuple_url_and_peer() {
        let (mut opener_tree, root) = tree();
        commit(&mut opener_tree, root, 1, "https://a.test/sandbox#init");
        let opaque_a = url::Origin::new_opaque();
        opener_tree.node_mut(root).unwrap().origin = opaque_a.clone();

        // Self `document.open()` on an opaque CSP-sandboxed document succeeds
        // for its own URL (ignoring fragment), and rejects other URLs even on
        // the same host.
        assert_eq!(
            opener_tree.did_open_document(root, "https://a.test/sandbox#after"),
            Ok(())
        );
        assert_eq!(
            opener_tree.did_open_document(root, "https://a.test/other"),
            Err(BadMessageReason::DocumentOpenedAtAnotherOrigin)
        );
        assert_eq!(
            opener_tree.did_open_document(root, "https://b.test/sandbox"),
            Err(BadMessageReason::DocumentOpenedAtAnotherOrigin)
        );

        // A peer tab (`about:blank`) holding the exact same opaque origin may
        // adopt the opener's tuple URL via `peer_matches`, whereas a distinct
        // opaque origin is rejected.
        let (mut popup_tree, popup_root) = tree();
        commit(&mut popup_tree, popup_root, 1, "about:blank");
        popup_tree.node_mut(popup_root).unwrap().origin = opaque_a.clone();
        assert_eq!(
            popup_tree.did_open_document_with_peer_check(
                popup_root,
                "https://a.test/sandbox",
                |origin| opener_tree
                    .has_document_with_origin_and_url(origin, "https://a.test/sandbox"),
            ),
            Ok(())
        );
        let opaque_other = url::Origin::new_opaque();
        let (mut popup_tree2, popup_root2) = tree();
        commit(&mut popup_tree2, popup_root2, 1, "about:blank");
        popup_tree2.node_mut(popup_root2).unwrap().origin = opaque_other;
        assert_eq!(
            popup_tree2.did_open_document_with_peer_check(
                popup_root2,
                "https://a.test/sandbox",
                |origin| opener_tree
                    .has_document_with_origin_and_url(origin, "https://a.test/sandbox"),
            ),
            Err(BadMessageReason::DocumentOpenedAtAnotherOrigin)
        );
    }

    /// What the tree can't take: a parent it doesn't have, a token in use
    /// (the main frame's too), a frame it doesn't have gone, the main
    /// frame gone. The tree stays as it was.
    #[test]
    fn what_the_tree_cant_take_is_a_bad_message() {
        let (mut tree, root) = tree();
        let f1 = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(
            tree.add_child(local(9), local(2), "", false, SandboxFlags::NONE),
            Err(BadMessageReason::FrameParentUnknown)
        );
        assert_eq!(
            tree.add_child(local(0), local(1), "", false, SandboxFlags::NONE),
            Err(BadMessageReason::FrameTokenInUse)
        );
        assert_eq!(
            tree.add_child(local(1), local(0), "", false, SandboxFlags::NONE),
            Err(BadMessageReason::FrameTokenInUse)
        );
        assert_eq!(
            tree.remove(FrameTreeNodeId(999_999)),
            Err(BadMessageReason::DetachUnknownFrame)
        );
        assert_eq!(tree.remove(root), Err(BadMessageReason::DetachMainFrame));
        assert_eq!(tree.len(), 2);
        assert_eq!(tree.children(root), [f1]);
        assert!(tree.children(f1).is_empty());
    }

    /// Resetting with a new local token keeps the root node id, DevTools token,
    /// opener-inherited pending sandbox flags, and any in-flight navigation on
    /// the main frame, while swapping the local token index and discarding
    /// children.
    #[test]
    fn reset_preserves_devtools_token_and_pending_sandbox_while_swapping_local_token() {
        let devtools = DevToolsFrameToken([0xCC; 16]);
        let mut tree = FrameTree::new(devtools, local(1));
        let root = tree.root();
        let sandbox = protocol::sandbox::parse("allow-scripts").flags;
        tree.set_main_frame_sandbox(sandbox);
        let pending = NavigationRequest {
            id: 42,
            begin: None,
            url: "https://example.test/".into(),
            current_url: "https://example.test/".into(),
            redirects: crate::origin_bound::RedirectChain::default(),
            commit_params: crate::render_process_host::CommitParams::new(
                None,
                protocol::renderer::HistoryEntryParams::default(),
                ipc::TimeTicks::now(),
                protocol::renderer::FrameLoadType::Standard,
                sandbox,
            ),
            renderer_initiated: false,
            user_gesture: false,
            initiator_renderer: None,
            parent_asked: false,
            reporter: None,
            load: crate::navigation_request::Loading::default(),
            response: None,
            end: None,
            opener_policy: None,
            blob_policy_container: PolicyContainer::default(),
            initiator_policy_container: None,
            request_referrer_policy: protocol::network::ReferrerPolicy::Default,
            is_post: false,
            post_data: None,
            post_initiator: None,
            storage_access_inherit_origin: None,
            current_url_credentials: None,
            cancellation_window: false,
            held: None,
            csp: Vec::new(),
            mixed_form: None,
        };
        assert!(tree.set_navigation(root, pending).is_ok());
        let child = tree
            .add_child(local(1), local(2), "sub", false, SandboxFlags::NONE)
            .unwrap();
        assert_eq!(tree.devtools_token_of_local(local(1)), Some(devtools));
        assert_eq!(
            tree.devtools_token_of_local(local(2)),
            Some(DevToolsFrameToken(local(2).0))
        );

        tree.reset_with_local_token(local(3));
        assert_eq!(tree.root(), root);
        assert_eq!(tree.root_devtools_token(), devtools);
        assert_eq!(tree.devtools_token(root), Some(devtools));
        assert_eq!(tree.root_local_token(), local(3));
        assert_eq!(tree.local_token(root), Some(local(3)));
        assert_eq!(tree.node_of_local(local(1)), None);
        assert_eq!(tree.node_of_local(local(2)), None);
        assert_eq!(tree.node_of_local(local(3)), Some(root));
        assert!(!tree.contains(child));
        assert_eq!(tree.pending_sandbox(root), sandbox);
        assert_eq!(tree.navigation(root).map(|nav| nav.id), Some(42));
    }

    /// Whoever asks from a local root is in the page there, of which the root's URL says what it
    /// is: a page that takes the place of another may ask before it is heard that it did.
    #[test]
    fn whose_page_a_local_root_is_in() {
        let (mut tree, root) = tree();
        let [first, child_root, next] = [0, 1, 2].map(local);
        assert_eq!(tree.page_url_at(first), None);
        commit_at(&mut tree, root, 1, "https://a.example/");
        let child = add(&mut tree, root, 1, "sub", false, SandboxFlags::NONE).unwrap();
        commit_at(&mut tree, child, 2, "https://b.example/");
        for local in [first, child_root] {
            assert_eq!(tree.page_url_at(local), Some("https://a.example/"));
        }
        let _ = tree.set_speculative_host(root, FrameHost::detached_for_testing(2, next));
        assert_eq!(tree.page_url_at(next), None, "it was sent nothing yet");
        let mut commit = |local, id, url: &str| {
            let origin = url::Url::parse(url).unwrap().origin();
            tree.committing_on(
                root,
                local,
                id,
                url,
                CommittedOrigin {
                    origin,
                    local: false,
                },
                SandboxFlags::NONE,
                opener(CrossOriginOpenerPolicy::UnsafeNone),
            );
        };
        commit(next, 3, "https://c.example/1");
        commit(next, 4, "https://c.example/2");
        commit(first, 5, "https://a.example/2");
        assert_eq!(tree.page_url_at(next), Some("https://c.example/2"));
        for local in [first, child_root] {
            assert_eq!(tree.page_url_at(local), Some("https://a.example/"));
        }
        tree.did_commit_on(root, next, 4, "https://c.example/2")
            .unwrap();
        assert_eq!(tree.page_url_at(next), Some("https://c.example/2"));
    }

    /// Two-slot (`current` + `speculative`) lifecycle:
    /// - Installing a speculative host registers its token without disturbing
    ///   `current` or its in-flight commits.
    /// - Committing on `current` while `speculative` is pending keeps the
    ///   speculative commit entry intact.
    /// - Committing on `speculative` atomically promotes `speculative` to
    ///   `current`, drops the old `current` token from `by_local`, and returns
    ///   the replaced `FrameHost`.
    /// - Discarding `speculative` (`take_speculative_host`) leaves `current`
    ///   intact and removes the speculative token from `by_local`.
    #[test]
    fn two_slot_speculative_promotion_and_cancellation() {
        let (mut tree, root) = tree();
        commit_at(&mut tree, root, 1, "https://a.example/");
        let child = add(&mut tree, root, 1, "sub", false, SandboxFlags::NONE).unwrap();
        let l1 = local(1);
        let l2 = local(2);
        let r1 = RendererId(1);
        let r2 = RendererId(2);

        // Current host commits nav 2 in flight; meanwhile speculative host (renderer 2, l2)
        // starts committing nav 3.
        let spec_host = FrameHost::detached_for_testing(2, l2);
        assert!(tree.set_speculative_host(child, spec_host).is_none());
        assert_eq!(tree.lookup_local(r1, l1), Some(LocalLookup::Current(child)));
        assert_eq!(
            tree.lookup_local(r2, l2),
            Some(LocalLookup::Speculative(child))
        );
        // Spoofing from the wrong renderer is rejected for both slots.
        assert_eq!(tree.lookup_local(r2, l1), None);
        assert_eq!(tree.lookup_local(r1, l2), None);
        assert!(tree.has_renderer(r1));
        assert!(tree.has_renderer(r2));

        let origin_a = CommittedOrigin {
            origin: url::Url::parse("https://a.example/sub").unwrap().origin(),
            local: false,
        };
        let origin_b = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        tree.committing_on(
            child,
            l1,
            2,
            "https://a.example/sub",
            origin_a,
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.committing_on(
            child,
            l2,
            3,
            "https://b.example/",
            origin_b,
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );

        // `current` committing nav 2 does not promote or wipe `speculative` nav 3.
        let promoted = tree
            .did_commit_on(child, l1, 2, "https://a.example/sub")
            .unwrap();
        assert!(promoted.is_none());
        assert_eq!(tree.url(child), Some("https://a.example/sub"));
        assert!(tree.speculative_host(child).is_some());

        // `RENDERER_COMMIT` is rejected on a speculative host.
        assert_eq!(
            tree.did_commit_on(
                child,
                l2,
                protocol::renderer::RENDERER_COMMIT,
                "javascript:1"
            )
            .err(),
            Some(BadMessageReason::CommitOfNoNavigation)
        );

        // `speculative` committing nav 3 atomically promotes l2 -> current and returns old l1.
        let replaced = tree
            .did_commit_on(child, l2, 3, "https://b.example/")
            .unwrap()
            .expect("speculative promotion returns replaced host");
        assert_eq!(replaced.local_token, l1);
        assert_eq!(replaced.renderer_id(), r1);
        assert_eq!(tree.local_token(child), Some(l2));
        assert_eq!(tree.host(child).unwrap().renderer_id(), r2);
        assert!(tree.speculative_host(child).is_none());
        assert_eq!(tree.node_of_local(l1), None);
        assert_eq!(tree.lookup_local(r2, l2), Some(LocalLookup::Current(child)));
        assert_eq!(tree.url(child), Some("https://b.example/"));
        assert_eq!(
            tree.replication_state(child),
            Some(FrameReplicationState {
                // Its container's `name`, as it was made.
                name: protocol::bounded_frame_name("sub"),
                user_activated: false,
            })
        );

        // Retiring old child token lets r1's racing messages resolve as Retired,
        // rejects reusing the retired token for a new child, and still rejects
        // r2 spoofing l1.
        tree.retire_child_token(r1, l1, child);
        assert_eq!(tree.lookup_local(r1, l1), Some(LocalLookup::Retired));
        assert_eq!(tree.lookup_local(r2, l1), None);
        assert_eq!(
            tree.add_child_from(
                r1,
                local(0),
                l1,
                &protocol::bounded_frame_name("dup"),
                false,
                SandboxFlags::NONE,
                &WireContainerPolicy::empty(),
            ),
            Err(BadMessageReason::FrameTokenInUse)
        );
        tree.clear_retired_tokens_for(r1);
        assert_eq!(tree.lookup_local(r1, l1), None);

        // Installing and then discarding a speculative host leaves current (r2/l2) intact.
        let l3 = local(3);
        let spec_c = FrameHost::detached_for_testing(3, l3);
        assert!(tree.set_speculative_host(child, spec_c).is_none());
        assert!(tree.has_renderer(RendererId(3)));
        let discarded = tree.take_speculative_host(child).unwrap();
        assert_eq!(discarded.local_token, l3);
        assert!(!tree.has_renderer(RendererId(3)));
        assert_eq!(tree.lookup_local(RendererId(3), l3), None);
        assert_eq!(tree.local_token(child), Some(l2));
    }

    #[test]
    fn speculative_promotion_preserves_newer_queued_commits_for_same_speculative_host() {
        let (mut tree, root) = tree();
        let child = add(&mut tree, root, 1, "sub", false, SandboxFlags::NONE).unwrap();
        let l1 = local(1);
        let l2 = local(20);
        let r2 = RendererId(2);
        let spec = FrameHost::detached_for_testing(r2.0, l2);
        assert!(tree.set_speculative_host(child, spec).is_none());

        let origin = |url: &str| CommittedOrigin {
            origin: url::Url::parse(url).unwrap().origin(),
            local: false,
        };
        // Old host's pending commit, an earlier skipped commit on `spec`,
        // the committing nav (3) on `spec`, and a newer queued commit (4) on
        // the same reused `spec` (`SwapRemoteToLocal` + immediate re-navigation).
        tree.committing_on(
            child,
            l1,
            1,
            "https://a.example/old",
            origin("https://a.example/old"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.committing_on(
            child,
            l2,
            2,
            "https://b.example/skipped",
            origin("https://b.example/skipped"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.committing_on(
            child,
            l2,
            3,
            "https://b.example/first",
            origin("https://b.example/first"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );
        tree.committing_on(
            child,
            l2,
            4,
            "https://b.example/second",
            origin("https://b.example/second"),
            SandboxFlags::NONE,
            opener(CrossOriginOpenerPolicy::UnsafeNone),
        );

        let replaced = tree
            .did_commit_on(child, l2, 3, "https://b.example/first")
            .unwrap()
            .expect("nav 3 promotes speculative host");
        assert_eq!(replaced.local_token, l1);
        assert_eq!(tree.url(child), Some("https://b.example/first"));

        // Earlier skipped nav 2 on `l2` and old host's nav 1 were dropped.
        assert_eq!(
            tree.did_commit_on(child, l2, 2, "https://b.example/skipped")
                .err(),
            Some(BadMessageReason::CommitOfNoNavigation)
        );
        assert_eq!(
            tree.did_commit_on(child, l1, 1, "https://a.example/old")
                .err(),
            Some(BadMessageReason::CommitOfUnknownFrame)
        );

        // Newer nav 4 already queued on the promoted host `l2` still commits cleanly.
        assert!(
            tree.did_commit_on(child, l2, 4, "https://b.example/second")
                .unwrap()
                .is_none()
        );
        assert_eq!(tree.url(child), Some("https://b.example/second"));
    }

    /// Proxy table invariants and owner-only remote child validation:
    /// - Only the parent's `current` renderer may resolve a remote child token
    ///   for owner-only operations (`DidChangeFramePolicy`/`SrcDoc`/`Detach`).
    /// - A third renderer holding a sibling/ancestor proxy cannot mutate or
    ///   detach a child it does not own.
    /// - `remove_subtree` and `remove_all_proxies_for` keep `by_remote` clean.
    #[test]
    fn proxies_and_owner_only_remote_child_validation() {
        let (mut tree, root) = tree();
        let child = add(&mut tree, root, 1, "c", false, SandboxFlags::NONE).unwrap();
        let r1 = RendererId(1);
        let r2 = RendererId(2);
        let r3 = RendererId(3);
        let remote_in_r1 = RemoteFrameToken([0x11; 16]);
        let remote_in_r3 = RemoteFrameToken([0x33; 16]);

        tree.insert_proxy(
            child,
            r1,
            RemoteFrameProxy {
                token: remote_in_r1,
                site_instance: SiteInstance::for_testing(r1),
            },
        );
        tree.insert_proxy(
            child,
            r3,
            RemoteFrameProxy {
                token: remote_in_r3,
                site_instance: SiteInstance::for_testing(r3),
            },
        );
        assert_eq!(tree.node_of_remote(r1, remote_in_r1), Some(child));
        assert_eq!(tree.node_of_remote(r2, remote_in_r1), None);
        assert_eq!(tree.node_of_remote(r3, remote_in_r3), Some(child));

        // Parent's renderer (r1) is allowed to address child via its remote proxy.
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Remote(remote_in_r1),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(Some(child))
        );
        // Non-parent renderer (r3) holding a proxy is refused owner-only mutations.
        assert_eq!(
            tree.resolve_owner_child_token(
                r3,
                FrameToken::Remote(remote_in_r3),
                BadMessageReason::FramePolicyOfUnknownFrame,
            ),
            Err(BadMessageReason::FramePolicyOfUnknownFrame)
        );
        // Removing a single proxy updates `by_remote` without affecting other renderers.
        let removed_proxy = tree.remove_proxy(child, r3).expect("r3 proxy existed");
        assert_eq!(removed_proxy.token, remote_in_r3);
        assert_eq!(tree.node_of_remote(r3, remote_in_r3), None);
        assert_eq!(tree.node_of_remote(r1, remote_in_r1), Some(child));

        // Re-insert r3 proxy and verify `remove_all_proxies_for(r3)` clears it too.
        tree.insert_proxy(child, r3, removed_proxy);
        assert_eq!(tree.node_of_remote(r3, remote_in_r3), Some(child));
        tree.remove_all_proxies_for(r3);
        assert_eq!(tree.node_of_remote(r3, remote_in_r3), None);
        assert_eq!(tree.node_of_remote(r1, remote_in_r1), Some(child));

        // Removing the subtree clears remaining proxies from `by_remote` and returns them.
        let removed = tree.remove_subtree(child).unwrap();
        assert_eq!(removed.len(), 1);
        assert!(removed[0].proxies.contains_key(&r1));
        assert_eq!(tree.node_of_remote(r1, remote_in_r1), None);
    }

    /// Owner-only `FrameToken::Local` operations (`DidChangeFramePolicy`,
    /// `DidChangeSrcDoc`, `DidDetachFrame`) require the sender to own the
    /// target's parent frame as well:
    /// - A cross-process OOPIF child addressing itself via its own `Local`
    ///   token is rejected.
    /// - An A-B-A grandchild hosted in the top renderer `r1` (whose parent
    ///   lives in `r2`) cannot be mutated by `r1` via `Local`, while `r2`
    ///   (the parent's owner) can address it via `Remote`.
    /// - A same-process child inside `r2` (parent also in `r2`) is accepted.
    /// - The main frame still resolves to `Ok(Some(root))` so callers keep
    ///   reporting `DetachMainFrame` / `FramePolicyOfUnknownFrame`.
    #[test]
    fn owner_only_local_token_requires_parent_in_same_renderer() {
        let (mut tree, root) = tree();
        let r1 = RendererId(1);
        let r2 = RendererId(2);
        let root_token = tree.local_token(root).unwrap();

        // Main frame resolves so `remove_subtree` keeps reporting `DetachMainFrame`.
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(root_token),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(Some(root))
        );
        assert_eq!(
            tree.remove_subtree(root).err(),
            Some(BadMessageReason::DetachMainFrame)
        );

        // Same-process child in r1 (parent root in r1) is allowed.
        let child = add(&mut tree, root, 1, "b", false, SandboxFlags::NONE).unwrap();
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(local(1)),
                BadMessageReason::FramePolicyOfUnknownFrame,
            ),
            Ok(Some(child))
        );

        // Promote `child` into cross-process OOPIF r2.
        let child_r2_token = local(2);
        let spec = FrameHost::detached_for_testing(2, child_r2_token);
        assert!(tree.set_speculative_host(child, spec).is_none());
        let b_origin = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        tree.committing_on(
            child,
            child_r2_token,
            1,
            "https://b.example/",
            b_origin.clone(),
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(child, child_r2_token, 1, "https://b.example/")
            .unwrap();

        // Compromised OOPIF r2 addressing itself via its own local token must be refused.
        for reason in [
            BadMessageReason::FramePolicyOfUnknownFrame,
            BadMessageReason::SrcdocOfUnknownFrame,
            BadMessageReason::DetachUnknownFrame,
        ] {
            assert_eq!(
                tree.resolve_owner_child_token(r2, FrameToken::Local(child_r2_token), reason),
                Err(reason)
            );
        }

        // Same-process grandchild inside r2 (parent `child` is in r2) is allowed.
        let grandchild = tree
            .add_child_from(
                r2,
                child_r2_token,
                local(3),
                &protocol::bounded_frame_name("g"),
                false,
                SandboxFlags::NONE,
                &WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        assert_eq!(
            tree.resolve_owner_child_token(
                r2,
                FrameToken::Local(local(3)),
                BadMessageReason::FramePolicyOfUnknownFrame,
            ),
            Ok(Some(grandchild))
        );

        // A-B-A: promote `grandchild` back into r1 (its parent `child` stays in r2).
        let aba_r1_token = local(4);
        let spec_aba = FrameHost::detached_for_testing(1, aba_r1_token);
        assert!(tree.set_speculative_host(grandchild, spec_aba).is_none());
        let a_origin = CommittedOrigin {
            origin: url::Url::parse("https://a.example/").unwrap().origin(),
            local: false,
        };
        tree.committing_on(
            grandchild,
            aba_r1_token,
            2,
            "https://a.example/",
            a_origin,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(grandchild, aba_r1_token, 2, "https://a.example/")
            .unwrap();
        let aba_remote_in_r2 = RemoteFrameToken([0xAB; 16]);
        tree.insert_proxy(
            grandchild,
            r2,
            RemoteFrameProxy {
                token: aba_remote_in_r2,
                site_instance: SiteInstance::for_testing(r2),
            },
        );

        // r1 owns `grandchild` locally (and `root`), NOT `grandchild`'s parent (`child` in r2).
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(aba_r1_token),
                BadMessageReason::FramePolicyOfUnknownFrame,
            ),
            Err(BadMessageReason::FramePolicyOfUnknownFrame)
        );
        // r2 owns `grandchild`'s parent (`child`) and addresses `grandchild` via its proxy.
        assert_eq!(
            tree.resolve_owner_child_token(
                r2,
                FrameToken::Remote(aba_remote_in_r2),
                BadMessageReason::FramePolicyOfUnknownFrame,
            ),
            Ok(Some(grandchild))
        );
    }

    /// `(RendererId, begin_id)` isolates concurrent navigations from distinct
    /// renderers that pick the same numeric `begin_id`.
    #[test]
    fn begin_id_lookup_is_scoped_by_renderer_id() {
        let (mut tree, root) = tree();
        let child = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let make_nav =
            |id: u64, renderer: u64, frame: LocalFrameToken, begin_id: u64| NavigationRequest {
                id,
                begin: Some(crate::navigation_request::BeginSource::new(
                    RendererId(renderer),
                    FrameToken::Local(frame),
                    protocol::request::Responder::new(
                        RendererHandle::detached_for_testing(renderer, frame).sender(),
                        begin_id,
                        protocol::request::RequestRoute::default(),
                    ),
                )),
                url: "https://example.test/".into(),
                current_url: "https://example.test/".into(),
                redirects: crate::origin_bound::RedirectChain::default(),
                commit_params: crate::render_process_host::CommitParams::new(
                    Some(begin_id),
                    protocol::renderer::HistoryEntryParams::default(),
                    ipc::TimeTicks::now(),
                    protocol::renderer::FrameLoadType::Standard,
                    SandboxFlags::NONE,
                ),
                renderer_initiated: true,
                user_gesture: false,
                initiator_renderer: Some(RendererId(renderer)),
                parent_asked: false,
                reporter: None,
                load: crate::navigation_request::Loading::default(),
                response: None,
                end: None,
                cancellation_window: true,
                held: None,
                opener_policy: None,
                blob_policy_container: PolicyContainer::default(),
                initiator_policy_container: None,
                request_referrer_policy: protocol::network::ReferrerPolicy::Default,
                is_post: false,
                post_data: None,
                post_initiator: None,
                storage_access_inherit_origin: None,
                current_url_credentials: None,
                csp: Vec::new(),
                mixed_form: None,
            };
        assert!(
            tree.set_navigation(root, make_nav(10, 1, local(0), 7))
                .is_ok()
        );
        assert!(
            tree.set_navigation(child, make_nav(20, 2, local(1), 7))
                .is_ok()
        );
        assert_eq!(
            tree.navigation_of_begin_id(RendererId(1), 7),
            Some((root, 10))
        );
        assert_eq!(
            tree.navigation_of_begin_id(RendererId(2), 7),
            Some((child, 20))
        );
        assert_eq!(tree.navigation_of_begin_id(RendererId(3), 7), None);
    }

    #[test]
    fn local_root_sink_of_walks_through_in_process_child_and_detach_records_parent_embedder() {
        let (mut tree, root) = tree();
        let root_sink = tree.frame_sink_id(root).expect("root sink");
        let in_process_child = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let grandchild = add(
            &mut tree,
            in_process_child,
            2,
            "",
            false,
            SandboxFlags::NONE,
        )
        .unwrap();

        // In-process child has no own sink; `local_root_sink_of` walks up to root.
        assert_eq!(tree.frame_sink_id(in_process_child), None);
        assert_eq!(
            tree.local_root_sink_of(in_process_child),
            Some((RendererId(1), root_sink))
        );

        // Detaching the grandchild records the enclosing ancestor local root
        // (root's sink) as its `parent_embedder`.
        let removed = tree.remove_subtree(grandchild).unwrap();
        assert_eq!(removed.len(), 1);
        assert_eq!(removed[0].parent_embedder, Some((RendererId(1), root_sink)));
    }

    /// The child local roots that show: those whose embedder says the
    /// iframe has a box in view, or hasn't said yet (a frame just made);
    /// not a frame in its parent's renderer, nor a crashed one.
    #[test]
    fn the_child_local_roots_that_show_are_those_with_a_box_in_view() {
        let (mut tree, root) = tree();
        add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let other = add(&mut tree, root, 2, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.shown_child_local_roots(), vec![]);
        tree.node_mut(other).unwrap().current = FrameHost::detached_for_testing(2, local(10));
        assert_eq!(tree.shown_child_local_roots(), vec![local(10)]);
        let said = |visible, in_view: f32| {
            Some(ChildReportedGeometry {
                size: gfx::SizeF::new(10.0, 10.0),
                viewport_intersection: gfx::RectF::new(0.0, 0.0, in_view, in_view),
                visible,
                scrolling_disabled: false,
            })
        };
        tree.set_child_reported_geometry(other, said(true, 10.0));
        assert_eq!(tree.shown_child_local_roots(), vec![local(10)]);
        tree.set_child_reported_geometry(other, said(false, 10.0));
        assert_eq!(tree.shown_child_local_roots(), vec![]);
        tree.set_child_reported_geometry(other, said(true, 0.0));
        assert_eq!(tree.shown_child_local_roots(), vec![]);
        tree.set_child_reported_geometry(other, None);
        tree.node_mut(other).unwrap().current.crashed = true;
        assert_eq!(tree.shown_child_local_roots(), vec![]);
    }

    #[test]
    fn has_pending_subframe_loads_and_max_depth_track_cross_process_lifecycle() {
        let (mut tree, root) = tree();
        assert_eq!(tree.max_depth(), 0);
        assert!(!tree.has_pending_subframe_loads());

        let child = add(&mut tree, root, 1, "", false, SandboxFlags::NONE).unwrap();
        let grandchild = add(&mut tree, child, 2, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.max_depth(), 2);
        assert!(!tree.has_pending_subframe_loads());

        // Pending speculative cross-process host on `child` counts as pending.
        let spec_token = local(10);
        let spec_host = FrameHost::detached_for_testing(2, spec_token);
        assert!(tree.set_speculative_host(child, spec_host).is_none());
        assert!(tree.has_pending_subframe_loads());

        // Committing on the speculative cross-process local root promotes it
        // and keeps `has_pending_subframe_loads()` true until `DidFinishLoad`.
        let b_origin = CommittedOrigin {
            origin: url::Url::parse("https://b.test/").unwrap().origin(),
            local: false,
        };
        tree.committing_on(
            child,
            spec_token,
            42,
            "https://b.test/",
            b_origin,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        let replaced = tree
            .did_commit_on(child, spec_token, 42, "https://b.test/")
            .unwrap();
        assert!(replaced.is_some());
        assert!(tree.has_pending_subframe_loads());

        // Another navigation id does not resolve it, nor does the word of
        // a renderer that isn't the frame's; the matching id from its own
        // does.
        let its_renderer = tree.renderer_id(child).unwrap();
        assert!(tree.is_loading(child));
        assert_eq!(tree.mark_navigation_loaded(its_renderer, None, 99), None);
        assert!(tree.has_pending_subframe_loads());
        let another = tree.renderer_id(tree.root()).unwrap();
        assert_ne!(another, its_renderer);
        assert_eq!(tree.mark_navigation_loaded(another, None, 42), None);
        assert!(tree.is_loading(child));
        assert_eq!(
            tree.mark_navigation_loaded(its_renderer, Some(tree.root_local_token()), 42),
            None
        );
        assert!(tree.is_loading(child));
        let child_root = tree.host(child).unwrap().local_root;
        assert_eq!(
            tree.mark_navigation_loaded(its_renderer, Some(child_root), 42),
            Some(child)
        );
        assert!(!tree.is_loading(child));
        assert!(!tree.has_pending_subframe_loads());

        // A crashed child local root with an unfinished load does not block.
        let c_origin = CommittedOrigin {
            origin: url::Url::parse("https://c.test/").unwrap().origin(),
            local: false,
        };
        tree.committing_on(
            child,
            spec_token,
            43,
            "https://c.test/",
            c_origin,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(child, spec_token, 43, "https://c.test/")
            .unwrap();
        assert!(tree.has_pending_subframe_loads());
        tree.host_mut(child).unwrap().crashed = true;
        assert!(!tree.has_pending_subframe_loads());
        let _ = grandchild;
    }

    /// A retired child `LocalFrameToken` continues to resolve to its live
    /// swapped-out child node for parent-owned operations while `SwapLocalToRemote`
    /// is in flight, and stops resolving once the child is detached, swaps back
    /// to local in the parent's renderer, or its parent moves to another renderer.
    #[test]
    fn retired_child_token_resolves_live_swapped_child_until_detached_or_reclaimed() {
        let (mut tree, root) = tree();
        let r1 = RendererId(1);
        let r2 = RendererId(2);
        let l1 = local(1);
        let child = add(&mut tree, root, 1, "two", false, SandboxFlags::NONE).unwrap();
        let grandchild = add(&mut tree, child, 2, "gc", false, SandboxFlags::NONE).unwrap();
        let l_gc = local(2);

        // Promote `child` to r2, install r1's remote proxy, and retire l1.
        let l2 = local(10);
        let spec_b = FrameHost::detached_for_testing(2, l2);
        assert!(tree.set_speculative_host(child, spec_b).is_none());
        let b_origin = CommittedOrigin {
            origin: url::Url::parse("https://b.example/").unwrap().origin(),
            local: false,
        };
        tree.committing_on(
            child,
            l2,
            1,
            "https://b.example/",
            b_origin.clone(),
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(child, l2, 1, "https://b.example/")
            .unwrap();
        tree.insert_proxy(
            child,
            r1,
            RemoteFrameProxy {
                token: RemoteFrameToken([0x21; 16]),
                site_instance: SiteInstance::for_testing(r1),
            },
        );
        tree.retire_child_token(r1, l1, child);

        // Parent r1 still resolves the swapped child via its retired local token.
        assert_eq!(tree.live_swapped_child(r1, l1), Some(child));
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(l1),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(Some(child))
        );
        // Cross-renderer spoofing of l1 is still rejected, and r1 cannot resolve
        // a retired token owned by r2 even though r1 owns `child`'s parent and
        // holds a remote proxy for `child`.
        assert_eq!(tree.live_swapped_child(r2, l1), None);
        let l_r2 = local(99);
        tree.retire_child_token(r2, l_r2, child);
        assert_eq!(tree.live_swapped_child(r1, l_r2), None);
        assert_eq!(
            tree.resolve_owner_child_token(
                r2,
                FrameToken::Local(l1),
                BadMessageReason::DetachUnknownFrame,
            ),
            Err(BadMessageReason::DetachUnknownFrame)
        );

        // Once r1's proxy is removed (e.g. `SwapRemoteToLocal` back into r1),
        // l1 no longer aliases `child` and resolves as cleanly ignored `Ok(None)`.
        let removed_proxy = tree.remove_proxy(child, r1).expect("r1 proxy");
        assert_eq!(tree.live_swapped_child(r1, l1), None);
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(l1),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(None)
        );

        // Re-install r1's proxy on `child`, promote `grandchild` to r3, and
        // check that a retired token for `grandchild` whose parent (`child`)
        // is now in r2 (not r1) does NOT resolve even if r1 holds a proxy for
        // `grandchild`.
        tree.insert_proxy(child, r1, removed_proxy);
        let l_gc_new = local(11);
        let spec_gc = FrameHost::detached_for_testing(3, l_gc_new);
        assert!(tree.set_speculative_host(grandchild, spec_gc).is_none());
        tree.committing_on(
            grandchild,
            l_gc_new,
            2,
            "https://c.example/",
            b_origin,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(grandchild, l_gc_new, 2, "https://c.example/")
            .unwrap();
        tree.insert_proxy(
            grandchild,
            r1,
            RemoteFrameProxy {
                token: RemoteFrameToken([0x22; 16]),
                site_instance: SiteInstance::for_testing(r1),
            },
        );
        tree.retire_child_token(r1, l_gc, grandchild);
        assert_eq!(tree.live_swapped_child(r1, l_gc), None);
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(l_gc),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(None)
        );

        // Detaching `child` stops l1 from resolving, while keeping it ignored
        // (`Ok(None)`) rather than raising a bad message.
        let _ = tree.remove_subtree(child);
        assert_eq!(tree.live_swapped_child(r1, l1), None);
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(l1),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(None)
        );
    }

    /// `FrameTree::focused_target_for_local_root` computes the exact 3-state
    /// `FocusedFrameTarget` across same-process children, cross-process
    /// siblings, and A-B-A dual local roots sharing one renderer process, and
    /// `focused_local_root` / `remove_subtree` / `reset_with_host` keep focus
    /// valid across crashes and removals.
    #[test]
    fn focused_frame_tracks_targets_across_a_b_a_and_crashes() {
        let (mut tree, root_a) = tree();
        let lr_a = local(0);
        let r1 = RendererId(1);
        let r2 = RendererId(2);

        // Same-process child of A (`A_sub`, local_root == lr_a).
        let a_sub = add(&mut tree, root_a, 1, "sub", false, SandboxFlags::NONE).unwrap();
        let tok_a_sub = local(1);

        // Cross-process child B (`lr_b` in r2) with proxy in r1.
        let child_b = add(&mut tree, root_a, 2, "b", false, SandboxFlags::NONE).unwrap();
        let lr_b = local(20);
        let origin_b = CommittedOrigin {
            origin: url::Url::parse("https://b.test/").unwrap().origin(),
            local: false,
        };
        assert!(
            tree.set_speculative_host(child_b, FrameHost::detached_for_testing(2, lr_b))
                .is_none()
        );
        tree.committing_on(
            child_b,
            lr_b,
            1,
            "https://b.test/",
            origin_b,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(child_b, lr_b, 1, "https://b.test/")
            .unwrap();
        let proxy_b_in_r1 = RemoteFrameToken([0xB1; 16]);
        tree.insert_proxy(
            child_b,
            r1,
            RemoteFrameProxy {
                token: proxy_b_in_r1,
                site_instance: SiteInstance::for_testing(r1),
            },
        );

        // A-B-A grandchild A2 (`lr_a2` back in r1!) with proxy in r2.
        let child_a2 = tree
            .add_child_from(
                r2,
                lr_b,
                local(21),
                &protocol::bounded_frame_name("a2"),
                false,
                SandboxFlags::NONE,
                &WireContainerPolicy::empty(),
            )
            .unwrap()
            .unwrap();
        let lr_a2 = local(30);
        let origin_a = CommittedOrigin {
            origin: url::Url::parse("https://a.test/").unwrap().origin(),
            local: false,
        };
        assert!(
            tree.set_speculative_host(child_a2, FrameHost::detached_for_testing(1, lr_a2))
                .is_none()
        );
        tree.committing_on(
            child_a2,
            lr_a2,
            2,
            "https://a.test/inner",
            origin_a,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(child_a2, lr_a2, 2, "https://a.test/inner")
            .unwrap();
        let proxy_a2_in_r2 = RemoteFrameToken([0xA2; 16]);
        tree.insert_proxy(
            child_a2,
            r2,
            RemoteFrameProxy {
                token: proxy_a2_in_r2,
                site_instance: SiteInstance::for_testing(r2),
            },
        );

        // Sibling OOPIF C (`lr_c` in r3) with proxy in r1.
        let child_c = add(&mut tree, root_a, 3, "c", false, SandboxFlags::NONE).unwrap();
        let lr_c = local(40);
        let origin_c = CommittedOrigin {
            origin: url::Url::parse("https://c.test/").unwrap().origin(),
            local: false,
        };
        assert!(
            tree.set_speculative_host(child_c, FrameHost::detached_for_testing(3, lr_c))
                .is_none()
        );
        tree.committing_on(
            child_c,
            lr_c,
            3,
            "https://c.test/",
            origin_c,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(child_c, lr_c, 3, "https://c.test/")
            .unwrap();
        let proxy_c_in_r1 = RemoteFrameToken([0xC1; 16]);
        tree.insert_proxy(
            child_c,
            r1,
            RemoteFrameProxy {
                token: proxy_c_in_r1,
                site_instance: SiteInstance::for_testing(r1),
            },
        );

        // 1. Default focused frame is root A; A2 (same r1, different local_root!) must be Elsewhere.
        assert_eq!(tree.focused_frame(), root_a);
        assert_eq!(tree.focused_local_root(), lr_a);
        assert_eq!(
            tree.focused_target_for_local_root(lr_a),
            FocusedFrameTarget::Local(lr_a)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_b),
            FocusedFrameTarget::Elsewhere
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_a2),
            FocusedFrameTarget::Elsewhere
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_c),
            FocusedFrameTarget::Elsewhere
        );

        // 2. Focus same-process child A_sub: lr_a gets Local(tok_a_sub), all others Elsewhere.
        assert!(tree.set_focused_frame(a_sub));
        assert_eq!(tree.focused_local_root(), lr_a);
        assert_eq!(
            tree.focused_target_for_local_root(lr_a),
            FocusedFrameTarget::Local(tok_a_sub)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_a2),
            FocusedFrameTarget::Elsewhere
        );

        // 3. Focus B: A gets Remote(proxy_b_in_r1), B gets Local(lr_b), A2 and C get Elsewhere.
        assert!(tree.set_focused_frame(child_b));
        assert_eq!(tree.focused_local_root(), lr_b);
        assert_eq!(
            tree.focused_target_for_local_root(lr_a),
            FocusedFrameTarget::Remote(proxy_b_in_r1)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_b),
            FocusedFrameTarget::Local(lr_b)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_a2),
            FocusedFrameTarget::Elsewhere
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_c),
            FocusedFrameTarget::Elsewhere
        );

        // 4. Focus A2 (A-B-A): A gets Remote(proxy_b_in_r1), B gets Remote(proxy_a2_in_r2),
        //    A2 gets Local(lr_a2), C gets Elsewhere.
        assert!(tree.set_focused_frame(child_a2));
        assert_eq!(tree.focused_local_root(), lr_a2);
        assert_eq!(
            tree.focused_target_for_local_root(lr_a),
            FocusedFrameTarget::Remote(proxy_b_in_r1)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_b),
            FocusedFrameTarget::Remote(proxy_a2_in_r2)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_a2),
            FocusedFrameTarget::Local(lr_a2)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_c),
            FocusedFrameTarget::Elsewhere
        );

        // 5. Focus C: A gets Remote(proxy_c_in_r1), B and A2 get Elsewhere, C gets Local(lr_c).
        assert!(tree.set_focused_frame(child_c));
        assert_eq!(tree.focused_local_root(), lr_c);
        assert_eq!(
            tree.focused_target_for_local_root(lr_a),
            FocusedFrameTarget::Remote(proxy_c_in_r1)
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_b),
            FocusedFrameTarget::Elsewhere
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_a2),
            FocusedFrameTarget::Elsewhere
        );
        assert_eq!(
            tree.focused_target_for_local_root(lr_c),
            FocusedFrameTarget::Local(lr_c)
        );

        // 6. If focused C crashes, `focused_local_root` falls back to root A.
        tree.host_mut(child_c).unwrap().crashed = true;
        assert_eq!(tree.focused_local_root(), lr_a);

        // 7. Detaching focused C resets focused_frame back to root A (no dangling id).
        assert!(tree.remove_subtree(child_c).is_ok());
        assert_eq!(tree.focused_frame(), root_a);

        // 8. `set_focused_frame` rejects unknown nodes; `reset` resets to root.
        assert!(!tree.set_focused_frame(FrameTreeNodeId(999_999)));
        assert!(tree.set_focused_frame(child_b));
        tree.reset();
        assert_eq!(tree.focused_frame(), root_a);
    }

    #[test]
    fn referrer_url_walks_past_srcdoc_ancestors_only() {
        let mut tree = FrameTree::new(DevToolsFrameToken([1; 16]), local(1));
        let root = tree.root();
        let origin_a = CommittedOrigin {
            origin: url::Url::parse("https://a.example/page.html")
                .unwrap()
                .origin(),
            local: false,
        };
        tree.committing_on(
            root,
            local(1),
            1,
            "https://a.example/page.html",
            origin_a.clone(),
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit(root, 1, "https://a.example/page.html")
            .unwrap();
        assert_eq!(
            tree.referrer_url(root).as_deref(),
            Some("https://a.example/page.html")
        );

        let srcdoc1 = tree
            .add_child(local(1), local(2), "s1", false, SandboxFlags::NONE)
            .unwrap();
        tree.committing_on(
            srcdoc1,
            local(2),
            2,
            "about:srcdoc",
            origin_a.clone(),
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit(srcdoc1, 2, "about:srcdoc").unwrap();
        assert_eq!(
            tree.referrer_url(srcdoc1).as_deref(),
            Some("https://a.example/page.html")
        );

        let srcdoc2 = tree
            .add_child(local(2), local(3), "s2", false, SandboxFlags::NONE)
            .unwrap();
        tree.committing_on(
            srcdoc2,
            local(3),
            3,
            "about:srcdoc",
            origin_a.clone(),
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit(srcdoc2, 3, "about:srcdoc").unwrap();
        assert_eq!(
            tree.referrer_url(srcdoc2).as_deref(),
            Some("https://a.example/page.html")
        );

        // `about:blank` does not walk up past itself.
        let blank = tree
            .add_child(local(1), local(4), "b", false, SandboxFlags::NONE)
            .unwrap();
        tree.committing_on(
            blank,
            local(4),
            4,
            "about:blank",
            origin_a,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit(blank, 4, "about:blank").unwrap();
        assert_eq!(tree.referrer_url(blank).as_deref(), Some("about:blank"));

        // An opaque-origin (sandboxed) `about:srcdoc` child emits no referrer.
        let sandboxed = tree
            .add_child(local(1), local(5), "sb", false, SandboxFlags::ORIGIN)
            .unwrap();
        tree.committing_on(
            sandboxed,
            local(5),
            5,
            "about:srcdoc",
            CommittedOrigin {
                origin: url::Origin::new_opaque(),
                local: false,
            },
            SandboxFlags::ORIGIN,
            PolicyContainer::default(),
        );
        tree.did_commit(sandboxed, 5, "about:srcdoc").unwrap();
        assert_eq!(tree.referrer_url(sandboxed), None);
    }

    #[test]
    fn subtree_and_non_traversal_navigation() {
        let (mut tree, root) = tree();
        let child_a = add(&mut tree, root, 1, "a", false, SandboxFlags::NONE).unwrap();
        let child_b = add(&mut tree, root, 2, "b", false, SandboxFlags::NONE).unwrap();
        let grand = add(&mut tree, child_a, 3, "g", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.subtree(root), vec![root, child_a, child_b, grand]);
        assert_eq!(tree.subtree(child_a), vec![child_a, grand]);
        assert_eq!(tree.subtree(child_b), vec![child_b]);
        assert!(tree.subtree(FrameTreeNodeId(999_999)).is_empty());

        let make_nav = |id, load_type| NavigationRequest {
            id,
            begin: None,
            url: format!("https://example.test/{id}"),
            current_url: format!("https://example.test/{id}"),
            redirects: crate::origin_bound::RedirectChain::default(),
            commit_params: crate::render_process_host::CommitParams::new(
                None,
                protocol::renderer::HistoryEntryParams::default(),
                ipc::TimeTicks::now(),
                load_type,
                SandboxFlags::NONE,
            ),
            renderer_initiated: true,
            user_gesture: false,
            initiator_renderer: None,
            parent_asked: false,
            reporter: None,
            load: crate::navigation_request::Loading::default(),
            response: None,
            end: None,
            opener_policy: None,
            blob_policy_container: PolicyContainer::default(),
            initiator_policy_container: None,
            request_referrer_policy: protocol::network::ReferrerPolicy::Default,
            is_post: false,
            post_data: None,
            post_initiator: None,
            storage_access_inherit_origin: None,
            current_url_credentials: None,
            cancellation_window: false,
            held: None,
            csp: Vec::new(),
            mixed_form: None,
        };

        tree.set_navigation(
            root,
            make_nav(1, protocol::renderer::FrameLoadType::Standard),
        )
        .unwrap();
        tree.set_navigation(
            child_a,
            make_nav(2, protocol::renderer::FrameLoadType::Reload),
        )
        .unwrap();
        tree.set_navigation(
            child_b,
            make_nav(3, protocol::renderer::FrameLoadType::BackForward),
        )
        .unwrap();

        assert_eq!(
            tree.take_non_traversal_navigation(root).map(|n| n.id),
            Some(1)
        );
        assert_eq!(
            tree.take_non_traversal_navigation(child_a).map(|n| n.id),
            Some(2)
        );
        assert!(tree.take_non_traversal_navigation(child_b).is_none());
        assert_eq!(tree.navigation(child_b).map(|n| n.id), Some(3));
        assert_eq!(tree.take_any_navigation(child_b).map(|n| n.id), Some(3));
    }

    #[test]
    fn srcdoc_tab_budget_accounts_updates_overflow_detach_and_reset() {
        let (mut tree, root) = tree();
        assert_eq!(tree.total_srcdoc_bytes(), 0);
        // Main frame cannot carry srcdoc.
        assert_eq!(
            tree.set_srcdoc(root, "nope"),
            Err(BadMessageReason::SrcdocOfUnknownFrame)
        );

        let chunk_16m = "x".repeat(16 << 20);
        let mut children = Vec::new();
        for i in 1..=5u8 {
            children.push(add(&mut tree, root, i, "", false, SandboxFlags::NONE).unwrap());
        }

        // Four 16 MiB srcdocs fill the exact 64 MiB per-tab budget.
        for (idx, &child) in children[..4].iter().enumerate() {
            assert_eq!(tree.set_srcdoc(child, &chunk_16m), Ok(()));
            assert_eq!(tree.total_srcdoc_bytes(), (idx + 1) * (16 << 20));
            assert_eq!(tree.srcdoc(child).map(str::len), Some(16 << 20));
        }
        assert_eq!(tree.total_srcdoc_bytes(), MAX_TAB_SRCDOC_BYTES);

        // Fifth child exceeding 64 MiB by even 1 byte clears to "" without bad message,
        // leaving the other four frames intact.
        assert_eq!(tree.set_srcdoc(children[4], "a"), Ok(()));
        assert_eq!(tree.srcdoc(children[4]), Some(""));
        assert_eq!(tree.total_srcdoc_bytes(), MAX_TAB_SRCDOC_BYTES);
        for &child in &children[..4] {
            assert_eq!(tree.srcdoc(child).map(str::len), Some(16 << 20));
        }

        // Updating an existing 16 MiB frame to 16 MiB + 1 exceeds 64 MiB: clears that
        // frame and releases its previous 16 MiB from the tab budget.
        let over_16m = "y".repeat((16 << 20) + 1);
        assert_eq!(tree.set_srcdoc(children[0], &over_16m), Ok(()));
        assert_eq!(tree.srcdoc(children[0]), Some(""));
        assert_eq!(tree.total_srcdoc_bytes(), 48 << 20);

        // Freed 16 MiB budget is immediately reusable by another child frame.
        assert_eq!(tree.set_srcdoc(children[4], &chunk_16m), Ok(()));
        assert_eq!(tree.srcdoc(children[4]).map(str::len), Some(16 << 20));
        assert_eq!(tree.total_srcdoc_bytes(), MAX_TAB_SRCDOC_BYTES);

        // Clearing a frame to "" frees its bytes.
        assert_eq!(tree.set_srcdoc(children[1], ""), Ok(()));
        assert_eq!(tree.total_srcdoc_bytes(), 48 << 20);

        // Detaching a subtree reclaims both the child's and nested grandchild's srcdoc bytes.
        let grandchild = add(&mut tree, children[2], 99, "", false, SandboxFlags::NONE).unwrap();
        assert_eq!(tree.set_srcdoc(grandchild, "hello"), Ok(()));
        assert_eq!(tree.total_srcdoc_bytes(), (48 << 20) + 5);
        tree.remove(children[2]).unwrap();
        assert_eq!(tree.total_srcdoc_bytes(), 32 << 20);

        // Resetting the tree zeroes total_srcdoc_bytes.
        tree.reset();
        assert_eq!(tree.total_srcdoc_bytes(), 0);
    }

    #[test]
    fn frame_lifecycle_race_a_b_c_and_epoch_ack_reclamation() {
        let (mut tree, root) = tree();
        let r1 = RendererId(1);
        let r2 = RendererId(2);
        let child = add(&mut tree, root, 1, "c", false, SandboxFlags::NONE).unwrap();
        let grandchild = add(&mut tree, child, 2, "g", false, SandboxFlags::NONE).unwrap();

        // Race A: retire r1's remote proxy token during SwapRemoteToLocal while
        // `child` is still live under r1's root -> resolves to `child`, then
        // absorbs (`Ok(None)`) after detach, and rejects after epoch ack.
        let r_tok = RemoteFrameToken([0xA1; 16]);
        let e1 = tree
            .retire_remote_token_at(r1, r_tok, Some(child), Some(1))
            .unwrap();
        assert_eq!(e1, 1);
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Remote(r_tok),
                BadMessageReason::SrcdocOfUnknownFrame,
            ),
            Ok(Some(child))
        );
        // Wrong renderer spoofing r_tok is still rejected.
        assert_eq!(
            tree.resolve_owner_child_token(
                r2,
                FrameToken::Remote(r_tok),
                BadMessageReason::SrcdocOfUnknownFrame,
            ),
            Err(BadMessageReason::SrcdocOfUnknownFrame)
        );

        // Race B: same-parent SwapRemoteToLocal speculative host resolves for
        // owner-only ops while an out-of-process speculative local root is
        // rejected.
        let spec_same_parent = local(10);
        let parent_host = tree.root_host().clone();
        assert!(
            tree.set_speculative_host(child, parent_host.child(spec_same_parent))
                .is_none()
        );
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Local(spec_same_parent),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(Some(child))
        );
        let spec_oopif = local(11);
        let _ = tree.set_speculative_host(child, FrameHost::detached_for_testing(2, spec_oopif));
        assert_eq!(
            tree.resolve_owner_child_token(
                r2,
                FrameToken::Local(spec_oopif),
                BadMessageReason::DetachUnknownFrame,
            ),
            Err(BadMessageReason::DetachUnknownFrame)
        );

        // Race C: detaching `child` retires `child` (`current` + `speculative`)
        // AND `grandchild`, and `add_child_from` under a retired parent absorbs.
        let removed = tree.remove_subtree(child).unwrap();
        assert_eq!(removed.len(), 2);
        let (issued, overflowed) =
            tree.retire_removed_nodes(&removed, |r| Some(if r == r1 { 2 } else { 1 }));
        assert!(overflowed.is_empty());
        assert_eq!(issued.get(&r1), Some(&2));
        assert_eq!(issued.get(&r2), Some(&1));
        assert_eq!(tree.lookup_local(r1, local(1)), Some(LocalLookup::Retired));
        assert_eq!(tree.lookup_local(r1, local(2)), Some(LocalLookup::Retired));
        assert_eq!(
            tree.lookup_local(r2, spec_oopif),
            Some(LocalLookup::Retired)
        );
        // Retired remote token from Race A now absorbs cleanly (node detached).
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Remote(r_tok),
                BadMessageReason::DetachUnknownFrame,
            ),
            Ok(None)
        );
        // Creating a child under retired `grandchild` absorbs cleanly.
        assert_eq!(
            tree.add_child_from(
                r1,
                local(2),
                local(99),
                &protocol::bounded_frame_name("late"),
                false,
                SandboxFlags::NONE,
                &WireContainerPolicy::empty(),
            ),
            Ok(None)
        );
        let _ = grandchild;

        // Acking epoch 2 reclaims all r1 retired tokens; subsequent use is rejected.
        assert_eq!(tree.ack_frame_lifecycle_epoch_strict(r1, 2), Ok(3));
        assert_eq!(tree.lookup_local(r1, local(1)), None);
        assert_eq!(tree.lookup_local(r1, local(2)), None);
        assert_eq!(
            tree.resolve_owner_child_token(
                r1,
                FrameToken::Remote(r_tok),
                BadMessageReason::DetachUnknownFrame,
            ),
            Err(BadMessageReason::DetachUnknownFrame)
        );
        // Forged future epoch is rejected.
        assert!(tree.ack_frame_lifecycle_epoch_strict(r1, 3).is_err());
    }

    #[test]
    fn is_committed_main_navigation_checks_renderer_local_root_and_navigation_id() {
        let (mut tree, root) = tree_with(local(10));
        let r1 = tree.renderer_id(root).unwrap();
        let main_root = tree.root_local_token();

        assert!(!tree.is_committed_main_navigation(r1, Some(main_root), 0));
        assert!(!tree.is_committed_main_navigation(r1, Some(main_root), 7));

        let origin = CommittedOrigin {
            origin: url::Url::parse("https://a.test/").unwrap().origin(),
            local: false,
        };
        tree.committing_on(
            root,
            main_root,
            7,
            "https://a.test/",
            origin,
            SandboxFlags::NONE,
            PolicyContainer::default(),
        );
        tree.did_commit_on(root, main_root, 7, "https://a.test/")
            .unwrap();

        assert!(tree.is_committed_main_navigation(r1, Some(main_root), 7));
        assert!(tree.is_committed_main_navigation(r1, None, 7));
        assert!(!tree.is_committed_main_navigation(RendererId(r1.0 + 1), Some(main_root), 7));
        assert!(!tree.is_committed_main_navigation(r1, Some(local(99)), 7));
        assert!(!tree.is_committed_main_navigation(r1, Some(main_root), 8));
        assert!(!tree.is_committed_main_navigation(r1, Some(main_root), u64::MAX));
    }
}
