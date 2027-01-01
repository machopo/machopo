//! Which renderer a frame's documents go in, and who owns its host:
//! Chromium's `BrowsingInstance` (a group of browsing contexts that may reach
//! one another by script), its `SiteInstance`s (documents of one site in one
//! renderer), and the browser-wide registry of renderer hosts
//! (`RenderProcessHostImpl::GetAllHosts`).
//!
//! [`RenderProcessHosts`] owns every [`RenderProcessHost`] without interior
//! mutability: callers pass `&mut RenderProcessHosts` on the UI thread. Each
//! `Hosted` entry can hold multiple [`SiteInstance`]s and multiple
//! [`LocalRootWidget`](protocol::LocalFrameToken)s (across different tabs or
//! within the same tab), and remembers retired local-root tokens so late
//! in-flight messages from a destroyed local root on a still-live shared
//! process are discarded rather than treated as bad messages.

use std::collections::{HashMap, HashSet};
use std::rc::{Rc, Weak};
use std::time::Instant;

use base::AtomicSequenceNumber;
use protocol::control_channel::SendError;
use protocol::prescan::ScriptEngineKind;
use protocol::renderer::{RendererHostMsg, RendererMsg};
use protocol::request::RequestOwner;
use protocol::retirement::RetiredSet;
use protocol::viz::{EmbedToken, FrameSinkId};
use protocol::{LocalFrameToken, SharedWorkerToken, TabId};

use crate::bad_message::BadMessageReason;
use crate::frame_tree::FrameTreeNodeId;
use crate::hang_monitor::{HangTimeouts, Overdue};
use crate::memory_instrumentation::{self, ProcessMemory};
use crate::render_process_host::{EpochsExhausted, LoaderParams, RenderProcessHost, RendererId};
use crate::renderer_budget::{RendererBudgetReading, RendererBudgets};
use crate::shared_worker::{ConnectRequest, SharedWorkerService};
use crate::site_info::SiteInfo;
use crate::webgl_blocks::WebGlBlocks;

/// `content::BrowsingInstance`, by its number: browsing contexts that may
/// reach one another (HTML's browsing context group). A tab the user opens
/// starts one of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BrowsingInstanceId(u64);

static BROWSING_INSTANCE_IDS: AtomicSequenceNumber<u64> =
    AtomicSequenceNumber::<u64>::starting_at(1);

impl BrowsingInstanceId {
    /// A browsing instance no one is in yet.
    pub fn new() -> Self {
        Self(BROWSING_INSTANCE_IDS.get_next())
    }
}

impl Default for BrowsingInstanceId {
    fn default() -> Self {
        Self::new()
    }
}

/// Why a main frame's navigation commits in a browsing instance of its
/// own, away from the documents of the one it was in (Chromium's
/// `BrowsingContextGroupSwapType`; HTML's browsing context group switch).
/// Neither is a back/forward cache's (`kProactiveSwap`): there is none.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum BrowsingInstanceSwap {
    /// Its opener policy requires it (`kCoopSwap`).
    OpenerPolicy,
    /// The browser started it to another site (`kSecuritySwap`): the
    /// address bar, automation.
    Security,
}

impl BrowsingInstanceSwap {
    /// Whether the main frame's name goes too (HTML `#resetBCName`): every
    /// browsing context group switch clears `window.name` (both COOP swaps and
    /// browser-initiated cross-site swaps, where no related window remains).
    pub(crate) fn clears_name(self) -> bool {
        match self {
            Self::OpenerPolicy | Self::Security => true,
        }
    }
}

/// `content::SiteInstance`: a browsing instance's documents that live in one
/// renderer process. Created before the first document commits and its site
/// is known (as Chromium's is before `SetSite`); the process lock lives on
/// the [`RenderProcessHost`].
#[derive(Debug)]
pub struct SiteInstance {
    browsing_instance: BrowsingInstanceId,
    renderer: RendererId,
}

impl SiteInstance {
    pub(crate) fn browsing_instance(&self) -> BrowsingInstanceId {
        self.browsing_instance
    }

    #[cfg(test)]
    pub(crate) fn for_testing(renderer: RendererId) -> Rc<Self> {
        Rc::new(Self {
            browsing_instance: BrowsingInstanceId::new(),
            renderer,
        })
    }
}

/// One active local root hosted inside a renderer process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct HostedLocalRoot {
    local_root: LocalFrameToken,
    browsing_instance: BrowsingInstanceId,
    tab: TabId,
    node: FrameTreeNodeId,
}

/// A host, the `SiteInstance`s pointing at it, the active local roots it
/// hosts, the worker reference count keeping it alive without frames, and the
/// local-root tokens retired while the host stayed alive for other local roots
/// or workers.
struct Hosted {
    host: RenderProcessHost,
    site_instances: Vec<Weak<SiteInstance>>,
    local_roots: Vec<HostedLocalRoot>,
    /// Live worker hosts (such as shared workers) pinned to this renderer
    /// process (`RenderProcessHost::IncrementWorkerRefCount`).
    worker_ref_count: usize,
    /// Tokens of local roots released via `release_local_root` while this host
    /// remained alive, retained until the renderer acknowledges the monotonic
    /// `frame_lifecycle_epoch` carried by `DestroyLocalRoot`.
    retired_roots: RetiredSet<LocalFrameToken>,
    /// Per-renderer monotonic frame lifecycle retirement epoch shared across
    /// every tab using this renderer process.
    frame_lifecycle_epoch: u64,
    /// Sticky overflow flag when `retired_roots` hit `MAX_RETIRED_ENTRIES`.
    retired_roots_overflowed: bool,
}

impl Hosted {
    fn next_frame_lifecycle_epoch(&mut self) -> Option<u64> {
        let next = self.frame_lifecycle_epoch.checked_add(1)?;
        self.frame_lifecycle_epoch = next;
        Some(next)
    }

    fn in_use(&self) -> bool {
        self.site_instances.iter().any(|w| w.strong_count() > 0) || self.worker_ref_count > 0
    }

    /// Distinct tabs currently hosting at least one local root on this
    /// renderer, preserving first-seen order.
    fn tabs(&self) -> Vec<TabId> {
        let mut tabs = Vec::new();
        for entry in &self.local_roots {
            if !tabs.contains(&entry.tab) {
                tabs.push(entry.tab);
            }
        }
        tabs
    }

    fn find_local_root(&self, token: LocalFrameToken) -> Option<HostedLocalRoot> {
        self.local_roots
            .iter()
            .copied()
            .find(|entry| entry.local_root == token)
    }
}

/// Where a renderer's message goes ([`RenderProcessHosts::route`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Route {
    /// To the specific local root hosted in `tab` at `node`.
    LocalRoot {
        tab: TabId,
        node: FrameTreeNodeId,
        local_root: LocalFrameToken,
    },
    /// Process-level message: to every distinct tab hosting this renderer, in
    /// first-seen order.
    Renderer(Vec<TabId>),
    /// The renderer's going (`RendererGone`), its failure of one of the
    /// browser's requests (`RequestFailed`), or the end of the task that
    /// asked for its navigations (`NavigationCancellationWindowEnded`): to
    /// every tab, after the table's own bookkeeping
    /// (`handle_process_message`), as any may wait on that renderer
    /// whether it hosts a local root there or not (a navigation it began of
    /// another tab's frame), and whether the renderer is in the table still
    /// or not (one let go of to unload).
    EveryTab,
    /// From a retired local root of a still-live shared renderer: discarded
    /// (any synchronous call it waited on was refused on the way).
    Retired,
    /// Invalid routing or bad message: every distinct tab hosting this
    /// renderer ends it.
    Bad(Vec<TabId>, BadMessageReason),
    /// From a renderer no longer in the table: ignored.
    Gone,
}

/// The Origin-Agent-Cluster isolation state decided for a tuple origin inside
/// a [`BrowsingInstanceId`] (Chromium's `OriginAgentClusterIsolationState` and
/// `ChildProcessSecurityPolicyImpl::DetermineOriginAgentClusterIsolation`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OriginAgentClusterState {
    /// Explicitly opted into origin-keyed clustering (`?1`): origin-keyed agent
    /// cluster and dedicated origin-keyed renderer process
    /// (`SiteInfo::for_origin`), matching Chrome desktop's
    /// `IsProcessIsolationForOriginAgentClusterEnabled`.
    OriginKeyedProcess,
    /// Logically origin-keyed agent cluster (`window.originAgentCluster` is
    /// `true`, `document.domain` is a no-op) while staying in a site-keyed
    /// process: default without a header in a secure context
    /// (`kOriginAgentClusterDefaultEnabled`), cross-origin isolated browsing
    /// context groups without `?1`, and opaque origins.
    OriginKeyedLogical,
    /// Site-keyed agent cluster (`window.originAgentCluster` is `false`,
    /// `document.domain` may relax within the site): explicit `?0` opt-out or
    /// non-potentially-trustworthy origins (`http:` non-loopback).
    SiteKeyed,
}

impl OriginAgentClusterState {
    /// Whether the document's agent cluster is keyed by origin
    /// (`window.originAgentCluster`).
    pub(crate) fn is_origin_keyed(self) -> bool {
        matches!(self, Self::OriginKeyedProcess | Self::OriginKeyedLogical)
    }

    /// Whether the origin gets its own origin-keyed renderer process
    /// (`SiteInfo::for_origin`).
    pub(crate) fn isolates_process(self) -> bool {
        self == Self::OriginKeyedProcess
    }
}

/// Split-borrow view over [`RenderProcessHosts::hosts`] passed into
/// [`SharedWorkerService`] so shared-worker coordination stays lock-free on
/// the UI thread without interior mutability.
pub(crate) struct WorkerHostPool<'a> {
    hosts: &'a mut HashMap<RendererId, Hosted>,
    budgets: &'a mut RendererBudgets,
    shutting_down: bool,
}

impl WorkerHostPool<'_> {
    pub(crate) fn loader_params(&self, renderer: RendererId, loader: u64) -> Option<LoaderParams> {
        self.hosts
            .get(&renderer)
            .and_then(|hosted| hosted.host.loader_params(loader))
    }

    pub(crate) fn send_process(&self, renderer: RendererId, msg: RendererMsg) {
        if let Some(hosted) = self.hosts.get(&renderer) {
            hosted.host.send_process(msg);
        }
    }

    /// Sends `ask(id)`, a request of `renderer`'s process numbered `id`: the
    /// number, or why it wasn't sent (the renderer gone, or refused).
    pub(crate) fn send_process_request(
        &self,
        renderer: RendererId,
        ask: impl FnOnce(u64) -> RendererMsg,
    ) -> Result<u64, SendError> {
        self.hosts
            .get(&renderer)
            .ok_or(SendError::Gone)?
            .host
            .send_process_request(ask)
    }

    pub(crate) fn sender(&self, renderer: RendererId) -> Option<renderer::RendererSender> {
        self.hosts.get(&renderer).map(|hosted| hosted.host.sender())
    }

    pub(crate) fn increment_worker_ref(&mut self, renderer: RendererId) -> bool {
        let Some(hosted) = self.hosts.get_mut(&renderer) else {
            return false;
        };
        if hosted.host.is_ending() {
            return false;
        }
        let Some(next) = hosted.worker_ref_count.checked_add(1) else {
            return false;
        };
        hosted.worker_ref_count = next;
        true
    }

    pub(crate) fn add_worker_host(&mut self, host: RenderProcessHost) -> RendererId {
        self.hosts.retain(|_, hosted| hosted.in_use());
        let renderer = host.id();
        self.budgets.add(renderer, host.pid(), host.budget());
        self.hosts.insert(
            renderer,
            Hosted {
                host,
                site_instances: Vec::new(),
                local_roots: Vec::new(),
                worker_ref_count: 1,
                retired_roots: RetiredSet::new(),
                frame_lifecycle_epoch: 0,
                retired_roots_overflowed: false,
            },
        );
        renderer
    }

    pub(crate) fn register_shared_worker(
        &self,
        renderer: RendererId,
        token: SharedWorkerToken,
        params: LoaderParams,
        outside_origin: url::Origin,
        opaque: bool,
    ) {
        if let Some(hosted) = self.hosts.get(&renderer) {
            hosted
                .host
                .register_shared_worker(token, params, outside_origin, opaque);
        }
    }

    pub(crate) fn unregister_shared_worker(&self, renderer: RendererId, token: SharedWorkerToken) {
        if let Some(hosted) = self.hosts.get(&renderer) {
            hosted.host.unregister_shared_worker(token);
        }
    }

    /// Decrements `renderer`'s worker ref count. Returns `true` when the host
    /// is no longer reusable for future shared workers (unloaded now during
    /// normal execution, or left in the table for `wait_for_remaining_shutdown`
    /// during whole-browser shutdown).
    pub(crate) fn release_worker_ref(&mut self, renderer: RendererId) -> bool {
        let Some(hosted) = self.hosts.get_mut(&renderer) else {
            return true;
        };
        let Some(next) = hosted.worker_ref_count.checked_sub(1) else {
            return true;
        };
        hosted.worker_ref_count = next;
        if hosted.worker_ref_count > 0 || !hosted.local_roots.is_empty() {
            return false;
        }
        if self.shutting_down {
            return true;
        }
        if let Some(removed) = self.hosts.remove(&renderer) {
            removed.host.unload();
        }
        true
    }
}

/// The browser-wide table of live [`RenderProcessHost`]s, keyed by
/// [`RendererId`]. Every tab of the embedder shares the same table.
#[derive(Default)]
pub struct RenderProcessHosts {
    hosts: HashMap<RendererId, Hosted>,
    /// Lock-free UI-thread coordinator for `SharedWorker` instances across all
    /// `StoragePartition`s (partitioned by `StoragePartitionId`).
    shared_workers: SharedWorkerService,
    /// Set by [`Self::ask_all_to_shut_down`] so worker-only hosts stay in
    /// `hosts` for bounded joining in [`Self::wait_for_remaining_shutdown`].
    shutting_down: bool,
    /// Per-`BrowsingInstance` historical agent cluster keying map (HTML's
    /// historical agent cluster key map; Chromium's
    /// `ChildProcessSecurityPolicyImpl::BrowsingInstanceState`): shared across
    /// all tabs in the same browsing instance (including `window.open` popups)
    /// and pruned when no live `SiteInstance` remains for a browsing instance.
    origin_agent_clusters:
        HashMap<BrowsingInstanceId, HashMap<url::Origin, OriginAgentClusterState>>,
    /// How long the tabs wait for these renderers' answers before one
    /// counts as not responding.
    hang_timeouts: HangTimeouts,
    /// Every renderer's budgets, while anything holds them.
    budgets: RendererBudgets,
    /// The newest name of the frame whose name change was routed last,
    /// set since that change (`RenderProcessHost::newer_name`): its
    /// renderer's, the frame, and the name. Each change routed replaces it,
    /// so one not delivered leaves nothing for long.
    newer_name: Option<(RendererId, LocalFrameToken, protocol::BoundedFrameName)>,
    /// Which sites may have no WebGL for now, in whatever tab.
    webgl_blocks: WebGlBlocks,
    /// The UI's language, which every tab's error pages are in; English until
    /// it is set.
    application_locale: Option<l10n::Locale>,
}

impl RenderProcessHosts {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn webgl_blocks(&mut self) -> &mut WebGlBlocks {
        &mut self.webgl_blocks
    }

    /// The UI is in the language of `locale` from now on
    /// (`ContentBrowserClient::GetApplicationLocale`): the error pages that
    /// commit after this are too.
    pub fn set_application_locale(&mut self, locale: &l10n::Locale) {
        self.application_locale = Some(locale.clone());
    }

    pub(crate) fn application_locale(&self) -> l10n::Locale {
        self.application_locale.clone().unwrap_or(l10n::ENGLISH)
    }

    /// The tab whose local root `local_root` is, if `renderer` has it.
    pub fn tab_of_local_root(
        &self,
        renderer: RendererId,
        local_root: LocalFrameToken,
    ) -> Option<TabId> {
        let hosted = self.hosts.get(&renderer)?;
        Some(hosted.find_local_root(local_root)?.tab)
    }

    /// The site that WebGL counts for in the shared workers that `renderer` has, if it has any.
    pub fn webgl_site_of_shared_workers(&self, renderer: RendererId) -> Option<String> {
        self.shared_workers.host_of_pages(renderer)
    }

    /// Registers `host` for `browsing_instance`, hosting the initial local
    /// root `(local_root, tab, node)`, and returns the owning
    /// `Rc<SiteInstance>`. Dead hosts whose `SiteInstance`s were all dropped
    /// without explicit release are collected first.
    pub(crate) fn add(
        &mut self,
        browsing_instance: BrowsingInstanceId,
        host: RenderProcessHost,
        local_root: LocalFrameToken,
        tab: TabId,
        node: FrameTreeNodeId,
    ) -> Rc<SiteInstance> {
        self.hosts.retain(|_, hosted| hosted.in_use());
        let renderer = host.id();
        self.budgets.add(renderer, host.pid(), host.budget());
        let instance = Rc::new(SiteInstance {
            browsing_instance,
            renderer,
        });
        self.hosts.insert(
            renderer,
            Hosted {
                host,
                site_instances: vec![Rc::downgrade(&instance)],
                local_roots: vec![HostedLocalRoot {
                    local_root,
                    browsing_instance,
                    tab,
                    node,
                }],
                worker_ref_count: 0,
                retired_roots: RetiredSet::new(),
                frame_lifecycle_epoch: 0,
                retired_roots_overflowed: false,
            },
        );
        self.prune_origin_agent_clusters();
        instance
    }

    /// Registers a worker-only `host` (no `SiteInstance`, no `LocalRoot`) with
    /// an initial `worker_ref_count` of `1` so subsequent `add` calls never
    /// collect it while workers live on it.
    pub fn add_worker_host(&mut self, host: RenderProcessHost) -> RendererId {
        self.hosts.retain(|_, hosted| hosted.in_use());
        let renderer = host.id();
        self.budgets.add(renderer, host.pid(), host.budget());
        self.hosts.insert(
            renderer,
            Hosted {
                host,
                site_instances: Vec::new(),
                local_roots: Vec::new(),
                worker_ref_count: 1,
                retired_roots: RetiredSet::new(),
                frame_lifecycle_epoch: 0,
                retired_roots_overflowed: false,
            },
        );
        self.prune_origin_agent_clusters();
        renderer
    }

    /// Increments the worker reference count keeping `renderer` alive
    /// (`RenderProcessHost::IncrementWorkerRefCount`). Returns `false` if
    /// `renderer` is absent, ending, or the count would overflow.
    pub fn increment_worker_ref(&mut self, renderer: RendererId) -> bool {
        let Some(hosted) = self.hosts.get_mut(&renderer) else {
            return false;
        };
        if hosted.host.is_ending() {
            return false;
        }
        let Some(next) = hosted.worker_ref_count.checked_add(1) else {
            return false;
        };
        hosted.worker_ref_count = next;
        true
    }

    /// Decrements the worker reference count on `renderer`
    /// (`RenderProcessHost::DecrementWorkerRefCount`). Removes and returns the
    /// [`RenderProcessHost`] once both `worker_ref_count == 0` and no active
    /// `local_roots` remain.
    pub fn decrement_worker_ref(&mut self, renderer: RendererId) -> Option<RenderProcessHost> {
        let hosted = self.hosts.get_mut(&renderer)?;
        hosted.worker_ref_count = hosted.worker_ref_count.checked_sub(1)?;
        if hosted.worker_ref_count > 0 || !hosted.local_roots.is_empty() {
            return None;
        }
        let removed = self.hosts.remove(&renderer).map(|hosted| hosted.host);
        self.prune_origin_agent_clusters();
        removed
    }

    /// Resolves the [`net::BlobPartition`] of `(worker, loader, url)` for
    /// `renderer` so the UI thread can forget a revoked blob URL.
    pub(crate) fn blob_partition(
        &self,
        renderer: RendererId,
        worker: Option<protocol::WorkerToken>,
        loader: u64,
        url: &str,
    ) -> Option<net::BlobPartition> {
        self.hosts
            .get(&renderer)
            .and_then(|hosted| hosted.host.blob_partition(worker, loader, url))
    }

    /// Connects a `Window` document to a `SharedWorker` via the embedded
    /// [`SharedWorkerService`].
    pub(crate) fn connect_shared_worker(
        &mut self,
        request: ConnectRequest,
    ) -> Result<(), BadMessageReason> {
        let mut pool = WorkerHostPool {
            hosts: &mut self.hosts,
            budgets: &mut self.budgets,
            shutting_down: self.shutting_down,
        };
        let result = self.shared_workers.connect(&mut pool, request);
        self.prune_origin_agent_clusters();
        result
    }

    /// Takes the response of a browser-initiated `SharedWorker`'s main
    /// script on the UI thread (`ContentsEvent::SharedWorkerScriptFetched`).
    pub fn on_shared_worker_script_fetched(
        &mut self,
        worker: SharedWorkerToken,
        result: protocol::network::LoadResult,
        body_pipe: Option<ipc::data_pipe::Consumer>,
    ) {
        let mut pool = WorkerHostPool {
            hosts: &mut self.hosts,
            budgets: &mut self.budgets,
            shutting_down: self.shutting_down,
        };
        self.shared_workers
            .on_script_fetched(&mut pool, worker, result, body_pipe);
        self.prune_origin_agent_clusters();
    }

    /// Tells how a browser-initiated `SharedWorker`'s main script's load
    /// ended to the renderer collecting its body, on the UI thread
    /// (`ContentsEvent::SharedWorkerScriptEnded`).
    /// What the policies of the creator of `SharedWorker` `worker` found
    /// at a redirect of its main script (`ContentsEvent::
    /// SharedWorkerScriptViolations`), told to the creator.
    pub fn on_shared_worker_script_violations(
        &mut self,
        worker: SharedWorkerToken,
        violations: &[site::csp::Violation],
    ) {
        self.shared_workers.on_script_violations(worker, violations);
    }

    pub fn on_shared_worker_script_ended(
        &mut self,
        worker: SharedWorkerToken,
        status: protocol::network::CompletionStatus,
    ) {
        let pool = WorkerHostPool {
            hosts: &mut self.hosts,
            budgets: &mut self.budgets,
            shutting_down: self.shutting_down,
        };
        self.shared_workers.on_script_ended(&pool, worker, status);
    }

    /// Removes all `SharedWorker` client registrations owned by document
    /// `(renderer, loader)` and immediately terminates any worker whose owner
    /// set becomes empty.
    pub(crate) fn shared_worker_document_gone(&mut self, renderer: RendererId, loader: u64) {
        let mut pool = WorkerHostPool {
            hosts: &mut self.hosts,
            budgets: &mut self.budgets,
            shutting_down: self.shutting_down,
        };
        self.shared_workers
            .document_gone(&mut pool, renderer, loader);
        self.prune_origin_agent_clusters();
    }

    /// Number of currently tracked `SharedWorker` hosts across all partitions.
    #[cfg(test)]
    pub(crate) fn shared_worker_count(&self) -> usize {
        self.shared_workers.len()
    }

    /// Number of pooled worker-only renderer processes tracked by
    /// `SharedWorkerService`.
    #[cfg(test)]
    pub(crate) fn shared_worker_process_count(&self) -> usize {
        self.shared_workers.worker_process_count()
    }

    #[cfg(test)]
    pub(crate) fn shared_worker_tokens_for_testing(&self) -> Vec<SharedWorkerToken> {
        self.shared_workers.tokens_for_testing()
    }

    #[cfg(test)]
    pub(crate) fn shared_worker_renderer_for_testing(
        &self,
        token: SharedWorkerToken,
    ) -> Option<RendererId> {
        self.shared_workers.renderer_for_testing(token)
    }

    /// Number of live renderer hosts currently held in this table.
    pub fn host_count(&self) -> usize {
        self.hosts.len()
    }

    /// Applies process-level UI-thread bookkeeping for `msg` from `renderer`
    /// regardless of whether any tab hosts a local root on `renderer`.
    ///
    /// Embedders call this before iterating the `tabs` of [`Route::Renderer`]
    /// so tabless worker-only renderers still forget revoked blob URLs, update
    /// `SharedWorker` lifecycle state, reap exited processes on `RendererGone`,
    /// and drop their table entry.
    pub fn handle_process_message(&mut self, renderer: RendererId, msg: &RendererHostMsg) {
        match msg {
            RendererHostMsg::RevokeBlobUrl {
                worker,
                loader,
                url,
            } => {
                if let Some(hosted) = self.hosts.get(&renderer) {
                    hosted.host.forget_blob_url(*worker, *loader, url);
                }
            }
            // After the revokes of its `blob:` URLs, forgotten above.
            RendererHostMsg::DedicatedWorkerGone { worker } => {
                if let Some(hosted) = self.hosts.get(&renderer) {
                    hosted
                        .host
                        .forget_worker_partition(protocol::WorkerToken::Dedicated(*worker));
                }
            }
            RendererHostMsg::SharedWorkerStarted { worker } => {
                let mut pool = WorkerHostPool {
                    hosts: &mut self.hosts,
                    budgets: &mut self.budgets,
                    shutting_down: self.shutting_down,
                };
                self.shared_workers.on_started(&mut pool, renderer, *worker);
            }
            RendererHostMsg::SharedWorkerScriptFailed { worker } => {
                let mut pool = WorkerHostPool {
                    hosts: &mut self.hosts,
                    budgets: &mut self.budgets,
                    shutting_down: self.shutting_down,
                };
                self.shared_workers
                    .on_script_failed(&mut pool, renderer, *worker);
                self.prune_origin_agent_clusters();
            }
            RendererHostMsg::SharedWorkerContentSecurityPolicyViolations { worker, violations } => {
                self.shared_workers
                    .on_import_violations(renderer, *worker, violations);
            }
            RendererHostMsg::SharedWorkerGone { worker } => {
                let mut pool = WorkerHostPool {
                    hosts: &mut self.hosts,
                    budgets: &mut self.budgets,
                    shutting_down: self.shutting_down,
                };
                self.shared_workers
                    .on_worker_gone(&mut pool, renderer, *worker);
                self.prune_origin_agent_clusters();
            }
            RendererHostMsg::RequestFailed {
                id,
                owner: RequestOwner::Ui,
                ..
            } => {
                let mut pool = WorkerHostPool {
                    hosts: &mut self.hosts,
                    budgets: &mut self.budgets,
                    shutting_down: self.shutting_down,
                };
                self.shared_workers.request_failed(&mut pool, renderer, *id);
                self.prune_origin_agent_clusters();
            }
            RendererHostMsg::AckFrameLifecycleEpoch(epoch) => {
                self.ack_frame_lifecycle_epoch(renderer, *epoch);
            }
            RendererHostMsg::AckPortEpoch(epoch) => {
                if let Some(hosted) = self.hosts.get(&renderer) {
                    let _ = hosted
                        .host
                        .ports()
                        .route(|router| router.ack(renderer, *epoch));
                }
            }
            RendererHostMsg::ScriptPaused { paused } => {
                if let Some(hosted) = self.hosts.get_mut(&renderer) {
                    if *paused && !hosted.host.has_devtools_session() {
                        tracing::debug!(
                            ?renderer,
                            "ignoring ScriptPaused(true) with no attached DevTools session"
                        );
                    } else {
                        let detach_epoch = hosted.host.devtools_detach_epoch();
                        hosted.host.responsiveness_mut().script_paused(
                            renderer,
                            *paused,
                            detach_epoch,
                            Instant::now(),
                        );
                    }
                }
            }
            RendererHostMsg::RendererGone => {
                let remove = if let Some(hosted) = self.hosts.get_mut(&renderer) {
                    hosted.host.ports().forget_gone_renderer(renderer);
                    hosted.host.ended();
                    hosted.worker_ref_count = 0;
                    hosted.local_roots.is_empty()
                } else {
                    false
                };
                if remove {
                    self.hosts.remove(&renderer);
                }
                let mut pool = WorkerHostPool {
                    hosts: &mut self.hosts,
                    budgets: &mut self.budgets,
                    shutting_down: self.shutting_down,
                };
                self.shared_workers.renderer_gone(&mut pool, renderer);
                self.prune_origin_agent_clusters();
            }
            _ => {}
        }
    }

    /// Kills `renderer` after a bad message regardless of whether any tab
    /// hosts a local root on it. When no local roots remain, removes the dead
    /// host from the table immediately; otherwise leaves it in place so tabs
    /// can observe its termination info while tearing down their frames.
    pub fn kill_renderer(&mut self, renderer: RendererId, reason: BadMessageReason) -> bool {
        let Some(hosted) = self.hosts.get_mut(&renderer) else {
            return false;
        };
        if !hosted.host.is_ending() {
            tracing::error!(
                ?reason,
                ?renderer,
                "a renderer sent a bad message; ending it"
            );
            hosted.host.kill_for_bad_message(reason);
        }
        hosted.worker_ref_count = 0;
        if hosted.local_roots.is_empty() {
            self.hosts.remove(&renderer);
        }
        let mut pool = WorkerHostPool {
            hosts: &mut self.hosts,
            budgets: &mut self.budgets,
            shutting_down: self.shutting_down,
        };
        self.shared_workers.renderer_gone(&mut pool, renderer);
        self.prune_origin_agent_clusters();
        true
    }

    /// Phase 1 of browser shutdown: asks every live host in the table (including
    /// tabless worker-only hosts) to shut down without waiting.
    pub fn ask_all_to_shut_down(&mut self) {
        self.shutting_down = true;
        for hosted in self.hosts.values() {
            hosted.host.ask_to_shut_down();
        }
    }

    /// Phase 2 of browser shutdown: drains and waits for every host still in
    /// the table after tabs have released their local roots (worker-only hosts
    /// and shared hosts still holding worker references) using the shared
    /// `deadline`.
    pub fn wait_for_remaining_shutdown(
        &mut self,
        asked: std::time::Instant,
        deadline: std::time::Instant,
    ) -> Option<crate::GaveUp> {
        self.shared_workers.clear_all();
        let mut ids: Vec<RendererId> = self.hosts.keys().copied().collect();
        ids.sort_unstable();
        let mut first_gave_up = None;
        for id in ids {
            let Some(mut hosted) = self.hosts.remove(&id) else {
                continue;
            };
            let gave_up = hosted.host.wait_for_shutdown(deadline);
            match gave_up {
                Some(crate::GaveUp::Killed { pid }) => crate::shutdown::gave_up(
                    &format!("worker renderer process {pid}"),
                    "killed, not having exited",
                    asked.elapsed(),
                ),
                Some(crate::GaveUp::LeftRunning) => crate::shutdown::gave_up(
                    "worker renderer thread",
                    "left running, its script stopped but not ending",
                    asked.elapsed(),
                ),
                None => {}
            }
            if first_gave_up.is_none() {
                first_gave_up = gave_up;
            }
        }
        self.prune_origin_agent_clusters();
        first_gave_up
    }

    /// Resolves and records the [`OriginAgentClusterState`] for `origin` in
    /// `browsing_instance` (HTML's historical agent cluster key map;
    /// Chromium's `ChildProcessSecurityPolicyImpl::
    /// DetermineOriginAgentClusterIsolation`).
    ///
    /// - Opaque origins are never recorded and are always logically
    ///   origin-keyed (`OriginKeyedLogical`).
    /// - Cross-origin isolated browsing context groups are always origin-keyed,
    ///   overriding `?0`; an explicit `?1` on a potentially trustworthy
    ///   `http:`/`https:` origin still gets an origin-keyed process
    ///   (`OriginKeyedProcess`).
    /// - Non-potentially-trustworthy tuple origins (e.g. non-loopback `http:`)
    ///   are always `SiteKeyed`, ignoring any header.
    /// - Otherwise, the first decision for `(browsing_instance, origin)` wins
    ///   for every subsequent document of that origin in the same browsing
    ///   instance (`?1` -> `OriginKeyedProcess`, `?0` -> `SiteKeyed`,
    ///   `Absent` -> `OriginKeyedLogical`).
    pub(crate) fn resolve_origin_agent_cluster(
        &mut self,
        browsing_instance: BrowsingInstanceId,
        origin: &url::Origin,
        cross_origin_isolated_group: bool,
        header: net::origin_agent_cluster::OriginAgentClusterValue,
    ) -> OriginAgentClusterState {
        use net::origin_agent_cluster::{
            OriginAgentClusterValue, is_potentially_trustworthy_origin,
        };
        if !origin.is_tuple() {
            return OriginAgentClusterState::OriginKeyedLogical;
        }
        let trustworthy = is_potentially_trustworthy_origin(origin);
        if !trustworthy && !cross_origin_isolated_group {
            return OriginAgentClusterState::SiteKeyed;
        }
        let table = self
            .origin_agent_clusters
            .entry(browsing_instance)
            .or_default();
        if let Some(&existing) = table.get(origin) {
            return existing;
        }
        let decided = if cross_origin_isolated_group {
            if trustworthy && header == OriginAgentClusterValue::True {
                OriginAgentClusterState::OriginKeyedProcess
            } else {
                OriginAgentClusterState::OriginKeyedLogical
            }
        } else {
            match header {
                OriginAgentClusterValue::True => OriginAgentClusterState::OriginKeyedProcess,
                OriginAgentClusterValue::False => OriginAgentClusterState::SiteKeyed,
                OriginAgentClusterValue::Absent => OriginAgentClusterState::OriginKeyedLogical,
            }
        };
        table.insert(origin.clone(), decided);
        decided
    }

    /// Drops OAC maps for browsing instances no longer referenced by any live
    /// `SiteInstance` in `self.hosts`.
    fn prune_origin_agent_clusters(&mut self) {
        if self.origin_agent_clusters.is_empty() {
            return;
        }
        let live: HashSet<BrowsingInstanceId> = self
            .hosts
            .values()
            .flat_map(|hosted| hosted.site_instances.iter())
            .filter_map(Weak::upgrade)
            .map(|instance| instance.browsing_instance)
            .collect();
        self.origin_agent_clusters
            .retain(|browsing_instance, _| live.contains(browsing_instance));
    }

    #[cfg(test)]
    pub(crate) fn origin_agent_cluster_browsing_instances(&self) -> usize {
        self.origin_agent_clusters.len()
    }

    /// Attaches a new [`SiteInstance`] (for `browsing_instance`) to an
    /// existing hosted renderer. Returns `None` if `renderer` is not in the
    /// table.
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "used by multi-SiteInstance sharing on one host")
    )]
    pub(crate) fn attach_site_instance(
        &mut self,
        renderer: RendererId,
        browsing_instance: BrowsingInstanceId,
    ) -> Option<Rc<SiteInstance>> {
        let hosted = self.hosts.get_mut(&renderer)?;
        hosted.site_instances.retain(|w| w.strong_count() > 0);
        let instance = Rc::new(SiteInstance {
            browsing_instance,
            renderer,
        });
        hosted.site_instances.push(Rc::downgrade(&instance));
        Some(instance)
    }

    /// Registers another local root `(local_root, tab, node)` on `instance`'s
    /// renderer (e.g., another tab or another local root in the same tab).
    /// Returns `None` if `instance`'s renderer is no longer in the table or
    /// `local_root` is already known on it.
    pub(crate) fn add_local_root(
        &mut self,
        instance: &Rc<SiteInstance>,
        local_root: LocalFrameToken,
        tab: TabId,
        node: FrameTreeNodeId,
    ) -> Option<&mut RenderProcessHost> {
        let hosted = self.hosts.get_mut(&instance.renderer)?;
        if hosted.find_local_root(local_root).is_some()
            || hosted.retired_roots.contains(&local_root)
        {
            return None;
        }
        hosted.local_roots.push(HostedLocalRoot {
            local_root,
            browsing_instance: instance.browsing_instance,
            tab,
            node,
        });
        Some(&mut hosted.host)
    }

    /// Shares `instance`'s renderer with another local root
    /// `(local_root, tab, node)`, returning a cloned `Rc<SiteInstance>`.
    pub(crate) fn share(
        &mut self,
        instance: &Rc<SiteInstance>,
        local_root: LocalFrameToken,
        tab: TabId,
        node: FrameTreeNodeId,
    ) -> Option<Rc<SiteInstance>> {
        self.add_local_root(instance, local_root, tab, node)?;
        Some(Rc::clone(instance))
    }

    /// Finds an existing live `SiteInstance` in `browsing_instance` whose host
    /// is locked to `site`, not ending, and admits `engine`
    /// (`BrowsingInstance::GetSiteInstanceForSiteInfo`).
    ///
    /// Never matches when `site` is `None` and never matches a host whose
    /// `site_info` is still unlocked.
    pub(crate) fn instance_for(
        &self,
        browsing_instance: BrowsingInstanceId,
        site: Option<&SiteInfo>,
        engine: ScriptEngineKind,
    ) -> Option<Rc<SiteInstance>> {
        let site = site?;
        let mut hosts: Vec<&Hosted> = self.hosts.values().collect();
        // Deterministic selection: earliest launched host first.
        hosts.sort_by_key(|hosted| hosted.host.id());
        hosts.into_iter().find_map(|hosted| {
            if hosted.host.is_ending()
                || hosted.host.site_info() != Some(site)
                || !hosted.host.admits_script_engine(engine)
            {
                return None;
            }
            hosted
                .site_instances
                .iter()
                .filter_map(Weak::upgrade)
                .find(|instance| instance.browsing_instance == browsing_instance)
        })
    }

    /// Borrows `instance`'s host if it is still in the table.
    pub(crate) fn host(&self, instance: &SiteInstance) -> Option<&RenderProcessHost> {
        self.hosts
            .get(&instance.renderer)
            .map(|hosted| &hosted.host)
    }

    /// Mutably borrows `instance`'s host if it is still in the table.
    pub(crate) fn host_mut(&mut self, instance: &SiteInstance) -> Option<&mut RenderProcessHost> {
        self.hosts
            .get_mut(&instance.renderer)
            .map(|hosted| &mut hosted.host)
    }

    /// Borrows the host for `renderer`, if it is still in the table.
    pub(crate) fn host_by_id(&self, renderer: RendererId) -> Option<&RenderProcessHost> {
        self.hosts.get(&renderer).map(|hosted| &hosted.host)
    }

    /// How long the tabs wait for these renderers' answers before one
    /// counts as not responding.
    pub fn hang_timeouts(&self) -> HangTimeouts {
        self.hang_timeouts
    }

    /// Tests make them shorter.
    pub fn set_hang_timeouts(&mut self, timeouts: HangTimeouts) {
        self.hang_timeouts = timeouts;
    }

    /// What the browser keeps for each renderer, against its budgets: every
    /// live renderer's, and an ended one's while something it had kept
    /// isn't let go (a blob another renderer has).
    pub fn renderer_budgets(&self) -> Vec<RendererBudgetReading> {
        self.budgets
            .read(|renderer| self.hosts.contains_key(&renderer))
    }

    /// What every process of the browser uses memory for now, the GPU
    /// process's and this one's too, told to `done` on a thread of its own
    /// (`MemoryInstrumentation::RequestGlobalDump`). An error where the
    /// system has no such thread to give.
    pub fn request_memory_dump(
        &self,
        done: impl FnOnce(Vec<ProcessMemory>) + Send + 'static,
    ) -> std::io::Result<()> {
        let sites = self.hosts.values().filter_map(|hosted| {
            let site = hosted.host.site_info()?;
            Some((hosted.host.pid()?, site.name()))
        });
        memory_instrumentation::request_global_dump(sites.collect(), done)
    }

    /// What of `tab`'s each renderer has left unanswered past the
    /// deadline is now what `overdue` says (none for one it doesn't name):
    /// whether that changed why one isn't responding.
    pub(crate) fn set_overdue_of(&mut self, tab: TabId, overdue: &[(RendererId, Overdue)]) -> bool {
        let mut changed = false;
        for (&renderer, hosted) in &mut self.hosts {
            let kinds: Vec<Overdue> = overdue
                .iter()
                .filter(|&&(of, _)| of == renderer)
                .map(|&(_, kind)| kind)
                .collect();
            changed |= hosted
                .host
                .responsiveness_mut()
                .set_overdue(renderer, tab, &kinds);
        }
        changed
    }

    /// `waiting`'s script waits in a dialog of `tab`, and no other
    /// renderer's does.
    pub(crate) fn set_dialog_of(&mut self, tab: TabId, waiting: Option<RendererId>) {
        let now = Instant::now();
        for (&renderer, hosted) in &mut self.hosts {
            hosted.host.responsiveness_mut().dialog_open(
                renderer,
                tab,
                waiting == Some(renderer),
                now,
            );
        }
    }

    /// When `renderer`'s wait that began at `since` counts from: none while
    /// its script waits in a dialog, or is paused under an attached DevTools
    /// session, or once it has gone from the table.
    pub(crate) fn counted_from(&self, renderer: RendererId, since: Instant) -> Option<Instant> {
        let host = self.host_by_id(renderer)?;
        host.responsiveness().counted_from_with_session(
            since,
            host.has_devtools_session(),
            host.devtools_detach_epoch(),
            host.last_devtools_detached_at(),
        )
    }

    pub(crate) fn is_overdue(&self, renderer: RendererId, tab: TabId, kind: Overdue) -> bool {
        self.host_by_id(renderer)
            .is_some_and(|host| host.responsiveness().is_overdue(tab, kind))
    }

    /// Whether some renderer isn't responding.
    pub fn any_unresponsive(&self) -> bool {
        self.hosts
            .values()
            .any(|hosted| hosted.host.responsiveness().unresponsive().is_some())
    }

    /// Why a renderer `tab` has a frame in isn't responding, if one isn't:
    /// what automation tells of the tab.
    pub fn unresponsive_for(&self, tab: TabId) -> Option<Overdue> {
        self.hosts
            .values()
            .filter(|hosted| hosted.local_roots.iter().any(|root| root.tab == tab))
            .find_map(|hosted| hosted.host.responsiveness().unresponsive())
    }

    /// Mutably borrows the host for `renderer`, if it is still in the table.
    pub(crate) fn host_by_id_mut(
        &mut self,
        renderer: RendererId,
    ) -> Option<&mut RenderProcessHost> {
        self.hosts.get_mut(&renderer).map(|hosted| &mut hosted.host)
    }

    /// Authorizes `parent` sink inside `renderer` to embed `child` with `token`,
    /// returning the parent sink's latest `embed_epoch` barrier.
    pub(crate) fn grant_embed(
        &mut self,
        renderer: RendererId,
        parent: FrameSinkId,
        child: FrameSinkId,
        token: EmbedToken,
    ) -> Result<u64, EpochsExhausted> {
        match self.host_by_id_mut(renderer) {
            Some(host) => host.grant_embed(parent, child, token),
            None => Ok(0),
        }
    }

    /// Revokes `parent` sink's authorization inside `renderer` to embed `child`,
    /// returning the new `embed_epoch` barrier if an active grant was revoked.
    pub(crate) fn revoke_embed(
        &mut self,
        renderer: RendererId,
        parent: FrameSinkId,
        child: FrameSinkId,
    ) -> Result<Option<u64>, EpochsExhausted> {
        match self.host_by_id_mut(renderer) {
            Some(host) => host.revoke_embed(parent, child),
            None => Ok(None),
        }
    }

    /// Revokes every active child surface authorization held by `parent` inside
    /// `renderer`. Its revocations' numbers run out after `u64::MAX` of them,
    /// which it can't be let go on after: it is ended, as for a frame that
    /// embeds what it can't, and its tabs hear it gone.
    pub(crate) fn revoke_all_embeds(&mut self, renderer: RendererId, parent: FrameSinkId) {
        if let Some(host) = self.host_by_id_mut(renderer)
            && let Err(EpochsExhausted) = host.revoke_all_embeds(parent)
        {
            host.kill_for_bad_message(BadMessageReason::FrameSink(
                protocol::viz::InvalidFrameSinkMsg::EmbedsSurface,
            ));
        }
    }

    /// Releases `local_root` from `instance`'s host.
    ///
    /// - If other active local roots remain on the host, moves `local_root`
    ///   into `retired_roots`, sends `RendererMsg::DestroyLocalRoot`, and
    ///   returns `None` (the host stays alive).
    /// - If this was the last active local root on the host, removes and
    ///   returns the [`RenderProcessHost`] so the caller can unload, abandon,
    ///   or shut it down.
    pub(crate) fn release_local_root(
        &mut self,
        instance: &Rc<SiteInstance>,
        local_root: LocalFrameToken,
    ) -> Option<RenderProcessHost> {
        self.release_local_root_swapping(instance, local_root, None)
    }

    /// Whether `browsing_instance` currently hosts at least one active local
    /// root belonging to a tab other than `tab` (HTML's browsing context
    /// group size > 1 for COOP navigation reporting).
    pub(crate) fn has_other_tabs_in_browsing_instance(
        &self,
        browsing_instance: BrowsingInstanceId,
        tab: TabId,
    ) -> bool {
        self.hosts.values().any(|hosted| {
            hosted
                .local_roots
                .iter()
                .any(|entry| entry.browsing_instance == browsing_instance && entry.tab != tab)
        })
    }

    /// Whether `instance`'s renderer hosts a local root other than
    /// `local_root` (Chromium's `SiteInstanceGroup::active_frame_count`
    /// above one): a frame that leaves it may still be reached from there.
    pub(crate) fn has_other_local_roots(
        &self,
        instance: &Rc<SiteInstance>,
        local_root: LocalFrameToken,
    ) -> bool {
        self.hosts.get(&instance.renderer).is_some_and(|hosted| {
            hosted
                .local_roots
                .iter()
                .any(|entry| entry.local_root != local_root)
        })
    }

    /// `release_local_root`, of a main frame whose document went to another
    /// renderer: where its renderer stays for other local roots, `swap` is
    /// the proxy it leaves there (none: nothing there is to reach it).
    pub(crate) fn release_local_root_swapping(
        &mut self,
        instance: &Rc<SiteInstance>,
        local_root: LocalFrameToken,
        swap: Option<protocol::renderer::RemoteMainFrame>,
    ) -> Option<RenderProcessHost> {
        let renderer = instance.renderer;
        {
            let mut pool = WorkerHostPool {
                hosts: &mut self.hosts,
                budgets: &mut self.budgets,
                shutting_down: self.shutting_down,
            };
            self.shared_workers
                .local_root_gone(&mut pool, renderer, local_root);
        }
        let hosted = self.hosts.get_mut(&renderer)?;
        let before = hosted.local_roots.len();
        hosted
            .local_roots
            .retain(|entry| entry.local_root != local_root);
        let removed = hosted.local_roots.len() < before;
        if !hosted.local_roots.is_empty()
            || (hosted.worker_ref_count > 0 && !hosted.host.is_ending())
        {
            if removed {
                let epoch = hosted.next_frame_lifecycle_epoch().unwrap_or(0);
                if epoch == 0
                    || hosted
                        .retired_roots
                        .try_retire_at_with(epoch, local_root, ())
                        .is_err()
                {
                    hosted.retired_roots_overflowed = true;
                }
                hosted.host.retire_local_root_sink(local_root, Some(epoch));
                hosted.host.destroy_local_root(local_root, swap, epoch);
            }
            return None;
        }
        let mut host = self
            .hosts
            .remove(&instance.renderer)
            .map(|hosted| hosted.host);
        if removed && let Some(ref mut host) = host {
            host.retire_local_root_sink(local_root, None);
        }
        self.prune_origin_agent_clusters();
        host
    }

    /// Allocates the next monotonic frame lifecycle retirement epoch for
    /// `renderer` across all tabs sharing that process. Returns `None` if
    /// `renderer` is absent or the 64-bit epoch counter would overflow.
    pub(crate) fn next_frame_lifecycle_epoch(&mut self, renderer: RendererId) -> Option<u64> {
        self.hosts
            .get_mut(&renderer)
            .and_then(Hosted::next_frame_lifecycle_epoch)
    }

    /// Validates an `AckFrameLifecycleEpoch(epoch)` received from `renderer`.
    /// Returns `None` if `renderer` is absent from this registry; otherwise
    /// returns `Err(UnknownLocalRoot)` when `epoch` exceeds the highest epoch
    /// issued to `renderer` or when `retired_roots` overflowed.
    pub(crate) fn validate_frame_lifecycle_ack(
        &self,
        renderer: RendererId,
        epoch: u64,
    ) -> Option<Result<(), BadMessageReason>> {
        let hosted = self.hosts.get(&renderer)?;
        if hosted.retired_roots_overflowed || epoch > hosted.frame_lifecycle_epoch {
            Some(Err(BadMessageReason::UnknownLocalRoot))
        } else {
            Some(Ok(()))
        }
    }

    /// Applies a validated `AckFrameLifecycleEpoch(epoch)` to `renderer`'s
    /// process-level `retired_roots`.
    pub(crate) fn ack_frame_lifecycle_epoch(&mut self, renderer: RendererId, epoch: u64) {
        if let Some(hosted) = self.hosts.get_mut(&renderer)
            && !hosted.retired_roots_overflowed
            && epoch <= hosted.frame_lifecycle_epoch
        {
            let _ = hosted.retired_roots.ack_up_to(epoch);
            hosted.host.ack_retired_sinks(epoch);
        }
    }

    /// A GPU process is started in place of one gone, after the tabs told
    /// it their sinks again: each renderer process's grants are told it
    /// again, and each renderer draws all again
    /// ([`RenderProcessHost::gpu_process_started_again`]).
    pub fn gpu_process_started_again(&mut self) {
        for hosted in self.hosts.values_mut() {
            hosted.host.gpu_process_started_again();
        }
    }

    /// Routes a message from `renderer` (envelope `local_root`, payload `msg`).
    ///
    /// `RendererGone`, `RequestFailed`, `NavigationCancellationWindowEnded`,
    /// and valid `AckFrameLifecycleEpoch` go to every tab ([`Route::EveryTab`]).
    /// Other process-level messages (`msg.is_process_level()`) are delivered to all
    /// distinct tabs on the renderer when `local_root` is `None`, active, or
    /// retired. Messages from a retired local root are silently dropped after
    /// sending any synchronous refusal (`msg.refusal()`). Any other unknown or
    /// missing `local_root` is reported as `BadMessageReason::UnknownLocalRoot`.
    pub fn route(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: &RendererHostMsg,
    ) -> Route {
        if let RendererHostMsg::DidChangeName { frame, .. } = msg {
            // Taken here, whatever the change is routed to: the IO thread
            // forwards the frame's next change once this one is.
            self.newer_name = self
                .hosts
                .get(&renderer)
                .and_then(|hosted| hosted.host.newer_name(*frame))
                .map(|name| (renderer, *frame, name));
        }
        if let RendererHostMsg::AckFrameLifecycleEpoch(epoch) = msg {
            if let Some(hosted) = self.hosts.get(&renderer)
                && (hosted.retired_roots_overflowed || *epoch > hosted.frame_lifecycle_epoch)
            {
                return Route::Bad(hosted.tabs(), BadMessageReason::UnknownLocalRoot);
            }
            return Route::EveryTab;
        }
        if let RendererHostMsg::AckPortEpoch(epoch) = msg {
            if let Some(hosted) = self.hosts.get(&renderer)
                && !hosted
                    .host
                    .ports()
                    .route(|router| router.ack(renderer, *epoch))
            {
                return Route::Bad(hosted.tabs(), BadMessageReason::InvalidPortMessage);
            }
            return Route::EveryTab;
        }
        if matches!(
            msg,
            RendererHostMsg::RendererGone
                | RendererHostMsg::RequestFailed { .. }
                | RendererHostMsg::NavigationCancellationWindowEnded { .. }
        ) {
            return Route::EveryTab;
        }
        let Some(hosted) = self.hosts.get_mut(&renderer) else {
            return Route::Gone;
        };
        if hosted.retired_roots_overflowed {
            return Route::Bad(hosted.tabs(), BadMessageReason::UnknownLocalRoot);
        }
        let active = local_root.and_then(|token| hosted.find_local_root(token));
        let retired = local_root.is_some_and(|token| hosted.retired_roots.contains(&token));
        if msg.is_process_level() && (local_root.is_none() || active.is_some() || retired) {
            return Route::Renderer(hosted.tabs());
        }
        if let Some(entry) = active {
            return Route::LocalRoot {
                tab: entry.tab,
                node: entry.node,
                local_root: entry.local_root,
            };
        }
        if retired {
            if let Some(refusal) = msg.refusal() {
                hosted.host.send_process(refusal);
            }
            return Route::Retired;
        }
        Route::Bad(hosted.tabs(), BadMessageReason::UnknownLocalRoot)
    }

    /// The name `renderer`'s `frame` is to have as the name change just
    /// routed is handled: the newest the renderer set since, which the IO
    /// thread kept in place of the ones between, if it set one.
    pub(crate) fn take_newer_name(
        &mut self,
        renderer: RendererId,
        frame: LocalFrameToken,
    ) -> Option<protocol::BoundedFrameName> {
        self.newer_name
            .take_if(|(of, at, _)| *of == renderer && *at == frame)
            .map(|(_, _, name)| name)
    }

    /// Distinct tabs currently hosting `renderer`, in first-seen order.
    pub fn tabs_of(&self, renderer: RendererId) -> Vec<TabId> {
        self.hosts
            .get(&renderer)
            .map(Hosted::tabs)
            .unwrap_or_default()
    }

    pub fn len(&self) -> usize {
        self.hosts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.hosts.is_empty()
    }

    /// Renderer IDs currently live in this table (site hosts and worker-only
    /// hosts), in deterministic ascending order, for multi-renderer detached
    /// authorization tests.
    pub fn host_ids_for_testing(&self) -> Vec<RendererId> {
        let mut ids: Vec<RendererId> = self.hosts.keys().copied().collect();
        ids.sort_by_key(|id| id.0);
        ids
    }

    /// Delivers `msg` from a detached renderer (`RendererLauncher::Detached`)
    /// directly through its `IoThreadHost`, returning whether `renderer` was
    /// present in the table.
    pub fn deliver_from_renderer_for_testing(
        &mut self,
        renderer: RendererId,
        local_root: Option<LocalFrameToken>,
        msg: RendererHostMsg,
    ) -> bool {
        let Some(hosted) = self.hosts.get_mut(&renderer) else {
            return false;
        };
        hosted
            .host
            .deliver(protocol::renderer::Routed { local_root, msg });
        true
    }

    /// Drains messages and sync replies sent by the browser to a detached
    /// renderer (`RendererLauncher::Detached`).
    pub fn take_sent_to_renderer_for_testing(
        &self,
        renderer: RendererId,
    ) -> Vec<(Option<LocalFrameToken>, protocol::renderer::RendererMsg)> {
        let Some(hosted) = self.hosts.get(&renderer) else {
            return Vec::new();
        };
        let mut sent = hosted.host.drain_detached_messages_for_testing();
        sent.extend(
            hosted
                .host
                .take_detached_replies_for_testing()
                .into_iter()
                .map(|reply| (None, reply)),
        );
        sent
    }
}

#[cfg(test)]
mod tests {
    use protocol::renderer::{RendererMsg, StorageKind};

    use super::*;
    use crate::render_process_host::tests::detached;

    const ROOT_A: LocalFrameToken = LocalFrameToken([1; 16]);
    const ROOT_B: LocalFrameToken = LocalFrameToken([2; 16]);
    const ROOT_C: LocalFrameToken = LocalFrameToken([3; 16]);
    const UNKNOWN: LocalFrameToken = LocalFrameToken([9; 16]);

    fn site(url: &str) -> SiteInfo {
        SiteInfo::of_document(
            url,
            &crate::frame_tree::CommittedOrigin {
                origin: url::Url::parse(url).unwrap().origin(),
                local: false,
            },
            false,
        )
        .unwrap()
    }

    /// A worker's partition, kept for the UI thread to forget the `blob:`
    /// URLs revoked as it went, goes once the UI thread hears it gone
    /// (after them), or as the UI thread ends it (forgetting them there).
    #[test]
    fn a_workers_partition_goes_after_its_revokes() {
        let mut hosts = RenderProcessHosts::new();
        let host = detached();
        let renderer = host.id();
        let worker = protocol::DedicatedWorkerToken([1; 16]);
        let dedicated = protocol::WorkerToken::Dedicated(worker);
        let shared_worker = SharedWorkerToken([2; 16]);
        let shared = protocol::WorkerToken::Shared(shared_worker);
        let origin = url::Url::parse("https://a.example/").unwrap().origin();
        let partition = net::BlobPartition::StorageKey(site::StorageKey::first_party(&origin));
        for worker in [dedicated, shared] {
            host.keep_worker_partition_for_testing(worker, partition.clone());
        }
        hosts.add(
            BrowsingInstanceId::new(),
            host,
            ROOT_A,
            TabId(1),
            FrameTreeNodeId::new(),
        );
        let url = "blob:https://a.example/a";
        let kept = |hosts: &RenderProcessHosts, worker| {
            hosts
                .blob_partition(renderer, Some(worker), 0, url)
                .is_some()
        };
        assert!(kept(&hosts, dedicated) && kept(&hosts, shared));

        hosts.handle_process_message(renderer, &RendererHostMsg::DedicatedWorkerGone { worker });
        assert!(!kept(&hosts, dedicated));
        assert!(kept(&hosts, shared));
        hosts.hosts[&renderer]
            .host
            .unregister_shared_worker(shared_worker);
        assert!(!kept(&hosts, shared));
    }

    #[test]
    fn route_delivers_active_process_retired_bad_and_gone() {
        let mut hosts = RenderProcessHosts::new();
        let host = detached();
        let renderer = host.id();
        let tab = TabId(4);
        let node = FrameTreeNodeId::new();
        let instance = hosts.add(BrowsingInstanceId::new(), host, ROOT_A, tab, node);

        let title = RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("t").unwrap());
        assert_eq!(
            hosts.route(renderer, Some(ROOT_A), &title),
            Route::LocalRoot {
                tab,
                node,
                local_root: ROOT_A,
            }
        );
        for process_msg in [
            RendererHostMsg::RendererReady,
            RendererHostMsg::RevokeBlobUrl {
                worker: None,
                loader: 1,
                url: protocol::BoundedUrl::try_new("blob:x").unwrap(),
            },
        ] {
            assert_eq!(
                hosts.route(renderer, None, &process_msg),
                Route::Renderer(vec![tab]),
                "{process_msg:?}"
            );
            assert_eq!(
                hosts.route(renderer, Some(ROOT_A), &process_msg),
                Route::Renderer(vec![tab]),
                "bound {process_msg:?}"
            );
        }

        let bad = Route::Bad(vec![tab], BadMessageReason::UnknownLocalRoot);
        assert_eq!(hosts.route(renderer, None, &title), bad);
        assert_eq!(hosts.route(renderer, Some(UNKNOWN), &title), bad);
        assert_eq!(
            hosts.route(renderer, Some(UNKNOWN), &RendererHostMsg::RendererReady),
            bad,
            "unknown local root is bad even for a process-level message"
        );
        assert_eq!(hosts.tabs_of(renderer), [tab]);

        // Its going, its failure of the browser's request, and the end
        // of the task that asked for its navigations: every tab's,
        // however bound.
        let failed = RendererHostMsg::RequestFailed {
            id: 3,
            owner: protocol::request::RequestOwner::Ui,
            reason: protocol::request::RequestFailure::Dropped,
        };
        let ended = RendererHostMsg::NavigationCancellationWindowEnded { ids: vec![4] };
        for msg in [&RendererHostMsg::RendererGone, &failed, &ended] {
            for bound in [None, Some(ROOT_A), Some(UNKNOWN)] {
                assert_eq!(hosts.route(renderer, bound, msg), Route::EveryTab);
            }
        }

        assert!(hosts.release_local_root(&instance, ROOT_A).is_some());
        assert!(hosts.is_empty());
        assert_eq!(hosts.route(renderer, Some(ROOT_A), &title), Route::Gone);
        assert_eq!(hosts.tabs_of(renderer), []);
        // A renderer let go of: its going still reaches every tab.
        assert_eq!(
            hosts.route(renderer, None, &RendererHostMsg::RendererGone),
            Route::EveryTab
        );
    }

    #[test]
    fn shared_host_routes_per_local_root_retires_and_refuses_sync_calls() {
        let mut hosts = RenderProcessHosts::new();
        let host = detached();
        let renderer = host.id();
        let (tab_a, tab_b) = (TabId(1), TabId(2));
        let (node_a, node_b) = (FrameTreeNodeId::new(), FrameTreeNodeId::new());
        let first = hosts.add(BrowsingInstanceId::new(), host, ROOT_A, tab_a, node_a);
        let second = hosts
            .share(&first, ROOT_B, tab_b, node_b)
            .expect("host is present");
        assert!(Rc::ptr_eq(&first, &second));

        // Duplicate active local root is rejected.
        assert!(hosts.share(&first, ROOT_B, tab_b, node_b).is_none());

        let title = RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("t").unwrap());
        assert_eq!(
            hosts.route(renderer, Some(ROOT_A), &title),
            Route::LocalRoot {
                tab: tab_a,
                node: node_a,
                local_root: ROOT_A,
            }
        );
        assert_eq!(
            hosts.route(renderer, Some(ROOT_B), &title),
            Route::LocalRoot {
                tab: tab_b,
                node: node_b,
                local_root: ROOT_B,
            }
        );
        assert_eq!(hosts.tabs_of(renderer), [tab_a, tab_b]);

        // Releasing ROOT_A leaves host alive for ROOT_B and retires ROOT_A.
        assert!(hosts.release_local_root(&first, ROOT_A).is_none());
        assert_eq!(hosts.tabs_of(renderer), [tab_b]);
        // Retired local root cannot be re-added on the same host.
        assert!(hosts.share(&first, ROOT_A, tab_a, node_a).is_none());

        // Late non-sync message from retired ROOT_A is dropped (Route::Retired).
        assert_eq!(hosts.route(renderer, Some(ROOT_A), &title), Route::Retired);
        // Process-level message stamped with retired ROOT_A still reaches live tabs.
        assert_eq!(
            hosts.route(
                renderer,
                Some(ROOT_A),
                &RendererHostMsg::RevokeBlobUrl {
                    worker: None,
                    loader: 1,
                    url: protocol::BoundedUrl::try_new("blob:y").unwrap(),
                }
            ),
            Route::Renderer(vec![tab_b])
        );
        // Late sync call from retired ROOT_A is refused on the wire so the
        // shared renderer's main thread does not deadlock.
        let open = RendererHostMsg::OpenStorageArea {
            frame: ROOT_A,
            kind: StorageKind::Local,
            request_id: 77,
        };
        hosts
            .host(&second)
            .unwrap()
            .expect_detached_reply_for_testing(77);
        assert_eq!(hosts.route(renderer, Some(ROOT_A), &open), Route::Retired);
        let reply = hosts.host(&second).unwrap().detached_reply_for_testing(77);
        assert!(matches!(
            reply,
            Some(RendererMsg::StorageAreaOpened {
                request_id: 77,
                area: None,
            })
        ));

        // Active ROOT_B still routes normally.
        assert_eq!(
            hosts.route(renderer, Some(ROOT_B), &title),
            Route::LocalRoot {
                tab: tab_b,
                node: node_b,
                local_root: ROOT_B,
            }
        );

        // Releasing the last local root returns the host and removes it.
        assert!(hosts.release_local_root(&second, ROOT_B).is_some());
        assert!(hosts.is_empty());
    }

    #[test]
    fn same_tab_multiple_local_roots_and_multiple_site_instances_deduplicate_tabs() {
        let mut hosts = RenderProcessHosts::new();
        let host = detached();
        let renderer = host.id();
        let tab = TabId(10);
        let (node_main, node_sub) = (FrameTreeNodeId::new(), FrameTreeNodeId::new());
        let bi_1 = BrowsingInstanceId::new();
        let bi_2 = BrowsingInstanceId::new();

        let si_1 = hosts.add(bi_1, host, ROOT_A, tab, node_main);
        // Second local root in the same tab (e.g., OOPIF) under another SiteInstance.
        let si_2 = hosts
            .attach_site_instance(renderer, bi_2)
            .expect("renderer present");
        assert!(hosts.add_local_root(&si_2, ROOT_B, tab, node_sub).is_some());
        // Another tab on the same host.
        let tab_other = TabId(11);
        let node_other = FrameTreeNodeId::new();
        assert!(
            hosts
                .add_local_root(&si_1, ROOT_C, tab_other, node_other)
                .is_some()
        );

        // `tabs_of` and `Route::Renderer` deduplicate `tab`, preserving order.
        assert_eq!(hosts.tabs_of(renderer), [tab, tab_other]);
        assert_eq!(
            hosts.route(renderer, None, &RendererHostMsg::RendererReady),
            Route::Renderer(vec![tab, tab_other])
        );
        assert_eq!(
            hosts.route(
                renderer,
                Some(ROOT_B),
                &RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("sub").unwrap()),
            ),
            Route::LocalRoot {
                tab,
                node: node_sub,
                local_root: ROOT_B,
            }
        );

        // Dropping si_1 keeps the host alive because si_2 is still held.
        drop(si_1);
        let _another = hosts.add(
            BrowsingInstanceId::new(),
            detached(),
            LocalFrameToken([8; 16]),
            TabId(99),
            FrameTreeNodeId::new(),
        );
        assert!(hosts.host(&si_2).is_some(), "still referenced by si_2");
    }

    #[test]
    fn instance_for_checks_browsing_instance_site_engine_and_ending() {
        let a = site("https://a.example/");
        let b = site("https://b.example/");
        let mut hosts = RenderProcessHosts::new();
        let (mine, theirs) = (BrowsingInstanceId::new(), BrowsingInstanceId::new());

        // Unlocked host: must never be returned by `instance_for`.
        let unlocked = hosts.add(mine, detached(), ROOT_A, TabId(1), FrameTreeNodeId::new());
        assert!(
            hosts
                .instance_for(mine, None, ScriptEngineKind::JavaScript)
                .is_none()
        );
        assert!(
            hosts
                .instance_for(mine, Some(&a), ScriptEngineKind::JavaScript)
                .is_none()
        );

        // Host locked to `a` and `JavaScript`.
        let locked_js = hosts.add(mine, detached(), ROOT_B, TabId(2), FrameTreeNodeId::new());
        {
            let h = hosts.host_mut(&locked_js).unwrap();
            h.set_site_info(a.clone()).unwrap();
            h.set_script_engine(ScriptEngineKind::JavaScript).unwrap();
        }
        // Host in another browsing instance locked to `a`.
        let other_bi = hosts.add(theirs, detached(), ROOT_C, TabId(3), FrameTreeNodeId::new());
        hosts
            .host_mut(&other_bi)
            .unwrap()
            .set_site_info(a.clone())
            .unwrap();

        let found = hosts
            .instance_for(mine, Some(&a), ScriptEngineKind::JavaScript)
            .expect("matches site and JS");
        assert!(Rc::ptr_eq(&found, &locked_js));

        // Mismatched engine (Wasm vs JS) must not match.
        assert!(
            hosts
                .instance_for(mine, Some(&a), ScriptEngineKind::Wasm)
                .is_none()
        );
        // Mismatched site must not match.
        assert!(
            hosts
                .instance_for(mine, Some(&b), ScriptEngineKind::JavaScript)
                .is_none()
        );
        // Other browsing instance matches its own host.
        let found_theirs = hosts
            .instance_for(theirs, Some(&a), ScriptEngineKind::Wasm)
            .expect("unlocked script engine admits Wasm");
        assert!(Rc::ptr_eq(&found_theirs, &other_bi));

        // Ending host must not match.
        hosts.host_mut(&locked_js).unwrap().ended();
        assert!(
            hosts
                .instance_for(mine, Some(&a), ScriptEngineKind::JavaScript)
                .is_none()
        );
        drop(unlocked);
    }

    #[test]
    fn dead_hosts_without_live_site_instances_are_collected_on_add() {
        let mut hosts = RenderProcessHosts::new();
        let kept = hosts.add(
            BrowsingInstanceId::new(),
            detached(),
            ROOT_A,
            TabId(1),
            FrameTreeNodeId::new(),
        );
        drop(hosts.add(
            BrowsingInstanceId::new(),
            detached(),
            ROOT_B,
            TabId(2),
            FrameTreeNodeId::new(),
        ));
        assert_eq!(hosts.len(), 2);
        let next = hosts.add(
            BrowsingInstanceId::new(),
            detached(),
            ROOT_C,
            TabId(3),
            FrameTreeNodeId::new(),
        );
        assert_eq!(hosts.len(), 2);
        assert!(hosts.host(&kept).is_some());
        assert!(hosts.host(&next).is_some());
    }

    #[test]
    fn oac_three_states_sticky_per_browsing_instance_and_isolated_overrides() {
        use net::origin_agent_cluster::OriginAgentClusterValue::{Absent, False, True};

        let origin = |url: &str| url::Url::parse(url).unwrap().origin();
        let a = origin("https://a.example/");
        let b = origin("https://b.example/");
        let c = origin("https://c.example/");
        let http_insecure = origin("http://a.example/");
        let http_local = origin("http://localhost:8000/");

        let mut hosts = RenderProcessHosts::new();
        let bi1 = BrowsingInstanceId::new();
        let bi2 = BrowsingInstanceId::new();

        // Explicit ?1 -> OriginKeyedProcess; sticks even if later header is ?0 or Absent.
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &a, false, True),
            OriginAgentClusterState::OriginKeyedProcess
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &a, false, False),
            OriginAgentClusterState::OriginKeyedProcess
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &a, false, Absent),
            OriginAgentClusterState::OriginKeyedProcess
        );

        // Explicit ?0 -> SiteKeyed; sticks even if later header is ?1 or Absent.
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &b, false, False),
            OriginAgentClusterState::SiteKeyed
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &b, false, True),
            OriginAgentClusterState::SiteKeyed
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &b, false, Absent),
            OriginAgentClusterState::SiteKeyed
        );

        // Absent (Chrome default) -> OriginKeyedLogical; sticks even if later ?0 or ?1.
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &c, false, Absent),
            OriginAgentClusterState::OriginKeyedLogical
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &c, false, False),
            OriginAgentClusterState::OriginKeyedLogical
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &c, false, True),
            OriginAgentClusterState::OriginKeyedLogical
        );

        // Another browsing instance starts fresh for the same origins.
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi2, &a, false, False),
            OriginAgentClusterState::SiteKeyed
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi2, &b, false, True),
            OriginAgentClusterState::OriginKeyedProcess
        );

        // Cross-origin isolated group overrides ?0 to OriginKeyedLogical, while
        // explicit ?1 still gets OriginKeyedProcess.
        let bi_coi = BrowsingInstanceId::new();
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi_coi, &a, true, False),
            OriginAgentClusterState::OriginKeyedLogical
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi_coi, &b, true, True),
            OriginAgentClusterState::OriginKeyedProcess
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi_coi, &c, true, Absent),
            OriginAgentClusterState::OriginKeyedLogical
        );

        // Non-potentially-trustworthy HTTP is always SiteKeyed (ignores ?1),
        // while loopback http://localhost is trustworthy.
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &http_insecure, false, True),
            OriginAgentClusterState::SiteKeyed
        );
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &http_local, false, True),
            OriginAgentClusterState::OriginKeyedProcess
        );

        // Opaque origins are always OriginKeyedLogical and never stored in the map.
        let bi_opaque = BrowsingInstanceId::new();
        let before = hosts.origin_agent_cluster_browsing_instances();
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi_opaque, &url::Origin::new_opaque(), false, False),
            OriginAgentClusterState::OriginKeyedLogical
        );
        assert_eq!(hosts.origin_agent_cluster_browsing_instances(), before);
    }

    #[test]
    fn oac_browsing_instance_tables_are_pruned_when_last_host_leaves() {
        use net::origin_agent_cluster::OriginAgentClusterValue::{False, True};

        let a = url::Url::parse("https://a.example/").unwrap().origin();
        let mut hosts = RenderProcessHosts::new();

        // Resolving for a new BI immediately before `add` must survive `add`'s prune.
        let bi1 = BrowsingInstanceId::new();
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &a, false, True),
            OriginAgentClusterState::OriginKeyedProcess
        );
        let inst1_a = hosts.add(bi1, detached(), ROOT_A, TabId(1), FrameTreeNodeId::new());
        assert_eq!(hosts.origin_agent_cluster_browsing_instances(), 1);

        // Adding a second host in the same BI keeps the table when the first is released.
        let inst1_b = hosts.add(bi1, detached(), ROOT_B, TabId(2), FrameTreeNodeId::new());
        assert!(hosts.release_local_root(&inst1_a, ROOT_A).is_some());
        drop(inst1_a);
        assert_eq!(hosts.origin_agent_cluster_browsing_instances(), 1);
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi1, &a, false, False),
            OriginAgentClusterState::OriginKeyedProcess,
            "BI1 entry must remain while another host in BI1 is live"
        );

        // Releasing the last host in BI1 prunes BI1's OAC table.
        assert!(hosts.release_local_root(&inst1_b, ROOT_B).is_some());
        drop(inst1_b);
        assert_eq!(hosts.origin_agent_cluster_browsing_instances(), 0);

        // A dead BI whose SiteInstance was dropped without explicit release is
        // pruned when the next host is added, while the new BI's pre-resolved
        // entry is kept.
        let bi2 = BrowsingInstanceId::new();
        hosts.resolve_origin_agent_cluster(bi2, &a, false, False);
        let inst2 = hosts.add(bi2, detached(), ROOT_A, TabId(3), FrameTreeNodeId::new());
        drop(inst2);
        let bi3 = BrowsingInstanceId::new();
        hosts.resolve_origin_agent_cluster(bi3, &a, false, True);
        let _inst3 = hosts.add(bi3, detached(), ROOT_C, TabId(4), FrameTreeNodeId::new());
        assert_eq!(hosts.origin_agent_cluster_browsing_instances(), 1);
        assert_eq!(
            hosts.resolve_origin_agent_cluster(bi3, &a, false, False),
            OriginAgentClusterState::OriginKeyedProcess
        );
    }

    #[test]
    fn worker_only_host_survives_add_and_releases_on_zero_refs() {
        let mut hosts = RenderProcessHosts::new();
        let worker_host = detached();
        let worker_id = hosts.add_worker_host(worker_host);
        assert_eq!(hosts.len(), 1);
        assert_eq!(hosts.tabs_of(worker_id), []);

        // Adding a tab host triggers `retain(in_use)`: worker-only host stays.
        let tab_instance = hosts.add(
            BrowsingInstanceId::new(),
            detached(),
            ROOT_A,
            TabId(1),
            FrameTreeNodeId::new(),
        );
        assert_eq!(hosts.len(), 2);
        assert!(hosts.host_by_id(worker_id).is_some());

        // Ref count tracks multiple workers and releases when hitting 0.
        assert!(hosts.increment_worker_ref(worker_id));
        assert!(hosts.decrement_worker_ref(worker_id).is_none());
        assert!(hosts.host_by_id(worker_id).is_some());
        assert!(hosts.decrement_worker_ref(worker_id).is_some());
        assert!(hosts.host_by_id(worker_id).is_none());

        // Shared host with both a local root and a worker ref survives
        // releasing the last local root, then releases when the worker drops.
        let shared_id = hosts.host(&tab_instance).unwrap().id();
        assert!(hosts.increment_worker_ref(shared_id));
        assert!(
            hosts.release_local_root(&tab_instance, ROOT_A).is_none(),
            "worker ref keeps shared host alive after last local root goes"
        );
        assert!(hosts.host_by_id(shared_id).is_some());
        assert!(hosts.decrement_worker_ref(shared_id).is_some());
        assert!(hosts.is_empty());
    }

    /// A renderer ended for a bad message keeps why, for the tab tearing
    /// down its frames to tell; one already ending (it crashed, or was
    /// ended for another reason) keeps how it ended.
    #[test]
    fn a_renderer_killed_for_a_bad_message_keeps_why() {
        let mut hosts = RenderProcessHosts::new();
        let host = detached();
        let renderer = host.id();
        let instance = hosts.add(
            BrowsingInstanceId::new(),
            host,
            ROOT_A,
            TabId(4),
            FrameTreeNodeId::new(),
        );
        assert!(hosts.kill_renderer(renderer, BadMessageReason::UnknownLoader));
        let exit = |hosts: &RenderProcessHosts| hosts.host(&instance).unwrap().exit();
        assert_eq!(
            exit(&hosts).and_then(|exit| exit.bad_message),
            Some(BadMessageReason::UnknownLoader)
        );
        // The first reason stays.
        assert!(hosts.kill_renderer(renderer, BadMessageReason::Channel));
        assert_eq!(
            exit(&hosts).and_then(|exit| exit.bad_message),
            Some(BadMessageReason::UnknownLoader)
        );

        let mut ended = detached();
        ended.kill();
        ended.kill_for_bad_message(BadMessageReason::Channel);
        assert_eq!(ended.exit().and_then(|exit| exit.bad_message), None);
    }

    #[test]
    fn tabless_worker_host_bad_message_and_renderer_gone_clean_up() {
        let mut hosts = RenderProcessHosts::new();
        let bad_id = hosts.add_worker_host(detached());
        assert_eq!(
            hosts.route(
                bad_id,
                None,
                &RendererHostMsg::UpdateTitle(protocol::BoundedTitle::try_new("bad").unwrap()),
            ),
            Route::Bad(Vec::new(), BadMessageReason::UnknownLocalRoot)
        );
        assert!(hosts.kill_renderer(bad_id, BadMessageReason::UnknownLocalRoot));
        assert!(hosts.host_by_id(bad_id).is_none());
        assert!(!hosts.kill_renderer(bad_id, BadMessageReason::UnknownLocalRoot));

        let gone_id = hosts.add_worker_host(detached());
        assert_eq!(
            hosts.route(gone_id, None, &RendererHostMsg::RendererReady),
            Route::Renderer(Vec::new())
        );
        assert_eq!(
            hosts.route(gone_id, None, &RendererHostMsg::RendererGone),
            Route::EveryTab
        );
        hosts.handle_process_message(gone_id, &RendererHostMsg::RendererGone);
        assert!(hosts.is_empty());

        // Two-phase shutdown drains worker-only hosts and asks them to exit.
        let shutdown_id = hosts.add_worker_host(detached());
        hosts.ask_all_to_shut_down();
        let sent = hosts
            .host_by_id(shutdown_id)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(
            sent.iter()
                .any(|(root, msg)| root.is_none() && matches!(msg, RendererMsg::Shutdown))
        );
        let asked = std::time::Instant::now();
        let deadline = asked + std::time::Duration::from_secs(1);
        assert_eq!(hosts.wait_for_remaining_shutdown(asked, deadline), None);
        assert!(hosts.is_empty());
    }
}
