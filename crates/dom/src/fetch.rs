//! Fetch's `Request` (Blink's `core/fetch/request.h`, with its
//! `FetchRequestData`) and `Response` (`response.h`, with its
//! `FetchResponseData`): what the DOM keeps of them, and a `fetch()`
//! in flight (`FetchRecord`, which its execution context keeps until its
//! response comes or it is aborted; Blink's `FetchManager::Loader`). A
//! body is whole bytes, shared (`Arc<[u8]>`, as a `Blob`'s), read at most
//! once (no streams). Fetch's algorithms are `dom_api`'s.

use std::cell::Cell;
use std::collections::HashMap;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, EventTargetImpl, Headers, sites};

/// Fetch §4.5 / W3C Beacon per-context in-flight keepalive payload limit
/// (64 KiB, Blink's `ResourceFetcher::kDefaultKeepaliveBytesLimit`).
pub const MAX_KEEPALIVE_BYTES: usize = 65_536;

/// Per-[`crate::ExecutionContext`] in-flight keepalive byte accounting shared
/// by `fetch(..., { keepalive: true })` and `navigator.sendBeacon()`.
#[derive(Default)]
pub(crate) struct KeepaliveBudget {
    total_bytes: usize,
    inflight: HashMap<u64, usize>,
}

/// Fetch's response type (`Response.type`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ResponseType {
    Basic,
    Cors,
    #[default]
    Default,
    Error,
    Opaque,
    OpaqueRedirect,
}

/// A response's data (Fetch's response, the parts `Response` exposes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResponseData {
    pub response_type: ResponseType,
    /// Its URL list's last entry, serialized; none for a response made by
    /// script (an empty URL list).
    pub url: Option<String>,
    /// Whether its URL list has more than one entry.
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    /// Its body's payload; none for a null body or a stream-backed body.
    pub body: Option<crate::BodyData>,
    /// True when the body source is an external stream held in `Response`'s
    /// `body_stream` slot rather than inline or blob-backed `BodyData`.
    pub body_is_stream: bool,
    /// Whether its body was read (Fetch's "disturbed").
    pub body_used: bool,
}

impl Default for ResponseData {
    /// Fetch's new response: status 200, a null body.
    fn default() -> Self {
        Self {
            response_type: ResponseType::Default,
            url: None,
            redirected: false,
            status: 200,
            status_text: String::new(),
            body: None,
            body_is_stream: false,
            body_used: false,
        }
    }
}

/// Fetch's request mode (`Request.mode`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestMode {
    Navigate,
    SameOrigin,
    #[default]
    NoCors,
    Cors,
}

/// Fetch's request credentials mode (`Request.credentials`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestCredentials {
    Omit,
    #[default]
    SameOrigin,
    Include,
}

/// Fetch's request cache mode (`Request.cache`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestCache {
    #[default]
    Default,
    NoStore,
    Reload,
    NoCache,
    ForceCache,
    OnlyIfCached,
}

/// Fetch's request redirect mode (`Request.redirect`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestRedirect {
    #[default]
    Follow,
    Error,
    Manual,
}

/// Fetch's request priority (`RequestInit.priority`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RequestPriority {
    High,
    Low,
    #[default]
    Auto,
}

pub use site::ReferrerPolicy;

/// Fetch's request referrer.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Referrer {
    NoReferrer,
    /// The client's (`about:client`): its document's URL, when sent.
    #[default]
    Client,
    Url(String),
}

/// A request's data (Fetch's request, the parts `Request` exposes).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequestData {
    /// Normalized, a `ByteString`.
    pub method: String,
    /// Its current URL, serialized.
    pub url: String,
    pub referrer: Referrer,
    /// Referrer Policy's value (`Default` for `""`).
    pub referrer_policy: ReferrerPolicy,
    pub mode: RequestMode,
    pub credentials: RequestCredentials,
    pub cache: RequestCache,
    pub redirect: RequestRedirect,
    pub integrity: String,
    pub keepalive: bool,
    pub priority: RequestPriority,
    /// Its body's payload; none for a null body or a stream-backed body.
    pub body: Option<crate::BodyData>,
    /// True when the body source is an external stream held in `Request`'s
    /// `body_stream` slot rather than inline or blob-backed `BodyData`.
    pub body_is_stream: bool,
    /// Whether its body was read (Fetch's "disturbed").
    pub body_used: bool,
}

impl Default for RequestData {
    /// A `GET` of no URL: what a `Request` holds while it is read.
    fn default() -> Self {
        Self {
            method: "GET".to_owned(),
            url: String::new(),
            referrer: Referrer::Client,
            referrer_policy: ReferrerPolicy::Default,
            mode: RequestMode::NoCors,
            credentials: RequestCredentials::SameOrigin,
            cache: RequestCache::Default,
            redirect: RequestRedirect::Follow,
            integrity: String::new(),
            keepalive: false,
            priority: RequestPriority::Auto,
            body: None,
            body_is_stream: false,
            body_used: false,
        }
    }
}

#[derive(GcObject)]
pub struct Request {
    /// Its relevant global's execution context: that of the realm that
    /// made it.
    context: Member<crate::ExecutionContext>,
    /// Its `headers` and `signal`: made with it, never changed.
    headers: Member<Headers>,
    signal: Member<EventTargetImpl>,
    /// Taken out while it is read or changed, and put back.
    data: LocalExternal<Cell<RequestData>>,
    /// Engine-owned stream handle (in JS, the `ReadableStream` instance;
    /// initialized empty and populated lazily for static `BodyData`).
    body_stream: JsEdge,
    wrapper: JsEdge,
}

#[derive(GcObject)]
pub struct Response {
    /// Its relevant global's execution context, as a request's.
    context: Member<crate::ExecutionContext>,
    headers: Member<Headers>,
    /// The signal of the `fetch()` it came from, if it did: once that
    /// aborts, its body can't be read (Blink errors the body's stream).
    signal: Member<EventTargetImpl>,
    data: LocalExternal<Cell<ResponseData>>,
    /// Engine-owned stream handle (in JS, the `ReadableStream` instance;
    /// initialized empty and populated lazily for static `BodyData`).
    body_stream: JsEdge,
    wrapper: JsEdge,
}

/// A `fetch()` in flight: its execution context (its request's realm's,
/// a window's or a worker's), its number
/// (what the host's request and its response go by), its promise's number,
/// its request's signal, and what its response is made with (its redirect
/// mode and credentials mode).
#[derive(GcObject)]
pub struct FetchRecord {
    context: Member<crate::ExecutionContext>,
    signal: Member<EventTargetImpl>,
    id: Cell<u64>,
    promise: Cell<u64>,
    redirect: Cell<u8>,
    credentials: Cell<u8>,
    /// Snapshotted Subresource Integrity metadata (`Request.integrity`):
    /// `None` when empty so non-SRI fetches incur no heap allocation.
    integrity: LocalExternal<Cell<Option<Box<str>>>>,
}

/// A `fetch()`'s request for the host to send (Fetch's "fetch", the parts
/// the network takes): its number, its document's (the one whose window
/// fetches; none for a worker's, its engine's one global), and the request;
/// the body as the request had it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchRequest {
    pub id: u64,
    pub document: Option<crate::NodeId>,
    pub url: String,
    pub method: String,
    /// One per name, the values joined (Blink's `FetchHeaderList` sends
    /// them so).
    pub headers: Vec<(String, String)>,
    pub body: Option<crate::BodyData>,
    pub mode: RequestMode,
    pub credentials: RequestCredentials,
    pub redirect: RequestRedirect,
    pub cache: RequestCache,
    /// The fetching global's origin, serialized (`null` for an opaque
    /// one).
    pub initiator: String,
    /// Candidate referrer URL before policy stripping (`None` for
    /// `"no-referrer"` or local/opaque clients).
    pub referrer: Option<String>,
    /// Request-level referrer policy (`Default` falls back to the environment
    /// `PolicyContainer`).
    pub referrer_policy: ReferrerPolicy,
    /// Fetch's keepalive flag: the request is to be sent though its
    /// document goes first.
    pub keepalive: bool,
    /// Fetch's `use-CORS-preflight` flag (forced `OPTIONS` preflight when
    /// `XMLHttpRequest.upload` has event listeners).
    pub use_cors_preflight: bool,
    /// True when originated by `XMLHttpRequest` (uses streaming `data_pipe`
    /// response delivery and reports DevTools resource type `"XHR"` while
    /// keeping `Sec-Fetch-Dest: empty`).
    pub is_xhr: bool,
    /// True when originated by `navigator.sendBeacon()` (fire-and-forget
    /// keepalive `POST` using non-streaming completion and DevTools resource
    /// type `"Ping"` while keeping `Sec-Fetch-Dest: empty`).
    pub is_beacon: bool,
    /// Snapshotted Subresource Integrity metadata (`Request.integrity`): empty
    /// when absent (and for XHR / `sendBeacon`).
    pub integrity: String,
    /// Whether `ResourceRequest::upgrade_if_insecure` must be set so `net`
    /// upgrades insecure redirect hops under `upgrade-insecure-requests`.
    pub upgrade_if_insecure: bool,
}

impl FetchRequest {
    /// What `performance` says asked for it.
    pub fn resource_initiator(&self) -> crate::ResourceInitiator {
        if self.is_xhr {
            crate::ResourceInitiator::XmlHttpRequest
        } else if self.is_beacon {
            crate::ResourceInitiator::Beacon
        } else {
            crate::ResourceInitiator::Fetch
        }
    }
}

/// What the host is to do with `fetch()`'s requests, in order: the DOM's
/// queue, which the engine takes (`Cx::take_fetch_requests`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchHostRequest {
    Start(FetchRequest),
    /// The request of the fetch the number names, aborted: cancelled, if
    /// it went.
    Cancel(u64),
    /// A request its document's CSP or Mixed Content policy refused (told to
    /// its console as it was asked for): never sent, its fetch fails as
    /// one the network failed would (Fetch's main fetch, a network error).
    Refused(FetchRequest, crate::RefusalReason),
}

/// A `fetch()`'s request that the host sent (`Dom::note_fetch_sent`): its
/// fetch's number, its document's, and its URL. The DOM's own record of it,
/// which the host reads its responses by: one owner, the engine's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentFetch {
    pub fetch: u64,
    pub document: crate::NodeId,
    pub url: String,
    pub keepalive: bool,
    pub is_xhr: bool,
    pub is_beacon: bool,
}

impl crate::Dom {
    /// The host sent the request of `sent.fetch` as `request_id`: its
    /// response comes by that number.
    pub fn note_fetch_sent(&self, request_id: u64, sent: SentFetch) {
        self.changes
            .sent_fetches
            .borrow_mut()
            .insert(request_id, sent);
    }

    /// The fetch whose request is `request_id`, if one is.
    pub fn sent_fetch(&self, request_id: u64) -> Option<SentFetch> {
        self.changes.sent_fetches.borrow().get(&request_id).cloned()
    }

    /// The fetch whose request is `request_id`, its request answered or
    /// cancelled.
    pub fn take_sent_fetch(&self, request_id: u64) -> Option<SentFetch> {
        self.changes.sent_fetches.borrow_mut().remove(&request_id)
    }

    /// The request of the fetch numbered `fetch`, if it was sent.
    pub fn request_of_fetch(&self, fetch: u64) -> Option<u64> {
        self.changes
            .sent_fetches
            .borrow()
            .iter()
            .find(|(_, sent)| sent.fetch == fetch)
            .map(|(&request_id, _)| request_id)
    }

    /// Every fetch's request sent, by request.
    pub fn sent_fetches(&self) -> Vec<(u64, SentFetch)> {
        self.changes
            .sent_fetches
            .borrow()
            .iter()
            .map(|(&request_id, sent)| (request_id, sent.clone()))
            .collect()
    }

    /// How many of the requests sent are `document`'s.
    pub fn sent_fetches_of(&self, document: crate::NodeId) -> usize {
        self.changes
            .sent_fetches
            .borrow()
            .values()
            .filter(|sent| sent.document == document)
            .count()
    }
}

/// An image's request that the host sent (`Dom::note_image_sent`): its
/// cache key (`url`, `cors`, `origin`) and the document that asked for it.
/// The DOM's own record of it, which the host reads its response by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentImage {
    pub key: crate::ImageCacheKey,
    pub document: crate::NodeId,
}

impl crate::Dom {
    /// The host sent the request of the image `sent` as `request_id`.
    pub fn note_image_sent(&self, request_id: u64, sent: SentImage) {
        self.changes
            .sent_images
            .borrow_mut()
            .insert(request_id, sent);
    }

    /// The image whose request is `request_id`, if one is.
    pub fn sent_image(&self, request_id: u64) -> Option<SentImage> {
        self.changes.sent_images.borrow().get(&request_id).cloned()
    }

    /// The image whose request is `request_id`, its request answered.
    pub fn take_sent_image(&self, request_id: u64) -> Option<SentImage> {
        self.changes.sent_images.borrow_mut().remove(&request_id)
    }

    /// How many of the images' requests sent are `document`'s.
    pub fn sent_images_of(&self, document: crate::NodeId) -> usize {
        self.changes
            .sent_images
            .borrow()
            .values()
            .filter(|sent| sent.document == document)
            .count()
    }
}

/// A queued script's request that the host sent (`Dom::note_script_sent`):
/// its URL, the number it was queued by (`ScriptFetch::key`), the document
/// that asked, its `charset` attribute's label, and whether it is a
/// module's or a wasm component's. The DOM's own record of it, which the
/// host reads its response by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentScript {
    pub url: String,
    pub key: u64,
    pub document: crate::NodeId,
    pub charset: Option<String>,
    pub module: Option<crate::ModuleType>,
    pub wasm: bool,
    /// What its document's policies were asked of besides its URL, asked
    /// again at each redirect.
    pub metadata: site::csp::FetchMetadata,
    /// Snapshotted Subresource Integrity metadata (`<script integrity>` or
    /// `<link rel=modulepreload integrity>`): verified once the body arrives.
    pub integrity: String,
}

impl crate::Dom {
    /// The host sent the request of the script `sent` as `request_id`.
    pub fn note_script_sent(&self, request_id: u64, sent: SentScript) {
        self.changes
            .sent_scripts
            .borrow_mut()
            .insert(request_id, sent);
    }

    /// The script whose request is `request_id`, if one is.
    pub fn sent_script(&self, request_id: u64) -> Option<SentScript> {
        self.changes.sent_scripts.borrow().get(&request_id).cloned()
    }

    /// The script whose request is `request_id`, its request answered.
    pub fn take_sent_script(&self, request_id: u64) -> Option<SentScript> {
        self.changes.sent_scripts.borrow_mut().remove(&request_id)
    }

    /// How many of the scripts' requests sent are `document`'s.
    pub fn sent_scripts_of(&self, document: crate::NodeId) -> usize {
        self.changes
            .sent_scripts
            .borrow()
            .values()
            .filter(|sent| sent.document == document)
            .count()
    }
}

/// What `Cx::take_unwanted_loads` took.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct UnwantedLoads {
    /// The requests for the host to cancel.
    pub requests: Vec<u64>,
    /// Whether one was a sheet that blocked scripts: the parser's script,
    /// or the deferred scripts, it held back may run now (no response
    /// comes to let them).
    pub scripts_unblocked: bool,
}

impl<'gc> Cx<'_, 'gc> {
    /// The requests of the DOM's loads that no one waits for any more, for
    /// the host to cancel, looked at after a task (Blink's
    /// `ResourceLoader::ScheduleCancel`, a timer of no delay that cancels a
    /// loader still loading only if it has no client by then: one wanted
    /// again within the task goes on): images no element of a document
    /// still there waits for, nor a background (`take_unwanted_images`);
    /// `<link>`s' sheets (`take_unwanted_sheets`); the scripts of
    /// documents gone or discarded. An `<img>` taken out of its document
    /// loads on and fires `load`, and HTML runs a script taken out: their
    /// removal alone doesn't make them unwanted. Each that `ours` says is
    /// its caller's is taken, no longer recorded, the rest left for
    /// another caller.
    pub fn take_unwanted_loads(&self, mut ours: impl FnMut(u64) -> bool) -> UnwantedLoads {
        let mut requests = self.take_unwanted_images(&mut ours);
        let (sheets, scripts_unblocked) = self.take_unwanted_sheets(&mut ours);
        requests.extend(sheets);
        requests.extend(self.take_unwanted_scripts(&mut ours));
        UnwantedLoads {
            requests,
            scripts_unblocked,
        }
    }

    /// The scripts loading whose documents are gone or discarded: each
    /// that `ours` says is its caller's taken, its element no longer
    /// waiting for it. Every script loading is looked at: those of a page
    /// loading are tens.
    fn take_unwanted_scripts(&self, mut ours: impl FnMut(u64) -> bool) -> Vec<u64> {
        let sent: Vec<(u64, crate::NodeId)> = self
            .changes
            .sent_scripts
            .borrow()
            .iter()
            .map(|(&request_id, sent)| (request_id, sent.document))
            .collect();
        let mut taken = Vec::new();
        for (request_id, document) in sent {
            let wanted = self
                .node_by_id(document)
                .is_some_and(|document| !self.is_discarded(document));
            if wanted || !ours(request_id) {
                continue;
            }
            let sent = self.changes.sent_scripts.borrow_mut().remove(&request_id);
            if let Some(sent) = sent
                && sent.module.is_none()
            {
                self.changes.scripts.forget_fetch(sent.key);
            }
            taken.push(request_id);
        }
        taken
    }
}

/// What a `FetchRecord` says of its fetch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FetchState {
    pub id: u64,
    pub promise: u64,
    pub redirect: RequestRedirect,
    pub credentials: RequestCredentials,
}

const REDIRECTS: [RequestRedirect; 3] = [
    RequestRedirect::Follow,
    RequestRedirect::Error,
    RequestRedirect::Manual,
];
const CREDENTIALS: [RequestCredentials; 3] = [
    RequestCredentials::Omit,
    RequestCredentials::SameOrigin,
    RequestCredentials::Include,
];

impl<'gc> Cx<'_, 'gc> {
    /// A new `Request` of `context`'s realm.
    pub fn create_request(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        data: RequestData,
        headers: Gc<'gc, Headers>,
        signal: Gc<'gc, EventTargetImpl>,
    ) -> Gc<'gc, Request> {
        self.gc.alloc_in(
            &sites::OTHER,
            RequestInit {
                context: Some(context),
                headers: Some(headers),
                signal: Some(signal),
                data: LocalExternal::new(Cell::new(data)),
                body_stream: (),
                wrapper: (),
            },
        )
    }

    /// `f` with `request`'s data, which it may change.
    pub fn with_request_data<R>(
        &self,
        request: Gc<'gc, Request>,
        f: impl FnOnce(&mut RequestData) -> R,
    ) -> R {
        let cell = &*request.into_ref().data;
        let mut data = cell.take();
        let result = f(&mut data);
        cell.set(data);
        result
    }

    pub fn request_headers(&self, request: Gc<'gc, Request>) -> Gc<'gc, Headers> {
        request.headers.get(self.gc).expect("a request's headers")
    }

    pub fn request_signal(&self, request: Gc<'gc, Request>) -> Gc<'gc, EventTargetImpl> {
        request.signal.get(self.gc).expect("a request's signal")
    }

    pub fn request_context(&self, request: Gc<'gc, Request>) -> Gc<'gc, crate::ExecutionContext> {
        request
            .context
            .get(self.gc)
            .expect("a request's execution context")
    }

    /// A new `Response` of `context`'s realm, of no `fetch()`.
    pub fn create_response(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        data: ResponseData,
        headers: Gc<'gc, Headers>,
    ) -> Gc<'gc, Response> {
        self.gc.alloc_in(
            &sites::OTHER,
            ResponseInit {
                context: Some(context),
                headers: Some(headers),
                signal: None,
                data: LocalExternal::new(Cell::new(data)),
                body_stream: (),
                wrapper: (),
            },
        )
    }

    /// `f` with `response`'s data, which it may change.
    pub fn with_response_data<R>(
        &self,
        response: Gc<'gc, Response>,
        f: impl FnOnce(&mut ResponseData) -> R,
    ) -> R {
        let cell = &*response.into_ref().data;
        let mut data = cell.take();
        let result = f(&mut data);
        cell.set(data);
        result
    }

    pub fn response_headers(&self, response: Gc<'gc, Response>) -> Gc<'gc, Headers> {
        response.headers.get(self.gc).expect("a response's headers")
    }

    pub fn response_context(
        &self,
        response: Gc<'gc, Response>,
    ) -> Gc<'gc, crate::ExecutionContext> {
        response
            .context
            .get(self.gc)
            .expect("a response's execution context")
    }

    /// The signal of the `fetch()` `response` came from, if it did.
    pub fn response_signal(&self, response: Gc<'gc, Response>) -> Option<Gc<'gc, EventTargetImpl>> {
        response.signal.get(self.gc)
    }

    pub fn set_response_signal(
        &self,
        response: Gc<'gc, Response>,
        signal: Gc<'gc, EventTargetImpl>,
    ) {
        response.signal.set(self.gc, Some(signal));
    }

    /// A new `fetch()` of `context`'s in flight, its request's signal
    /// `signal`, its promise `promise`: its execution context keeps it, and
    /// the signal's abort algorithms have it. Its number is the DOM's next.
    pub fn add_fetch(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        signal: Gc<'gc, EventTargetImpl>,
        promise: u64,
        redirect: RequestRedirect,
        credentials: RequestCredentials,
        integrity: Option<&str>,
    ) -> Gc<'gc, FetchRecord> {
        let id = self.new_promise_number();
        let integrity = integrity.filter(|s| !s.is_empty()).map(Box::from);
        let record = self.gc.alloc_in(
            &sites::OTHER,
            FetchRecordInit {
                context: Some(context),
                signal: Some(signal),
                id: Cell::new(id),
                promise: Cell::new(promise),
                redirect: Cell::new(index_of(&REDIRECTS, redirect)),
                credentials: Cell::new(index_of(&CREDENTIALS, credentials)),
                integrity: LocalExternal::new(Cell::new(integrity)),
            },
        );
        let fetches = match context.fetches.get(self.gc) {
            Some(fetches) => fetches,
            None => {
                let fetches = HeapVector::new(self.gc, 1);
                context.fetches.set(self.gc, Some(fetches));
                fetches
            }
        };
        fetches.push(self.gc, record);
        self.add_fetch_abort_algorithm(signal, record);
        record
    }

    pub fn fetch_state(&self, record: Gc<'gc, FetchRecord>) -> FetchState {
        FetchState {
            id: record.id.get(),
            promise: record.promise.get(),
            redirect: REDIRECTS[usize::from(record.redirect.get())],
            credentials: CREDENTIALS[usize::from(record.credentials.get())],
        }
    }

    pub fn fetch_context(&self, record: Gc<'gc, FetchRecord>) -> Gc<'gc, crate::ExecutionContext> {
        record
            .context
            .get(self.gc)
            .expect("a fetch's execution context")
    }

    pub fn fetch_signal(&self, record: Gc<'gc, FetchRecord>) -> Gc<'gc, EventTargetImpl> {
        record.signal.get(self.gc).expect("a fetch's signal")
    }

    /// Takes the snapshotted SRI `integrity` string from `record` (once, on
    /// response handover).
    pub fn take_fetch_integrity(&self, record: Gc<'gc, FetchRecord>) -> Option<String> {
        record.into_ref().integrity.take().map(String::from)
    }

    /// `context`'s fetch in flight numbered `id`, if it has it.
    pub fn context_fetch(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        id: u64,
    ) -> Option<Gc<'gc, FetchRecord>> {
        let fetches = context.fetches.get(self.gc)?;
        (0..fetches.len())
            .filter_map(|index| fetches.get(self.gc, index))
            .find(|record| record.id.get() == id)
    }

    /// `record` no longer in flight (its response came, or it was
    /// aborted): its execution context lets it go, its signal's
    /// algorithms too. Whether it was in flight.
    pub fn finish_fetch(&self, record: Gc<'gc, FetchRecord>) -> bool {
        let Some(fetches) = self.fetch_context(record).fetches.get(self.gc) else {
            return false;
        };
        let Some(index) = (0..fetches.len()).find(|&index| {
            fetches
                .get(self.gc, index)
                .is_some_and(|other| Gc::ptr_eq(other, record))
        }) else {
            return false;
        };
        fetches.remove(self.gc, index);
        self.remove_fetch_abort_algorithm(self.fetch_signal(record), record);
        true
    }

    /// Returns whether `context` can reserve `bytes` within the shared 64 KiB
    /// keepalive payload budget without mutating it. Zero-byte payloads always
    /// fit even when the budget is already full (Fetch §4.5 / W3C Beacon).
    pub fn can_reserve_keepalive_bytes(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        bytes: u64,
    ) -> bool {
        if bytes == 0 {
            return true;
        }
        let Ok(bytes) = usize::try_from(bytes) else {
            return false;
        };
        let cell = &*context.into_ref().keepalive_budget;
        let budget = cell.take();
        let allowed = budget
            .total_bytes
            .checked_add(bytes)
            .is_some_and(|next| next <= MAX_KEEPALIVE_BYTES);
        cell.set(budget);
        allowed
    }

    /// Reserves `bytes` against `context`'s shared 64 KiB keepalive budget
    /// under `fetch_id`, returning `false` without mutating state if the quota
    /// would be exceeded. Zero-byte payloads always succeed without inserting
    /// an entry.
    pub fn try_reserve_keepalive_bytes(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        fetch_id: u64,
        bytes: u64,
    ) -> bool {
        if bytes == 0 {
            return true;
        }
        let Ok(bytes) = usize::try_from(bytes) else {
            return false;
        };
        let cell = &*context.into_ref().keepalive_budget;
        let mut budget = cell.take();
        let allowed = budget
            .total_bytes
            .checked_add(bytes)
            .is_some_and(|next| next <= MAX_KEEPALIVE_BYTES);
        if allowed {
            // `allowed` checked `total_bytes + bytes <= MAX_KEEPALIVE_BYTES`.
            budget.total_bytes = budget.total_bytes.saturating_add(bytes);
            if let Some(prev) = budget.inflight.insert(fetch_id, bytes) {
                budget.total_bytes = budget.total_bytes.saturating_sub(prev);
            }
        }
        cell.set(budget);
        allowed
    }

    /// Releases any in-flight keepalive bytes reserved under `fetch_id` in
    /// `context` (idempotent). Returns `true` if a reservation existed.
    pub fn release_keepalive_bytes(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        fetch_id: u64,
    ) -> bool {
        let cell = &*context.into_ref().keepalive_budget;
        let mut budget = cell.take();
        let released = if let Some(bytes) = budget.inflight.remove(&fetch_id) {
            budget.total_bytes = budget.total_bytes.saturating_sub(bytes);
            true
        } else {
            false
        };
        cell.set(budget);
        released
    }

    /// Current total in-flight keepalive bytes reserved in `context`.
    pub fn inflight_keepalive_bytes(&self, context: Gc<'gc, crate::ExecutionContext>) -> usize {
        let cell = &*context.into_ref().keepalive_budget;
        let budget = cell.take();
        let total = budget.total_bytes;
        cell.set(budget);
        total
    }

    /// Whether the Content Security Policy of `context` (its window's
    /// document's or its worker's global's) lets `request` go
    /// (`connect-src`), each policy that refuses it told to its console: a
    /// `fetch()`'s, an XHR's (a synchronous one's too) or a beacon's.
    pub fn csp_allows_fetch(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        request: &FetchRequest,
    ) -> bool {
        self.csp_context(context).is_none_or(|at| {
            self.csp_allows_request(
                at,
                site::csp::RequestDestination::Empty,
                &site::csp::FetchMetadata::default(),
                &request.url,
            )
        })
    }

    /// Whether Mixed Content Level 2 lets `request` proceed in `context`.
    pub fn mixed_content_allows_fetch(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        kind: site::mixed_content::ResourceKind,
        request: &FetchRequest,
    ) -> bool {
        self.csp_context(context)
            .is_none_or(|at| self.mixed_content_allows_request(at, kind, &request.url))
    }

    /// A request of `context`'s for the host, queued; applies Fetch §4.1
    /// (`upgrade-insecure-requests`, then `connect-src` CSP with `Report-Only`
    /// on the pre-upgrade URL, then Mixed Content). Refused requests are
    /// recorded as refused, never sent (Blink's `FetchManager::Loader::Start`).
    pub fn request_fetch(
        &self,
        context: Gc<'gc, crate::ExecutionContext>,
        mut request: FetchRequest,
    ) {
        let kind = if request.is_xhr {
            site::mixed_content::ResourceKind::Xhr
        } else if request.is_beacon {
            site::mixed_content::ResourceKind::Beacon
        } else {
            site::mixed_content::ResourceKind::Fetch
        };
        let mut pre_upgrade_url: Option<String> = None;
        if let Some(at) = self.csp_context(context) {
            let prepared = self.prepare_request_url(at, kind, &request.url);
            request.url = prepared.url;
            request.upgrade_if_insecure = prepared.upgrade_if_insecure;
            pre_upgrade_url = prepared.pre_upgrade_url;
        }
        let csp_ok = self.csp_context(context).is_none_or(|at| {
            self.csp_allows_request_with_pre_upgrade(
                at,
                site::csp::RequestDestination::Empty,
                &site::csp::FetchMetadata::default(),
                &request.url,
                pre_upgrade_url.as_deref(),
            )
        });
        let request = if !csp_ok {
            FetchHostRequest::Refused(request, crate::RefusalReason::Csp)
        } else if !self.mixed_content_allows_fetch(context, kind, &request) {
            FetchHostRequest::Refused(request, crate::RefusalReason::MixedContent)
        } else {
            self.asked_for_load(crate::StackAsker::Fetch(request.id));
            FetchHostRequest::Start(request)
        };
        self.queue_fetch_request(request);
    }

    /// The request of the fetch numbered `fetch`, which is no longer
    /// waited for, cancelled by the host.
    pub fn cancel_fetch_request(&self, fetch: u64) {
        self.queue_fetch_request(FetchHostRequest::Cancel(fetch));
    }

    fn queue_fetch_request(&self, request: FetchHostRequest) {
        let state = &self.changes.frames.fetches;
        let mut requests = state.take();
        requests.push(request);
        state.set(requests);
        self.changes
            .microtasks
            .set(self.changes.microtasks.get() | crate::Microtasks::FETCHES);
    }

    /// The `fetch()` requests queued since the last time, in order, taken.
    pub fn take_fetch_requests(&self) -> Vec<FetchHostRequest> {
        self.changes.frames.fetches.take()
    }

    /// The engine-owned edge holding `request`'s materialized or caller-supplied
    /// body stream (empty until accessed for static `BodyData`).
    pub fn request_body_stream_edge(&self, request: Gc<'gc, Request>) -> &'gc JsEdge {
        &request.into_ref().body_stream
    }

    /// The engine-owned edge holding `response`'s materialized or caller-supplied
    /// body stream (empty until accessed for static `BodyData`).
    pub fn response_body_stream_edge(&self, response: Gc<'gc, Response>) -> &'gc JsEdge {
        &response.into_ref().body_stream
    }

    pub(crate) fn request_wrapper_edge(&self, request: Gc<'gc, Request>) -> &'gc JsEdge {
        &request.into_ref().wrapper
    }

    pub(crate) fn response_wrapper_edge(&self, response: Gc<'gc, Response>) -> &'gc JsEdge {
        &response.into_ref().wrapper
    }
}

fn index_of<T: PartialEq>(all: &[T], value: T) -> u8 {
    let index = all
        .iter()
        .position(|other| *other == value)
        .expect("one of them");
    u8::try_from(index).expect("a few")
}
