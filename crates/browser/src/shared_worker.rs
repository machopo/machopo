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

use net::{AtRedirects, BlobPartition, LoadHandle, UrlLoaderClient};
use protocol::content_security_policy::WireCspViolations;
use protocol::network::{
    CompletionStatus, CredentialsMode, LoadResult, NetError, NetErrorCode, RedirectInfo,
    RequestDestination, RequestMode, ResourceRequest, ResourceResponse, ResponseHead,
};
use protocol::renderer::{RendererMsg, Routed, SharedWorkerInit};
use protocol::request::Responder;
use protocol::viz::VizSender;
use protocol::{LocalFrameToken, PortId, SharedWorkerToken, WorkerToken};
use renderer::{RendererFlags, RendererSender};

use crate::bad_message::BadMessageReason;
use crate::port_router::PortRouting;
use crate::render_process_host::{
    LoaderParams, RedirectCsp, RenderProcessHost, RendererId, RendererLauncher, is_blob_url,
    opaque_context, origin_lock, resolve_worker_content_security_policies,
    resolve_worker_embedder_policy_full, resolve_worker_referrer_policy,
    strip_url_for_reporting_str, wire_violations,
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
    pub(crate) viz: VizSender,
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
    /// worker-only renderer. Dropping `_load` (all waiting clients left)
    /// leaves the load to run until its response, which, no worker taking
    /// it, is dropped with its body's pipe: that stops the load.
    FetchingScript {
        _load: LoadHandle,
        request_url: String,
        /// The client whose connection made the worker: the one its
        /// script is fetched for, which hears what the creator's policies
        /// find at its redirects.
        creator: ClientEntry,
        pending: Vec<PendingClient>,
        owner_params: Box<LoaderParams>,
        blob_maker: Option<Box<net::policy_container::PolicyContainer>>,
        launch: Box<WorkerProcessLaunch>,
        is_data_url: bool,
    },
    /// `CreateSharedWorker` has been sent to `renderer`, its request
    /// `request`; pending client ports remain claimed in [`PortRouting`]
    /// until `SharedWorkerStarted`.
    Starting {
        renderer: RendererId,
        request: u64,
        /// As `FetchingScript`'s: it hears what its policies find at the
        /// worker's static imports.
        creator: ClientEntry,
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
    /// Where the end of each worker's main script's load goes: the
    /// renderer its `CreateSharedWorker` went to, with the body's pipe,
    /// and that start's number. Kept apart from the worker, which may go
    /// first: the renderer collecting the body waits for its end.
    script_ends: HashMap<SharedWorkerToken, (RendererId, u64)>,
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
        match ports.claim_checked(client.renderer, &[port]) {
            crate::port_router::ClaimResult::Claimed => {}
            crate::port_router::ClaimResult::RendererGone => {
                answer.forget();
                return Ok(());
            }
            crate::port_router::ClaimResult::Bad => {
                return Err(BadMessageReason::InvalidPortMessage);
            }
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
        let Ok(mut resource_request) =
            ResourceRequest::try_new(parsed_url.as_str(), RequestDestination::SharedWorker)
        else {
            reject_client(&ports, waiting);
            return Ok(());
        };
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
        let mut trusted = if owner_params.origin.is_tuple() {
            owner_params.trusted.clone()
        } else {
            opaque_context(&owner_params.trusted)
        };
        trusted.embedder_policy = owner_params.policy_container.embedder_policy;
        trusted.referrer_policy = owner_params.policy_container.referrer_policy;
        trusted.referrer = owner_params
            .origin
            .is_tuple()
            .then_some(referrer)
            .flatten()
            .as_deref()
            .and_then(protocol::network::sanitize_referrer_url);
        resource_request.trusted = Some(trusted);
        if owner_params
            .policy_container
            .insecure_requests_policy
            .upgrades_insecure_requests()
        {
            resource_request.upgrade_if_insecure = true;
        }

        let is_blob = is_blob_url(parsed_url.as_str());
        let network = launch.partition.network().clone();
        let blob_maker = is_blob.then(|| network.blob_url_policy_container(parsed_url.as_str()));

        let script_client = SharedWorkerScriptClient {
            worker: token,
            on_event: launch.on_event.clone(),
            responded: false,
            ended: false,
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
            network.load_blob_url_ui_ordered(
                &resource_request,
                &creator_blob_partition,
                script_client,
            )
        } else {
            let client_hints = net::ClientHintContext {
                top_level_origin: owner_params.top_level_origin.clone(),
                policy: net::ClientHintPolicy::Document(owner_params.permissions_policy.clone()),
            };
            // Its redirects `net` follows, as a dedicated worker's, asked
            // of its creator's policies (`worker-src`): what they find told
            // to its creator.
            let redirect_check = RedirectCsp::new(
                Arc::clone(&owner_params.policy_container.content_security_policies),
                site::csp::RequestDestination::Worker,
                resource_request.url.as_str(),
            )
            .map(|csp| {
                let on_event = launch.on_event.clone();
                csp.check(move |violations| {
                    let cb = on_event.lock().unwrap_or_else(PoisonError::into_inner);
                    cb(
                        None,
                        ContentsEvent::SharedWorkerScriptViolations {
                            worker: token,
                            violations,
                        },
                    );
                })
            });
            network.load_with_options(
                resource_request,
                net::LoadOptions {
                    upload_body: None,
                    client_hints,
                    top_frame: None,
                    redirect_check,
                    external_redirects: None,
                    coep_reporting: None,
                    prohibits_mixed_security_contexts: owner_params
                        .policy_container
                        .prohibits_mixed_security_contexts,
                    insecure_requests_policy: owner_params
                        .policy_container
                        .insecure_requests_policy,
                    upgrade_insecure_navigations: Arc::from([]),
                    media_urls: None,
                },
                AtRedirects::Follow,
                script_client,
            )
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
                    creator: waiting.client,
                    pending: vec![waiting],
                    owner_params: Box::new(owner_params),
                    blob_maker: blob_maker.map(Box::new),
                    launch: Box::new(launch),
                    is_data_url,
                },
            },
        );
        Ok(())
    }

    /// Takes `token`'s main script's response (`result`, its body in
    /// `body_pipe` or whole), decides its policies from its head, chooses
    /// or launches a worker-only renderer, registers the worker's
    /// standalone loader, and sends `RendererMsg::CreateSharedWorker` with
    /// the response, which the worker's renderer checks and decodes (as
    /// Chromium's: the browser reads no body).
    pub(crate) fn on_script_fetched(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        token: SharedWorkerToken,
        result: LoadResult,
        body_pipe: Option<ipc::data_pipe::Consumer>,
    ) {
        let Some(host) = self.workers.remove(&token) else {
            return;
        };
        let HostState::FetchingScript {
            _load,
            request_url,
            creator,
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
        let embedder_policy_full = resolve_worker_embedder_policy_full(
            &response.head.url,
            &response.head.headers,
            &owner_params.policy_container,
            blob_maker.as_deref(),
        );
        let embedder_policy = embedder_policy_full.value;
        let referrer_policy = resolve_worker_referrer_policy(
            &response.head.url,
            &response.head.headers,
            &owner_params.policy_container,
            blob_maker.as_deref(),
        );
        // Its script's response with more policies than a worker carries
        // fails as a script that didn't load.
        let Ok(content_security_policies) = resolve_worker_content_security_policies(
            &response.head.url,
            &response.head.headers,
            &owner_params.policy_container,
            blob_maker.as_deref(),
        ) else {
            tracing::warn!(url = %response.head.url, "a shared worker's policies refused");
            fail_all(self, pending);
            return;
        };
        let wire_policies =
            protocol::content_security_policy::WireContentSecurityPolicies::from_site(
                &content_security_policies,
            );
        // Only HTTP(S) responses can override the module worker root's fetch
        // options referrer policy via a `Referrer-Policy` header; absent/invalid
        // headers leave it unset so static imports inherit `owner_referrer_policy`
        // while dynamic `import()` uses `referrer_policy`.
        let response_referrer_policy = url::Url::parse(&response.head.url)
            .ok()
            .filter(|url| matches!(url.scheme(), "http" | "https"))
            .and_then(|_| protocol::network::ReferrerPolicy::parse_header(&response.head.headers));
        let is_blob = is_blob_url(&response.head.url);
        let blob_secure = !is_blob
            || blob_maker
                .as_ref()
                .is_none_or(|maker| maker.is_web_secure_context);
        let url_secure = is_blob
            || url::Url::parse(&response.head.url)
                .is_ok_and(|url| site::is_potentially_trustworthy_url(&url));
        let worker_is_secure_context =
            owner_params.policy_container.is_web_secure_context && blob_secure && url_secure;
        let parsed_response_url = url::Url::parse(&response.head.url).ok();
        let worker_prohibits_mixed = if is_blob {
            blob_maker
                .as_deref()
                .unwrap_or(&owner_params.policy_container)
                .prohibits_mixed_security_contexts
        } else if is_data_url || parsed_response_url.as_ref().map(url::Url::scheme) == Some("about")
        {
            owner_params
                .policy_container
                .prohibits_mixed_security_contexts
        } else {
            parsed_response_url
                .as_ref()
                .is_some_and(site::mixed_content::prohibits_mixed_security_contexts_for_url)
        };
        let worker_inherited_insecure_policy = if is_blob {
            blob_maker
                .as_deref()
                .unwrap_or(&owner_params.policy_container)
                .insecure_requests_policy
        } else if is_data_url || parsed_response_url.as_ref().map(url::Url::scheme) == Some("about")
        {
            owner_params.policy_container.insecure_requests_policy
        } else {
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE
        };
        let worker_insecure_requests_policy = worker_inherited_insecure_policy
            | site::csp::insecure_requests_policy_of(&content_security_policies);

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
        // Opaque workers (such as `data:` or those created by a sandboxed
        // document) have no tuple origin and never register Reporting API
        // endpoints.
        let reporting_source = if !opaque && !is_blob && !is_data_url {
            url::Url::parse(&response.head.url)
                .ok()
                .and_then(|parsed_url| {
                    let values = response.head.headers.iter().filter_map(|(name, value)| {
                        name.eq_ignore_ascii_case("reporting-endpoints")
                            .then_some(value.as_str())
                    });
                    let endpoints = site::reporting::parse_reporting_endpoints(&parsed_url, values);
                    if endpoints.is_empty() {
                        return None;
                    }
                    let network = launch.partition.network();
                    let source_id = network.allocate_reporting_source();
                    network.register_reporting_source(net::ReportingSourceRegistration {
                        source_id,
                        storage_key: worker_storage_key.clone(),
                        origin: worker_origin.clone(),
                        url: parsed_url,
                        trusted: worker_trusted.clone(),
                        endpoints,
                    });
                    Some(source_id)
                })
        } else {
            None
        };
        let worker_params = LoaderParams {
            permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                None,
                &[],
                Vec::new(),
                worker_origin.clone(),
            )),
            top_level_origin: worker_origin.is_tuple().then(|| worker_origin.clone()),
            top_level_credentials: None,
            // It has no top-level document: its keepalive requests are
            // counted under its own (Chromium's worker factories make one).
            top_frame: net::TopFrameId::unique(),
            reporting_source,
            document_url: strip_url_for_reporting_str(&response.head.url),
            reporting_target: Some((
                None,
                protocol::reporting::ReportTarget::Worker(WorkerToken::Shared(token)),
            )),
            origin: worker_origin.clone(),
            storage_key: worker_storage_key,
            trusted: worker_trusted,
            policy_container: net::policy_container::PolicyContainer {
                embedder_policy,
                embedder_policy_report_only: embedder_policy_full.report_only_value,
                embedder_policy_reporting_endpoint: embedder_policy_full.reporting_endpoint,
                embedder_policy_report_only_reporting_endpoint: embedder_policy_full
                    .report_only_reporting_endpoint,
                referrer_policy,
                is_web_secure_context: worker_is_secure_context,
                prohibits_mixed_security_contexts: worker_prohibits_mixed,
                insecure_requests_policy: worker_insecure_requests_policy,
                content_security_policies,
                opener_policy: owner_params.policy_container.opener_policy,
                ..Default::default()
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
        let pipe = body_pipe.is_some();
        let sent = pool.send_process_request(renderer, |browser_request_id| {
            RendererMsg::CreateSharedWorker(Box::new(SharedWorkerInit {
                worker: token,
                browser_request_id,
                request_url,
                name: host.name.clone(),
                origin: origin_lock(&worker_origin),
                owner_origin: origin_lock(&outside_origin),
                opaque,
                module: host.options.module,
                credentials: host.options.credentials,
                result,
                body_pipe,
                cross_origin_isolated,
                is_secure_context: worker_is_secure_context,
                prohibits_mixed_security_contexts: worker_prohibits_mixed,
                insecure_requests_policy: worker_insecure_requests_policy,
                owner_insecure_requests_policy: owner_params
                    .policy_container
                    .insecure_requests_policy,
                referrer_policy,
                owner_referrer_policy: owner_params.policy_container.referrer_policy,
                response_referrer_policy,
                content_security_policies: wire_policies,
                owner_content_security_policies:
                    protocol::content_security_policy::WireContentSecurityPolicies::from_site(
                        &owner_params.policy_container.content_security_policies,
                    ),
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
        if pipe && sent.is_ok() {
            self.script_ends.insert(token, (renderer, request));
        }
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
                    creator,
                    pending,
                },
            },
        );
        if sent.is_err() {
            self.on_script_failed(pool, renderer, token);
        }
    }

    /// Tells how `token`'s main script's load ended to the renderer its
    /// start went to with the body's pipe, if it did and is there: the
    /// renderer's IO thread collects the body until then, whether or not
    /// the worker is still wanted.
    /// What the policies of the creator of `token` found at a redirect of
    /// its script (`net` follows them), told to the creator as a part of its
    /// connection, if it still waits for it.
    pub(crate) fn on_script_violations(
        &mut self,
        token: SharedWorkerToken,
        violations: &[site::csp::Violation],
    ) {
        let Some(host) = self.workers.get_mut(&token) else {
            return;
        };
        let HostState::FetchingScript {
            creator, pending, ..
        } = &mut host.state
        else {
            return;
        };
        let violations = wire_violations(
            violations
                .iter()
                .filter_map(protocol::content_security_policy::WireCspViolation::from_site)
                .collect(),
        );
        tell_creator(&host.ports, *creator, pending, violations);
    }

    /// What the policies of the creator of `token` found at its module
    /// worker's static imports (`RendererHostMsg::
    /// SharedWorkerContentSecurityPolicyViolations` from `renderer`), told to
    /// the creator as a part of its connection, if it still waits for it.
    /// Dropped from a renderer that doesn't run it (the worker went, and
    /// another may run under its token no more than any other).
    pub(crate) fn on_import_violations(
        &mut self,
        renderer: RendererId,
        token: SharedWorkerToken,
        violations: &WireCspViolations,
    ) {
        let Some(host) = self.workers.get_mut(&token) else {
            return;
        };
        let HostState::Starting {
            renderer: hosted,
            creator,
            pending,
            ..
        } = &mut host.state
        else {
            return;
        };
        if *hosted != renderer {
            return;
        }
        tell_creator(&host.ports, *creator, pending, violations.clone());
    }

    pub(crate) fn on_script_ended(
        &mut self,
        pool: &WorkerHostPool<'_>,
        token: SharedWorkerToken,
        status: CompletionStatus,
    ) {
        let Some((renderer, request)) = self.script_ends.remove(&token) else {
            return;
        };
        // A renderer that has gone has nothing to collect.
        pool.send_process(
            renderer,
            RendererMsg::ResourceComplete {
                request_id: request,
                worker: Some(WorkerToken::Shared(token)),
                status,
            },
        );
    }

    fn acquire_worker_process(
        &mut self,
        pool: &mut WorkerHostPool<'_>,
        proc_key: Option<WorkerProcessKey>,
        origin: &url::Origin,
        isolation: &Option<url::Origin>,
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
        // Lock every worker-only process — including opaque ones (`data:` or
        // sandboxed-origin workers) — to its own SiteInfo so no worker process
        // ever runs unlocked.
        let lock = SiteInfo::for_origin(origin.clone()).isolated(isolation.clone());
        if rph.set_site_info(lock).is_err() {
            tracing::error!("fresh worker-only renderer rejected site lock");
            return None;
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

    /// The host of the pages whose shared workers `renderer` has: those of one origin at most
    /// ([`WorkerProcessKey`]), and none has no name. `None` if it has no shared worker.
    pub(crate) fn host_of_pages(&self, renderer: RendererId) -> Option<String> {
        let mut workers = self.workers.values();
        let its = workers.find(|worker| worker.renderer() == Some(renderer))?;
        let origin = its.key.as_ref().map(|key| key.storage_key.origin());
        let host = match origin {
            Some(url::Origin::Tuple(_, host, _)) => host.to_string(),
            Some(url::Origin::Opaque(_)) | None => String::new(),
        };
        Some(host)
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

/// `violations` of the policies of the client `creator` that made a
/// worker, told to it as a part of its connection (one of `pending`), if
/// it still waits: the document that made the worker hears them (CSP3's
/// request's client; the outside settings'), not the others that connected
/// since. One that no longer waits for it is let go, its port as a
/// rejected client's.
fn tell_creator(
    ports: &PortRouting,
    creator: ClientEntry,
    pending: &mut Vec<PendingClient>,
    violations: WireCspViolations,
) {
    let Some(index) = pending.iter().position(|waiting| waiting.client == creator) else {
        return;
    };
    let PendingClient {
        client,
        port,
        answer,
    } = pending.remove(index);
    match answer.send_part(
        |client_id| RendererMsg::SharedWorkerContentSecurityPolicyViolations {
            client_id,
            violations,
        },
    ) {
        Ok(answer) => pending.insert(
            index,
            PendingClient {
                client,
                port,
                answer,
            },
        ),
        Err(_) => {
            let _ = ports.route(|router| router.dropped(&[port]));
        }
    }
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
        // Not sent, the port is closed: the client hears as its end does.
        let _ = ports.deliver_and_arrive(worker_renderer, &[port], || {
            to_renderer
                .send(
                    None,
                    RendererMsg::SharedWorkerConnect {
                        worker: token,
                        port,
                    },
                )
                .is_ok()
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

/// What hears of a shared worker's main script's load, on the
/// `NetworkService` thread, and tells the UI thread in order: the response
/// (its head and the pipe its body comes by) or why there is none, then how
/// a load that had one ended. One let go of without ending (its task lost)
/// is told as failed: the renderer collecting its body waits for its end.
struct SharedWorkerScriptClient {
    worker: SharedWorkerToken,
    on_event: Arc<Mutex<ContentsEventCallback>>,
    responded: bool,
    ended: bool,
}

impl SharedWorkerScriptClient {
    fn post(&self, event: ContentsEvent) {
        let cb = self.on_event.lock().unwrap_or_else(PoisonError::into_inner);
        cb(None, event);
    }
}

impl UrlLoaderClient for SharedWorkerScriptClient {
    fn on_receive_redirect(&mut self, _: RedirectInfo) {
        // Not told: `net` follows its redirects (`AtRedirects::Follow`).
    }

    fn on_receive_response(&mut self, head: ResponseHead, body: ipc::data_pipe::Consumer) {
        self.responded = true;
        self.post(ContentsEvent::SharedWorkerScriptFetched {
            worker: self.worker,
            result: Box::new(Ok(ResourceResponse {
                head,
                encoded_body_length: 0,
                body: protocol::BigBuffer::default(),
            })),
            body_pipe: Some(body),
        });
    }

    fn on_complete(&mut self, status: CompletionStatus) {
        self.ended = true;
        let event = if self.responded {
            ContentsEvent::SharedWorkerScriptEnded {
                worker: self.worker,
                status,
            }
        } else {
            let error = status
                .error
                .unwrap_or_else(|| NetError::new(NetErrorCode::Failed, "the load had no response"));
            ContentsEvent::SharedWorkerScriptFetched {
                worker: self.worker,
                result: Box::new(Err(error)),
                body_pipe: None,
            }
        };
        self.post(event);
    }
}

impl Drop for SharedWorkerScriptClient {
    fn drop(&mut self) {
        if !self.ended {
            self.on_complete(CompletionStatus {
                error: Some(NetError::new(
                    NetErrorCode::Failed,
                    "the shared worker's script's load went",
                )),
                encoded_body_length: 0,
                decoded_body_length: 0,
                completion_time: ipc::TimeTicks::now(),
            });
        }
    }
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
            hide_scrollbars: false,
            autoplay_without_gesture: false,
            wait_for_all_pipeline_stages_before_draw: true,
            automation: false,
            user_agent: crate::user_agent(),
            accept_languages: Default::default(),
            system_colors: gfx::SystemColors::DEFAULT,
            num_raster_threads: None,
            num_style_threads: None,
            num_image_decode_threads: None,
            tile_memory_limit: None,
            caret_blink_interval: None,
            parser_budget: Default::default(),
            new_content_rendering_delay: std::time::Duration::ZERO,
        }
    }

    struct Fixture {
        hosts: RenderProcessHosts,
        partition: StoragePartition,
        viz_tx: VizSender,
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
                viz_tx: viz_tx.into(),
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
            self.add_client_with_insecure_policy(
                partition,
                origin,
                top_origin,
                coep,
                isolation,
                is_web_secure_context,
                site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            )
        }

        #[expect(
            clippy::too_many_arguments,
            reason = "test fixture helper configuring full client policy container"
        )]
        fn add_client_with_insecure_policy(
            &mut self,
            partition: &StoragePartition,
            origin: &str,
            top_origin: &str,
            coep: Coep,
            isolation: Option<&str>,
            is_web_secure_context: bool,
            insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
        ) -> (RendererId, LocalFrameToken, u64) {
            let on_event = self.on_event.clone();
            let mut rph = RenderProcessHost::launch(
                test_flags(),
                &RendererLauncher::Detached,
                self.viz_tx.clone(),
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
                    top_frame: net::TopFrameId::unique(),
                    reporting_source: None,
                    document_url: String::new(),
                    reporting_target: None,
                    permissions_policy: Arc::new(site::PermissionsPolicy::create_from_parent(
                        None,
                        &[],
                        Vec::new(),
                        parsed.clone(),
                    )),
                    top_level_origin: top.is_tuple().then(|| top.clone()),
                    top_level_credentials: None,
                    origin: parsed,
                    storage_key,
                    trusted: TrustedParams::default(),
                    policy_container: net::policy_container::PolicyContainer {
                        opener_policy:
                            net::cross_origin_opener_policy::CrossOriginOpenerPolicy::UnsafeNone,
                        embedder_policy: coep,
                        referrer_policy: protocol::network::ReferrerPolicy::Default,
                        is_web_secure_context,
                        insecure_requests_policy,
                        content_security_policies: Arc::default(),
                        ..Default::default()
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

        /// The start a worker's renderer is handed once its script, loaded
        /// by `net` on its own thread, has come and ended.
        fn started_worker(&mut self) -> SharedWorkerInit {
            self.started_worker_matching(None)
        }

        /// Like [`Self::started_worker`], but waits specifically for
        /// `expected`, skipping late `net` script events from earlier workers
        /// whose script responses were injected manually.
        fn started_worker_for(&mut self, expected: SharedWorkerToken) -> SharedWorkerInit {
            self.started_worker_matching(Some(expected))
        }

        fn started_worker_matching(
            &mut self,
            expected: Option<SharedWorkerToken>,
        ) -> SharedWorkerInit {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let worker = loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let event = self.events.recv_timeout(remaining).unwrap();
                match event {
                    ContentsEvent::SharedWorkerScriptFetched {
                        worker,
                        result,
                        body_pipe,
                    } if expected.is_none_or(|want| want == worker) => {
                        self.hosts
                            .on_shared_worker_script_fetched(worker, *result, body_pipe);
                        break worker;
                    }
                    ContentsEvent::SharedWorkerScriptFetched { .. }
                    | ContentsEvent::SharedWorkerScriptEnded { .. }
                        if expected.is_some() =>
                    {
                        continue;
                    }
                    other => panic!("expected the script's head, got {other:?}"),
                }
            };
            loop {
                let remaining = deadline.saturating_duration_since(std::time::Instant::now());
                let event = self.events.recv_timeout(remaining).unwrap();
                match event {
                    ContentsEvent::SharedWorkerScriptEnded {
                        worker: ended,
                        status,
                    } if ended == worker => {
                        self.hosts.on_shared_worker_script_ended(worker, status);
                        break;
                    }
                    ContentsEvent::SharedWorkerScriptFetched { .. }
                    | ContentsEvent::SharedWorkerScriptEnded { .. }
                        if expected.is_some() =>
                    {
                        continue;
                    }
                    other => panic!("expected the script's end, got {other:?}"),
                }
            }
            let renderer = self
                .hosts
                .shared_worker_renderer_for_testing(worker)
                .unwrap();
            self.drain_messages(renderer)
                .into_iter()
                .find_map(|m| match m {
                    RendererMsg::CreateSharedWorker(init) => Some(*init),
                    _ => None,
                })
                .expect("the worker's start")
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
                cache_state: protocol::network::CacheState::NotCached,
                fresh_until: None,
                timing_allow_passed: false,
                effective_referrer: None,
                permanent_redirect_url: None,
                activate_storage_access_load: false,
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
                    .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == staying))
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
                    .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == staying)),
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
            None,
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
            None,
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
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == s3))
        );
        assert!(
            m2.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 11 }))
        );
        assert!(
            m2.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == s4))
        );

        p.close();
    }

    /// A connection to a worker whose renderer's channel has gone (the
    /// browser yet to hear) goes nowhere: its port is closed, and the
    /// client's end told, not left with a renderer that will never have it.
    #[test]
    fn a_connection_not_sent_to_the_worker_closes_its_port() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        let connect = |f: &mut Fixture, client_id, port| {
            f.connect(
                &p,
                r1,
                root1,
                l1,
                client_id,
                "https://a.test/sw.js",
                "ok",
                false,
                CredentialsMode::SameOrigin,
                port,
            )
            .unwrap();
        };
        let (port1, _) = f.export_port(&p, r1, 1);
        connect(&mut f, 1, port1);
        let token = f.only_worker_token();
        f.hosts.on_shared_worker_script_fetched(
            token,
            js_response("https://a.test/sw.js", "onconnect = () => {};", None),
            None,
        );
        let worker_r = f.hosts.shared_worker_renderer_for_testing(token).unwrap();
        f.hosts.handle_process_message(
            worker_r,
            &RendererHostMsg::SharedWorkerStarted { worker: token },
        );
        f.drain_messages(r1);

        f.hosts
            .host_by_id(worker_r)
            .unwrap()
            .close_detached_channel_for_testing();
        let (port2, staying) = f.export_port(&p, r1, 2);
        connect(&mut f, 2, port2);
        let heard = f.drain_messages(r1);
        assert!(
            heard
                .iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == staying)),
            "{heard:?}"
        );
        assert!(p.ports().route(|r| r.post(r1, staying, Default::default())));

        p.close();
    }

    /// WebGL in a shared worker counts for the site of its pages, whatever their tabs are.
    #[test]
    fn a_workers_webgl_is_its_pages_sites() {
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        for (n, script) in [(1, "https://a.test/sw.js"), (2, "data:,1")] {
            let (port, _) = f.export_port(&p, r1, n);
            f.connect(
                &p,
                r1,
                root1,
                l1,
                1,
                script,
                "",
                false,
                CredentialsMode::SameOrigin,
                port,
            )
            .unwrap();
            let token = f.only_worker_token();
            assert_eq!(f.hosts.webgl_site_of_shared_workers(r1), None);
            f.hosts.on_shared_worker_script_fetched(
                token,
                js_response(script, "onconnect = () => {};", None),
                None,
            );
            let its = f.hosts.shared_worker_renderer_for_testing(token).unwrap();
            let site = f.hosts.webgl_site_of_shared_workers(its);
            assert_eq!(site.as_deref(), Some("a.test"));
            f.hosts.handle_process_message(
                its,
                &RendererHostMsg::SharedWorkerScriptFailed { worker: token },
            );
            assert_eq!(f.hosts.webgl_site_of_shared_workers(its), None);
        }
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
            None,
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
                .on_shared_worker_script_fetched(token, js_response(&url, "", None), None);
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
        f.hosts.on_shared_worker_script_fetched(
            t1,
            js_response("https://a.test/one.js", "", None),
            None,
        );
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
            None,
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
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == s2))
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

    /// A worker's script from the network comes to the worker's renderer
    /// by its pipe, with its head: the browser keeps no more of it than the
    /// pipe holds. The
    /// load's end follows, as the end of the start's request, the
    /// worker's, and the renderer's IO thread hands the start over with
    /// the body whole. A load with no response fails the worker.
    #[test]
    fn a_workers_script_comes_by_its_pipe_to_the_workers_renderer() {
        use net::test_server::{Route, TestServer, Unanswered};
        let long: Vec<u8> = (0..net::BODY_PIPE_CAPACITY * 3)
            .map(|i| u8::try_from(i % 251).unwrap())
            .collect();
        let server = TestServer::start(HashMap::from([
            ("/moved".to_owned(), Route::redirect(302, "/sw.js")),
            (
                "/sw.js".to_owned(),
                Route::ok("text/javascript", long.clone()),
            ),
            (
                "/unanswered.js".to_owned(),
                Route::ok("text/javascript", "").unanswered(Unanswered::Always),
            ),
        ]))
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
            &server.url("/moved"),
            "piped",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched {
            worker,
            result,
            body_pipe: Some(body_pipe),
        } = event
        else {
            panic!("expected the script's head and pipe, got {event:?}");
        };
        let response = result.as_ref().as_ref().unwrap();
        assert_eq!(response.head.url, server.url("/sw.js"));
        assert!(response.body.is_empty());
        f.hosts
            .on_shared_worker_script_fetched(worker, *result, Some(body_pipe));
        let started = f.hosts.shared_worker_renderer_for_testing(worker).unwrap();
        // Its renderer's IO thread collects the body, written as it reads,
        // and holds the start until the load's end: the end's request and
        // worker must be the start's.
        assert!(f.drain_messages(started).is_empty());
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(30))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptEnded {
            worker: ended,
            status,
        } = event
        else {
            panic!("expected the script's end, got {event:?}");
        };
        assert_eq!(ended, worker);
        assert_eq!(status.error, None);
        f.hosts.on_shared_worker_script_ended(worker, status);
        let drained = f.drain_messages(started);
        let [RendererMsg::CreateSharedWorker(init)] = drained.as_slice() else {
            panic!("{drained:?}");
        };
        assert!(init.body_pipe.is_none());
        let response = init.result.as_ref().unwrap();
        assert_eq!(response.head.url, server.url("/sw.js"));
        assert!(*response.body == *long, "{} bytes", response.body.len());
        // The worker's renderer has budgets of its own, read as each is.
        let read: Vec<RendererId> = f
            .hosts
            .renderer_budgets()
            .into_iter()
            .map(|reading| reading.renderer)
            .collect();
        assert_eq!(read, [r1, started]);

        let (port2, closed) = f.export_port(&p, r1, 2);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            2,
            &server.url("/unanswered.js"),
            "unanswered",
            false,
            CredentialsMode::SameOrigin,
            port2,
        )
        .unwrap();
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched {
            worker: failed,
            result,
            body_pipe: None,
        } = event
        else {
            panic!("expected the script's failure, got {event:?}");
        };
        assert!(result.is_err(), "{result:?}");
        f.hosts
            .on_shared_worker_script_fetched(failed, *result, None);
        let msgs = f.drain_messages(r1);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 2 })),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == closed))
        );
        assert!(f.events.try_recv().is_err());
        p.close();
    }

    /// A shared worker's start carries its Content Security Policies to
    /// its renderer: its script's response's, with the response's
    /// `'self'`; what made the URL's for a `blob:` script. A response with
    /// more policies than a worker carries fails the worker, as a script
    /// that didn't load does.
    #[test]
    fn a_shared_workers_start_carries_its_content_security_policies() {
        use net::test_server::{Route, TestServer};
        use site::csp::{Delivery, Disposition, MAX_POLICIES, Policy, SelfSource};

        let too_many = vec!["img-src *"; MAX_POLICIES + 1].join(", ");
        let server = TestServer::start(HashMap::from([
            (
                "/sw.js".to_owned(),
                Route::ok("text/javascript", "onconnect = () => {};")
                    .with_header("Content-Security-Policy-Report-Only", "font-src 'none'")
                    .with_header("Content-Security-Policy", "script-src 'self'"),
            ),
            (
                "/over.js".to_owned(),
                Route::ok("text/javascript", "onconnect = () => {};")
                    .with_header("Content-Security-Policy", &too_many),
            ),
        ]))
        .unwrap();
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let page = server.url("/");
        let (r1, root1, l1) = f.add_client(&p, &page);
        let page = url::Url::parse(&page).unwrap();
        let of_response = SelfSource::of_url(&page);
        assert!(of_response.port().is_some());

        let (port1, _) = f.export_port(&p, r1, 1);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            &server.url("/sw.js"),
            "own",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();
        let carried = f.started_worker().content_security_policies;
        assert!(!carried.and_deny_all);
        assert_eq!(
            carried.to_site(),
            [
                Policy::parse(
                    "script-src 'self'",
                    Disposition::Enforce,
                    Delivery::Header,
                    &of_response
                ),
                Policy::parse(
                    "font-src 'none'",
                    Disposition::Report,
                    Delivery::Header,
                    &of_response
                ),
            ]
        );

        let maker = SelfSource::new("https", "maker.test", Some(443));
        let makers: Arc<[Policy]> = [Policy::parse(
            "img-src 'none'",
            Disposition::Enforce,
            Delivery::Header,
            &maker,
        )]
        .into();
        let blob_partition =
            BlobPartition::StorageKey(site::StorageKey::first_party(&page.origin()));
        let blob_url = format!(
            "blob:{}/44444444-4444-4444-4444-444444444444",
            page.origin().ascii_serialization()
        );
        p.network()
            .register_blob_url(
                r1.0,
                None,
                blob_partition,
                &blob_url,
                "text/javascript".to_owned(),
                b"onconnect = () => {};".to_vec().into(),
                net::policy_container::PolicyContainer {
                    content_security_policies: makers.clone(),
                    ..Default::default()
                },
            )
            .unwrap();
        let (port2, _) = f.export_port(&p, r1, 2);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            2,
            &blob_url,
            "blob",
            false,
            CredentialsMode::SameOrigin,
            port2,
        )
        .unwrap();
        let carried = f.started_worker().content_security_policies;
        assert_eq!(carried.to_site(), makers.as_ref());

        let (port3, closed) = f.export_port(&p, r1, 3);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            3,
            &server.url("/over.js"),
            "over",
            false,
            CredentialsMode::SameOrigin,
            port3,
        )
        .unwrap();
        let _ = f.drain_messages(r1);
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched {
            worker,
            result,
            body_pipe,
        } = event
        else {
            panic!("expected the script's head, got {event:?}");
        };
        assert!(result.is_ok(), "the response came: {result:?}");
        f.hosts
            .on_shared_worker_script_fetched(worker, *result, body_pipe);
        assert!(f.hosts.shared_worker_renderer_for_testing(worker).is_none());
        let msgs = f.drain_messages(r1);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 3 })),
            "{msgs:?}"
        );
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == closed))
        );
        p.close();
    }

    /// What the creator's policies (`worker-src`) find of a shared worker's
    /// script's redirects, which `net` follows, and of its module graph's
    /// static imports, which its renderer asks: told to the document that
    /// made it as a part of its connection while it waits, not to the
    /// others that connected since; from a renderer that doesn't run it, or
    /// once it runs, nothing. Its start carries the creator's policies.
    #[test]
    fn a_shared_workers_creator_is_told_what_its_policies_find() {
        use net::test_server::{Route, TestServer};
        use protocol::content_security_policy::WireCspViolation;

        let other = TestServer::start(HashMap::from([(
            "/sw.js".to_owned(),
            Route::ok("text/javascript", ""),
        )]))
        .unwrap();
        let server = TestServer::start(HashMap::from([
            (
                "/away.js".to_owned(),
                Route::redirect(302, &other.url("/sw.js")),
            ),
            ("/sw.js".to_owned(), Route::ok("text/javascript", "")),
        ]))
        .unwrap();
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let page = url::Url::parse(&server.url("/")).unwrap();
        let (r1, root1, l1) = f.add_client(&p, page.as_str());
        let policies: Arc<[site::csp::Policy]> = site::csp::of_headers(
            &site::csp::SelfSource::of_url(&page),
            &[(
                "content-security-policy".to_owned(),
                "worker-src 'self'".to_owned(),
            )],
        )
        .into();
        f.hosts
            .host_by_id(r1)
            .unwrap()
            .set_loader_content_security_policies(l1, Arc::clone(&policies));
        let told = |msgs: &[RendererMsg]| -> Vec<(u64, Vec<String>)> {
            msgs.iter()
                .filter_map(|msg| match msg {
                    RendererMsg::SharedWorkerContentSecurityPolicyViolations {
                        client_id,
                        violations,
                    } => Some((
                        *client_id,
                        violations
                            .as_slice()
                            .iter()
                            .map(|violation| {
                                format!(
                                    "{} {}",
                                    violation.effective_directive.as_str(),
                                    violation.blocked_url.as_str()
                                )
                            })
                            .collect(),
                    )),
                    _ => None,
                })
                .collect()
        };
        let connect = |f: &mut Fixture, client_id: u64, path: &str, name: &str| {
            let (port, _) = f.export_port(&p, r1, u8::try_from(client_id).unwrap());
            f.connect(
                &p,
                r1,
                root1,
                l1,
                client_id,
                &server.url(path),
                name,
                false,
                CredentialsMode::SameOrigin,
                port,
            )
            .unwrap();
        };

        // Its script's redirect: refused, told to its creator (1), not to
        // the one that connected as it was fetched (2); both then fail.
        connect(&mut f, 1, "/away.js", "away");
        connect(&mut f, 2, "/away.js", "away");
        let _ = f.drain_messages(r1);
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptViolations { worker, violations } = event else {
            panic!("expected what the creator's policies found, got {event:?}");
        };
        f.hosts
            .on_shared_worker_script_violations(worker, &violations);
        assert_eq!(
            told(&f.drain_messages(r1)),
            [(1, vec![format!("worker-src {}", server.url("/away.js"))])]
        );
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched {
            worker,
            result,
            body_pipe,
        } = event
        else {
            panic!("expected the script's failure, got {event:?}");
        };
        assert!(
            matches!(&*result, Err(error) if error.code == NetErrorCode::BlockedByCsp),
            "{result:?}"
        );
        f.hosts
            .on_shared_worker_script_fetched(worker, *result, body_pipe);
        let failed = f.drain_messages(r1);
        for client_id in [1, 2] {
            assert!(
                failed.iter().any(
                    |msg| matches!(msg, RendererMsg::SharedWorkerError { client_id: id } if *id == client_id)
                ),
                "{failed:?}"
            );
        }
        assert_eq!(other.requests().len(), 0, "refused, not asked for");

        // Its static imports': its start carries the creator's policies; what
        // its renderer finds goes to its creator (3) while it starts.
        connect(&mut f, 3, "/sw.js", "here");
        connect(&mut f, 4, "/sw.js", "here");
        let init = f.started_worker();
        assert_eq!(
            init.owner_content_security_policies.to_site(),
            policies.as_ref()
        );
        let worker = init.worker;
        let worker_renderer = f.hosts.shared_worker_renderer_for_testing(worker).unwrap();
        let _ = f.drain_messages(r1);
        let import = other.url("/import.js");
        let import_violations_of = |policies: &[site::csp::Policy], import: &str| {
            let found = site::csp::violations_of_request(
                policies,
                site::csp::RequestDestination::Worker,
                &site::csp::FetchMetadata::default(),
                &url::Url::parse(import).unwrap(),
                &url::Url::parse(import).unwrap(),
                false,
            );
            protocol::content_security_policy::WireCspViolations::try_new(
                found
                    .iter()
                    .filter_map(WireCspViolation::from_site)
                    .collect(),
            )
            .unwrap()
        };
        let import_violations = RendererHostMsg::SharedWorkerContentSecurityPolicyViolations {
            worker,
            violations: import_violations_of(&policies, &import),
        };
        f.hosts.handle_process_message(r1, &import_violations);
        assert_eq!(told(&f.drain_messages(r1)), [], "not from its renderer");
        f.hosts
            .handle_process_message(worker_renderer, &import_violations);
        assert_eq!(
            told(&f.drain_messages(r1)),
            [(3, vec![format!("worker-src {import}")])]
        );
        f.hosts.handle_process_message(
            worker_renderer,
            &RendererHostMsg::SharedWorkerStarted { worker },
        );
        f.hosts
            .handle_process_message(worker_renderer, &import_violations);
        let msgs = f.drain_messages(r1);
        assert_eq!(told(&msgs), [], "once it runs");
        for client_id in [3, 4] {
            assert!(
                msgs.iter().any(
                    |msg| matches!(msg, RendererMsg::SharedWorkerConnected { client_id: id } if *id == client_id)
                ),
                "{msgs:?}"
            );
        }

        // Its creator's document gone: no one is told, not the others
        // that wait.
        let (r2, root2, l2) = f.add_client(&p, page.as_str());
        connect(&mut f, 5, "/sw.js", "gone");
        let (port, _) = f.export_port(&p, r2, 6);
        f.connect(
            &p,
            r2,
            root2,
            l2,
            6,
            &server.url("/sw.js"),
            "gone",
            false,
            CredentialsMode::SameOrigin,
            port,
        )
        .unwrap();
        let worker = f.started_worker().worker;
        let worker_renderer = f.hosts.shared_worker_renderer_for_testing(worker).unwrap();
        f.hosts.shared_worker_document_gone(r1, l1);
        let _ = (f.drain_messages(r1), f.drain_messages(r2));
        let import_violations = RendererHostMsg::SharedWorkerContentSecurityPolicyViolations {
            worker,
            violations: import_violations_of(&policies, &import),
        };
        f.hosts
            .handle_process_message(worker_renderer, &import_violations);
        assert_eq!(told(&f.drain_messages(r1)), []);
        assert_eq!(told(&f.drain_messages(r2)), []);
        p.close();
    }

    /// The script's client tells the UI thread the response or why there
    /// is none, then how a load that had one ended. Let go of without an
    /// end (its task lost), it tells a failure in the end's place: the
    /// renderer collecting the body waits for one. After an end, nothing.
    #[test]
    fn a_script_client_let_go_of_tells_a_failure() {
        let (tx, events) = crossbeam_channel::unbounded();
        let on_event: Arc<Mutex<ContentsEventCallback>> =
            Arc::new(Mutex::new(Box::new(move |_, event| {
                let _ = tx.send(event);
            })));
        let worker = SharedWorkerToken([1; 16]);
        let client = || SharedWorkerScriptClient {
            worker,
            on_event: on_event.clone(),
            responded: false,
            ended: false,
        };
        let head = || js_response("https://a.test/sw.js", "", None).unwrap().head;

        drop(client());
        let event = events.try_recv().unwrap();
        assert!(
            matches!(
                &event,
                ContentsEvent::SharedWorkerScriptFetched { result, body_pipe: None, .. }
                    if result.is_err()
            ),
            "{event:?}"
        );

        let mut responded = client();
        let (_producer, consumer) = ipc::data_pipe::create(1);
        responded.on_receive_response(head(), consumer);
        drop(responded);
        let event = events.try_recv().unwrap();
        assert!(
            matches!(
                &event,
                ContentsEvent::SharedWorkerScriptFetched { result, body_pipe: Some(_), .. }
                    if result.is_ok()
            ),
            "{event:?}"
        );
        let event = events.try_recv().unwrap();
        assert!(
            matches!(
                &event,
                ContentsEvent::SharedWorkerScriptEnded { status, .. } if status.error.is_some()
            ),
            "{event:?}"
        );

        let mut ended = client();
        ended.on_complete(CompletionStatus {
            error: Some(NetError::new(NetErrorCode::ConnectionRefused, "refused")),
            encoded_body_length: 0,
            decoded_body_length: 0,
            completion_time: ipc::TimeTicks::now(),
        });
        drop(ended);
        let event = events.try_recv().unwrap();
        assert!(
            matches!(&event, ContentsEvent::SharedWorkerScriptFetched { result, .. }
                if result.as_ref().as_ref().is_err_and(|e| e.code == NetErrorCode::ConnectionRefused)),
            "{event:?}"
        );
        assert!(events.try_recv().is_err());
    }

    /// A `blob:` URL's script, its blob in the blob storage, comes to the
    /// worker's renderer by its pipe, as a script from the network does:
    /// the load's end follows, and the renderer's IO thread hands the start
    /// over with the body whole.
    #[test]
    fn a_blob_urls_script_comes_by_its_pipe_as_any_other() {
        struct Source(bytes::Bytes);
        impl net::BlobSource for Source {
            fn len(&self) -> u64 {
                u64::try_from(self.0.len()).unwrap()
            }
            fn open_range(
                &self,
                _: u64,
                _: u64,
            ) -> Result<ipc::data_pipe::Consumer, protocol::blob::BlobError> {
                let (mut producer, consumer) = ipc::data_pipe::create(self.0.len());
                producer.try_write(self.0.clone()).unwrap();
                Ok(consumer)
            }
        }
        let script = bytes::Bytes::from_static(b"onconnect = () => {};");
        let mut f = Fixture::new();
        let p = f.partition.clone();
        let (r1, root1, l1) = f.add_client(&p, "https://a.test/");
        let origin = url::Url::parse("https://a.test/").unwrap().origin();
        let blob_partition = BlobPartition::StorageKey(site::StorageKey::first_party(&origin));
        let blob_url = "blob:https://a.test/22222222-2222-2222-2222-222222222222";
        p.network()
            .register_blob_url_content(
                r1.0,
                None,
                blob_partition,
                blob_url,
                "text/javascript".to_owned(),
                net::BlobContent::Source {
                    source: Arc::new(Source(script.clone())),
                    offset: 0,
                    len: u64::try_from(script.len()).unwrap(),
                },
                net::policy_container::PolicyContainer::default(),
            )
            .unwrap();
        let (port1, _) = f.export_port(&p, r1, 1);
        f.connect(
            &p,
            r1,
            root1,
            l1,
            1,
            blob_url,
            "piped",
            false,
            CredentialsMode::SameOrigin,
            port1,
        )
        .unwrap();
        let init = f.started_worker();
        let response = init.result.as_ref().unwrap();
        assert_eq!(response.head.url, blob_url);
        assert_eq!(*response.body, *script);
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
        let event = f
            .events
            .recv_timeout(std::time::Duration::from_secs(10))
            .unwrap();
        let ContentsEvent::SharedWorkerScriptFetched {
            worker,
            result,
            body_pipe,
        } = event
        else {
            panic!("expected SharedWorkerScriptFetched, got {event:?}");
        };
        assert!(
            result.is_ok(),
            "UI-ordered blob load must succeed before forget_blob_url"
        );
        assert!(body_pipe.is_some());
        f.hosts
            .on_shared_worker_script_fetched(worker, *result, body_pipe);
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
        // The first's end may come before the second's failure.
        let result = loop {
            let event = f
                .events
                .recv_timeout(std::time::Duration::from_secs(10))
                .unwrap();
            match event {
                ContentsEvent::SharedWorkerScriptEnded { .. } => {}
                ContentsEvent::SharedWorkerScriptFetched { result, .. } => break result,
                event => panic!("expected SharedWorkerScriptFetched, got {event:?}"),
            }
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
        f.hosts.on_shared_worker_script_fetched(
            t1,
            js_response("https://a.test/nocoep.js", "", None),
            None,
        );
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
            None,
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
        f.hosts.on_shared_worker_script_fetched(
            t3,
            js_response(data_url, "export default 1;", None),
            None,
        );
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

    /// A module worker's start keeps the URL it was asked for apart from
    /// its script's, after redirects. Its script's MIME type is its
    /// renderer's to check: one it refuses, a `data:` URL's that isn't
    /// JavaScript, fails as a script that doesn't compile.
    #[test]
    fn module_worker_preserves_request_url_and_leaves_its_mime_type_to_its_renderer() {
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
            None,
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
        assert_eq!(
            init.result.as_ref().unwrap().head.url,
            "https://a.test/final.mjs"
        );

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
        f.hosts
            .on_shared_worker_script_fetched(t2, Ok(bad_resp), None);
        let w2 = f.hosts.shared_worker_renderer_for_testing(t2).unwrap();
        let init2 = f
            .drain_messages(w2)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for the text/plain module");
        assert_eq!(init2.result.as_ref().unwrap().head.mime_type, "text/plain");
        f.hosts.handle_process_message(
            w2,
            &RendererHostMsg::SharedWorkerScriptFailed { worker: t2 },
        );
        let msgs = f.drain_messages(r1);
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::SharedWorkerError { client_id: 2 }))
        );
        assert!(
            msgs.iter()
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == s2))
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
            None,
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
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == s2))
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
            None,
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
                .any(|m| matches!(m, RendererMsg::PortClosed { port, .. } if *port == s4))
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
        let t3 = f
            .worker_tokens()
            .into_iter()
            .find(|t| *t != t1 && *t != t2)
            .unwrap();
        assert!(!f.started_worker_for(t3).is_secure_context);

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
        let t4 = f
            .worker_tokens()
            .into_iter()
            .find(|t| *t != t1 && *t != t2 && *t != t3)
            .unwrap();
        assert!(f.started_worker_for(t4).is_secure_context);

        p.close();
    }

    /// Opaque `SharedWorker`s (from a `data:` URL or an opaque/sandboxed
    /// creator) always lock their dedicated worker-only process to their own
    /// opaque `SiteInfo`, never register `Reporting-Endpoints`, and tuple
    /// `SharedWorker` script responses carrying `Content-Security-Policy:
    /// sandbox` remain non-opaque (matching WPT `shared-worker-sandbox.html`
    /// and `w3c/webappsec-csp#279`).
    #[test]
    fn opaque_shared_worker_locks_worker_process_and_skips_reporting_source() {
        let mut f = Fixture::new();
        let p = f.partition.clone();

        // 1. A `data:` SharedWorker locks its worker-only process to an opaque
        //    `SiteInfo` (instead of running unlocked).
        let (r_tuple, root_tuple, l_tuple) = f.add_client(&p, "https://a.test/");
        let (p1, _) = f.export_port(&p, r_tuple, 1);
        f.connect(
            &p,
            r_tuple,
            root_tuple,
            l_tuple,
            1,
            "data:text/javascript,onconnect = () => {};",
            "data-lock",
            false,
            CredentialsMode::SameOrigin,
            p1,
        )
        .unwrap();
        let t_data = f.worker_tokens()[0];
        f.hosts.on_shared_worker_script_fetched(
            t_data,
            js_response(
                "data:text/javascript,onconnect = () => {};",
                "onconnect = () => {};",
                None,
            ),
            None,
        );
        let w_data = f.hosts.shared_worker_renderer_for_testing(t_data).unwrap();
        let data_site = f
            .hosts
            .host_by_id(w_data)
            .expect("worker host")
            .site_info()
            .expect("opaque worker-only process must hold an opaque SiteInfo lock");
        assert!(data_site.is_opaque_web(), "got {data_site:?}");

        // 2. An opaque-origin creator (e.g. sandboxed document) connecting to
        //    a `blob:null/...` worker must lock its worker-only process to an
        //    opaque `SiteInfo` and never register a `Reporting-Endpoints`
        //    source even if a non-blob/non-data response head carries one.
        let (r_opaque, root_opaque, l_opaque) = f.add_client(&p, "data:text/html,sandboxed");
        let opaque_blob = "blob:null/44444444-4444-4444-4444-444444444444";
        p.network()
            .register_blob_url(
                r_opaque.0,
                None,
                BlobPartition::Opaque {
                    renderer: r_opaque.0,
                    loader: l_opaque,
                    worker: None,
                },
                opaque_blob,
                "text/javascript".to_owned(),
                b"onconnect = () => {};".to_vec().into(),
                net::policy_container::PolicyContainer::default(),
            )
            .unwrap();
        let (p2, _) = f.export_port(&p, r_opaque, 2);
        f.connect(
            &p,
            r_opaque,
            root_opaque,
            l_opaque,
            2,
            opaque_blob,
            "opaque-rep",
            false,
            CredentialsMode::SameOrigin,
            p2,
        )
        .unwrap();
        let t_opaque = f
            .worker_tokens()
            .into_iter()
            .find(|t| *t != t_data)
            .unwrap();
        let rep_before = p.network().allocate_reporting_source();
        let mut opaque_resp = js_response(
            "https://a.test/opaque-owner-worker.js",
            "onconnect = () => {};",
            None,
        );
        opaque_resp.as_mut().unwrap().head.headers.push((
            "Reporting-Endpoints".to_owned(),
            r#"default="https://a.test/reports""#.to_owned(),
        ));
        f.hosts
            .on_shared_worker_script_fetched(t_opaque, opaque_resp, None);
        let rep_after = p.network().allocate_reporting_source();
        assert_eq!(
            rep_after.0,
            rep_before.0 + 1,
            "opaque SharedWorker must not allocate or register a Reporting-Endpoints source"
        );
        let w_opaque = f
            .hosts
            .shared_worker_renderer_for_testing(t_opaque)
            .unwrap();
        let opaque_site = f
            .hosts
            .host_by_id(w_opaque)
            .expect("opaque worker host")
            .site_info()
            .expect("opaque-creator worker process must hold a SiteInfo lock");
        assert!(opaque_site.is_opaque_web(), "got {opaque_site:?}");

        // 3. A tuple-origin SharedWorker carrying `Reporting-Endpoints` AND
        //    `Content-Security-Policy: sandbox allow-scripts` stays non-opaque
        //    and DOES register its reporting source.
        let (p3, _) = f.export_port(&p, r_tuple, 3);
        f.connect(
            &p,
            r_tuple,
            root_tuple,
            l_tuple,
            3,
            "https://a.test/csp-sandbox-worker.js",
            "csp-sandbox",
            false,
            CredentialsMode::SameOrigin,
            p3,
        )
        .unwrap();
        let t_tuple = f
            .worker_tokens()
            .into_iter()
            .find(|t| *t != t_data && *t != t_opaque)
            .unwrap();
        let rep_tuple_before = p.network().allocate_reporting_source();
        let mut tuple_resp = js_response(
            "https://a.test/csp-sandbox-worker.js",
            "onconnect = () => {};",
            None,
        );
        tuple_resp.as_mut().unwrap().head.headers.push((
            "Reporting-Endpoints".to_owned(),
            r#"default="https://a.test/reports""#.to_owned(),
        ));
        tuple_resp.as_mut().unwrap().head.headers.push((
            "Content-Security-Policy".to_owned(),
            "sandbox allow-scripts".to_owned(),
        ));
        f.hosts
            .on_shared_worker_script_fetched(t_tuple, tuple_resp, None);
        let rep_tuple_after = p.network().allocate_reporting_source();
        assert_eq!(
            rep_tuple_after.0,
            rep_tuple_before.0 + 2,
            "non-opaque SharedWorker with Reporting-Endpoints must register a reporting source"
        );
        let w_tuple = f.hosts.shared_worker_renderer_for_testing(t_tuple).unwrap();
        let init_tuple = f
            .drain_messages(w_tuple)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for tuple worker");
        assert!(
            !init_tuple.opaque,
            "SharedWorker response with CSP sandbox stays non-opaque per WPT shared-worker-sandbox"
        );

        // 4. A creator that inherited `upgrade-insecure-requests` without
        //    carrying it in its CSP list (cross-origin OOPIF) propagates it via
        //    `SharedWorkerInit::owner_insecure_requests_policy`.
        let (r_oopif, root_oopif, l_oopif) = f.add_client_with_insecure_policy(
            &p,
            "https://b.test/",
            "https://a.test/",
            Coep::UnsafeNone,
            None,
            true,
            site::mixed_content::InsecureRequestPolicy::UPGRADE_INSECURE_REQUESTS,
        );
        let (p4, _) = f.export_port(&p, r_oopif, 4);
        f.connect(
            &p,
            r_oopif,
            root_oopif,
            l_oopif,
            4,
            "https://b.test/mod-worker.js",
            "oopif-uir",
            true,
            CredentialsMode::SameOrigin,
            p4,
        )
        .unwrap();
        let t_oopif = f
            .worker_tokens()
            .into_iter()
            .find(|t| *t != t_data && *t != t_opaque && *t != t_tuple)
            .unwrap();
        let oopif_resp = js_response("https://b.test/mod-worker.js", "", None);
        f.hosts
            .on_shared_worker_script_fetched(t_oopif, oopif_resp, None);
        let w_oopif = f.hosts.shared_worker_renderer_for_testing(t_oopif).unwrap();
        let init_oopif = f
            .drain_messages(w_oopif)
            .into_iter()
            .find_map(|m| match m {
                RendererMsg::CreateSharedWorker(init) => Some(*init),
                _ => None,
            })
            .expect("CreateSharedWorker for OOPIF-inherited UIR worker");
        assert!(
            init_oopif
                .owner_insecure_requests_policy
                .upgrades_insecure_requests(),
            "SharedWorkerInit must preserve creator's inherited UPGRADE_INSECURE_REQUESTS for static module imports"
        );
        assert!(
            !init_oopif
                .insecure_requests_policy
                .upgrades_insecure_requests(),
            "HTTP(S) SharedWorker's own policy does not inherit creator's UIR"
        );

        p.close();
    }
}
