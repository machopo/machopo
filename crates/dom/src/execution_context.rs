//! A realm's execution context: what its script runs with that isn't its
//! document's (HTML's environment settings object and the queues of its
//! event loop, Blink's `ExecutionContext`). Its time origin, its timers and
//! the UA's own, its task queue, the messages posted to it and its ports,
//! its `fetch()`s and blob reads, its `crypto` and `performance`: what a
//! worker's global has as much as a window. A window holds one (Blink's
//! `LocalDOMWindow` is one instead, inheriting the class); its listeners and
//! its wrapper stay the window's, as an event target's (Blink's
//! `EventTargetData` and `ScriptWrappable` are `EventTarget`'s, not the
//! execution context's).

use std::cell::Cell;

use elise::{Gc, GcObject, HeapVector, LocalExternal, Member};

use url::Url;

use crate::{Cx, ElementTask, NativeTimer, NodeRef, Timer, Window, sites};

/// The blob reads queued: each promise's number and what it resolves with.
pub(crate) type BlobReads = Vec<(u64, crate::BlobRead)>;

#[derive(GcObject)]
pub struct ExecutionContext {
    /// The global it is the execution context of, a window's: what
    /// answers for it what its global's document has (its base URL, its
    /// origin), as Blink's `LocalDOMWindow` answers `ExecutionContext::
    /// BaseURL()`. The DOM's own: no function gives it out, or its
    /// document, which would give the window (`window_of`) to a member of
    /// an interface a worker has too.
    window: Member<Window>,
    /// Or a worker's (`worker_global`), which answers its URL and origin
    /// itself, as Blink's `WorkerGlobalScope` does.
    worker: Member<crate::WorkerGlobalScope>,
    /// Its time origin (HR-Time's), in milliseconds since the DOM was made:
    /// what its events' and timers' times count from.
    pub(crate) time_origin: Cell<f64>,
    /// Its timers (HTML's map of active timers, Blink's
    /// `DOMTimerCoordinator`), in the order they were made: few at a time,
    /// found by a scan.
    pub(crate) timers: Member<HeapVector<Timer>>,
    /// The last timer's id (HTML's: ids go up from 1, a WebIDL `long`).
    pub(crate) last_timer_id: Cell<i32>,
    /// The nesting level of the timer whose callback runs, 0 out of one
    /// (HTML's "timer nesting level").
    pub(crate) nesting: Cell<u8>,
    /// Animation frame callbacks requested on this realm's global
    /// (HTML's map of animation frame callbacks, Blink's
    /// `FrameRequestCallbackCollection`), in the order requested.
    pub(crate) animation_frames: Member<HeapVector<crate::AnimationFrame>>,
    /// The last animation frame callback's handle (from 1, WebIDL `unsigned long`).
    pub(crate) last_animation_frame: Cell<u32>,
    /// The UA's own timers (`add_native_timer`, `add_target_timer`), in the
    /// order made.
    pub(crate) native_timers: Member<HeapVector<NativeTimer>>,
    /// The tasks queued for its elements and event targets, in order
    /// (`queue_element_task`, `push_target_task`).
    pub(crate) element_tasks: Member<HeapVector<ElementTask>>,
    /// The messages posted to it waiting to be delivered, in order
    /// (`message`'s posted message task source).
    pub(crate) posted_messages: Member<HeapVector<crate::PostedMessage>>,
    /// Its message ports enabled and entangled (`message`): alive while
    /// messages may come, their queues looked at.
    pub(crate) message_ports: Member<HeapVector<crate::EventTargetImpl>>,
    /// Its `fetch()`s in flight (`fetch`), in the order made.
    pub(crate) fetches: Member<HeapVector<crate::FetchRecord>>,
    /// Shared 64 KiB in-flight keepalive payload budget (`fetch(..., {
    /// keepalive: true })` and `navigator.sendBeacon()`). Taken and put back.
    pub(crate) keepalive_budget: LocalExternal<Cell<crate::fetch::KeepaliveBudget>>,
    /// Its `Worker`s not terminated (`worker`): alive till then, as their
    /// workers run till then (Chrome's `DedicatedWorker::
    /// HasPendingActivity`), found by their workers' numbers.
    pub(crate) workers: Member<HeapVector<crate::EventTargetImpl>>,
    /// Its active `XMLHttpRequest`s in flight (`xhr`): alive until settled
    /// (Blink's `XMLHttpRequest::HasPendingActivity`).
    pub(crate) xhrs: Member<HeapVector<crate::EventTargetImpl>>,
    /// Its active `WebSocket`s (`websocket`): alive until `close` finishes
    /// dispatching or the execution context is discarded.
    pub(crate) websockets: Member<HeapVector<crate::EventTargetImpl>>,
    /// Its active `EventSource`s (`eventsource`): alive until `CLOSED` or the
    /// execution context is discarded.
    pub(crate) event_sources: Member<HeapVector<crate::EventTargetImpl>>,
    /// Weak list of open registered `BroadcastChannel`s owned by this context
    /// (`broadcast_channel`), pruned as dead entries are encountered.
    pub(crate) broadcast_channels: Member<HeapVector<crate::BroadcastChannelRef>>,
    /// Strong keep-alive list of `BroadcastChannel`s owned by this context
    /// that are open and have `message` or `messageerror` listeners (HTML §9.5).
    pub(crate) kept_broadcast_channels: Member<HeapVector<crate::EventTargetImpl>>,
    /// Its `PermissionStatus`es that may change (`permissions`).
    pub(crate) permission_statuses: Member<crate::permissions::PermissionStatuses>,
    /// Its `Notification.requestPermission()` calls not answered yet
    /// (`notification`).
    pub(crate) notification_requests: Member<HeapVector<crate::NotificationPermissionRequest>>,
    /// Its `navigator.storage.estimate()`s not answered yet
    /// (`storage_manager`): each one's request's number, and its promise's.
    pub(crate) storage_estimates: LocalExternal<Cell<Vec<crate::storage_manager::AskedEstimate>>>,
    /// Its media elements that have a player, or something to come of them
    /// (`media`): weak but for those.
    pub(crate) media: Member<HeapVector<crate::media::MediaRef>>,
    /// What its `MediaSource`s' object URLs stand for (`media_source`), till they
    /// are revoked.
    pub(crate) media_source_urls: Member<HeapVector<crate::media_source::MediaSourceUrl>>,
    /// Lazily allocated IndexedDB factory and GC roots (`indexed_db`).
    pub(crate) indexed_db: Member<crate::IdbContextData>,
    /// The blob reads queued (`text()`, `arrayBuffer()`, `bytes()`), by
    /// their promises' numbers, what each resolves with (`blob`); taken
    /// and put back.
    pub(crate) blob_reads: LocalExternal<Cell<BlobReads>>,
    /// The `securitypolicyviolation` events queued at its window's
    /// document or its worker's global, in order (`csp`); taken and put
    /// back.
    pub(crate) csp_violations: LocalExternal<Cell<Vec<crate::csp::QueuedCspViolation>>>,
    /// Its `crypto`, once asked for.
    pub(crate) crypto: Member<crate::Crypto>,
    /// Its `crypto.subtle`, once asked for.
    pub(crate) subtle_crypto: Member<crate::SubtleCrypto>,
    /// Its `performance`, once asked for (`performance`).
    pub(crate) performance: Member<crate::EventTargetImpl>,
    /// Its Reporting API buffer and registered observers (`reporting`).
    pub(crate) reporting_context: Member<crate::ReportingContext>,
    /// Whether it reports an exception now (HTML's "in error reporting
    /// mode"): one thrown meanwhile isn't reported again.
    pub(crate) reporting: Cell<bool>,
    /// Its realm has the cross-origin isolated capability (HTML's
    /// settings object's; Blink's `ExecutionContext::
    /// CrossOriginIsolatedCapability`), as its host committed its document
    /// (or a worker's owner had it): `crossOriginIsolated`, its times'
    /// resolution.
    pub(crate) cross_origin_isolated: Cell<bool>,
    /// Whether this realm is a secure context (W3C Secure Contexts; Blink's
    /// `ExecutionContext::IsSecureContext`), as its host committed its
    /// document (or its worker resolved from its owner and URL).
    pub(crate) is_secure_context: Cell<bool>,
    /// A dedicated worker's agent cluster, its owner's (`agent_cluster`);
    /// none for a window's, which its page and origin give. Taken and put
    /// back.
    pub(crate) agent_cluster: LocalExternal<Cell<Option<crate::AgentCluster>>>,
}

impl<'gc> Cx<'_, 'gc> {
    /// A new execution context, its time origin now: `set_context_global`
    /// gives it its global.
    pub(crate) fn create_execution_context(&self) -> Gc<'gc, ExecutionContext> {
        self.gc.alloc_in(
            &sites::OTHER,
            ExecutionContextInit {
                window: None,
                worker: None,
                time_origin: Cell::new(self.origin.elapsed().as_secs_f64() * 1000.0),
                timers: None,
                last_timer_id: Cell::new(0),
                nesting: Cell::new(0),
                animation_frames: None,
                last_animation_frame: Cell::new(0),
                native_timers: None,
                element_tasks: None,
                posted_messages: None,
                message_ports: None,
                fetches: None,
                keepalive_budget: LocalExternal::new(Cell::new(
                    crate::fetch::KeepaliveBudget::default(),
                )),
                workers: None,
                xhrs: None,
                websockets: None,
                event_sources: None,
                broadcast_channels: None,
                kept_broadcast_channels: None,
                permission_statuses: None,
                notification_requests: None,
                storage_estimates: LocalExternal::new(Cell::new(Vec::new())),
                media: None,
                media_source_urls: None,
                indexed_db: None,
                blob_reads: LocalExternal::new(Cell::new(Vec::new())),
                csp_violations: LocalExternal::new(Cell::new(Vec::new())),
                crypto: None,
                subtle_crypto: None,
                performance: None,
                reporting_context: None,
                reporting: Cell::new(false),
                cross_origin_isolated: Cell::new(false),
                is_secure_context: Cell::new(false),
                agent_cluster: LocalExternal::new(Cell::new(None)),
            },
        )
    }

    /// Makes `window` the global `context` is the execution context of.
    pub(crate) fn set_context_global(
        &self,
        context: Gc<'gc, ExecutionContext>,
        window: Gc<'gc, Window>,
    ) {
        context.window.set(self.gc, Some(window));
    }

    /// Makes worker's global `global` the global `context` is the execution
    /// context of.
    pub(crate) fn set_context_worker_global(
        &self,
        context: Gc<'gc, ExecutionContext>,
        global: Gc<'gc, crate::WorkerGlobalScope>,
    ) {
        context.worker.set(self.gc, Some(global));
    }

    /// The document of `context`'s global, if it has one (a window's): the
    /// DOM's own, as the global is.
    pub(crate) fn context_document(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Option<NodeRef<'gc>> {
        let window = context.window.get(self.gc)?;
        Some(self.window_document(window))
    }

    /// The number of `context`'s global's document, if it has one (a
    /// window's), for the host to know it by (the loader a worker it makes
    /// goes through): a number, not the document, which stays the DOM's
    /// own.
    pub fn context_document_id(&self, context: Gc<'gc, ExecutionContext>) -> Option<crate::NodeId> {
        self.context_document(context)
            .map(|document| self.node_id(document))
    }

    /// `context`'s API base URL (HTML's): its global's document's base
    /// URL, a worker's global's URL; none without one.
    pub fn context_base_url(&self, context: Gc<'gc, ExecutionContext>) -> Option<Url> {
        if let Some(global) = context.worker.get(self.gc) {
            return Some(self.worker_global_url(global).clone());
        }
        self.document_base_url(self.context_document(context)?)
    }

    /// `context`'s policy container referrer policy: its worker global's or
    /// its window's document's.
    pub fn context_referrer_policy(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> crate::ReferrerPolicy {
        if let Some(global) = context.worker.get(self.gc) {
            return self.worker_global_referrer_policy(global);
        }
        self.context_document(context)
            .map_or(crate::ReferrerPolicy::Default, |document| {
                self.document_referrer_policy(document)
            })
    }

    /// `context`'s Content Security Policies (CSP3's "CSP list" of its
    /// global object): its worker global's, or its document's.
    pub fn context_content_security_policies(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> std::sync::Arc<[site::csp::Policy]> {
        if let Some(global) = context.worker.get(self.gc) {
            return self.worker_global_content_security_policies(global);
        }
        self.context_document(context)
            .map_or_else(std::sync::Arc::default, |document| {
                self.document_content_security_policies(document)
            })
    }

    /// Whether `context` prohibits mixed security contexts (Mixed Content
    /// Level 2 §3.1): its worker global's, or its document's.
    pub fn context_prohibits_mixed_security_contexts(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> bool {
        if let Some(global) = context.worker.get(self.gc) {
            return self.worker_global_prohibits_mixed_security_contexts(global);
        }
        self.context_document(context)
            .is_some_and(|document| self.document_prohibits_mixed_security_contexts(document))
    }

    /// `context`'s effective `InsecureRequestPolicy`: its worker global's, or
    /// its document's.
    pub fn context_insecure_requests_policy(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> site::mixed_content::InsecureRequestPolicy {
        if let Some(global) = context.worker.get(self.gc) {
            return self.worker_global_insecure_requests_policy(global);
        }
        self.context_document(context).map_or(
            site::mixed_content::InsecureRequestPolicy::LEAVE_INSECURE_REQUESTS_ALONE,
            |document| self.document_insecure_requests_policy(document),
        )
    }

    /// `context`'s API URL character encoding (HTML's): its global's
    /// document's encoding for a window, and UTF-8 for a worker.
    pub fn context_encoding(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> &'static encoding_rs::Encoding {
        if context.worker.get(self.gc).is_some() {
            return encoding_rs::UTF_8;
        }
        self.context_document(context)
            .map_or(encoding_rs::UTF_8, |document| {
                self.document_encoding(document)
            })
    }

    /// HTML's "encoding-parse a URL" relative to `context`'s relevant settings
    /// object (its API base URL and API URL character encoding).
    pub fn resolve_context_url(
        &self,
        context: Gc<'gc, ExecutionContext>,
        url: &str,
    ) -> Result<Url, url::ParseError> {
        let base = self.context_base_url(context);
        crate::encoding::parse_url_with_encoding(base.as_ref(), url, self.context_encoding(context))
    }

    /// `context`'s creation URL (HTML's): its global's document's URL, a
    /// worker's global's; none without one.
    pub fn context_url(&self, context: Gc<'gc, ExecutionContext>) -> Option<crate::DomString> {
        if let Some(global) = context.worker.get(self.gc) {
            return Some(crate::DomString::new(
                self.worker_global_url(global).as_str(),
            ));
        }
        self.document_url(self.context_document(context)?)
    }

    /// `context`'s origin (HTML's): its global's document's
    /// (`document_origin`), a worker's global's; none without one.
    pub fn context_origin(&self, context: Gc<'gc, ExecutionContext>) -> Option<url::Origin> {
        if let Some(global) = context.worker.get(self.gc) {
            return Some(self.worker_global_origin(global).clone());
        }
        self.document_origin(self.context_document(context)?)
    }

    /// Returns the browser-assigned loader id for a window execution context's
    /// document (falling back to `origin_document` for an initial empty
    /// `about:blank` or `about:srcdoc` child document that has none yet).
    pub fn context_loader_id(&self, context: Gc<'gc, ExecutionContext>) -> Option<u64> {
        let document = self.context_document(context)?;
        if let Some(loader) = self.document_loader(document) {
            return Some(loader.loader);
        }
        let origin_doc = self.origin_document(document);
        self.document_loader(origin_doc).map(|loader| loader.loader)
    }

    /// Returns `true` when `context` belongs to a dedicated or shared worker.
    pub fn context_is_worker(&self, context: Gc<'gc, ExecutionContext>) -> bool {
        context.worker.get(self.gc).is_some()
    }

    /// `context`'s global, as an event target: what a message posted to
    /// it is for.
    pub(crate) fn context_target(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> crate::TargetRef<'gc> {
        match context.worker.get(self.gc) {
            Some(global) => crate::TargetRef::WorkerGlobal(global),
            None => {
                crate::TargetRef::Window(self.context_window(context).expect("a context's global"))
            }
        }
    }

    /// The window `context` is the execution context of, if its global is
    /// one: the DOM's own (`window`).
    pub fn context_window(&self, context: Gc<'gc, ExecutionContext>) -> Option<Gc<'gc, Window>> {
        context.window.get(self.gc)
    }

    /// The worker's global `context` is the execution context of, if its
    /// global is one.
    pub fn context_worker_global(
        &self,
        context: Gc<'gc, ExecutionContext>,
    ) -> Option<Gc<'gc, crate::WorkerGlobalScope>> {
        context.worker.get(self.gc)
    }

    /// Whether `context`'s realm has the cross-origin isolated capability.
    pub fn context_cross_origin_isolated(&self, context: Gc<'gc, ExecutionContext>) -> bool {
        context.cross_origin_isolated.get()
    }

    /// `context`'s realm has the cross-origin isolated capability, or
    /// not, as its host committed its document (or its worker's owner).
    pub fn set_context_cross_origin_isolated(
        &self,
        context: Gc<'gc, ExecutionContext>,
        cross_origin_isolated: bool,
    ) {
        context.cross_origin_isolated.set(cross_origin_isolated);
    }

    /// Whether `context`'s realm is a secure context.
    pub fn context_is_secure_context(&self, context: Gc<'gc, ExecutionContext>) -> bool {
        context.is_secure_context.get()
    }

    /// Sets whether `context`'s realm is a secure context.
    pub fn set_context_is_secure_context(
        &self,
        context: Gc<'gc, ExecutionContext>,
        is_secure_context: bool,
    ) {
        context.is_secure_context.set(is_secure_context);
    }

    /// `context`'s time origin, in milliseconds since the DOM was made
    /// (what `now_in` counts from).
    pub fn context_time_origin(&self, context: Gc<'gc, ExecutionContext>) -> f64 {
        context.time_origin.get()
    }

    /// The time since `context`'s time origin (the DOM's start with none),
    /// in milliseconds: an event's time stamp.
    pub fn now_in(&self, context: Option<Gc<'gc, ExecutionContext>>) -> f64 {
        let now = self.origin.elapsed().as_secs_f64() * 1000.0;
        context.map_or(now, |context| now - context.time_origin.get())
    }

    /// `url` stands for `data` now, for as long as `context`'s realm lives
    /// (`BlobUrlRequest::Register`, for its global's document, or for a
    /// worker's global).
    pub fn register_context_blob_url(
        &self,
        context: Gc<'gc, ExecutionContext>,
        url: String,
        data: crate::BlobData,
    ) {
        let document = match context.worker.get(self.gc) {
            Some(_) => None,
            None => match self.context_document(context) {
                Some(document) => Some(self.node_id(document)),
                None => return,
            },
        };
        self.request_blob_url(crate::BlobUrlRequest::Register {
            document,
            url,
            data,
        });
    }

    /// `url` stands for nothing now, requested from `context`'s realm
    /// (`BlobUrlRequest::Revoke`, for its global's document, or for a
    /// worker's global).
    pub fn revoke_context_blob_url(&self, context: Gc<'gc, ExecutionContext>, url: String) {
        let document = match context.worker.get(self.gc) {
            Some(_) => None,
            None => match self.context_document(context) {
                Some(document) => Some(self.node_id(document)),
                None => return,
            },
        };
        self.request_blob_url(crate::BlobUrlRequest::Revoke { document, url });
    }

    /// `window`'s execution context.
    pub fn window_context(&self, window: Gc<'gc, Window>) -> Gc<'gc, ExecutionContext> {
        window
            .context
            .get(self.gc)
            .expect("a window has its execution context")
    }
}
