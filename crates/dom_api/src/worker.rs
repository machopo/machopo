//! Dedicated workers' members: `Worker` in the realm that makes one (HTML's
//! "new Worker", Blink's `DedicatedWorker`), and a worker's global's own
//! (`DedicatedWorkerGlobalScope`'s `name`, `postMessage()`, `close()`;
//! `WorkerGlobalScope`'s `importScripts()`).
//!
//! The worker runs elsewhere (a thread of its own, its own DOM and engine):
//! the members ask the engine's host at once (`WorkerHost` on the side that
//! made it, `WorkerGlobalHost` in the worker), as Blink's `DedicatedWorker`
//! posts a task to the worker's thread and calls `WorkerThread::Terminate`
//! there and then; what comes back is the host's to deliver.

use dom::{
    EventTargetImpl, ExecutionContext, GlobalRef, SerializedMessage, TargetRef, WorkerGlobalScope,
};
use elise::Persistent;

use elise::Gc;
use url::Url;

use crate::css_style_sheet::dom_error;
use crate::interfaces::WorkerOptions;
use crate::message::MessageParam;
use crate::typed::{DomStr, OpFront, ScriptHost, SharedWorkerOptionsInput};
use crate::{ApiCx, ApiError, ExceptionName};

/// A dedicated worker to start (HTML's "run a worker"'s inputs).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerStart {
    /// Its script's URL, parsed against the API base URL of the realm that
    /// made it.
    pub url: Url,
    /// Its name (`WorkerOptions`' `name`).
    pub name: String,
    /// The origin of the realm that made it: what its script is fetched
    /// for (same-origin), and its own but for a `data:` URL's.
    pub owner_origin: Option<url::Origin>,
    /// The number of the document whose window made it; none for a
    /// worker's: the loader its loads go through is its creator's.
    pub owner_document: Option<dom::NodeId>,
    /// That document's loader (`Cx::document_loader`), which its loads go
    /// through; none for a worker's, or a document its host gave none.
    pub owner_loader: Option<u64>,
    /// A module worker's (`type: "module"`): the credentials mode its
    /// script graph is fetched with (`WorkerOptions`' `credentials`, by
    /// CORS); none: a classic worker's.
    pub module: Option<dom::ScriptCors>,
    /// The realm that made it has the cross-origin isolated capability,
    /// which a dedicated worker has too (but one of a `data:` URL).
    pub owner_cross_origin_isolated: bool,
    /// Whether the realm that created this worker is a secure context.
    pub owner_is_secure_context: bool,
    /// Whether the realm that created this worker prohibits mixed security contexts.
    pub owner_prohibits_mixed_security_contexts: bool,
    /// Effective `InsecureRequestPolicy` of the realm that created this worker.
    pub owner_insecure_requests_policy: site::mixed_content::InsecureRequestPolicy,
    /// The agent cluster of the realm that made it, which a dedicated
    /// worker's agent is in (Blink's: its creator's `GetAgentClusterID`);
    /// boxed, so that a start stays small.
    pub owner_agent_cluster: Box<dom::AgentCluster>,
    /// Candidate HTTP(S) referrer URL of the realm that made this worker
    /// (walking past `about:srcdoc` for windows; final worker script URL for
    /// nested dedicated workers; `None` for opaque origins or non-HTTP(S)).
    pub owner_referrer: Option<String>,
    /// Referrer policy of the realm that made this worker (snapshotted to
    /// `.effective()` for window owners so a later `<meta name="referrer">`
    /// cannot race; the parent worker's resolved policy for nested dedicated
    /// workers so their static module imports inherit outside settings).
    pub owner_referrer_policy: dom::ReferrerPolicy,
    /// Content Security Policies of the realm that made this worker, as it
    /// was made: its own, if its script is of a local scheme (HTML's
    /// "initialize a worker global scope's policy container").
    pub owner_content_security_policies: std::sync::Arc<[site::csp::Policy]>,
}

/// A shared worker connection request (HTML's `new SharedWorker()` inputs).
pub struct SharedWorkerStart {
    /// Its script's URL, parsed against the API base URL of the realm that
    /// made it.
    pub url: Url,
    /// Its name (`options` string or `WorkerOptions.name`).
    pub name: String,
    /// Whether `options.type` is `"module"`.
    pub module: bool,
    /// `WorkerOptions.credentials`, preserved even for classic workers so the
    /// browser can detect options mismatches across connecting clients.
    pub credentials: dom::ScriptCors,
    /// The origin of the realm that made it.
    pub owner_origin: Option<url::Origin>,
    /// The number of the document whose window made it.
    pub owner_document: Option<dom::NodeId>,
    /// That document's loader (`Cx::document_loader`).
    pub owner_loader: Option<u64>,
    /// The worker-side end of the newly entangled `MessageChannel` pair.
    pub port: dom::PortEnd,
}

/// What starts the dedicated (and shared) workers a realm makes and carries
/// what goes to them (Blink's `DedicatedWorkerMessagingProxy` /
/// `SharedWorkerClientHolder`): the engine's host's, called in a member's
/// operation (its methods `&self`: what they do goes to another thread).
pub trait WorkerHost {
    /// A new dedicated worker of `start`: the number it is known by from
    /// now on. Messages posted to it before it runs wait for it.
    fn start_worker(&self, start: WorkerStart) -> u64;

    /// A dedicated worker its creator's policies refused (`worker-src`),
    /// never started: the number its `Worker` is known by, whose `error`
    /// comes in a task, as a script that couldn't be had.
    fn refuse_worker(&self) -> u64;

    /// Connects to (or creates) a `SharedWorker` of `start`, returning the
    /// client handle id known to the host, or `None` if shared workers aren't
    /// supported by this host.
    fn start_shared_worker(&self, _start: SharedWorkerStart) -> Option<u64> {
        None
    }

    /// A `SharedWorker` of `start` its creator's policies refused
    /// (`worker-src`), never connected: the client handle id, whose
    /// `error` comes in a task, as a connection that failed; `None` as
    /// [`Self::start_shared_worker`].
    fn refuse_shared_worker(&self, _start: SharedWorkerStart) -> Option<u64> {
        None
    }

    /// `message` posted to the worker `id` (`Worker.postMessage`).
    fn post_to_worker(&self, id: u64, message: SerializedMessage);

    /// The worker `id` terminated (`Worker.terminate()`): its script
    /// stopped at once, nothing more of it delivered.
    fn terminate_worker(&self, id: u64);

    /// What wakes the realm's thread for its message ports' messages from
    /// workers' threads (`dom::Dom::set_port_waker`); none if no port of
    /// its goes to another thread.
    fn port_waker(&self) -> Option<dom::PortWaker> {
        None
    }
}

/// What carries what a dedicated worker's global sends to the realm that
/// made it (Blink's `DedicatedWorkerObjectProxy`): the worker's engine's
/// host's.
pub trait WorkerGlobalHost {
    /// `message` posted to the worker's `Worker`
    /// (`DedicatedWorkerGlobalScope.postMessage`).
    fn post_to_owner(&self, message: SerializedMessage);

    /// The worker closed itself (`close()`): it runs no more tasks.
    fn close(&self);

    /// What the worker's script threw, its global's `onerror` didn't
    /// cancel (HTML's "report an exception" of a worker's): for its
    /// `Worker`'s `error` event.
    fn report_error(&self, error: WorkerError);

    /// `importScripts()`'s script at `url`, fetched now (HTML's "fetch a
    /// classic worker-imported script": `no-cors`, credentials
    /// same-origin), the worker waiting for it (its other tasks after);
    /// its script none if it couldn't be had (a network error, a status
    /// that isn't ok, a MIME type no script is, a redirect the worker's
    /// policies refuse).
    fn fetch_script(&self, url: &Url) -> FetchedScript;

    /// A `fetch()`'s request, sent now (its document none: the worker's);
    /// its response comes back as a task of the worker's
    /// (`WorkerEngine::fetch_response`).
    fn start_fetch(&self, request: &dom::FetchRequest);

    /// A `fetch()`'s request the worker's policies refused, never sent: it
    /// fails as one the browser refused would, in a task of the worker's.
    /// Nothing by default (a host that sends none).
    fn refuse_fetch(&self, request: &dom::FetchRequest, reason: dom::RefusalReason) {
        let _ = (request, reason);
    }

    /// The `fetch()` numbered `id` aborted: its request cancelled, if it is
    /// still on its way. No response comes.
    fn cancel_fetch(&self, id: u64);

    /// Performs a synchronous `XMLHttpRequest` fetch on behalf of this worker,
    /// blocking up to `timeout` (when set) until complete or stopped, with
    /// what the worker's policies found at the redirects it followed.
    fn fetch_xhr_sync(
        &self,
        request: &dom::FetchRequest,
        timeout: Option<std::time::Duration>,
    ) -> crate::SyncXhrAnswer {
        let _ = (request, timeout);
        crate::SyncXhrOutcome::NetworkError.into()
    }

    /// A module the worker's realm asks for: fetched by CORS with
    /// `credentials`, for its owner's origin if `outside` (one of its
    /// module worker's graph: HTML's outside settings), else its own (an
    /// `import()`'s), its request's number given; its response comes back
    /// as a task of the worker's (`WorkerEngine::module_fetched`).
    fn start_module_fetch(
        &self,
        url: &Url,
        credentials: dom::ScriptCors,
        outside: bool,
        importer: Option<&Url>,
        referrer_policy: dom::ReferrerPolicy,
    ) -> u64;

    /// A module the worker's realm asked for (an `import()`'s) that its
    /// policies refused, never sent: its request's number given, it fails
    /// as one the browser refused would, in a task of the worker's
    /// (`WorkerEngine::module_fetched`). 0 by default (a host that fetches
    /// none, whose number never comes).
    fn refuse_module_fetch(&self, url: &Url, reason: dom::RefusalReason) -> u64 {
        let _ = (url, reason);
        0
    }

    /// `url` stands for `data` (`URL.createObjectURL` in the worker), for
    /// its loads and its page's, until revoked or the worker ends.
    fn register_blob_url(&self, url: &str, data: &dom::BlobData);

    /// `url` revoked (`URL.revokeObjectURL` in the worker), if the worker
    /// registered it: no load after it gets it.
    fn revoke_blob_url(&self, url: &str);

    /// What wakes the worker's thread for its message ports' messages from
    /// other threads (`dom::Dom::set_port_waker`); none if no port of its
    /// goes to another thread.
    fn port_waker(&self) -> Option<dom::PortWaker> {
        None
    }

    /// Returns this worker's browser-tracked token for IndexedDB routing.
    fn worker_token(&self) -> Option<protocol::WorkerToken> {
        None
    }

    /// Forwards an IndexedDB request directly from the worker thread to the
    /// browser IO thread.
    fn send_indexed_db(&self, request: crate::OutboundIdbRequest) {
        let _ = request;
    }
}

/// What a worker's host's fetch of a script for `importScripts()` gave
/// (`WorkerGlobalHost::fetch_script`): the script, none if it couldn't be
/// had; and the violations of the worker's policies its thread found at
/// the redirects it followed, for its global to be told of.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FetchedScript {
    pub script: Option<ImportedScript>,
    pub csp_violations: Vec<site::csp::Violation>,
}

impl From<Option<ImportedScript>> for FetchedScript {
    fn from(script: Option<ImportedScript>) -> Self {
        Self {
            script,
            csp_violations: Vec::new(),
        }
    }
}

/// A script `importScripts()` fetched.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportedScript {
    /// Its text, decoded.
    pub source: String,
    /// Its URL after redirects.
    pub url: String,
    /// Whether its errors are muted (another origin's: tainted opaque).
    pub muted: bool,
}

/// An uncaught exception of a worker, as it goes to its `Worker` (an
/// `ErrorEvent`'s parts; `error` is null on that side).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerError {
    pub message: String,
    pub filename: String,
    pub lineno: u32,
    pub colno: u32,
}

/// What the worker of `worker` threw and its global didn't cancel (HTML's
/// "run a worker"'s error reporting): a task of `worker`'s realm, queued
/// after what the worker posted before it, fires it (`fire_worker_error`).
/// Nothing for one terminated.
pub fn worker_error<H: ScriptHost>(
    host: &mut H,
    worker: &Persistent<EventTargetImpl>,
    error: &WorkerError,
) {
    let info = dom::ErrorInfo {
        message: dom::DomString::new(&error.message),
        filename: dom::DomString::new(&error.filename),
        lineno: error.lineno,
        colno: error.colno,
    };
    host.mutate(|cx| cx.queue_worker_error(worker.get(cx.gc), info));
}

/// A worker's error's task: an `ErrorEvent` of `info` fired at `worker`,
/// cancelable, its `error` null; not canceled, reported at its realm's
/// global as if thrown there (no value). Nothing for one terminated since
/// (one whose worker closed itself after throwing still gets it).
pub(crate) fn fire_worker_error<H: ScriptHost>(
    host: &mut H,
    worker: &Persistent<EventTargetImpl>,
    info: &dom::ErrorInfo,
) {
    let event = host.mutate(|cx| {
        let worker = worker.get(cx.gc);
        if cx.worker_messages_dropped(worker) {
            return None;
        }
        let context = cx.target_context(TargetRef::EventTarget(worker));
        let event = cx.create_error_event(info, context);
        Some(Persistent::new(cx.gc, event))
    });
    let Some(event) = event else {
        return;
    };
    let target = host.read(|cx| cx.root_target(TargetRef::EventTarget(worker.get(cx.gc))));
    if !crate::dispatch(host, &target, &event) {
        return;
    }
    // A window's, or a worker's global for a worker it made.
    let global = host.read(|cx| {
        let target = TargetRef::EventTarget(worker.get(cx.gc));
        let global = match cx
            .target_context(target)
            .and_then(|context| cx.context_worker_global(context))
        {
            Some(global) => GlobalRef::WorkerGlobal(global),
            None => GlobalRef::Window(cx.target_window(target)?),
        };
        Some(cx.root_global(global))
    });
    let Some(global) = global else {
        return;
    };
    let reported = crate::report_exception(host, &global, info, None);
    // A dedicated worker's global, not canceled: on up to its own `Worker`.
    // Shared worker globals never propagate runtime errors to clients.
    if reported != crate::Reported::Canceled
        && let dom::GlobalRoot::WorkerGlobal(ref worker_global) = global
        && host.read(|cx| {
            cx.worker_global_kind(worker_global.get(cx.gc)) == dom::WorkerKind::Dedicated
        })
    {
        host.report_to_worker_owner(info);
    }
}

/// `new Worker(scriptURL, options)`: the URL parsed against the current
/// realm's API base URL (a `SyntaxError` if it doesn't parse), a new
/// `Worker` of the realm, its worker started by the host (a
/// `NotSupportedError` if the engine was given none), classic or a module
/// worker (`type: "module"`, its graph fetched with `credentials`); a
/// `type` or `credentials` of none of their values is WebIDL's `TypeError`
/// of an enum's value.
pub(crate) fn construct<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    script_url: &str,
    options: &WorkerOptions,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = op
        .current_context(cx)
        .ok_or_else(|| dom_error(ExceptionName::NotSupported, "Workers can't be made here."))?;
    // In the dictionary's order (WebIDL converts its members by name).
    let credentials = match options.credentials.as_str() {
        "same-origin" => dom::ScriptCors::Anonymous,
        "include" => dom::ScriptCors::UseCredentials,
        "omit" => dom::ScriptCors::Omit,
        other => {
            return Err(ApiError::Type(format!(
                "Failed to construct 'Worker': The provided value '{other}' is not a valid enum value of type RequestCredentials."
            )));
        }
    };
    let module = match options.r#type.as_str() {
        "classic" => None,
        "module" => Some(credentials),
        other => {
            return Err(ApiError::Type(format!(
                "Failed to construct 'Worker': The provided value '{other}' is not a valid enum value of type WorkerType."
            )));
        }
    };
    let url = cx.resolve_context_url(context, script_url).map_err(|_| {
        dom_error(
            ExceptionName::Syntax,
            format!("Failed to construct 'Worker': The URL '{script_url}' is invalid."),
        )
    })?;
    let (url, pre_upgrade_url) = match cx.csp_context(context) {
        Some(at) => {
            let prepared = cx.prepare_request_url(
                at,
                site::mixed_content::ResourceKind::Worker,
                false,
                url.as_str(),
            );
            (
                Url::parse(&prepared.url).unwrap_or(url),
                prepared.pre_upgrade_url,
            )
        }
        None => (url, None),
    };
    let allowed = csp_allows_worker(cx, context, &url, pre_upgrade_url.as_deref())
        && mixed_content_allows_worker(
            cx,
            context,
            site::mixed_content::ResourceKind::Worker,
            &url,
        );
    let owner_origin = cx.context_origin(context);
    let owner_document = cx.context_document_id(context);
    let owner_referrer = if owner_origin.as_ref().is_some_and(url::Origin::is_tuple) {
        crate::fetch::client_referrer_url(cx, context, owner_document)
    } else {
        None
    };
    let owner_referrer_policy = if owner_document.is_some() {
        cx.context_referrer_policy(context).effective()
    } else {
        cx.context_referrer_policy(context)
    };
    let start = WorkerStart {
        url,
        name: options.name.clone(),
        owner_origin,
        owner_document,
        owner_loader: owner_document
            .and_then(|document| cx.node_by_id(document))
            .and_then(|document| cx.document_loader(document))
            .map(|loader| loader.loader),
        module,
        owner_cross_origin_isolated: cx.context_cross_origin_isolated(context),
        owner_is_secure_context: cx.context_is_secure_context(context),
        owner_prohibits_mixed_security_contexts: cx
            .context_prohibits_mixed_security_contexts(context),
        owner_insecure_requests_policy: cx.context_insecure_requests_policy(context),
        owner_agent_cluster: Box::new(cx.context_agent_cluster(context)),
        owner_referrer,
        owner_referrer_policy,
        owner_content_security_policies: cx.context_content_security_policies(context),
    };
    let host = op
        .worker_host()
        .ok_or_else(|| dom_error(ExceptionName::NotSupported, "Workers can't be made here."))?;
    let id = if allowed {
        host.start_worker(start)
    } else {
        host.refuse_worker()
    };
    Ok(cx.create_worker_object(context, id))
}

/// Whether the Content Security Policy of `context`, a worker's creator,
/// lets it ask for the worker's script at `url` (`worker-src`), before
/// it is asked for: one refused fails as a script that couldn't be had,
/// by an `error` at its object in a task (HTML's "run a worker" given a
/// network error; Blink's `DedicatedWorker::Start`, which asks
/// `CheckAllowedByCSPForNoThrow`). Its redirects the browser follows, and
/// asks of the same policies.
fn csp_allows_worker<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    url: &Url,
    pre_upgrade_url: Option<&str>,
) -> bool {
    cx.csp_context(context).is_none_or(|at| {
        cx.csp_allows_request_with_pre_upgrade(
            at,
            site::csp::RequestDestination::Worker,
            &site::csp::FetchMetadata::default(),
            url.as_str(),
            pre_upgrade_url,
        )
    })
}

fn mixed_content_allows_worker<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    kind: site::mixed_content::ResourceKind,
    url: &Url,
) -> bool {
    cx.csp_context(context)
        .is_none_or(|at| cx.mixed_content_allows_request(at, kind, url.as_str()))
}

/// `new SharedWorker(scriptURL, options)`: converts `options` (a string worker
/// name or `WorkerOptions` dictionary), parses `scriptURL` against the current
/// realm's API base URL (throwing `SyntaxError` on failure), creates a fresh
/// `MessagePort` pair, and asks the host to connect. Cross-origin and
/// unsupported-scheme failures are reported asynchronously via `onerror`.
pub(crate) fn construct_shared<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    script_url: &str,
    options: SharedWorkerOptionsInput<'_>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = op.current_context(cx).ok_or_else(|| {
        dom_error(
            ExceptionName::NotSupported,
            "SharedWorkers can't be made here.",
        )
    })?;
    let (name, module, credentials) = match options {
        SharedWorkerOptionsInput::Name(name) => {
            (name.to_owned(), false, dom::ScriptCors::Anonymous)
        }
        SharedWorkerOptionsInput::Dict(options) => {
            let credentials = match options.credentials.as_str() {
                "same-origin" => dom::ScriptCors::Anonymous,
                "include" => dom::ScriptCors::UseCredentials,
                "omit" => dom::ScriptCors::Omit,
                other => {
                    return Err(ApiError::Type(format!(
                        "Failed to construct 'SharedWorker': The provided value '{other}' is not a valid enum value of type RequestCredentials."
                    )));
                }
            };
            let module = match options.r#type.as_str() {
                "classic" => false,
                "module" => true,
                other => {
                    return Err(ApiError::Type(format!(
                        "Failed to construct 'SharedWorker': The provided value '{other}' is not a valid enum value of type WorkerType."
                    )));
                }
            };
            (options.name.clone(), module, credentials)
        }
    };
    let url = cx.resolve_context_url(context, script_url).map_err(|_| {
        dom_error(
            ExceptionName::Syntax,
            format!("Failed to construct 'SharedWorker': The URL '{script_url}' is invalid."),
        )
    })?;
    let (url, pre_upgrade_url) = match cx.csp_context(context) {
        Some(at) => {
            let prepared = cx.prepare_request_url(
                at,
                site::mixed_content::ResourceKind::SharedWorker,
                false,
                url.as_str(),
            );
            (
                Url::parse(&prepared.url).unwrap_or(url),
                prepared.pre_upgrade_url,
            )
        }
        None => (url, None),
    };
    let allowed = csp_allows_worker(cx, context, &url, pre_upgrade_url.as_deref())
        && mixed_content_allows_worker(
            cx,
            context,
            site::mixed_content::ResourceKind::SharedWorker,
            &url,
        );
    let owner_document = cx.context_document_id(context);
    let owner_loader = owner_document
        .and_then(|document| cx.node_by_id(document))
        .and_then(|document| {
            cx.document_loader(document)
                .or_else(|| cx.document_loader(cx.origin_document(document)))
        })
        .map(|loader| loader.loader);
    let (client_end, worker_end) = dom::PortEnd::pair();
    let host = op.worker_host().ok_or_else(|| {
        dom_error(
            ExceptionName::NotSupported,
            "SharedWorkers can't be made here.",
        )
    })?;
    let start = SharedWorkerStart {
        url,
        name,
        module,
        credentials,
        owner_origin: cx.context_origin(context),
        owner_document,
        owner_loader,
        port: worker_end,
    };
    let id = if allowed {
        host.start_shared_worker(start)
    } else {
        host.refuse_shared_worker(start)
    };
    let id = id.ok_or_else(|| {
        dom_error(
            ExceptionName::NotSupported,
            "SharedWorkers can't be made here.",
        )
    })?;
    let port = cx
        .receive_message_ports(context, vec![client_end])
        .into_iter()
        .next()
        .expect("one client port created");
    Ok(cx.create_shared_worker_object(context, id, port))
}

/// `SharedWorker.port`.
pub(crate) fn shared_port<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.shared_worker_port(this))
}

/// Fires a trusted `connect` `MessageEvent` at a `SharedWorkerGlobalScope`
/// carrying a newly created `MessagePort` wrapping `port_end`. `empty_data`
/// must be the JS empty string `""` (HTML specifies `data` initialized to `""`,
/// `source` and `ports` set to `[port]`, and the port left unstarted until
/// script calls `start()` or sets `onmessage`).
pub fn dispatch_connect<H: ScriptHost>(
    host: &mut H,
    global: &Persistent<WorkerGlobalScope>,
    port_end: dom::PortEnd,
    empty_data: H::Value,
) {
    let event = host.mutate_storing(|cx, store| {
        let global = global.get(cx.gc);
        let context = cx.worker_global_context(global);
        let port = cx
            .receive_message_ports(context, vec![port_end])
            .into_iter()
            .next()
            .expect("one worker port created");
        let event = cx.create_message_event(
            dom::names::event::CONNECT,
            dom::EventFlags {
                trusted: true,
                ..dom::EventFlags::default()
            },
            Some(context),
            dom::MessageEventInit {
                remote_source: None,
                origin: dom::DomString::new(""),
                last_event_id: dom::DomString::new(""),
                source: Some(TargetRef::EventTarget(port)),
                ports: vec![port],
            },
        );
        let data = cx
            .message_event_data(event)
            .expect("a newly created MessageEvent has MessageEventData");
        store(cx.message_data_edge(data), empty_data);
        Persistent::new(cx.gc, event)
    });
    let target = dom::TargetRoot::WorkerGlobal(global.clone());
    crate::dispatch(host, &target, &event);
}

/// `Worker.postMessage(message, transfer)`: the message serialized (by the
/// front end, in the current realm), the ports it transfers shipped with
/// it, given to the host for the worker; lost once it was terminated.
pub(crate) fn post_message<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    message: MessageParam<'_, 'gc>,
) -> Result<(), ApiError> {
    let Some(payload) = message.ship(cx) else {
        return Ok(());
    };
    if cx.worker_terminated(this) {
        return Ok(());
    }
    if let Some(host) = op.worker_host() {
        host.post_to_worker(cx.worker_id(this), payload);
    }
    Ok(())
}

/// `Worker.terminate()`: its worker terminated by the host, once.
pub(crate) fn terminate<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    if cx.worker_terminated(this) {
        return Ok(());
    }
    cx.terminate_worker_object(this);
    if let Some(host) = op.worker_host() {
        host.terminate_worker(cx.worker_id(this));
    }
    Ok(())
}

/// `importScripts(...urls)`: a `TypeError` in a module worker (HTML's);
/// else each URL parsed against the worker's API base URL first (a
/// `SyntaxError` if one doesn't parse, nothing fetched), then
/// each fetched and run in turn (`ScriptHost::import_script`), what one
/// throws, or that it couldn't be had, ending it there.
pub(crate) fn import_scripts<H: ScriptHost>(
    host: &mut H,
    this: Persistent<WorkerGlobalScope>,
    urls: Vec<String>,
) -> Result<(), ApiError> {
    let (base, module) = host.read(|cx| {
        let global = this.get(cx.gc);
        let context = cx.global_context(GlobalRef::WorkerGlobal(global));
        (
            cx.context_base_url(context),
            cx.worker_global_is_module(global),
        )
    });
    // HTML: a module worker's global imports no classic scripts.
    if module {
        return Err(ApiError::Type(
            "Failed to execute 'importScripts' on 'WorkerGlobalScope': Module scripts don't support importScripts()."
                .to_owned(),
        ));
    }
    let parsed = urls
        .iter()
        .map(|url| {
            Url::options().base_url(base.as_ref()).parse(url).map_err(|_| {
                dom_error(
                    ExceptionName::Syntax,
                    format!(
                        "Failed to execute 'importScripts' on 'WorkerGlobalScope': The URL '{url}' is invalid."
                    ),
                )
            })
        })
        .collect::<Result<Vec<_>, _>>()?;
    for url in &parsed {
        // Fetch §4.1: `upgrade-insecure-requests`, then `script-src-elem` CSP
        // (`Report-Only` on pre-upgrade URL), then Mixed Content (Blink's
        // `WorkerClassicScriptLoader`).
        let (effective_url, allowed) = host.mutate(|cx| {
            let at = dom::CspContext::worker(this.get(cx.gc));
            let prepared = cx.prepare_request_url(
                at,
                site::mixed_content::ResourceKind::Script,
                false,
                url.as_str(),
            );
            let ok = cx.csp_allows_request_with_pre_upgrade(
                at,
                site::csp::RequestDestination::Script,
                &site::csp::FetchMetadata::default(),
                &prepared.url,
                prepared.pre_upgrade_url.as_deref(),
            ) && cx.mixed_content_allows_request(
                at,
                site::mixed_content::ResourceKind::Script,
                &prepared.url,
            );
            (
                Url::parse(&prepared.url).unwrap_or_else(|_| url.clone()),
                ok,
            )
        });
        let imported = if allowed {
            host.import_script(&effective_url)
        } else {
            Err(ImportError::Failed)
        };
        imported.map_err(|error| match error {
            ImportError::Thrown => ApiError::Thrown,
            // Blink's message.
            ImportError::Failed => dom_error(
                ExceptionName::Network,
                format!(
                    "Failed to execute 'importScripts' on 'WorkerGlobalScope': The script at '{url}' failed to load."
                ),
            ),
        })?;
    }
    Ok(())
}

/// Why a script `importScripts()` asked for didn't run through
/// (`ScriptHost::import_script`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImportError {
    /// It couldn't be had, or it threw and its errors are muted: a
    /// `NetworkError`.
    Failed,
    /// It threw, and the engine holds the exception still, for the member
    /// to throw on (`ApiError::Thrown`).
    Thrown,
}

/// `location`: its `WorkerLocation`, the same each time.
pub(crate) fn location<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
) -> Result<Gc<'gc, dom::Location>, ApiError> {
    Ok(cx.worker_location(this))
}

/// `navigator`: its `WorkerNavigator`, the same each time.
pub(crate) fn navigator<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
) -> Result<Gc<'gc, dom::Navigator>, ApiError> {
    Ok(cx.worker_navigator(this))
}

/// `self` of a worker's global: itself.
pub(crate) fn global_self<'gc>(
    _: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
) -> Result<Gc<'gc, WorkerGlobalScope>, ApiError> {
    Ok(this)
}

/// `DedicatedWorkerGlobalScope.name`.
pub(crate) fn name<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::Owned(cx.worker_global_name(this).clone()))
}

/// `DedicatedWorkerGlobalScope.postMessage(message, transfer)`: the
/// message, the ports it transfers shipped with it, given to the host for
/// the worker's `Worker`.
pub(crate) fn global_post_message<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    _: Gc<'gc, WorkerGlobalScope>,
    message: MessageParam<'_, 'gc>,
) -> Result<(), ApiError> {
    let Some(payload) = message.ship(cx) else {
        return Ok(());
    };
    if let Some(host) = op.worker_global_host() {
        host.post_to_owner(payload);
    }
    Ok(())
}

/// `DedicatedWorkerGlobalScope.close()`: the worker runs no more tasks
/// (HTML's closing flag, which its host keeps).
pub(crate) fn close<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    global: Gc<'gc, WorkerGlobalScope>,
) -> Result<(), ApiError> {
    cx.set_worker_global_closing(global);
    let context = cx.worker_global_context(global);
    cx.abort_context_broadcast_channels(context);
    if let Some(host) = op.worker_global_host() {
        host.close();
    }
    Ok(())
}
