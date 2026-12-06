//! Browser-side `SharedWorker` coordination (Chromium's `SharedWorkerServiceImpl`
//! and `SharedWorkerHost`): deduplicates classic shared workers by
//! `(StoragePartitionId, StorageKey, constructor_url, name)`, validates client
//! options mismatches (`(module, credentials)`), fetches the main script before
//! choosing or launching a worker-only [`RenderProcessHost`], claims client
//! `MessagePort` ends until `SharedWorkerStarted`, and tracks owner documents
//! by `(RendererId, loader, client_id)` so closing a `MessagePort` alone does
//! not tear down the worker while document navigation/detach/crash terminates
//! it immediately once no owners remain.
//!
//! Owned directly by [`RenderProcessHosts`](crate::RenderProcessHosts) on the
//! UI thread without locks or interior mutability.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use crossbeam_channel::Sender;
use net::{BlobPartition, LoadHandle};
use protocol::network::{
    CredentialsMode, CrossOriginEmbedderPolicy, LoadResult, RequestDestination, RequestMode,
    ResourceRequest,
};
use protocol::renderer::{RendererMsg, Routed, SharedWorkerInit};
use protocol::viz::VizMsg;
use protocol::{LocalFrameToken, PortId, SharedWorkerToken, WorkerToken};
use renderer::{RendererFlags, RendererSender};

use crate::bad_message::BadMessageReason;
use crate::port_router::PortRouting;
use crate::render_process_host::{
    LoaderParams, RenderProcessHost, RendererId, RendererLauncher, is_blob_url, opaque_context,
    origin_lock, resolve_worker_embedder_policy,
};
use crate::site_info::SiteInfo;
use crate::site_instance::WorkerHostPool;
use crate::storage_partition::{StoragePartition, StoragePartitionId};
use crate::web_contents::{ContentsEvent, ContentsEventCallback};

/// Deduplication key for a tuple-origin `SharedWorker` (HTML's constructor
/// origin/storage key, constructor URL record, and name, scoped to a
/// [`StoragePartition`]).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct SharedWorkerKey {
    partition: StoragePartitionId,
    storage_key: site::StorageKey,
    url: String,
    name: String,
}

/// Process-sharing key for worker-only [`RenderProcessHost`]s hosting
/// tuple-origin `SharedWorker`s.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct WorkerProcessKey {
    partition: StoragePartitionId,
    storage_key: site::StorageKey,
    isolation: Option<url::Origin>,
}

/// Creation options that must match when connecting a subsequent client to an
/// existing `SharedWorker` (HTML's `new SharedWorker()` step 9.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct WorkerOptionsKey {
    module: bool,
    credentials: CredentialsMode,
}

/// One connecting `Window` document's client handle (HTML's owner set entry,
/// Blink's `SharedWorkerClientHolder`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct ClientEntry {
    pub(crate) renderer: RendererId,
    pub(crate) local_root: LocalFrameToken,
    pub(crate) loader: u64,
    pub(crate) client_id: u64,
}

/// A client waiting for main-script fetch and `SharedWorkerStarted`, holding a
/// browser-claimed `PortId` in [`PortRouting`].
struct PendingClient {
    client: ClientEntry,
    port: PortId,
    /// Whether this client's own embedder policy requires a cross-origin
    /// isolation compatible worker COEP.
    requires_coep: bool,
}

/// Inputs captured from the connecting `WebContents` to launch a worker-only
/// renderer once the main script finishes fetching.
pub(crate) struct WorkerProcessLaunch {
    pub(crate) flags: RendererFlags,
    pub(crate) launcher: RendererLauncher,
    pub(crate) viz: Sender<VizMsg>,
    pub(crate) partition: StoragePartition,
    pub(crate) on_event: Arc<Mutex<ContentsEventCallback>>,
}

impl WorkerProcessLaunch {
    fn spawn_worker_only(&self) -> std::io::Result<RenderProcessHost> {
        let on_event = self.on_event.clone();
        RenderProcessHost::launch_worker_only(
            self.flags.clone(),
            &self.launcher,
            self.viz.clone(),
            self.partition.clone(),
            Box::new(move |renderer, msg| {
                let on_event = on_event.lock().unwrap_or_else(PoisonError::into_inner);
                on_event(
                    None,
                    match msg {
                        Ok(Routed { local_root, msg }) => ContentsEvent::Renderer {
                            renderer,
                            local_root,
                            msg,
                        },
                        Err(reason) => ContentsEvent::BadMessage { renderer, reason },
                    },
                );
            }),
        )
    }
}

/// Parameters for a single `RendererHostMsg::ConnectSharedWorker` request.
pub(crate) struct ConnectRequest {
    pub(crate) client: ClientEntry,
    pub(crate) url: String,
    pub(crate) name: String,
    pub(crate) module: bool,
    pub(crate) credentials: CredentialsMode,
    pub(crate) port: PortId,
    pub(crate) launch: WorkerProcessLaunch,
}

enum HostState {
    /// Browser is fetching the main script prior to choosing/spawning a
    /// worker-only renderer. Dropping `_load` cancels an in-flight network
    /// fetch if all waiting clients leave.
    FetchingScript {
        _load: Option<LoadHandle>,
        pending: Vec<PendingClient>,
        owner_params: Box<LoaderParams>,
        blob_maker: Option<net::policy_container::PolicyContainer>,
        launch: Box<WorkerProcessLaunch>,
        is_data_url: bool,
    },
    /// `CreateSharedWorker` has been sent to `renderer`; pending client ports
    /// remain claimed in [`PortRouting`] until `SharedWorkerStarted`.
    Starting {
        renderer: RendererId,
        pending: Vec<PendingClient>,
    },
    /// The worker compiled and evaluated its classic script and accepts
    /// `connect` events immediately.
    Running {
        renderer: RendererId,
        clients: Vec<ClientEntry>,
    },
}

struct SharedWorkerHost {
    key: Option<SharedWorkerKey>,
    name: String,
    options: WorkerOptionsKey,
    embedder_policy: CrossOriginEmbedderPolicy,
    ports: PortRouting,
    state: HostState,
}

impl SharedWorkerHost {
    fn renderer(&self) -> Option<RendererId> {
        match &self.state {
            HostState::FetchingScript { .. } => None,
            HostState::Starting { renderer, .. } | HostState::Running { renderer, .. } => {
                Some(*renderer)
            }
        }
    }
}

/// UI-thread-owned registry of live `SharedWorker` hosts and pooled
/// worker-only renderer processes across all [`StoragePartition`]s.
#[derive(Default)]
pub(crate) struct SharedWorkerService {
    workers: HashMap<SharedWorkerToken, SharedWorkerHost>,
    by_key: HashMap<SharedWorkerKey, SharedWorkerToken>,
    worker_processes: HashMap<WorkerProcessKey, RendererId>,
}

impl SharedWorkerService {
    /// Handles a client's `RendererHostMsg::ConnectSharedWorker`.
    ///
    /// Returns `Err(BadMessageReason)` only when the renderer supplied an
    /// unknown `loader` or a `port` it is not authorized to ship. Origin,
    /// scheme, options-mismatch, and fetch failures are reported asynchronously
    /// as plain `Event("error")` on the client `SharedWorker` object.
    pub(crate) fn connect(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        request: ConnectRequest,
    ) -> Result<(), BadMessageReason> {
        let ConnectRequest {
            client,
            url,
            name,
            module,
            credentials,
            port,
            launch,
        } = request;
        let Some(owner_params) = pool.loader_params(client.renderer, client.loader) else {
            return Err(BadMessageReason::UnknownLoader);
        };
        let ports = launch.partition.ports().clone();
        if !ports.claim(client.renderer, &[port]) {
            return Err(BadMessageReason::InvalidPortMessage);
        }
        let Ok(parsed_url) = url::Url::parse(&url) else {
            reject_client(pool, &ports, client, port);
            return Ok(());
        };
        let is_data_url = parsed_url.scheme() == "data";
        let allowed = match parsed_url.scheme() {
            "data" => true,
            "blob" => {
                if parsed_url.origin().is_tuple() {
                    owner_params.origin.is_tuple() && parsed_url.origin() == owner_params.origin
                } else {
                    !owner_params.origin.is_tuple()
                }
            }
            "http" | "https" => {
                owner_params.origin.is_tuple() && parsed_url.origin() == owner_params.origin
            }
            _ => false,
        };
        if !allowed {
            reject_client(pool, &ports, client, port);
            return Ok(());
        }

        let options = WorkerOptionsKey {
            module,
            credentials,
        };
        let requires_coep = owner_params
            .policy_container
            .embedder_policy
            .compatible_with_cross_origin_isolation();

        // Tuple-origin non-`data:` workers deduplicate within their
        // `(StoragePartitionId, StorageKey, url, name)`. `data:` URLs have a
        // fresh opaque origin per HTML and are never shared across instances.
        let share_key = (!is_data_url && owner_params.origin.is_tuple()).then(|| SharedWorkerKey {
            partition: launch.partition.id(),
            storage_key: owner_params.storage_key.clone(),
            url: parsed_url.as_str().to_owned(),
            name: name.clone(),
        });

        if let Some(key) = &share_key
            && let Some(&token) = self.by_key.get(key)
            && let Some(existing) = self.workers.get_mut(&token)
        {
            if existing.options != options {
                reject_client(pool, &ports, client, port);
                return Ok(());
            }
            match &mut existing.state {
                HostState::FetchingScript { pending, .. } => {
                    pending.push(PendingClient {
                        client,
                        port,
                        requires_coep,
                    });
                    return Ok(());
                }
                HostState::Starting { pending, .. } => {
                    if requires_coep
                        && !existing
                            .embedder_policy
                            .compatible_with_cross_origin_isolation()
                    {
                        reject_client(pool, &ports, client, port);
                        return Ok(());
                    }
                    pending.push(PendingClient {
                        client,
                        port,
                        requires_coep,
                    });
                    return Ok(());
                }
                HostState::Running { renderer, clients } => {
                    if requires_coep
                        && !existing
                            .embedder_policy
                            .compatible_with_cross_origin_isolation()
                    {
                        reject_client(pool, &ports, client, port);
                        return Ok(());
                    }
                    let worker_renderer = *renderer;
                    clients.push(client);
                    let to_renderer = pool.sender(worker_renderer);
                    deliver_connect(&ports, worker_renderer, to_renderer, token, port);
                    return Ok(());
                }
            }
        }

        // Module shared workers are rejected cleanly until supported.
        if options.module {
            reject_client(pool, &ports, client, port);
            return Ok(());
        }

        let token = SharedWorkerToken(random_token());
        let mut resource_request =
            ResourceRequest::new(parsed_url.as_str(), RequestDestination::SharedWorker);
        resource_request.mode = RequestMode::SameOrigin;
        // Classic shared worker main script always fetches with `same-origin`
        // credentials regardless of `options.credentials` (which is still kept
        // in `options` for mismatch comparison).
        resource_request.credentials = CredentialsMode::SameOrigin;
        resource_request.initiator = Some(origin_lock(&owner_params.origin));
        let mut trusted = if owner_params.origin.is_tuple() {
            owner_params.trusted.clone()
        } else {
            opaque_context(&owner_params.trusted)
        };
        trusted.embedder_policy = owner_params.policy_container.embedder_policy;
        resource_request.trusted = Some(trusted);

        let is_blob = is_blob_url(parsed_url.as_str());
        let network = launch.partition.network().clone();
        let blob_maker = is_blob.then(|| network.blob_url_policy_container(parsed_url.as_str()));
        let on_event = launch.on_event.clone();
        let post_result = move |result: LoadResult| {
            let cb = on_event.lock().unwrap_or_else(PoisonError::into_inner);
            cb(
                None,
                ContentsEvent::SharedWorkerScriptFetched {
                    worker: token,
                    result: Box::new(result),
                },
            );
        };

        let load_handle = if is_blob {
            let creator_blob_partition =
                if owner_params.origin.is_tuple() && parsed_url.origin().is_tuple() {
                    BlobPartition::StorageKey(owner_params.storage_key.clone())
                } else {
                    BlobPartition::Opaque {
                        renderer: client.renderer.0,
                        loader: client.loader,
                        worker: None,
                    }
                };
            let result =
                network.load_blob_url_ui_ordered(&resource_request, &creator_blob_partition);
            post_result(result);
            None
        } else {
            Some(network.fetch(resource_request, post_result))
        };

        if let Some(key) = &share_key {
            self.by_key.insert(key.clone(), token);
        }
        self.workers.insert(
            token,
            SharedWorkerHost {
                key: share_key,
                name,
                options,
                embedder_policy: owner_params.policy_container.embedder_policy,
                ports,
                state: HostState::FetchingScript {
                    _load: load_handle,
                    pending: vec![PendingClient {
                        client,
                        port,
                        requires_coep,
                    }],
                    owner_params: Box::new(owner_params),
                    blob_maker,
                    launch: Box::new(launch),
                    is_data_url,
                },
            },
        );
        Ok(())
    }

    /// Completes main-script fetch for `token`, validates COEP/status/MIME,
    /// chooses or launches a worker-only renderer, registers the worker's
    /// standalone loader, and sends `RendererMsg::CreateSharedWorker`.
    pub(crate) fn on_script_fetched(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        token: SharedWorkerToken,
        result: LoadResult,
    ) {
        let Some(host) = self.workers.remove(&token) else {
            return;
        };
        let HostState::FetchingScript {
            _load,
            pending,
            owner_params,
            blob_maker,
            launch,
            is_data_url,
        } = host.state
        else {
            // Unexpected duplicate completion; restore unchanged.
            self.workers.insert(token, host);
            return;
        };

        let owner_params = *owner_params;
        let launch = *launch;

        let fail_all =
            |this: &mut Self, pool: &mut WorkerHostPool<'_>, pending: Vec<PendingClient>| {
                if let Some(key) = &host.key {
                    this.by_key.remove(key);
                }
                for waiting in pending {
                    reject_client(pool, &host.ports, waiting.client, waiting.port);
                }
            };

        let Ok(response) = &result else {
            fail_all(self, pool, pending);
            return;
        };
        let embedder_policy = resolve_worker_embedder_policy(
            &response.head.url,
            &response.head.headers,
            owner_params.policy_container,
            blob_maker,
        );
        // Creator's COEP check (HTML's "check a global object's embedder policy").
        if owner_params
            .policy_container
            .embedder_policy
            .compatible_with_cross_origin_isolation()
            && !embedder_policy.compatible_with_cross_origin_isolation()
        {
            fail_all(self, pool, pending);
            return;
        }
        let Some((source, final_url)) = renderer::decode_classic_worker_script(&result) else {
            fail_all(self, pool, pending);
            return;
        };

        // Any later client that joined mid-fetch with a stricter COEP requirement
        // is rejected individually without breaking compatible clients.
        let mut compatible = Vec::with_capacity(pending.len());
        for waiting in pending {
            if waiting.requires_coep && !embedder_policy.compatible_with_cross_origin_isolation() {
                reject_client(pool, &host.ports, waiting.client, waiting.port);
            } else {
                compatible.push(waiting);
            }
        }
        if compatible.is_empty() {
            if let Some(key) = &host.key {
                self.by_key.remove(key);
            }
            return;
        }

        let opaque = is_data_url || !owner_params.origin.is_tuple();
        let (worker_origin, worker_storage_key, worker_isolation, cross_origin_isolated) = if opaque
        {
            let origin = url::Origin::new_opaque();
            let storage_key = site::StorageKey::first_party(&origin);
            (origin, storage_key, None, false)
        } else {
            let coi = owner_params.isolation.is_some()
                && embedder_policy.compatible_with_cross_origin_isolation();
            let isolation = coi.then(|| owner_params.origin.clone());
            (
                owner_params.origin.clone(),
                owner_params.storage_key.clone(),
                isolation,
                coi,
            )
        };

        let proc_key = (!opaque).then(|| WorkerProcessKey {
            partition: launch.partition.id(),
            storage_key: worker_storage_key.clone(),
            isolation: worker_isolation.clone(),
        });

        let renderer = match self.acquire_worker_process(
            pool,
            proc_key,
            &worker_origin,
            &worker_isolation,
            opaque,
            &launch,
        ) {
            Some(renderer) => renderer,
            None => {
                fail_all(self, pool, compatible);
                return;
            }
        };

        let mut worker_trusted = if opaque {
            opaque_context(&owner_params.trusted)
        } else {
            let mut trusted = owner_params.trusted.clone();
            trusted.initiator = Some(origin_lock(&worker_origin));
            trusted
        };
        worker_trusted.embedder_policy = embedder_policy;
        let worker_params = LoaderParams {
            origin: worker_origin.clone(),
            storage_key: worker_storage_key,
            trusted: worker_trusted,
            policy_container: net::policy_container::PolicyContainer {
                embedder_policy,
                ..owner_params.policy_container
            },
            isolation: worker_isolation,
        };
        // Register standalone loader before `CreateSharedWorker` so early
        // subresource fetches or nested workers on the IO thread never race.
        pool.register_shared_worker(renderer, token, worker_params, opaque);
        pool.send_process(
            renderer,
            RendererMsg::CreateSharedWorker(Box::new(SharedWorkerInit {
                worker: token,
                url: final_url.into(),
                name: host.name.clone(),
                origin: origin_lock(&worker_origin),
                opaque,
                source,
                cross_origin_isolated,
            })),
        );
        self.workers.insert(
            token,
            SharedWorkerHost {
                key: host.key,
                name: host.name,
                options: host.options,
                embedder_policy,
                ports: host.ports,
                state: HostState::Starting {
                    renderer,
                    pending: compatible,
                },
            },
        );
    }

    fn acquire_worker_process(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        proc_key: Option<WorkerProcessKey>,
        origin: &url::Origin,
        isolation: &Option<url::Origin>,
        opaque: bool,
        launch: &WorkerProcessLaunch,
    ) -> Option<RendererId> {
        if let Some(key) = &proc_key
            && let Some(&existing) = self.worker_processes.get(key)
        {
            if pool.increment_worker_ref(existing) {
                return Some(existing);
            }
            self.worker_processes.remove(key);
        }
        let mut rph = match launch.spawn_worker_only() {
            Ok(host) => host,
            Err(error) => {
                tracing::error!(%error, "failed to launch worker-only renderer for SharedWorker");
                return None;
            }
        };
        if !opaque {
            let lock = SiteInfo::for_origin(origin.clone()).isolated(isolation.clone());
            if rph.set_site_info(lock).is_err() {
                tracing::error!("fresh worker-only renderer rejected site lock");
                return None;
            }
        }
        let renderer = pool.add_worker_host(rph);
        if let Some(key) = proc_key {
            self.worker_processes.insert(key, renderer);
        }
        Some(renderer)
    }

    /// Marks `token` as running and flushes all pending claimed client ports.
    pub(crate) fn on_started(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        renderer: RendererId,
        token: SharedWorkerToken,
    ) {
        let Some(host) = self.workers.get_mut(&token) else {
            return;
        };
        let pending = match &mut host.state {
            HostState::Starting {
                renderer: hosted,
                pending,
            } if *hosted == renderer => std::mem::take(pending),
            _ => return,
        };
        let to_renderer = pool.sender(renderer);
        let mut clients = Vec::with_capacity(pending.len());
        for waiting in pending {
            clients.push(waiting.client);
            deliver_connect(
                &host.ports,
                renderer,
                to_renderer.clone(),
                token,
                waiting.port,
            );
        }
        host.state = HostState::Running { renderer, clients };
    }

    /// Handles `RendererHostMsg::SharedWorkerScriptFailed` (top-level syntax
    /// error): fires plain `Event("error")` to every waiting client, drops
    /// their claimed ports, and releases the worker ref count.
    pub(crate) fn on_script_failed(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        renderer: RendererId,
        token: SharedWorkerToken,
    ) {
        if self
            .workers
            .get(&token)
            .is_none_or(|host| host.renderer() != Some(renderer))
        {
            return;
        }
        let Some(host) = self.workers.remove(&token) else {
            return;
        };
        if let Some(key) = &host.key {
            self.by_key.remove(key);
        }
        pool.unregister_shared_worker(renderer, token);
        if let HostState::Starting { pending, .. } = host.state {
            for waiting in pending {
                reject_client(pool, &host.ports, waiting.client, waiting.port);
            }
        }
        self.release_worker_ref(pool, renderer);
    }

    /// Handles `RendererHostMsg::SharedWorkerGone` (`self.close()` inside the
    /// worker): removes the worker from deduplication, drops any still-pending
    /// ports without firing `error`, and releases the worker ref count.
    pub(crate) fn on_worker_gone(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        renderer: RendererId,
        token: SharedWorkerToken,
    ) {
        if self
            .workers
            .get(&token)
            .is_none_or(|host| host.renderer() != Some(renderer))
        {
            return;
        }
        let Some(host) = self.workers.remove(&token) else {
            return;
        };
        if let Some(key) = &host.key {
            self.by_key.remove(key);
        }
        pool.unregister_shared_worker(renderer, token);
        if let HostState::Starting { pending, .. } = host.state {
            for waiting in pending {
                let _ = host.ports.route(|router| router.dropped(&[waiting.port]));
            }
        }
        self.release_worker_ref(pool, renderer);
    }

    /// Removes all client entries owned by document `(renderer, loader)` and
    /// immediately terminates any `SharedWorker` whose owner set becomes empty.
    pub(crate) fn document_gone(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        renderer: RendererId,
        loader: u64,
    ) {
        self.remove_clients_matching(pool, |client| {
            client.renderer == renderer && client.loader == loader
        });
    }

    /// Removes all client entries owned by `(renderer, local_root)` (tab close,
    /// cross-process swap, OOPIF detach) and immediately terminates any
    /// `SharedWorker` whose owner set becomes empty.
    pub(crate) fn local_root_gone(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        renderer: RendererId,
        local_root: LocalFrameToken,
    ) {
        self.remove_clients_matching(pool, |client| {
            client.renderer == renderer && client.local_root == local_root
        });
    }

    /// Handles a renderer crashing or being killed: tears down both any
    /// `SharedWorker` hosted on `renderer` (notifying still-waiting clients)
    /// and any client entries that lived in `renderer`.
    pub(crate) fn renderer_gone(&mut self, pool: &mut WorkerHostPool<'_>, renderer: RendererId) {
        self.worker_processes.retain(|_, &mut id| id != renderer);
        let hosted_tokens: Vec<SharedWorkerToken> = self
            .workers
            .iter()
            .filter(|(_, host)| host.renderer() == Some(renderer))
            .map(|(&token, _)| token)
            .collect();
        for token in hosted_tokens {
            if let Some(host) = self.workers.remove(&token) {
                if let Some(key) = &host.key {
                    self.by_key.remove(key);
                }
                if let HostState::Starting { pending, .. } = host.state {
                    for waiting in pending {
                        reject_client(pool, &host.ports, waiting.client, waiting.port);
                    }
                }
            }
        }
        self.remove_clients_matching(pool, |client| client.renderer == renderer);
    }

    /// Drops all tracked hosts, cancelling in-flight script fetches and
    /// closing any claimed pending ports during whole-browser shutdown.
    pub(crate) fn clear_all(&mut self) {
        self.by_key.clear();
        self.worker_processes.clear();
        for (_, host) in self.workers.drain() {
            match host.state {
                HostState::FetchingScript { pending, .. } | HostState::Starting { pending, .. } => {
                    for waiting in pending {
                        let _ = host.ports.route(|router| router.dropped(&[waiting.port]));
                    }
                }
                HostState::Running { .. } => {}
            }
        }
    }

    /// Number of currently tracked `SharedWorker` instances (fetching,
    /// starting, or running).
    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.workers.len()
    }

    /// Distinct pooled worker-only renderer ids currently registered.
    #[cfg(test)]
    pub(crate) fn worker_process_count(&self) -> usize {
        self.worker_processes.len()
    }

    #[cfg(test)]
    pub(crate) fn tokens_for_testing(&self) -> Vec<SharedWorkerToken> {
        self.workers.keys().copied().collect()
    }

    #[cfg(test)]
    pub(crate) fn renderer_for_testing(&self, token: SharedWorkerToken) -> Option<RendererId> {
        self.workers
            .get(&token)
            .and_then(SharedWorkerHost::renderer)
    }

    fn remove_clients_matching(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        matches_gone: impl Fn(&ClientEntry) -> bool,
    ) {
        let mut empty = Vec::new();
        for (&token, host) in &mut self.workers {
            let now_empty = match &mut host.state {
                HostState::FetchingScript { pending, .. } | HostState::Starting { pending, .. } => {
                    let mut dropped_ports = Vec::new();
                    pending.retain(|entry| {
                        if matches_gone(&entry.client) {
                            dropped_ports.push(entry.port);
                            false
                        } else {
                            true
                        }
                    });
                    if !dropped_ports.is_empty() {
                        let _ = host.ports.route(|router| router.dropped(&dropped_ports));
                    }
                    pending.is_empty()
                }
                HostState::Running { clients, .. } => {
                    clients.retain(|entry| !matches_gone(entry));
                    clients.is_empty()
                }
            };
            if now_empty {
                empty.push(token);
            }
        }
        for token in empty {
            let Some(host) = self.workers.remove(&token) else {
                continue;
            };
            if let Some(key) = &host.key {
                self.by_key.remove(key);
            }
            if let Some(worker_renderer) = host.renderer() {
                pool.unregister_shared_worker(worker_renderer, token);
                pool.send_process(
                    worker_renderer,
                    RendererMsg::TerminateSharedWorker { worker: token },
                );
                self.release_worker_ref(pool, worker_renderer);
            }
        }
    }

    fn release_worker_ref(&mut self, pool: &mut WorkerHostPool<'_>, renderer: RendererId) {
        if pool.release_worker_ref(renderer) {
            self.worker_processes.retain(|_, &mut id| id != renderer);
        }
    }
}

fn reject_client(
    pool: &WorkerHostPool<'_>,
    ports: &PortRouting,
    client: ClientEntry,
    port: PortId,
) {
    let _ = ports.route(|router| router.dropped(&[port]));
    pool.send_to_root(
        client.renderer,
        client.local_root,
        RendererMsg::SharedWorkerError {
            client_id: client.client_id,
        },
    );
}

fn deliver_connect(
    ports: &PortRouting,
    worker_renderer: RendererId,
    to_renderer: Option<RendererSender>,
    token: SharedWorkerToken,
    port: PortId,
) {
    if let Some(to_renderer) = to_renderer {
        let _ = ports.deliver_and_arrive(worker_renderer, &[port], || {
            let _ = to_renderer.send(
                None,
                RendererMsg::SharedWorkerConnect {
                    worker: token,
                    port,
                },
            );
        });
    } else {
        let _ = ports.route(|router| router.dropped(&[port]));
    }
}

#[expect(
    clippy::expect_used,
    reason = "the operating system's random numbers are required for unguessable worker tokens"
)]
fn random_token() -> [u8; 16] {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).expect("the operating system gives random numbers");
    bytes
}

/// Helper to construct the opaque blob partition owner for a shared worker.
pub(crate) fn shared_blob_opaque_owner(
    token: SharedWorkerToken,
    opaque: bool,
) -> Option<WorkerToken> {
    opaque.then_some(WorkerToken::Shared(token))
}

#[cfg(test)]
mod tests {
    use crossbeam_channel::Receiver;
    use net::NetworkContextParams;
    use protocol::network::{
        CrossOriginEmbedderPolicy as Coep, ResourceResponse, ResponseHead, ResponseTainting,
        TrustedParams,
    };
    use protocol::renderer::RendererHostMsg;
    use protocol::{LocalFrameToken, PortId, TabId};

    use super::*;
    use crate::Profile;
    use crate::frame_tree::FrameTreeNodeId;
    use crate::site_instance::{BrowsingInstanceId, RenderProcessHosts};

    fn test_flags() -> RendererFlags {
        RendererFlags {
            test_fonts: true,
            web_tests: false,
            wait_for_all_pipeline_stages_before_draw: true,
            automation: false,
            user_agent: crate::user_agent(),
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads: None,
            num_style_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: Default::default(),
            new_content_rendering_delay: std::time::Duration::ZERO,
        }
    }

    struct Fixture {
        hosts: RenderProcessHosts,
        partition: StoragePartition,
        viz_tx: Sender<VizMsg>,
        on_event: Arc<Mutex<ContentsEventCallback>>,
        events: Receiver<ContentsEvent>,
        _sites: Vec<std::rc::Rc<crate::SiteInstance>>,
    }

    impl Fixture {
        fn new() -> Self {
            let partition =
                StoragePartition::new(&Profile::in_memory(), NetworkContextParams::default())
                    .unwrap();
            let (viz_tx, _viz_rx) = crossbeam_channel::unbounded();
            let (tx, events) = crossbeam_channel::unbounded();
            let on_event: Arc<Mutex<ContentsEventCallback>> =
                Arc::new(Mutex::new(Box::new(move |_tab, event| {
                    let _ = tx.send(event);
                })));
            Self {
                hosts: RenderProcessHosts::new(),
                partition,
                viz_tx,
                on_event,
                events,
                _sites: Vec::new(),
            }
        }

        fn add_client(
            &mut self,
            partition: &StoragePartition,
            origin: &str,
        ) -> (RendererId, LocalFrameToken, u64) {
            self.add_client_with(partition, origin, origin, Coep::UnsafeNone, None)
        }

        fn add_client_with(
            &mut self,
            partition: &StoragePartition,
            origin: &str,
            top_origin: &str,
            coep: Coep,
            isolation: Option<&str>,
        ) -> (RendererId, LocalFrameToken, u64) {
            let on_event = self.on_event.clone();
            let mut rph = RenderProcessHost::launch(
                test_flags(),
                &RendererLauncher::Detached,
                self.viz_tx.clone(),
                None,
                partition.clone(),
                Box::new(move |renderer, msg| {
                    let cb = on_event.lock().unwrap();
                    cb(
                        None,
                        match msg {
                            Ok(Routed { local_root, msg }) => ContentsEvent::Renderer {
                                renderer,
                                local_root,
                                msg,
                            },
                            Err(reason) => ContentsEvent::BadMessage { renderer, reason },
                        },
                    );
                }),
            )
            .unwrap();
            let parsed = url::Url::parse(origin).unwrap().origin();
            let top = url::Url::parse(top_origin).unwrap().origin();
            let storage_key = if parsed == top {
                site::StorageKey::first_party(&parsed)
            } else {
                site::StorageKey::of_frame(&parsed, std::iter::once(&top))
            };
            let isolation = isolation.map(|u| url::Url::parse(u).unwrap().origin());
            rph.set_site_info(SiteInfo::for_origin(parsed.clone()).isolated(isolation.clone()))
                .unwrap();
            let loader = rph
                .register_loader(LoaderParams {
                    origin: parsed,
                    storage_key,
                    trusted: TrustedParams::default(),
                    policy_container: net::policy_container::PolicyContainer {
                        opener_policy:
                            net::cross_origin_opener_policy::CrossOriginOpenerPolicy::UnsafeNone,
                        embedder_policy: coep,
                        is_web_secure_context: true,
                    },
                    isolation,
                })
                .unwrap();
            let renderer = rph.id();
            let root = LocalFrameToken(random_token());
            let site = self.hosts.add(
                BrowsingInstanceId::new(),
                rph,
                root,
                TabId(self._sites.len() as u32 + 1),
                FrameTreeNodeId::new(),
            );
            self._sites.push(site);
            (renderer, root, loader)
        }

        fn export_port(
            &self,
            partition: &StoragePartition,
            renderer: RendererId,
            b: u8,
        ) -> (PortId, PortId) {
            let leaving = PortId([b; 16]);
            let staying = PortId([b.wrapping_add(100); 16]);
            assert!(
                partition
                    .ports()
                    .route(|r| r.export(renderer, leaving, staying))
            );
            (leaving, staying)
        }

        fn launch(&self, partition: &StoragePartition) -> WorkerProcessLaunch {
            WorkerProcessLaunch {
                flags: test_flags(),
                launcher: RendererLauncher::Detached,
                viz: self.viz_tx.clone(),
                partition: partition.clone(),
                on_event: self.on_event.clone(),
            }
        }

        #[expect(
            clippy::too_many_arguments,
            reason = "test helper forwarding flat ConnectRequest fields"
        )]
        fn connect(
            &mut self,
            partition: &StoragePartition,
            renderer: RendererId,
            local_root: LocalFrameToken,
            loader: u64,
            client_id: u64,
            url: &str,
            name: &str,
            module: bool,
            credentials: CredentialsMode,
            port: PortId,
        ) -> Result<(), BadMessageReason> {
            let launch = self.launch(partition);
            self.hosts.connect_shared_worker(ConnectRequest {
                client: ClientEntry {
                    renderer,
                    local_root,
                    loader,
                    client_id,
                },
                url: url.to_owned(),
                name: name.to_owned(),
                module,
                credentials,
                port,
                launch,
            })
        }

        fn drain_messages(&self, renderer: RendererId) -> Vec<RendererMsg> {
            self.hosts
                .host_by_id(renderer)
                .map(|host| {
                    host.drain_detached_messages_for_testing()
                        .into_iter()
                        .map(|(_, msg)| msg)
                        .collect()
                })
                .unwrap_or_default()
        }

        fn only_worker_token(&self) -> SharedWorkerToken {
            let tokens: Vec<_> = self.hosts.shared_worker_tokens_for_testing();
            assert_eq!(tokens.len(), 1, "expected 1 worker token, got {tokens:?}");
            tokens[0]
        }
    }

    fn js_response(url: &str, body: &str, coep: Option<&str>) -> LoadResult {
        Ok(ResourceResponse {
            head: ResponseHead {
                url: url.to_owned(),
                status: 200,
                status_text: "OK".to_owned(),
                redirected: false,
                tainting: ResponseTainting::Basic,
                mime_type: "text/javascript".to_owned(),
                charset: None,
                headers: coep
                    .map(|v| ("cross-origin-embedder-policy".to_owned(), v.to_owned()))
                    .into_iter()
                    .collect(),
                timing: None,
                remote_address: None,
                protocol: String::new(),
                encoded_headers_length: 0,
                was_fetched_via_cache: false,
            },
            encoded_body_length: body.len() as u64,
            body: body.as_bytes().to_vec().into(),
        })
    }

    #[test]
    fn deduplicates_by_partition_storage_key_url_name_and_never_shares_data_urls() {
        let mut f = Fixture::new();
        let p1 = f.partition.clone();
        let p2 =
            StoragePartition::new(&Profile::in_memory(), NetworkContextParams::default()).unwrap();
        let (r1, root1, l1) = f.add_client(&p1, "https://a.test/");
        let (r2, root2, l2) = f.add_client(&p1, "https://a.test/");
        let (r_third, root_third, l_third) = f.add_client_with(
            &p1,
            "https://a.test/",
            "https://b.test/",
            Coep::UnsafeNone,
            None,
        );
        let (r_p2, root_p2, l_p2) = f.add_client(&p2, "https://a.test/");

        let (port1, _) = f.export_port(&p1, r1, 1);
        let (port2, _) = f.export_port(&p1, r2, 2);
        let (port3, _) = f.export_port(&p1, r1, 3);
        let (port4, _) = f.export_port(&p1, r_third, 4);
        let (port5, _) = f.export_port(&p2, r_p2, 5);
        let (port6, _) = f.export_port(&p1, r1, 6);
        let (port7, _) = f.export_port(&p1, r1, 7);

        f.connect(
            &p1,
            r1,
            root1,
            l1,
            1,
            "https://a.test/sw.js",
            "n",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();
        // Same partition, StorageKey, url, name -> joins existing worker.
        f.connect(
            &p1,
            r2,
            root2,
            l2,
            2,
            "https://a.test/sw.js",
            "n",
            false,
            CredentialsMode::SameOrigin,
            port2,
        )
        .unwrap();
        assert_eq!(f.hosts.shared_worker_count(), 1);
        // Different name -> separate worker.
        f.connect(
            &p1,
            r1,
            root1,
            l1,
            3,
            "https://a.test/sw.js",
            "other",
            false,
            CredentialsMode::SameOrigin,
            port3,
        )
        .unwrap();
        assert_eq!(f.hosts.shared_worker_count(), 2);
        // Partitioned StorageKey (same origin embedded under b.test) -> separate worker.
        f.connect(
            &p1,
            r_third,
            root_third,
            l_third,
            4,
            "https://a.test/sw.js",
            "n",
            false,
            CredentialsMode::SameOrigin,
            port4,
        )
        .unwrap();
        assert_eq!(f.hosts.shared_worker_count(), 3);
        // Separate StoragePartition -> separate worker.
        f.connect(
            &p2,
            r_p2,
            root_p2,
            l_p2,
            5,
            "https://a.test/sw.js",
            "n",
            false,
            CredentialsMode::SameOrigin,
            port5,
        )
        .unwrap();
        assert_eq!(f.hosts.shared_worker_count(), 4);
        // `data:` URLs are never deduplicated even from the exact same document.
        f.connect(
            &p1,
            r1,
            root1,
            l1,
            6,
            "data:text/javascript,1",
            "d",
            false,
            CredentialsMode::SameOrigin,
            port6,
        )
        .unwrap();
        f.connect(
            &p1,
            r1,
            root1,
            l1,
            7,
            "data:text/javascript,1",
            "d",
            false,
            CredentialsMode::SameOrigin,
            port7,
        )
        .unwrap();
        assert_eq!(f.hosts.shared_worker_count(), 6);

        p1.close();
        p2.close();
    }

    #[test]
    fn options_mismatch_and_invalid_urls_reject_client_and_drop_port() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        let (port1, _) = f.export_port(&p, r1, 1);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            "https://a.test/sw.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();

        // Different credentials or module flag must emit SharedWorkerError and PortClosed on staying peer.
        for (idx, (module, creds)) in [
            (false, CredentialsMode::Omit),
            (false, CredentialsMode::Include),
            (true, CredentialsMode::SameOrigin),
        ]
        .into_iter()
        .enumerate()
        {
            let b = (idx + 2) as u8;
            let (leaving, staying) = f.export_port(&p, r1, b);
            let cid = u64::from(b);
            f.connect(
                &p,
                r1,
                root1,
                l1,
                cid,
                "https://a.test/sw.js",
                "",
                module,
                creds,
                leaving,
            )
            .unwrap();
            let msgs = f.drain_messages(r1);
            assert!(msgs.iter().any(
                |m| matches!(m, RendererMsg::SharedWorkerError { client_id } if *client_id == cid)
            ));
            assert!(
                msgs.iter()
                    .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == staying))
            );
        }
        assert_eq!(f.hosts.shared_worker_count(), 1);

        // Cross-origin, unsupported schemes, and fresh module workers fail asynchronously without bad message.
        for (idx, (url, module)) in [
            ("https://b.test/sw.js", false),
            ("about:blank", false),
            ("javascript:1", false),
            ("ftp://a.test/sw.js", false),
            ("https://a.test/fresh-mod.js", true),
        ]
        .into_iter()
        .enumerate()
        {
            let b = (idx + 10) as u8;
            let (leaving, staying) = f.export_port(&p, r1, b);
            let cid = u64::from(b);
            f.connect(
                &p,
                r1,
                root1,
                l1,
                cid,
                url,
                "",
                module,
                CredentialsMode::SameOrigin,
                leaving,
            )
            .unwrap();
            let msgs = f.drain_messages(r1);
            assert!(msgs.iter().any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id } if *client_id == cid)), "{url}");
            assert!(
                msgs.iter()
                    .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == staying)),
                "{url}"
            );
        }
        assert_eq!(f.hosts.shared_worker_count(), 1);

        // Unknown loader and unexported/already-claimed port are bad messages.
        let (port_ok, _) = f.export_port(&p, r1, 30);
        assert_eq!(
            f.connect(
                &p,
                r1,
                root1,
                999,
                30,
                "https://a.test/sw.js",
                "",
                false,
                CredentialsMode::SameOrigin,
                port_ok
            ),
            Err(BadMessageReason::UnknownLoader)
        );
        assert_eq!(
            f.connect(
                &p,
                r1,
                root1,
                l1,
                31,
                "https://a.test/sw.js",
                "",
                false,
                CredentialsMode::SameOrigin,
                port1
            ),
            Err(BadMessageReason::InvalidPortMessage)
        );

        p.close();
    }

    #[test]
    fn ports_wait_until_started_and_script_failed_rejects_all_pending() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        let (r2, root2, l2) = f.add_client(&p, "https://a.test/");
        let (port1, _) = f.export_port(&p, r1, 1);
        let (port2, _) = f.export_port(&p, r2, 2);

        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            "https://a.test/sw.js",
            "ok",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();
        let token = f.only_worker_token();
        f.hosts.on_shared_worker_script_fetched(
            token,
            js_response("https://a.test/sw.js", "onconnect = () => {};", None),
        );
        // Second client connects while Starting.
        f.connect(
            &p,
            r2,
            root2,
            l2,
            2,
            "https://a.test/sw.js",
            "ok",
            false,
            CredentialsMode::SameOrigin,
            port2,
        )
        .unwrap();
        let worker_r = f.hosts.shared_worker_renderer_for_testing(token).unwrap();
        let before_start = f.drain_messages(worker_r);
        assert!(
            before_start
                .iter()
                .any(|m| matches!(m, RendererMsg::CreateSharedWorker(_)))
        );
        assert!(
            !before_start
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerConnect { .. }))
        );

        f.hosts.handle_process_message(
            worker_r,
            &RendererHostMsg::SharedWorkerStarted { worker: token },
        );
        let after_start = f.drain_messages(worker_r);
        let connected: Vec<PortId> = after_start
            .iter()
            .filter_map(|m| match m {
                RendererMsg::SharedWorkerConnect { worker, port } if *worker == token => {
                    Some(*port)
                }
                _ => None,
            })
            .collect();
        assert_eq!(connected, [port1, port2]);

        // Closing client port peer alone does NOT remove document ownership.
        assert!(p.ports().route(|r| r.close(r1, PortId([101; 16]))));
        assert!(p.ports().route(|r| r.close(r2, PortId([102; 16]))));
        assert_eq!(f.hosts.shared_worker_count(), 1);

        // Removing first owner keeps worker alive; removing second terminates immediately.
        f.hosts.shared_worker_document_gone(r1, l1);
        assert_eq!(f.hosts.shared_worker_count(), 1);
        f.hosts.shared_worker_document_gone(r2, l2);
        assert_eq!(f.hosts.shared_worker_count(), 0);
        assert_eq!(f.hosts.shared_worker_process_count(), 0);

        // Parse error (`SharedWorkerScriptFailed`) notifies all waiting clients.
        let (p3, s3) = f.export_port(&p, r1, 3);
        let (p4, s4) = f.export_port(&p, r2, 4);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            10,
            "https://a.test/bad.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p3,
        )
        .unwrap();
        f.connect(
            &p,
            r2,
            root2,
            l2,
            11,
            "https://a.test/bad.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p4,
        )
        .unwrap();
        let bad_token = f.only_worker_token();
        f.hosts.on_shared_worker_script_fetched(
            bad_token,
            js_response("https://a.test/bad.js", "(((", None),
        );
        let bad_r = f
            .hosts
            .shared_worker_renderer_for_testing(bad_token)
            .unwrap();
        f.hosts.handle_process_message(
            bad_r,
            &RendererHostMsg::SharedWorkerScriptFailed { worker: bad_token },
        );
        assert_eq!(f.hosts.shared_worker_count(), 0);
        let m1 = f.drain_messages(r1);
        let m2 = f.drain_messages(r2);
        assert!(
            m1.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 10 }))
        );
        assert!(
            m1.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s3))
        );
        assert!(
            m2.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 11 }))
        );
        assert!(
            m2.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s4))
        );

        p.close();
    }

    #[test]
    fn pools_worker_process_and_sync_close_drops_port_without_error() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        let (p1, _) = f.export_port(&p, r1, 1);
        let (p2, s2) = f.export_port(&p, r1, 2);

        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            "https://a.test/one.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p1,
        )
        .unwrap();
        let t1 = f.only_worker_token();
        f.hosts
            .on_shared_worker_script_fetched(t1, js_response("https://a.test/one.js", "", None));
        let wr1 = f.hosts.shared_worker_renderer_for_testing(t1).unwrap();

        f.connect(
            &p,
            r1,
            root1,
            l1,
            2,
            "https://a.test/two.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p2,
        )
        .unwrap();
        let t2 = f
            .hosts
            .shared_worker_tokens_for_testing()
            .into_iter()
            .find(|&t| t != t1)
            .unwrap();
        f.hosts.on_shared_worker_script_fetched(
            t2,
            js_response("https://a.test/two.js", "close();", None),
        );
        let wr2 = f.hosts.shared_worker_renderer_for_testing(t2).unwrap();
        assert_eq!(
            wr1, wr2,
            "same (partition, storage_key, isolation) reuses worker-only host"
        );
        assert_eq!(f.hosts.shared_worker_process_count(), 1);

        // `SharedWorkerGone` while Starting closes port without firing SharedWorkerError.
        f.hosts
            .handle_process_message(wr2, &RendererHostMsg::SharedWorkerGone { worker: t2 });
        let msgs = f.drain_messages(r1);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s2))
        );
        assert!(
            !msgs
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 2 }))
        );
        assert_eq!(f.hosts.shared_worker_count(), 1);
        assert_eq!(f.hosts.shared_worker_process_count(), 1);

        p.close();
    }

    #[test]
    fn blob_url_ui_ordered_survives_io_revoke_until_ui_forget() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        let origin = url::Url::parse("https://a.test/").unwrap().origin();
        let blob_partition = BlobPartition::StorageKey(site::StorageKey::first_party(&origin));
        let blob_url = "blob:https://a.test/11111111-1111-1111-1111-111111111111";
        p.network()
            .register_blob_url(
                r1.0,
                None,
                blob_partition.clone(),
                blob_url,
                "text/javascript".to_owned(),
                b"onconnect = () => {};".to_vec().into(),
                net::policy_container::PolicyContainer::default(),
            )
            .unwrap();
        // Simulate IO-thread RevokeBlobUrl racing ahead before UI handles ConnectSharedWorker.
        p.network().revoke_blob_url(&blob_partition, blob_url);
        let (port1, _) = f.export_port(&p, r1, 1);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            blob_url,
            "early",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();
        let event = f.events.try_recv().unwrap();
        let ContentsEvent::SharedWorkerScriptFetched { worker, result } = event else {
            panic!("expected SharedWorkerScriptFetched, got {event:?}");
        };
        assert!(
            result.is_ok(),
            "UI-ordered blob load must succeed before forget_blob_url"
        );
        f.hosts.on_shared_worker_script_fetched(worker, *result);
        assert!(f.hosts.shared_worker_renderer_for_testing(worker).is_some());

        // After UI thread runs forget_blob_url, a new SharedWorker fails with FileNotFound.
        p.network().forget_blob_url(&blob_partition, blob_url);
        let (port2, _) = f.export_port(&p, r1, 2);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            2,
            blob_url,
            "after-forget",
            false,
            CredentialsMode::SameOrigin,
            port2,
        )
        .unwrap();
        let event = f.events.try_recv().unwrap();
        let ContentsEvent::SharedWorkerScriptFetched { result, .. } = event else {
            panic!("expected SharedWorkerScriptFetched");
        };
        assert!(result.is_err());

        p.close();
    }

    #[test]
    fn coep_mismatch_rejects_incompatible_worker_and_stricter_client() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r_lax, root_lax, l_lax) = f.add_client(&p, "https://a.test/");
        let (r_coep, root_coep, l_coep) = f.add_client_with(
            &p,
            "https://a.test/",
            "https://a.test/",
            Coep::RequireCorp,
            Some("https://a.test/"),
        );
        // Creator requires COEP, response lacks COEP -> fails the entire worker
        // (including a lax client that joined mid-fetch).
        let (p1, s1) = f.export_port(&p, r_coep, 1);
        let (p1_lax, s1_lax) = f.export_port(&p, r_lax, 11);
        f.connect(
            &p,
            r_coep,
            root_coep,
            l_coep,
            1,
            "https://a.test/nocoep.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p1,
        )
        .unwrap();
        f.connect(
            &p,
            r_lax,
            root_lax,
            l_lax,
            11,
            "https://a.test/nocoep.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p1_lax,
        )
        .unwrap();
        let t1 = f.only_worker_token();
        f.hosts
            .on_shared_worker_script_fetched(t1, js_response("https://a.test/nocoep.js", "", None));
        assert_eq!(f.hosts.shared_worker_count(), 0);
        let msgs = f.drain_messages(r_coep);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 1 }))
        );
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s1))
        );
        let lax_msgs = f.drain_messages(r_lax);
        assert!(
            lax_msgs
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 11 }))
        );
        assert!(
            lax_msgs
                .iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s1_lax))
        );

        // Lax creator succeeds, stricter client joining mid-fetch is rejected alone.
        let (p2, _) = f.export_port(&p, r_lax, 2);
        let (p3, s3) = f.export_port(&p, r_coep, 3);
        f.connect(
            &p,
            r_lax,
            root_lax,
            l_lax,
            2,
            "https://a.test/lax.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p2,
        )
        .unwrap();
        f.connect(
            &p,
            r_coep,
            root_coep,
            l_coep,
            3,
            "https://a.test/lax.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p3,
        )
        .unwrap();
        let t2 = f.only_worker_token();
        f.hosts
            .on_shared_worker_script_fetched(t2, js_response("https://a.test/lax.js", "", None));
        assert_eq!(f.hosts.shared_worker_count(), 1);
        let coep_msgs = f.drain_messages(r_coep);
        assert!(
            coep_msgs
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 3 }))
        );
        assert!(
            coep_msgs
                .iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s3))
        );
        assert!(f.drain_messages(r_lax).is_empty());

        p.close();
    }
}
