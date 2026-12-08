//! Fetch's `Request` (Blink's `core/fetch/request.h`, with its
//! `FetchRequestData`) and `Response` (`response.h`, with its
//! `FetchResponseData`): what the DOM keeps of them, and a `fetch()`
//! in flight (`FetchRecord`, which its execution context keeps until its
//! response comes or it is aborted; Blink's `FetchManager::Loader`). A
//! body is whole bytes, shared (`Arc<[u8]>`, as a `Blob`'s), read at most
//! once (no streams). Fetch's algorithms are `dom_api`'s.

use std::cell::Cell;
use std::sync::Arc;

use elise::{Gc, GcObject, HeapVector, JsEdge, LocalExternal, Member};

use crate::{Cx, EventTargetImpl, Headers, sites};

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
    /// Its body's bytes; none for a null body.
    pub body: Option<Arc<[u8]>>,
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

/// W3C Referrer Policy value held on DOM documents, workers, and fetch
/// requests (mirrors `protocol::network::ReferrerPolicy` without coupling
/// `dom` to IPC/wire serialization).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum ReferrerPolicy {
    #[default]
    Default = 0,
    NoReferrer = 1,
    NoReferrerWhenDowngrade = 2,
    SameOrigin = 3,
    Origin = 4,
    StrictOrigin = 5,
    OriginWhenCrossOrigin = 6,
    StrictOriginWhenCrossOrigin = 7,
    UnsafeUrl = 8,
}

impl ReferrerPolicy {
    /// Parses a W3C Referrer Policy token ASCII case-insensitively (HTML's
    /// `referrerpolicy` enumerated attribute states; returns `None` for the
    /// empty string or any unknown token).
    pub fn parse_token(value: &str) -> Option<Self> {
        if value.eq_ignore_ascii_case("no-referrer") {
            Some(Self::NoReferrer)
        } else if value.eq_ignore_ascii_case("no-referrer-when-downgrade") {
            Some(Self::NoReferrerWhenDowngrade)
        } else if value.eq_ignore_ascii_case("same-origin") {
            Some(Self::SameOrigin)
        } else if value.eq_ignore_ascii_case("origin") {
            Some(Self::Origin)
        } else if value.eq_ignore_ascii_case("strict-origin") {
            Some(Self::StrictOrigin)
        } else if value.eq_ignore_ascii_case("origin-when-cross-origin") {
            Some(Self::OriginWhenCrossOrigin)
        } else if value.eq_ignore_ascii_case("strict-origin-when-cross-origin") {
            Some(Self::StrictOriginWhenCrossOrigin)
        } else if value.eq_ignore_ascii_case("unsafe-url") {
            Some(Self::UnsafeUrl)
        } else {
            None
        }
    }

    /// Resolves [`Self::Default`] to the W3C default referrer policy
    /// (`strict-origin-when-cross-origin`).
    pub const fn effective(self) -> Self {
        match self {
            Self::Default => Self::StrictOriginWhenCrossOrigin,
            other => other,
        }
    }

    /// Returns `self` unless it is [`Self::Default`], in which case `fallback`
    /// is returned.
    pub const fn or_fallback(self, fallback: Self) -> Self {
        match self {
            Self::Default => fallback,
            other => other,
        }
    }
}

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
    /// Its body's bytes; none for a null body.
    pub body: Option<Arc<[u8]>>,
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
    pub body: Option<Arc<[u8]>>,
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
}

/// What the host is to do with `fetch()`'s requests, in order: the DOM's
/// queue, which the engine takes (`Cx::take_fetch_requests`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchHostRequest {
    Start(FetchRequest),
    /// The request of the fetch the number names, aborted: cancelled, if
    /// it went.
    Cancel(u64),
}

/// A `fetch()`'s request that the host sent (`Dom::note_fetch_sent`): its
/// fetch's number, its document's, and its URL. The DOM's own record of it,
/// which the host reads its responses by: one owner, the engine's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentFetch {
    pub fetch: u64,
    pub document: crate::NodeId,
    pub url: String,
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
/// URL and the document that asked for it. The DOM's own record of it,
/// which the host reads its response by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SentImage {
    pub url: String,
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
    pub module: bool,
    pub wasm: bool,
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
    ) -> Gc<'gc, FetchRecord> {
        let id = self.new_promise_number();
        let record = self.gc.alloc_in(
            &sites::OTHER,
            FetchRecordInit {
                context: Some(context),
                signal: Some(signal),
                id: Cell::new(id),
                promise: Cell::new(promise),
                redirect: Cell::new(index_of(&REDIRECTS, redirect)),
                credentials: Cell::new(index_of(&CREDENTIALS, credentials)),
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

    /// A request for the host (`FetchHostRequest`), queued.
    pub fn request_fetch(&self, request: FetchHostRequest) {
        if let FetchHostRequest::Start(start) = &request {
            self.asked_for_load(crate::StackAsker::Fetch(start.id));
        }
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
