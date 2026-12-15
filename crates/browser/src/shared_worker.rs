//! Browser-side `SharedWorker` coordination (Chromium's `SharedWorkerServiceImpl`
//! and `SharedWorkerHost`): deduplicates classic and module shared workers by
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
    CredentialsMode, LoadResult, RequestDestination, RequestMode, ResourceRequest,
};
use protocol::renderer::{RendererMsg, Routed, SharedWorkerInit};
use protocol::request::Responder;
use protocol::viz::VizMsg;
use protocol::{LocalFrameToken, PortId, SharedWorkerToken, WorkerToken};
use renderer::{RendererFlags, RendererSender};

use crate::bad_message::BadMessageReason;
use crate::port_router::PortRouting;
use crate::render_process_host::{
    LoaderParams, RenderProcessHost, RendererId, RendererLauncher, is_blob_url, opaque_context,
    origin_lock, resolve_worker_embedder_policy, resolve_worker_referrer_policy,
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
    /// Client creation context secure-contextness (HTML `#dom-sharedworker`,
    /// Chromium's `SharedWorkerInstance::creation_context_type`): mismatching
    /// clients within the same `StorageKey` receive a plain `error` event.
    is_secure_context: bool,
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
/// browser-claimed `PortId` in [`PortRouting`], and what answers its
/// connection: `SharedWorkerConnected` or `SharedWorkerError`. Dropped
/// unanswered (its document went), it tells the renderer, which stops
/// waiting.
struct PendingClient {
    client: ClientEntry,
    port: PortId,
    answer: Responder<RendererSender>,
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
    /// What answers the connection, to the client's local root.
    pub(crate) answer: Responder<RendererSender>,
    pub(crate) url: String,
    pub(crate) name: String,
    pub(crate) module: bool,
    pub(crate) credentials: CredentialsMode,
    pub(crate) referrer: Option<String>,
    pub(crate) port: PortId,
    pub(crate) launch: WorkerProcessLaunch,
}

enum HostState {
    /// Browser is fetching the main script prior to choosing/spawning a
    /// worker-only renderer. Dropping `_load` cancels an in-flight network
    /// fetch if all waiting clients leave.
    FetchingScript {
        _load: Option<LoadHandle>,
        request_url: String,
        pending: Vec<PendingClient>,
        owner_params: Box<LoaderParams>,
        blob_maker: Option<net::policy_container::PolicyContainer>,
        launch: Box<WorkerProcessLaunch>,
        is_data_url: bool,
    },
    /// `CreateSharedWorker` has been sent to `renderer`, its request
    /// `request`; pending client ports remain claimed in [`PortRouting`]
    /// until `SharedWorkerStarted`.
    Starting {
        renderer: RendererId,
        request: u64,
        pending: Vec<PendingClient>,
    },
    /// The worker compiled and evaluated its classic or module script and
    /// accepts `connect` events immediately.
    Running {
        renderer: RendererId,
        clients: Vec<ClientEntry>,
    },
}

struct SharedWorkerHost {
    key: Option<SharedWorkerKey>,
    name: String,
    options: WorkerOptionsKey,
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
            answer,
            url,
            name,
            module,
            credentials,
            referrer,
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
        let waiting = PendingClient {
            client,
            port,
            answer,
        };
        let Ok(parsed_url) = url::Url::parse(&url) else {
            reject_client(&ports, waiting);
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
            reject_client(&ports, waiting);
            return Ok(());
        }

        let options = WorkerOptionsKey {
            module,
            credentials,
            is_secure_context: owner_params.policy_container.is_web_secure_context,
        };

        // Per HTML `#dom-sharedworker`, tuple-origin documents deduplicate by
        // constructor `(StoragePartitionId, StorageKey, url, name)` — including
        // `data:` URLs (whose *worker* global scope still gets a fresh opaque
        // origin, while same-StorageKey documents share the instance and
        // cross-origin or opaque creators never do).
        let share_key = owner_params.origin.is_tuple().then(|| SharedWorkerKey {
            partition: launch.partition.id(),
            storage_key: owner_params.storage_key.clone(),
            url: parsed_url.as_str().to_owned(),
            name: name.clone(),
        });

        // Per HTML's "check a global object's embedder policy" step 1, client
        // COEP does not block connecting to a `SharedWorker` (it lives in its
        // own unique agent cluster and isolated process when cross-origin
        // isolated).
        if let Some(key) = &share_key
            && let Some(&token) = self.by_key.get(key)
            && let Some(existing) = self.workers.get_mut(&token)
        {
            if existing.options != options {
                reject_client(&ports, waiting);
                return Ok(());
            }
            match &mut existing.state {
                HostState::FetchingScript { pending, .. } | HostState::Starting { pending, .. } => {
                    pending.push(waiting);
                    return Ok(());
                }
                HostState::Running { renderer, clients } => {
                    let worker_renderer = *renderer;
                    clients.push(client);
                    let to_renderer = pool.sender(worker_renderer);
                    deliver_connect(&ports, worker_renderer, to_renderer, token, waiting);
                    return Ok(());
                }
            }
        }

        let token = SharedWorkerToken(random_token());
        let mut resource_request =
            ResourceRequest::new(parsed_url.as_str(), RequestDestination::SharedWorker);
        resource_request.mode = RequestMode::SameOrigin;
        // Classic shared worker main scripts always fetch with `same-origin`
        // credentials regardless of `options.credentials` (which is still kept
        // in `options` for mismatch checks); module root scripts use
        // `options.credentials` per HTML's "fetch a module worker script graph".
        resource_request.credentials = if options.module {
            options.credentials
        } else {
            CredentialsMode::SameOrigin
        };
        resource_request.initiator = Some(origin_lock(&owner_params.origin));
        resource_request.referrer = owner_params.origin.is_tuple().then_some(referrer).flatten();
        let mut trusted = if owner_params.origin.is_tuple() {
            owner_params.trusted.clone()
        } else {
            opaque_context(&owner_params.trusted)
        };
        trusted.embedder_policy = owner_params.policy_container.embedder_policy;
        trusted.referrer_policy = owner_params.policy_container.referrer_policy;
        resource_request.trusted = Some(trusted);

        let is_blob = is_blob_url(parsed_url.as_str());
        let network = launch.partition.network().clone();
        // The script, taken whole, is charged to the renderer that asked
        // for the worker: the worker's renderer isn't started yet.
        let bodies = pool.bodies_budget(client.renderer);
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
            network.load_blob_url_ui_ordered_async(
                &resource_request,
                &creator_blob_partition,
                bodies.as_ref(),
                post_result,
            );
            None
        } else {
            let client_hints = net::ClientHintContext {
                top_level_origin: owner_params.top_level_origin.clone(),
                policy: net::ClientHintPolicy::Document(owner_params.permissions_policy.clone()),
            };
            Some(network.fetch_with_options(
                resource_request,
                net::LoadOptions {
                    upload_body: None,
                    client_hints,
                },
                bodies,
                post_result,
            ))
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
                ports,
                state: HostState::FetchingScript {
                    _load: load_handle,
                    request_url: parsed_url.into(),
                    pending: vec![waiting],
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
            request_url,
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

        let fail_all = |this: &mut Self, pending: Vec<PendingClient>| {
            if let Some(key) = &host.key {
                this.by_key.remove(key);
            }
            for waiting in pending {
                reject_client(&host.ports, waiting);
            }
        };

        let Ok(response) = &result else {
            fail_all(self, pending);
            return;
        };
        let embedder_policy = resolve_worker_embedder_policy(
            &response.head.url,
            &response.head.headers,
            owner_params.policy_container,
            blob_maker,
        );
        let referrer_policy = resolve_worker_referrer_policy(
            &response.head.url,
            &response.head.headers,
            owner_params.policy_container,
            blob_maker,
        );
        // Only HTTP(S) responses can override the module worker root's fetch
        // options referrer policy via a `Referrer-Policy` header; absent/invalid
        // headers leave it unset so static imports inherit `owner_referrer_policy`
        // while dynamic `import()` uses `referrer_policy`.
        let response_referrer_policy = url::Url::parse(&response.head.url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .and_then(|_| protocol::network::ReferrerPolicy::parse_header(&response.head.headers));
        let decoded = if host.options.module {
            renderer::decode_module_worker_script(&result)
        } else {
            renderer::decode_classic_worker_script(&result)
        };
        let Some((source, final_url)) = decoded else {
            fail_all(self, pending);
            return;
        };
        let is_blob = is_blob_url(&response.head.url);
        let blob_secure = !is_blob || blob_maker.is_none_or(|maker| maker.is_web_secure_context);
        let url_secure = is_blob
            || url::Url::parse(&response.head.url)
                .is_ok_and(|url| site::is_potentially_trustworthy_url(&url));
        let worker_is_secure_context =
            owner_params.policy_container.is_web_secure_context && blob_secure && url_secure;

        let opaque = is_data_url || !owner_params.origin.is_tuple();
        let (worker_origin, worker_storage_key, worker_isolation, cross_origin_isolated) = if opaque
        {
            let origin = url::Origin::new_opaque();
            let storage_key = site::StorageKey::first_party(&origin);
            (origin, storage_key, None, false)
        } else {
            // A SharedWorker's cross-origin isolation depends solely on its own
            // embedder policy in a secure context (not its creator's COOP).
            let coi = worker_is_secure_context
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
                fail_all(self, pending);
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
        worker_trusted.referrer_policy = referrer_policy;
        let worker_params = LoaderParams {
            permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                None,
                &[],
                Vec::new(),
                worker_origin.clone(),
            )),
            top_level_origin: worker_origin.is_tuple().then(|| worker_origin.clone()),
            origin: worker_origin.clone(),
            storage_key: worker_storage_key,
            trusted: worker_trusted,
            policy_container: net::policy_container::PolicyContainer {
                embedder_policy,
                referrer_policy,
                is_web_secure_context: worker_is_secure_context,
                ..owner_params.policy_container
            },
            isolation: worker_isolation,
        };
        let outside_origin = owner_params.origin;
        // Register standalone loader before `CreateSharedWorker` so early
        // subresource fetches or nested workers on the IO thread never race.
        pool.register_shared_worker(
            renderer,
            token,
            worker_params,
            outside_origin.clone(),
            opaque,
        );
        let sent = pool.send_process_request(renderer, |browser_request_id| {
            RendererMsg::CreateSharedWorker(Box::new(SharedWorkerInit {
                worker: token,
                browser_request_id,
                request_url,
                url: final_url.into(),
                name: host.name.clone(),
                origin: origin_lock(&worker_origin),
                owner_origin: origin_lock(&outside_origin),
                opaque,
                module: host.options.module,
                credentials: host.options.credentials,
                source,
                cross_origin_isolated,
                is_secure_context: worker_is_secure_context,
                referrer_policy,
                owner_referrer_policy: owner_params.policy_container.referrer_policy,
                response_referrer_policy,
            }))
        });
        // Not sent (the renderer gone, or the channel refused the script):
        // its clients are told it failed, as if the script had, at once
        // (0 is no request's number: the counts start at 1).
        let request = match sent {
            Ok(request) => request,
            Err(error) => {
                tracing::warn!(?error, "a shared worker's start was not sent");
                0
            }
        };
        self.workers.insert(
            token,
            SharedWorkerHost {
                key: host.key,
                name: host.name,
                options: host.options,
                ports: host.ports,
                state: HostState::Starting {
                    renderer,
                    request,
                    pending,
                },
            },
        );
        if sent.is_err() {
            self.on_script_failed(pool, renderer, token);
        }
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
                ..
            } if *hosted == renderer => std::mem::take(pending),
            _ => return,
        };
        let to_renderer = pool.sender(renderer);
        let mut clients = Vec::with_capacity(pending.len());
        for waiting in pending {
            clients.push(waiting.client);
            deliver_connect(&host.ports, renderer, to_renderer.clone(), token, waiting);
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
                reject_client(&host.ports, waiting);
            }
        }
        self.release_worker_ref(pool, renderer);
    }

    /// `renderer` won't answer its request `request`: a worker's start
    /// (`CreateSharedWorker`) fails as if its script had
    /// ([`Self::on_script_failed`]). A failure of another request, or of a
    /// worker started since, is nothing.
    pub(crate) fn request_failed(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        renderer: RendererId,
        request: u64,
    ) {
        let starting = self.workers.iter().find_map(|(&token, host)| {
            matches!(
                host.state,
                HostState::Starting {
                    renderer: hosted,
                    request: asked,
                    ..
                } if hosted == renderer && asked == request
            )
            .then_some(token)
        });
        if let Some(token) = starting {
            self.on_script_failed(pool, renderer, token);
        }
    }

    /// Handles `RendererHostMsg::SharedWorkerGone` (`self.close()` inside the
    /// worker): removes the worker from deduplication, drops any still-pending
    /// ports without firing `error` (their clients are told they connected:
    /// a worker that ran and closed itself didn't fail to start, as in
    /// Chromium, WebKit and Firefox), and releases the worker ref count.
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
                waiting
                    .answer
                    .respond(|client_id| RendererMsg::SharedWorkerConnected { client_id });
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
        // The renderer replaced the document before the browser hears it
        // went: a connection of it waiting is told it failed, which ends
        // the renderer's waiting (its object went with the document).
        self.remove_clients_matching(pool, Tell::Failed, |client| {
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
        // The renderer forgets the connections of a local root as it goes.
        self.remove_clients_matching(pool, Tell::Nothing, |client| {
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
                        reject_client(&host.ports, waiting);
                    }
                }
            }
        }
        self.remove_clients_matching(pool, Tell::Nothing, |client| client.renderer == renderer);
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
                        // The browser goes, and the renderers with it.
                        waiting.answer.forget();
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
        tell: Tell,
        matches_gone: impl Fn(&ClientEntry) -> bool,
    ) {
        let mut empty = Vec::new();
        for (&token, host) in &mut self.workers {
            let now_empty = match &mut host.state {
                HostState::FetchingScript { pending, .. } | HostState::Starting { pending, .. } => {
                    let (gone, staying) = std::mem::take(pending)
                        .into_iter()
                        .partition::<Vec<_>, _>(|entry| matches_gone(&entry.client));
                    *pending = staying;
                    let mut dropped_ports = Vec::with_capacity(gone.len());
                    for entry in gone {
                        dropped_ports.push(entry.port);
                        match tell {
                            // Dropped unanswered, as no answer will come.
                            Tell::Failed => drop(entry.answer),
                            Tell::Nothing => entry.answer.forget(),
                        }
                    }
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

/// What the renderer is told of connections whose client went.
#[derive(Clone, Copy)]
enum Tell {
    /// That they failed: it still waits for them.
    Failed,
    /// Nothing: it forgets them itself.
    Nothing,
}

fn reject_client(ports: &PortRouting, waiting: PendingClient) {
    let _ = ports.route(|router| router.dropped(&[waiting.port]));
    waiting
        .answer
        .respond(|client_id| RendererMsg::SharedWorkerError { client_id });
}

/// Gives the worker client `waiting`'s port, and tells the client it is
/// connected (its port closed, if the worker's renderer has gone: as one
/// that closed itself, no `error`).
fn deliver_connect(
    ports: &PortRouting,
    worker_renderer: RendererId,
    to_renderer: Option<RendererSender>,
    token: SharedWorkerToken,
    waiting: PendingClient,
) {
    let PendingClient { port, answer, .. } = waiting;
    deliver_port(ports, worker_renderer, to_renderer, token, port);
    answer.respond(|client_id| RendererMsg::SharedWorkerConnected { client_id });
}

fn deliver_port(
    ports: &PortRouting,
    worker_renderer: RendererId,
    to_renderer: Option<RendererSender>,
    token: SharedWorkerToken,
    port: PortId,
) {
    if let Some(to_renderer) = to_renderer {
        let _ = ports.deliver_and_arrive(worker_renderer, &[port], || {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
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
    use protocol::request::{RequestFailure, RequestOwner};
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
            self.add_client_with_secure(partition, origin, top_origin, coep, isolation, true)
        }

        fn add_client_with_secure(
            &mut self,
            partition: &StoragePartition,
            origin: &str,
            top_origin: &str,
            coep: Coep,
            isolation: Option<&str>,
            is_web_secure_context: bool,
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
                    permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                        None,
                        &[],
                        Vec::new(),
                        parsed.clone(),
                    )),
                    top_level_origin: top.is_tuple().then(|| top.clone()),
                    origin: parsed,
                    storage_key,
                    trusted: TrustedParams::default(),
                    policy_container: net::policy_container::PolicyContainer {
                        opener_policy:
                            net::cross_origin_opener_policy::CrossOriginOpenerPolicy::UnsafeNone,
                        embedder_policy: coep,
                        referrer_policy: protocol::network::ReferrerPolicy::Default,
                        is_web_secure_context,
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
            let answer = protocol::request::Responder::new(
                self.hosts.host_by_id(renderer).unwrap().sender(),
                client_id,
                protocol::request::RequestRoute {
                    local_root: Some(local_root),
                    worker: None,
                },
            );
            self.hosts.connect_shared_worker(ConnectRequest {
                client: ClientEntry {
                    renderer,
                    local_root,
                    loader,
                    client_id,
                },
                answer,
                url: url.to_owned(),
                name: name.to_owned(),
                module,
                credentials,
                referrer: None,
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

        fn worker_tokens(&self) -> Vec<SharedWorkerToken> {
            self.hosts.shared_worker_tokens_for_testing()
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
                effective_referrer: None,
                permanent_redirect_url: None,
            },
            encoded_body_length: body.len() as u64,
            body: body.as_bytes().to_vec().into(),
        })
    }

    #[test]
    fn deduplicates_by_partition_storage_key_url_name_including_data_urls() {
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
        // `data:` URLs deduplicate by constructor `(partition, StorageKey, url, name)`
        // per HTML `#dom-sharedworker`: same-StorageKey documents share one instance
        // (while its internal global origin stays opaque), and cross-StorageKey
        // documents get separate instances.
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
        assert_eq!(f.hosts.shared_worker_count(), 5);
        let (port8, _) = f.export_port(&p1, r_third, 8);
        f.connect(
            &p1,
            r_third,
            root_third,
            l_third,
            8,
            "data:text/javascript,1",
            "d",
            false,
            CredentialsMode::SameOrigin,
            port8,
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

        // Cross-origin and unsupported schemes fail asynchronously without bad message.
        for (idx, (url, module)) in [
            ("https://b.test/sw.js", false),
            ("about:blank", false),
            ("javascript:1", false),
            ("ftp://a.test/sw.js", false),
            ("https://b.test/mod.js", true),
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
        // Each client is told it connected, at its local root.
        for (renderer, root, client) in [(r1, root1, 1), (r2, root2, 2)] {
            let sent = f
                .hosts
                .host_by_id(renderer)
                .unwrap()
                .drain_detached_messages_for_testing();
            assert!(
                sent.iter().any(|(to, m)| *to == Some(root)
                    && matches!(m, RendererMsg::SharedWorkerConnected { client_id } if *client_id == client)),
                "{sent:?}"
            );
        }
        // One that joins it running is told at once.
        let (port5, _) = f.export_port(&p, r1, 5);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            5,
            "https://a.test/sw.js",
            "ok",
            false,
            CredentialsMode::SameOrigin,
            port5,
        )
        .unwrap();
        assert!(
            f.drain_messages(worker_r).iter().any(
                |m| matches!(m, RendererMsg::SharedWorkerConnect { port, .. } if *port == port5)
            )
        );
        assert!(
            f.drain_messages(r1)
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerConnected { client_id: 5 }))
        );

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

    /// A worker's start its renderer fails (`CreateSharedWorker` let go
    /// unanswered: its thread didn't start) fails as one whose script
    /// did: every client waiting on it hears the error. Its renderer's
    /// failure of another number, or another renderer's of its number,
    /// is nothing; and once it failed, so is the same failure again.
    #[test]
    fn a_start_the_renderer_fails_fails_the_worker() {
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
        let worker_r = f.hosts.shared_worker_renderer_for_testing(token).unwrap();
        let request = f
            .drain_messages(worker_r)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(init.browser_request_id),
                _ => None,
            })
            .expect("the worker is started");
        let failed = |request| RendererHostMsg::RequestFailed {
            id: request,
            owner: RequestOwner::Ui,
            reason: RequestFailure::Dropped,
        };
        f.hosts
            .handle_process_message(worker_r, &failed(request + 1));
        f.hosts.handle_process_message(r1, &failed(request));
        assert_eq!(f.hosts.shared_worker_count(), 1);
        assert!(
            !f.drain_messages(r1)
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { .. }))
        );

        f.hosts.handle_process_message(worker_r, &failed(request));
        assert_eq!(f.hosts.shared_worker_count(), 0);
        assert!(
            f.drain_messages(r1)
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 1 }))
        );
        f.hosts.handle_process_message(worker_r, &failed(request));
        assert!(f.drain_messages(r1).is_empty());
        p.close();

        // Two workers starting in two renderers by the same number (each
        // renderer counts its own): the failure is of the one in the
        // renderer that failed it, not of the one the map holds first.
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let mut started = Vec::new();
        for (client_id, site) in [(1, "https://a.test"), (2, "https://b.test")] {
            let (client, root, loader) = f.add_client(&p, &format!("{site}/"));
            let (port, _) = f.export_port(&p, client, client_id);
            let url = format!("{site}/sw.js");
            f.connect(
                &p,
                client,
                root,
                loader,
                u64::from(client_id),
                &url,
                "ok",
                false,
                CredentialsMode::SameOrigin,
                port,
            )
            .unwrap();
            let token = f
                .hosts
                .shared_worker_tokens_for_testing()
                .into_iter()
                .find(|token| !started.iter().any(|(had, _, _)| had == token))
                .unwrap();
            f.hosts
                .on_shared_worker_script_fetched(token, js_response(&url, "", None));
            let renderer = f.hosts.shared_worker_renderer_for_testing(token).unwrap();
            let request = f
                .drain_messages(renderer)
                .into_iter()
                .find_map(|m| match m {
                    RendererMsg::CreateSharedWorker(init) => Some(init.browser_request_id),
                    _ => None,
                })
                .expect("the worker is started");
            started.push((token, renderer, request));
        }
        let [(_, a, a_request), (_, b, b_request)] = started[..] else {
            unreachable!()
        };
        assert_ne!(a, b);
        assert_eq!(a_request, b_request);
        let held = f.hosts.shared_worker_tokens_for_testing();
        let (first, second) = (held[0], held[1]);
        let second_renderer = f.hosts.shared_worker_renderer_for_testing(second).unwrap();
        f.hosts
            .handle_process_message(second_renderer, &failed(a_request));
        assert_eq!(f.hosts.shared_worker_tokens_for_testing(), [first]);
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

        // `SharedWorkerGone` while Starting closes port without firing
        // SharedWorkerError: the client is told it connected.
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
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerConnected { client_id: 2 }))
        );
        assert_eq!(f.hosts.shared_worker_count(), 1);
        assert_eq!(f.hosts.shared_worker_process_count(), 1);

        p.close();
    }

    /// A connection waiting for its worker whose document went is told it
    /// failed (the renderer still waits for it); one whose local root went
    /// is told nothing (the renderer forgets those as the root goes).
    #[test]
    fn a_waiting_connection_whose_client_went_ends_as_the_renderer_waits() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        let (r2, root2, l2) = f.add_client(&p, "https://a.test/");
        let (port1, _) = f.export_port(&p, r1, 1);
        let (port2, _) = f.export_port(&p, r2, 2);
        for (renderer, root, loader, client, port) in
            [(r1, root1, l1, 1, port1), (r2, root2, l2, 2, port2)]
        {
            f.connect(
                &p,
                renderer,
                root,
                loader,
                client,
                "https://a.test/sw.js",
                "",
                false,
                CredentialsMode::SameOrigin,
                port,
            )
            .unwrap();
        }

        f.hosts.shared_worker_document_gone(r1, l1);
        let sent = f
            .hosts
            .host_by_id(r1)
            .unwrap()
            .drain_detached_messages_for_testing();
        assert!(
            sent.iter().any(|(to, m)| *to == Some(root1)
                && matches!(
                    m,
                    RendererMsg::RequestFailed {
                        id: 1,
                        worker: None,
                        reason: protocol::request::RequestFailure::Dropped,
                    }
                )),
            "{sent:?}"
        );

        let site = std::rc::Rc::clone(&f._sites[1]);
        let host = f
            .hosts
            .release_local_root(&site, root2)
            .expect("its only local root");
        let sent = host.drain_detached_messages_for_testing();
        assert!(
            !sent.iter().any(|(_, m)| matches!(
                m,
                RendererMsg::RequestFailed { .. }
                    | RendererMsg::SharedWorkerError { .. }
                    | RendererMsg::SharedWorkerConnected { .. }
            )),
            "{sent:?}"
        );
        assert_eq!(f.hosts.shared_worker_count(), 0);
        p.close();
    }

    /// A worker's script, taken whole before the worker's renderer starts,
    /// is charged to the renderer of the client that asked for the worker.
    #[test]
    fn a_workers_script_is_charged_to_the_client_that_asked() {
        use net::test_server::{Route, TestServer};
        let server = TestServer::start(HashMap::from([(
            "/sw.js".to_owned(),
            Route::ok("text/javascript", vec![b' '; 100]),
        )]))
        .unwrap();
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, &server.url("/"));
        let (port1, _) = f.export_port(&p, r1, 1);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            &server.url("/sw.js"),
            "charged",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched { worker, result } = event else {
            panic!("expected SharedWorkerScriptFetched, got {event:?}");
        };
        assert!(result.is_ok(), "{result:?}");
        let bodies = &f.hosts.host_by_id(r1).unwrap().budget().bodies;
        assert_eq!(bodies.peak(), 100);
        // The worker's renderer has budgets of its own, read as each is.
        f.hosts.on_shared_worker_script_fetched(worker, *result);
        let started = f.hosts.shared_worker_renderer_for_testing(worker).unwrap();
        let read: Vec<RendererId> = f
            .hosts
            .renderer_budgets()
            .into_iter()
            .map(|reading| reading.renderer)
            .collect();
        assert_eq!(read, [r1, started]);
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
    fn coep_allows_cross_policy_clients_and_isolates_by_own_coep() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        // Plain non-COOP/non-COEP secure client vs COEP require-corp isolated client.
        let (r_lax, root_lax, l_lax) = f.add_client(&p, "https://a.test/");
        let (r_coep, root_coep, l_coep) = f.add_client_with(
            &p,
            "https://a.test/",
            "https://a.test/",
            Coep::RequireCorp,
            Some("https://a.test/"),
        );

        // COEP client connecting to an `unsafe-none` SharedWorker MUST succeed
        // (HTML "check a global object's embedder policy" only applies to
        // DedicatedWorkerGlobalScope) and deduplicate with a lax client.
        let (p1, _) = f.export_port(&p, r_coep, 1);
        let (p1_lax, _) = f.export_port(&p, r_lax, 11);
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
        assert_eq!(f.hosts.shared_worker_count(), 1);
        assert!(f.drain_messages(r_coep).is_empty());
        assert!(f.drain_messages(r_lax).is_empty());
        let w_nocoep = f.hosts.shared_worker_renderer_for_testing(t1).unwrap();
        let init1 = f
            .drain_messages(w_nocoep)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for nocoep.js");
        assert!(!init1.cross_origin_isolated);

        // A late COEP client joining a Starting or Running `unsafe-none` worker also succeeds.
        let (p_late_start, _) = f.export_port(&p, r_coep, 12);
        f.connect(
            &p,
            r_coep,
            root_coep,
            l_coep,
            12,
            "https://a.test/nocoep.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p_late_start,
        )
        .unwrap();
        assert!(f.drain_messages(r_coep).is_empty());
        f.hosts.handle_process_message(
            w_nocoep,
            &protocol::renderer::RendererHostMsg::SharedWorkerStarted { worker: t1 },
        );
        let (p_late_run, _) = f.export_port(&p, r_coep, 13);
        f.connect(
            &p,
            r_coep,
            root_coep,
            l_coep,
            13,
            "https://a.test/nocoep.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p_late_run,
        )
        .unwrap();
        assert!(!f.drain_messages(r_coep).iter().any(|m| matches!(
            m,
            RendererMsg::SharedWorkerError { .. } | RendererMsg::PortClosed { .. }
        )));
        assert!(f.drain_messages(w_nocoep).iter().any(|m| matches!(
            m,
            RendererMsg::SharedWorkerConnect { worker, port } if *worker == t1 && *port == p_late_run
        )));

        // Plain non-COOP client opening a `COEP: require-corp` SharedWorker in a
        // secure context gets `cross_origin_isolated == true` and a SEPARATE
        // worker-only process from `w_nocoep`!
        let (p2, _) = f.export_port(&p, r_lax, 2);
        f.connect(
            &p,
            r_lax,
            root_lax,
            l_lax,
            2,
            "https://a.test/coep.js",
            "",
            false,
            CredentialsMode::SameOrigin,
            p2,
        )
        .unwrap();
        let t2 = f.worker_tokens().into_iter().find(|t| *t != t1).unwrap();
        f.hosts.on_shared_worker_script_fetched(
            t2,
            js_response("https://a.test/coep.js", "", Some("require-corp")),
        );
        let w_coep = f.hosts.shared_worker_renderer_for_testing(t2).unwrap();
        assert_ne!(
            w_coep, w_nocoep,
            "cross-origin isolated SharedWorker must not share a process with unsafe-none worker"
        );
        let init2 = f
            .drain_messages(w_coep)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for coep.js");
        assert!(init2.cross_origin_isolated);

        // `data:` SharedWorker from a COEP creator remains opaque and NOT cross-origin isolated.
        let (p3, _) = f.export_port(&p, r_coep, 3);
        let data_url = "data:text/javascript,export default 1;";
        f.connect(
            &p,
            r_coep,
            root_coep,
            l_coep,
            3,
            data_url,
            "",
            true,
            CredentialsMode::Include,
            p3,
        )
        .unwrap();
        let t3 = f
            .worker_tokens()
            .into_iter()
            .find(|t| *t != t1 && *t != t2)
            .unwrap();
        f.hosts
            .on_shared_worker_script_fetched(t3, js_response(data_url, "export default 1;", None));
        let w_data = f.hosts.shared_worker_renderer_for_testing(t3).unwrap();
        let init3 = f
            .drain_messages(w_data)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for data: module");
        assert!(init3.opaque);
        assert!(!init3.cross_origin_isolated);
        assert!(init3.module);
        assert_eq!(init3.credentials, CredentialsMode::Include);
        assert_eq!(init3.origin, "null");
        assert_eq!(init3.owner_origin, "https://a.test");
        assert_eq!(init3.request_url, data_url);

        p.close();
    }

    #[test]
    fn module_worker_preserves_request_url_and_rejects_non_js_mime_on_data() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");

        // Redirected module root retains request_url != final url.
        let (p1, _) = f.export_port(&p, r1, 1);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            "https://a.test/entry.mjs",
            "m",
            true,
            CredentialsMode::Omit,
            p1,
        )
        .unwrap();
        let t1 = f.only_worker_token();
        f.hosts.on_shared_worker_script_fetched(
            t1,
            js_response("https://a.test/final.mjs", "export const x = 1;", None),
        );
        let w1 = f.hosts.shared_worker_renderer_for_testing(t1).unwrap();
        let init = f
            .drain_messages(w1)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for module");
        assert!(init.module);
        assert_eq!(init.credentials, CredentialsMode::Omit);
        assert_eq!(init.request_url, "https://a.test/entry.mjs");
        assert_eq!(init.url, "https://a.test/final.mjs");

        // Module data: URL with non-JS MIME type is rejected (unlike classic data:).
        let (p2, s2) = f.export_port(&p, r1, 2);
        let bad_data = "data:text/plain,export const y = 2;";
        f.connect(
            &p,
            r1,
            root1,
            l1,
            2,
            bad_data,
            "",
            true,
            CredentialsMode::SameOrigin,
            p2,
        )
        .unwrap();
        let t2 = f.worker_tokens().into_iter().find(|t| *t != t1).unwrap();
        let mut bad_resp = js_response(bad_data, "export const y = 2;", None).unwrap();
        bad_resp.head.mime_type = "text/plain".to_owned();
        f.hosts.on_shared_worker_script_fetched(t2, Ok(bad_resp));
        let msgs = f.drain_messages(r1);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 2 }))
        );
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s2))
        );

        p.close();
    }

    #[test]
    fn shared_worker_rejects_mismatched_secure_context_and_propagates_flag() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        // Same StorageKey (`https://a.test` top-level), differing only in
        // `is_web_secure_context` (e.g. an intermediate `http:` ancestor inside
        // an `https://a.test -> http://b.test -> https://a.test` chain vs a
        // direct `https://a.test` frame).
        let (r_sec, root_sec, l_sec) = f.add_client_with_secure(
            &p,
            "https://a.test/",
            "https://a.test/",
            Coep::UnsafeNone,
            None,
            true,
        );
        let (r_insec, root_insec, l_insec) = f.add_client_with_secure(
            &p,
            "https://a.test/",
            "https://a.test/",
            Coep::UnsafeNone,
            None,
            false,
        );

        // 1. Secure client creates the worker -> `init.is_secure_context == true`.
        let (p1, _) = f.export_port(&p, r_sec, 1);
        f.connect(
            &p,
            r_sec,
            root_sec,
            l_sec,
            1,
            "https://a.test/w.js",
            "shared",
            false,
            CredentialsMode::SameOrigin,
            p1,
        )
        .unwrap();
        let t1 = f.only_worker_token();
        f.hosts.on_shared_worker_script_fetched(
            t1,
            js_response("https://a.test/w.js", "onconnect = () => {};", None),
        );
        let w1 = f.hosts.shared_worker_renderer_for_testing(t1).unwrap();
        let init1 = f
            .drain_messages(w1)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for secure client");
        assert!(init1.is_secure_context);

        // 2. Insecure client with identical StorageKey/url/name/options gets error.
        let (p2, s2) = f.export_port(&p, r_insec, 2);
        f.connect(
            &p,
            r_insec,
            root_insec,
            l_insec,
            2,
            "https://a.test/w.js",
            "shared",
            false,
            CredentialsMode::SameOrigin,
            p2,
        )
        .unwrap();
        let msgs = f.drain_messages(r_insec);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 2 })),
            "expected SharedWorkerError on secure-context mismatch: {msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s2))
        );

        // 3. Reverse: insecure client first -> `init.is_secure_context == false`,
        //    secure client second -> rejected with SharedWorkerError.
        let (p3, _) = f.export_port(&p, r_insec, 3);
        f.connect(
            &p,
            r_insec,
            root_insec,
            l_insec,
            3,
            "https://a.test/w2.js",
            "rev",
            false,
            CredentialsMode::SameOrigin,
            p3,
        )
        .unwrap();
        let t2 = f.worker_tokens().into_iter().find(|t| *t != t1).unwrap();
        f.hosts.on_shared_worker_script_fetched(
            t2,
            js_response("https://a.test/w2.js", "onconnect = () => {};", None),
        );
        let w2 = f.hosts.shared_worker_renderer_for_testing(t2).unwrap();
        let init2 = f
            .drain_messages(w2)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for insecure client");
        assert!(!init2.is_secure_context);

        let (p4, s4) = f.export_port(&p, r_sec, 4);
        f.connect(
            &p,
            r_sec,
            root_sec,
            l_sec,
            4,
            "https://a.test/w2.js",
            "rev",
            false,
            CredentialsMode::SameOrigin,
            p4,
        )
        .unwrap();
        let msgs_sec = f.drain_messages(r_sec);
        assert!(
            msgs_sec
                .iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 4 })),
            "expected SharedWorkerError when secure client joins insecure worker: {msgs_sec:?}"
        );
        assert!(
            msgs_sec
                .iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port } if *port == s4))
        );

        // 4. `blob:` URL created by an insecure policy container yields
        //    `is_secure_context == false` even when opened by a secure owner,
        //    while one created by a secure policy container stays `true`
        //    (including `blob:null/...` whose URL origin is opaque).
        let origin = url::Url::parse("https://a.test/").unwrap().origin();
        let blob_partition = BlobPartition::StorageKey(site::StorageKey::first_party(&origin));
        let insec_blob = "blob:https://a.test/22222222-2222-2222-2222-222222222222";
        p.network()
            .register_blob_url(
                r_sec.0,
                None,
                blob_partition.clone(),
                insec_blob,
                "text/javascript".to_owned(),
                b"onconnect = () => {};".to_vec().into(),
                net::policy_container::PolicyContainer {
                    is_web_secure_context: false,
                    ..Default::default()
                },
            )
            .unwrap();
        let (p5, _) = f.export_port(&p, r_sec, 5);
        f.connect(
            &p,
            r_sec,
            root_sec,
            l_sec,
            5,
            insec_blob,
            "b-insec",
            false,
            CredentialsMode::SameOrigin,
            p5,
        )
        .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched {
            worker: tb1,
            result: rb1,
        } = f.events.try_recv().unwrap()
        else {
            panic!("expected SharedWorkerScriptFetched for insecure blob");
        };
        f.hosts.on_shared_worker_script_fetched(tb1, *rb1);
        let wb1 = f.hosts.shared_worker_renderer_for_testing(tb1).unwrap();
        let init_b1 = f
            .drain_messages(wb1)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for insecure blob");
        assert!(!init_b1.is_secure_context);

        let sec_blob = "blob:https://a.test/33333333-3333-3333-3333-333333333333";
        p.network()
            .register_blob_url(
                r_sec.0,
                None,
                blob_partition,
                sec_blob,
                "text/javascript".to_owned(),
                b"onconnect = () => {};".to_vec().into(),
                net::policy_container::PolicyContainer {
                    is_web_secure_context: true,
                    ..Default::default()
                },
            )
            .unwrap();
        let (p6, _) = f.export_port(&p, r_sec, 6);
        f.connect(
            &p,
            r_sec,
            root_sec,
            l_sec,
            6,
            sec_blob,
            "b-sec",
            false,
            CredentialsMode::SameOrigin,
            p6,
        )
        .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched {
            worker: tb2,
            result: rb2,
        } = f.events.try_recv().unwrap()
        else {
            panic!("expected SharedWorkerScriptFetched for secure blob");
        };
        f.hosts.on_shared_worker_script_fetched(tb2, *rb2);
        let wb2 = f.hosts.shared_worker_renderer_for_testing(tb2).unwrap();
        let init_b2 = f
            .drain_messages(wb2)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for secure blob");
        assert!(init_b2.is_secure_context);

        p.close();
    }
}
