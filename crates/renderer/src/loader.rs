//! The renderer's requests to the browser's network (Blink's
//! `ResourceFetcher` handing loads to the frame's `URLLoaderFactory`): their
//! ids, unique in the renderer, so a response for a document that has gone
//! is recognised and dropped. And the blob URLs the renderer's realms
//! registered (`BlobUrls`). And which responses no classic script is, and
//! what a `fetch()` sends and gets, a window's or a worker's.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

use dom_api::FrameId;
use protocol::control_channel::BrowserSender;
use protocol::network::{
    CredentialsMode, LoadFlags, LoadResult, NetError, NetErrorCode, RedirectMode,
    RequestDestination, RequestMode, ResourceRequest, ResponseHead,
};
use protocol::renderer::{RendererHostMsg, RendererMsg};
use protocol::{BoundedUrl, LocalFrameToken};

use crate::resource_timing::{AskedResource, LoadEnd};

/// What DevTools calls `document`'s loader (`loaderId`): the navigation
/// that brought it; for one none brought (a child frame's first
/// `about:blank`, a `srcdoc` or `javascript:` URL's), the document's
/// number.
pub(crate) fn devtools_loader_id(
    loader: Option<dom::DocumentLoader>,
    document: dom::NodeId,
) -> String {
    loader.and_then(|loader| loader.navigation).map_or_else(
        || document.get().to_string(),
        |navigation| navigation.to_string(),
    )
}

/// What tells the thread that waits for load `request_id` (of `worker`'s,
/// if a worker's) that it failed with `error`, as the browser would: a
/// `streaming` one's end with the error, another's response the error.
pub(crate) fn load_failure(
    request_id: u64,
    worker: Option<protocol::WorkerToken>,
    streaming: bool,
    error: NetError,
) -> RendererMsg {
    if streaming {
        RendererMsg::ResourceComplete {
            request_id,
            worker,
            status: protocol::network::CompletionStatus {
                error: Some(error),
                encoded_body_length: 0,
                decoded_body_length: 0,
                completion_time: ipc::TimeTicks::now(),
            },
        }
    } else {
        RendererMsg::ResourceResponse {
            request_id,
            worker,
            result: Err(error),
        }
    }
}

/// Each in-flight request the render thread or a local root's load sink sent,
/// until it is answered or cancelled: its owning local root (so process-level
/// `ReceivedRedirect` and `ResourceResponse` messages route back to the right
/// local root) and, for requests started by the render thread, the URL asked
/// for (which the page's log names a failed load by; a `fetch()`'s URL is in
/// `Dom::sent_fetch`). And the loads that are over, till their documents'
/// `performance` is told of them ([`Self::take_ended`]).
///
/// Shared (`Rc<RefCell<...>>`) on the single main thread between `ThreadState`
/// and each local root's `RendererLoadSink`, and with the engine's stream sink:
/// loads end in calls script makes (an abort, a body let go of), where
/// nobody but the engine has the DOM. No borrow outlives one operation.
#[derive(Debug, Clone, Default)]
pub(crate) struct RequestUrls(Rc<RefCell<RequestTable>>);

#[derive(Debug, Default)]
struct RequestTable {
    requests: HashMap<u64, RequestRecord>,
    ended: Vec<dom::EndedLoad>,
}

#[derive(Debug)]
struct RequestRecord {
    local_root: LocalFrameToken,
    url: Option<String>,
    /// Its response comes as its head, then how it ended
    /// (`ResourceResponseHead`, `ResourceComplete`): a `fetch()`'s, an
    /// XHR's.
    streaming: bool,
    /// What its document's `performance` will tell of it; none if it tells
    /// nothing, or has been told.
    asked: Option<AskedResource>,
}

impl RequestUrls {
    /// Request `request_id`, `request`, is being sent on behalf of `local_root`,
    /// for nobody in the page.
    pub(crate) fn sent(
        &self,
        request_id: u64,
        local_root: LocalFrameToken,
        request: &ResourceRequest,
    ) {
        self.record(
            request_id,
            RequestRecord {
                local_root,
                url: Some(request.url.as_str().to_owned()),
                streaming: request.stream_response,
                asked: None,
            },
        );
    }

    /// Request `request_id` is being sent by `local_root`'s `LoadSink` (its
    /// URL is kept on the DOM's own record), its response `streaming` or
    /// all at once: for `asked`, if the page is told of it.
    pub(crate) fn sent_by_sink(
        &self,
        request_id: u64,
        local_root: LocalFrameToken,
        streaming: bool,
        asked: Option<AskedResource>,
    ) {
        self.record(
            request_id,
            RequestRecord {
                local_root,
                url: None,
                streaming,
                asked,
            },
        );
    }

    fn record(&self, request_id: u64, record: RequestRecord) {
        let earlier = self.0.borrow_mut().requests.insert(request_id, record);
        // Numbers come from the renderer's one count, never twice: an
        // earlier record is a bug that would end the wrong request.
        debug_assert!(earlier.is_none(), "request {request_id} sent twice");
    }

    /// What the browser would have sent had request `request_id`, in
    /// flight, failed to load (`NetErrorCode::Failed`): a streaming one's
    /// end with the error (after its head, its body's), another's response
    /// the error. None for one not in flight.
    pub(crate) fn failure(&self, request_id: u64) -> Option<RendererMsg> {
        let table = self.0.borrow();
        let record = table.requests.get(&request_id)?;
        let error = NetError::new(NetErrorCode::Failed, record.url.clone().unwrap_or_default());
        Some(load_failure(request_id, None, record.streaming, error))
    }

    /// What the browser would have sent had it refused request
    /// `request_id`, in flight, with `code` (`NetErrorCode::BlockedByCsp` or
    /// `NetErrorCode::BlockedByMixedContent`), as [`Self::failure`] has it:
    /// the renderer checks where a redirect leads itself. None for one not in
    /// flight.
    pub(crate) fn refusal(&self, request_id: u64, code: NetErrorCode) -> Option<RendererMsg> {
        let table = self.0.borrow();
        let record = table.requests.get(&request_id)?;
        let error = NetError::new(code, record.url.clone().unwrap_or_default());
        Some(load_failure(request_id, None, record.streaming, error))
    }
}

/// Maps a DOM-side request refusal reason to its corresponding `NetErrorCode`.
pub(crate) fn refusal_code(reason: dom::RefusalReason) -> NetErrorCode {
    match reason {
        dom::RefusalReason::Csp => NetErrorCode::BlockedByCsp,
        dom::RefusalReason::MixedContent => NetErrorCode::BlockedByMixedContent,
    }
}

impl RequestUrls {
    /// Which local root sent `request_id`, while it is still in flight.
    pub(crate) fn owner(&self, request_id: u64) -> Option<LocalFrameToken> {
        self.0
            .borrow()
            .requests
            .get(&request_id)
            .map(|record| record.local_root)
    }

    /// Request `request_id` was redirected by `response`, and goes on.
    pub(crate) fn redirected(&self, request_id: u64, response: &ResponseHead) {
        let mut table = self.0.borrow_mut();
        let record = table.requests.get_mut(&request_id);
        if let Some(asked) = record.and_then(|record| record.asked.as_mut()) {
            asked.redirected(response);
        }
    }

    /// Request `request_id`, in flight, ended as `end` says, for its
    /// document's `performance`: the first of several times counts, by whoever
    /// knows most of how it did.
    pub(crate) fn ended(&self, request_id: u64, end: &LoadEnd<'_>) {
        let mut table = self.0.borrow_mut();
        let record = table.requests.get_mut(&request_id);
        if let Some(asked) = record.and_then(|record| record.asked.take()) {
            table.ended.push(asked.ended(end));
        }
    }

    /// The load of `asked`, which was never in the table, ended as `end` says.
    pub(crate) fn ended_unsent(&self, asked: Option<AskedResource>, end: &LoadEnd<'_>) {
        if let Some(asked) = asked {
            self.0.borrow_mut().ended.push(asked.ended(end));
        }
    }

    /// `asked` was refused by its document's policy, and never sent.
    pub(crate) fn refused(&self, asked: Option<AskedResource>) {
        if let Some(asked) = asked {
            self.0.borrow_mut().ended.push(asked.refused());
        }
    }

    /// The loads that ended since the last time, taken: for whoever has the
    /// DOM to add to their documents' `performance`
    /// (`dom_api::add_ended_load`) before script hears that they did.
    pub(crate) fn take_ended(&self) -> Vec<dom::EndedLoad> {
        std::mem::take(&mut self.0.borrow_mut().ended)
    }

    /// Request `request_id` was answered: its owning local root and its URL
    /// (if recorded by [`Self::sent`]).
    pub(crate) fn answered(&self, request_id: u64) -> Option<(LocalFrameToken, Option<String>)> {
        self.0
            .borrow_mut()
            .requests
            .remove(&request_id)
            .map(|record| (record.local_root, record.url))
    }

    /// Request `request_id` was cancelled before answering.
    pub(crate) fn cancelled(&self, request_id: u64) {
        self.0.borrow_mut().requests.remove(&request_id);
    }

    /// Removes and returns all remaining in-flight request ids belonging to
    /// `local_root` (sorted for deterministic cancellation order).
    pub(crate) fn take_root(&self, local_root: LocalFrameToken) -> Vec<u64> {
        let mut ids = Vec::new();
        self.0.borrow_mut().requests.retain(|&id, record| {
            if record.local_root == local_root {
                ids.push(id);
                false
            } else {
                true
            }
        });
        ids.sort_unstable();
        ids
    }
}

/// The blob URLs this renderer's realms registered (Blink's
/// `PublicURLManager`), which the browser serves (`RegisterBlobUrl`). A
/// revoked one is revoked here at once, for the `fetch()`es after it; the
/// browser hears of it once the loads asked for before it went
/// (`flush_revoked`), so they get the blob (File API's URL parser resolves
/// a blob URL as it parses it).
#[derive(Debug, Clone)]
pub(crate) struct BlobUrls {
    to_browser: BrowserSender,
    state: Rc<RefCell<BlobUrlState>>,
}

/// Returns whether `url` is a candidate for `URL.revokeObjectURL` exact-match
/// lookup (no `#fragment`, per W3C File API).
pub(crate) fn has_url_fragment(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|parsed| parsed.fragment().is_some())
}

#[derive(Debug, Default)]
struct BlobUrlState {
    /// The URLs registered and not revoked, by the frame and document loader
    /// whose realm registered each (its document at the time: the URL goes
    /// with the next).
    live: HashMap<String, (FrameId, u64)>,
    /// Revoked since the browser last heard, in order (`(loader, url)`).
    revoked: Vec<(u64, BoundedUrl)>,
    /// Every `(loader, url)` revoked in the current task, so repeated revokes
    /// from the same loader emit a single IPC, a load the same task asks for
    /// fails before the browser hears, and an opaque-origin loader cannot
    /// poison another loader's local check. Cleared on `flush_revoked()`:
    /// from then on the browser's registry, which handles the revoke before
    /// any load sent after it, is the only record (as Blink's `BlobURLStore`
    /// is), so a page that makes and revokes URLs all along keeps nothing
    /// here.
    revoked_in_task: HashSet<(u64, String)>,
    /// Tuple-origin blob URLs revoked in the current task before
    /// `flush_revoked()`, so a same-origin frame's synchronous fetch in the
    /// same turn fails before IPC catches up. Cleared on `flush_revoked()` so
    /// the browser's partitioned registry remains authoritative afterwards.
    pending_tuple: HashSet<String>,
}

impl BlobUrls {
    pub(crate) fn new(to_browser: BrowserSender) -> Self {
        Self {
            to_browser,
            state: Rc::default(),
        }
    }

    /// Registers `url` for a blob of `mime_type` and `bytes`, which frame
    /// `owner`'s realm made, through its document's `loader`: the browser
    /// hears now, before any load of it.
    pub(crate) fn register(&self, url: &str, owner: FrameId, loader: u64, data: &dom::BlobData) {
        if loader == 0 {
            return;
        }
        let Ok(bounded_url) = BoundedUrl::try_new(url) else {
            return;
        };
        // Not sent (the browser is gone): nothing to revoke, and its
        // getter let go.
        if self
            .to_browser
            .send(RendererHostMsg::RegisterBlobUrl {
                worker: None,
                loader,
                url: bounded_url,
                mime_type: data.type_().to_owned(),
                data: crate::blob::to_blob_url_data(data),
            })
            .is_ok()
        {
            self.state
                .borrow_mut()
                .live
                .insert(url.to_owned(), (owner, loader));
        }
    }

    /// Queues revocation of `url` on behalf of `loader`, even if another
    /// context (such as a worker or another renderer sharing the same storage
    /// key) registered it. Per W3C File API only exact URL matches revoke, so
    /// a URL carrying a `#fragment` is ignored. The browser enforces partition
    /// authorisation.
    pub(crate) fn revoke(&self, loader: u64, url: &str) {
        if loader == 0 || has_url_fragment(url) {
            return;
        }
        let Ok(bounded_url) = BoundedUrl::try_new(url) else {
            return;
        };
        let mut state = self.state.borrow_mut();
        if state
            .live
            .get(url)
            .is_some_and(|&(_, owner_loader)| owner_loader == loader)
        {
            state.live.remove(url);
        }
        if state.revoked_in_task.insert((loader, url.to_owned())) {
            if url::Url::parse(url).is_ok_and(|parsed| parsed.origin().is_tuple()) {
                state.pending_tuple.insert(url.to_owned());
            }
            state.revoked.push((loader, bounded_url));
        }
    }

    /// Whether `url` (without its fragment) was revoked by `loader`, or is a
    /// tuple-origin blob URL revoked, earlier in the same task before the
    /// browser heard; a revoke the browser heard is its to apply.
    pub(crate) fn is_revoked(&self, loader: u64, url: &url::Url) -> bool {
        let is_tuple = url.origin().is_tuple();
        let mut stripped = url.clone();
        stripped.set_fragment(None);
        let key = stripped.as_str();
        let state = self.state.borrow();
        (is_tuple && state.pending_tuple.contains(key))
            || state.revoked_in_task.contains(&(loader, key.to_owned()))
    }

    /// Revokes the URLs the DOM's `frame`'s realm made: its document
    /// went (another took its place, or the frame went).
    pub(crate) fn revoke_frame(&self, frame: FrameId) {
        let urls: Vec<(u64, String)> = self
            .state
            .borrow()
            .live
            .iter()
            .filter(|(_, (owner, _))| *owner == frame)
            .map(|(url, &(_, loader))| (loader, url.clone()))
            .collect();
        for (loader, url) in urls {
            self.revoke(loader, &url);
        }
    }

    /// Tells the browser immediately about any pending revocation matching
    /// `url` (ignoring `#fragment`), preserving strict channel ordering ahead
    /// of synchronous requests such as `ConnectSharedWorker` without flushing
    /// unrelated deferred revocations from the same task.
    pub(crate) fn flush_revoked_url(&self, url: &url::Url) {
        let mut stripped = url.clone();
        stripped.set_fragment(None);
        let key = stripped.as_str();
        let mut matching = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let mut i = 0;
            while i < state.revoked.len() {
                if state.revoked[i].1.as_str() == key {
                    matching.push(state.revoked.remove(i));
                } else {
                    i = i.saturating_add(1);
                }
            }
        }
        for (loader, url) in matching {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.to_browser.send(RendererHostMsg::RevokeBlobUrl {
                worker: None,
                loader,
                url,
            });
        }
    }

    /// Tells the browser of the URLs revoked since it last heard: after the
    /// loads the tasks that revoked them asked for.
    pub(crate) fn flush_revoked(&self) {
        let revoked = {
            let mut state = self.state.borrow_mut();
            state.pending_tuple.clear();
            state.revoked_in_task.clear();
            std::mem::take(&mut state.revoked)
        };
        for (loader, url) in revoked {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self.to_browser.send(RendererHostMsg::RevokeBlobUrl {
                worker: None,
                loader,
                url,
            });
        }
    }
}

/// Sanitizes a candidate referrer URL before attaching it to an outgoing
/// [`ResourceRequest`] (Chromium's `Referrer::SanitizeForRequest` plus
/// strict origin-lock enforcement for destinations that do not allow
/// cross-origin referrers):
/// - strips credentials/fragment and downgrades URLs past
///   [`protocol::network::MAX_REFERRER_URL`] to `origin + "/"`,
/// - drops non-HTTP(S) / non-tuple URLs to `None`, and
/// - for destinations where [`RequestDestination::allows_cross_origin_referrer`]
///   is `false` (`Empty`, `Worker`, `SharedWorker`, etc.), drops the referrer
///   when `initiator` is opaque (`None` or `"null"`) or does not match the
///   referrer's serialized tuple origin, keeping the renderer in lockstep with
///   the browser's `InvalidReferrer` guard.
pub(crate) fn sanitize_referrer_for_request(
    raw: Option<&str>,
    destination: RequestDestination,
    initiator: Option<&str>,
) -> Option<protocol::Unverified<protocol::network::BoundedReferrerUrl>> {
    let sanitized = protocol::network::sanitize_referrer_url(raw?)?;
    if !destination.allows_cross_origin_referrer() {
        let lock = initiator?;
        let parsed = url::Url::parse(&sanitized).ok()?;
        let origin = parsed.origin();
        if !origin.is_tuple() || origin.ascii_serialization() != lock {
            return None;
        }
    }
    Some(protocol::Unverified::new(sanitized))
}

/// Whether `request` uses streaming `data_pipe` response delivery: beacons
/// have no reader, and `fetch()` requests with recognized Subresource
/// Integrity metadata buffer the complete response body via `BodyCollector` so
/// the digest is verified before resolving `Response`.
pub(crate) fn fetch_streams_response(request: &dom::FetchRequest) -> bool {
    !request.is_beacon && !site::sri::has_valid_metadata(&request.integrity)
}

/// The network service's request for a `fetch()`'s, or `None` when the URL
/// exceeds [`protocol::MAX_URL_BYTES`].
pub(crate) fn fetch_resource_request(request: &dom::FetchRequest) -> Option<ResourceRequest> {
    let mut resource = ResourceRequest::try_new(&request.url, RequestDestination::Empty).ok()?;
    resource.method.clone_from(&request.method);
    resource.headers.clone_from(&request.headers);
    resource.initiator = Some(request.initiator.clone());
    resource.referrer = sanitize_referrer_for_request(
        request.referrer.as_deref(),
        RequestDestination::Empty,
        Some(&request.initiator),
    );
    resource.referrer_policy = request.referrer_policy;
    if let Some(body) = &request.body {
        resource.body = Some(crate::blob::to_request_body(body)?);
    }
    resource.redirect = match request.redirect {
        dom::RequestRedirect::Follow => RedirectMode::Follow,
        dom::RequestRedirect::Error => RedirectMode::Error,
        dom::RequestRedirect::Manual => RedirectMode::Manual,
    };
    resource.mode = match request.mode {
        dom::RequestMode::SameOrigin => RequestMode::SameOrigin,
        dom::RequestMode::NoCors => RequestMode::NoCors,
        // A `Request` script makes is never `navigate`.
        dom::RequestMode::Cors | dom::RequestMode::Navigate => RequestMode::Cors,
    };
    resource.credentials = match request.credentials {
        dom::RequestCredentials::Omit => CredentialsMode::Omit,
        dom::RequestCredentials::SameOrigin => CredentialsMode::SameOrigin,
        dom::RequestCredentials::Include => CredentialsMode::Include,
    };
    resource.load_flags = cache_load_flags(request.cache);
    resource.keepalive = request.keepalive;
    resource.use_cors_preflight = request.use_cors_preflight;
    resource.upgrade_if_insecure = request.upgrade_if_insecure;
    // Async `fetch()` and async `XMLHttpRequest` stream their response to the
    // script that reads it, except beacons (no reader) and `fetch()` with
    // recognized SRI metadata (buffered whole via `BodyCollector` so integrity
    // is verified before resolving `Response`). A synchronous XHR clears this
    // flag before sending.
    resource.stream_response = fetch_streams_response(request);
    Some(resource)
}

/// The load flags of `request`, a subresource of a document whose load has
/// them use the HTTP cache as `mode` says (Blink's `ResourceFetcher` gives a
/// request of the default cache mode `FrameFetchContext::
/// ResourceRequestCachePolicy`): a request that says how keeps it; else past
/// the cache, or what is stored taken stale or not, as the document's load
/// does; else validated if it is conditional (its own `If-None-Match` and
/// the like).
pub(crate) fn subresource_load_flags(
    request: &ResourceRequest,
    mode: dom::SubresourceCacheMode,
) -> LoadFlags {
    if request.load_flags != LoadFlags::default() {
        return request.load_flags;
    }
    let mut flags = LoadFlags::default();
    match mode {
        dom::SubresourceCacheMode::Default => {
            flags.validate_cache = is_conditional(&request.headers)
        }
        dom::SubresourceCacheMode::BypassCache => flags.bypass_cache = true,
        dom::SubresourceCacheMode::ForceCache => flags.skip_cache_validation = true,
    }
    flags
}

/// `flags` with DevTools' cache disabled (Blink's `InspectorNetworkAgent::
/// PrepareRequest`): past the HTTP cache, whatever the request asked; one
/// that may only use the cache finds nothing there
/// (`kUnspecifiedForceCacheMiss`).
pub(crate) fn cache_disabled_load_flags(flags: LoadFlags) -> LoadFlags {
    LoadFlags {
        only_from_cache: flags.only_from_cache,
        bypass_cache: true,
        ..LoadFlags::default()
    }
}

/// Whether a request of `headers` validates a response of its own (Blink's
/// `ResourceRequest::IsConditional`).
fn is_conditional(headers: &[(String, String)]) -> bool {
    headers.iter().any(|(name, _)| {
        [
            "if-unmodified-since",
            "if-modified-since",
            "if-none-match",
            "if-range",
            "if-match",
        ]
        .iter()
        .any(|conditional| name.eq_ignore_ascii_case(conditional))
    })
}

/// The HTTP cache's load flags of a request's cache mode (Blink's
/// `FetchCacheMode` of Fetch's mode, then `WebURLRequest::
/// GetLoadFlagsForWebURLRequest`): `no-store` neither reads nor keeps (and
/// says `no-cache`), `reload` doesn't read but keeps, `no-cache` validates,
/// `force-cache` uses a stale one, `only-if-cached` that and nothing else.
pub(crate) fn cache_load_flags(cache: dom::RequestCache) -> LoadFlags {
    let mut flags = LoadFlags::default();
    match cache {
        dom::RequestCache::Default => {}
        dom::RequestCache::NoStore => {
            flags.disable_cache = true;
            flags.bypass_cache = true;
        }
        dom::RequestCache::Reload => flags.bypass_cache = true,
        dom::RequestCache::NoCache => flags.validate_cache = true,
        dom::RequestCache::ForceCache => flags.skip_cache_validation = true,
        dom::RequestCache::OnlyIfCached => {
            flags.only_from_cache = true;
            flags.skip_cache_validation = true;
        }
    }
    flags
}

/// Wraps a [`protocol::network::ResponseHead`] and either inline bytes or an
/// open pull-driven stream handle into [`dom_api::FetchedResponse`].
pub(crate) fn fetched_response_from_head(
    head: &protocol::network::ResponseHead,
    body: dom_api::FetchedResponseBody,
) -> dom_api::FetchedResponse {
    dom_api::FetchedResponse {
        tainting: head.tainting,
        url: head.url.clone(),
        redirected: head.redirected,
        status: head.status,
        status_text: head.status_text.clone(),
        headers: head.headers.clone(),
        body,
    }
}

/// A `fetch()`'s response as the DOM takes it, or a network error, of
/// which script learns no more (Fetch's).
pub(crate) fn fetched_response(result: &LoadResult) -> Result<dom_api::FetchedResponse, ()> {
    match result {
        Ok(response) => Ok(fetched_response_from_head(
            &response.head,
            dom_api::FetchedResponseBody::Inline(std::sync::Arc::from(&response.body[..])),
        )),
        Err(_) => Err(()),
    }
}

/// Converts a network [`protocol::network::ResponseHead`] into the engine-agnostic
/// [`dom_api::XhrResponseHead`] delivered on `HEADERS_RECEIVED`.
pub(crate) fn xhr_response_head(
    head: &protocol::network::ResponseHead,
) -> dom_api::XhrResponseHead {
    dom_api::XhrResponseHead {
        tainting: head.tainting,
        url: head.url.clone(),
        status: head.status,
        status_text: head.status_text.clone(),
        headers: head.headers.clone(),
    }
}

/// Converts a completed [`LoadResult`] into a [`dom_api::SyncXhrOutcome`].
pub(crate) fn sync_xhr_outcome(result: LoadResult) -> dom_api::SyncXhrOutcome {
    match result {
        Ok(response) => dom_api::SyncXhrOutcome::Response {
            head: xhr_response_head(&response.head),
            body: response.body.to_vec(),
        },
        Err(_) => dom_api::SyncXhrOutcome::NetworkError,
    }
}

/// A module's response as HTML's "fetch a single module script" takes it
/// (`dom_api::subresource::module_loaded`).
pub(crate) fn module_loaded(
    result: &LoadResult,
    module_type: dom::ModuleType,
) -> Option<dom_api::module::FetchedModule> {
    dom_api::subresource::module_loaded(&subresource(result, ""), "", module_type)
        .ok()
        .flatten()
}

/// `result`, a subresource's, as the engine's side takes it
/// (`dom_api::subresource`): a failed load named `failed` (the URL asked
/// for, else its error's detail).
pub(crate) fn subresource<'a>(
    result: &'a LoadResult,
    failed: &'a str,
) -> dom_api::subresource::SubresourceResult<'a> {
    let response = result.as_ref().map_err(|_| failed)?;
    Ok(dom_api::subresource::SubresourceResponse {
        status: response.head.status,
        mime_type: &response.head.mime_type,
        charset: response.head.charset.as_deref(),
        url: &response.head.url,
        opaque: response.head.tainting == protocol::network::ResponseTainting::Opaque,
        nosniff: site::mime::is_nosniff(&response.head.headers),
        body: &response.body,
        referrer_policy: protocol::network::ReferrerPolicy::parse_header(&response.head.headers),
    })
}

/// The credentials mode of a script's request by CORS (a `crossorigin`
/// attribute's, a module worker's `credentials`).
pub(crate) fn script_credentials(cors: dom::ScriptCors) -> CredentialsMode {
    match cors {
        dom::ScriptCors::Anonymous => CredentialsMode::SameOrigin,
        dom::ScriptCors::UseCredentials => CredentialsMode::Include,
        dom::ScriptCors::Omit => CredentialsMode::Omit,
    }
}

/// Inverse of [`script_credentials`] for browser-delivered module worker options.
pub(crate) fn script_cors(mode: CredentialsMode) -> dom::ScriptCors {
    match mode {
        CredentialsMode::SameOrigin => dom::ScriptCors::Anonymous,
        CredentialsMode::Include => dom::ScriptCors::UseCredentials,
        CredentialsMode::Omit => dom::ScriptCors::Omit,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A load in flight that failed ends as the browser would end it with
    /// a network error: a streaming one's with its end, another's with its
    /// response (named by its URL, if the table has it); one not in flight,
    /// not at all.
    #[test]
    fn a_failed_load_ends_as_its_kind_does() {
        let urls = RequestUrls::default();
        let root = LocalFrameToken([1; 16]);
        let image =
            ResourceRequest::try_new("https://a.test/i", RequestDestination::Image).unwrap();
        let mut fetch =
            ResourceRequest::try_new("https://a.test/f", RequestDestination::Empty).unwrap();
        fetch.stream_response = true;
        urls.sent(1, root, &image);
        urls.sent(2, root, &fetch);
        urls.sent_by_sink(3, root, true, None);
        urls.sent_by_sink(4, root, false, None);
        let failed = |error: &NetError| error.code == NetErrorCode::Failed;
        assert!(matches!(
            urls.failure(1),
            Some(RendererMsg::ResourceResponse { request_id: 1, worker: None, result: Err(error) })
                if failed(&error) && error.detail == "https://a.test/i"
        ));
        for id in [2, 3] {
            assert!(matches!(
                urls.failure(id),
                Some(RendererMsg::ResourceComplete { request_id, worker: None, status })
                    if request_id == id && status.error.as_ref().is_some_and(failed)
            ));
        }
        assert!(matches!(
            urls.failure(4),
            Some(RendererMsg::ResourceResponse { request_id: 4, result: Err(error), .. })
                if failed(&error)
        ));
        urls.answered(1);
        urls.cancelled(2);
        assert!(urls.failure(1).is_none());
        assert!(urls.failure(2).is_none());
        assert!(urls.failure(9).is_none());
    }

    /// A load is told of once, by the first that says it ended; one that the
    /// page isn't told of, or that nobody ended, never.
    #[test]
    fn a_load_is_told_of_once() {
        let urls = RequestUrls::default();
        let root = LocalFrameToken([1; 16]);
        let document = {
            let mut dom = dom::Dom::new();
            dom.mutate(|cx| cx.node_id(cx.create_document(true)))
        };
        let asked = |url: &str| {
            let origin = dom_api::FetchOrigin {
                resource_initiator: Some(dom::ResourceInitiator::Fetch),
                ..dom_api::FetchOrigin::default()
            };
            AskedResource::new(document, url, &origin)
        };
        let told = || {
            let ended = urls.take_ended().into_iter();
            ended.map(|load| load.name).collect::<Vec<_>>()
        };
        let stopped = LoadEnd::stopped(None);
        urls.sent_by_sink(1, root, true, asked("https://a.test/1"));
        urls.sent_by_sink(2, root, true, None);
        urls.sent_by_sink(3, root, true, asked("https://a.test/3"));
        assert_eq!(told(), Vec::<String>::new());
        for id in [2, 1, 1, 9] {
            urls.ended(id, &stopped);
        }
        assert_eq!(told(), ["https://a.test/1"]);
        assert_eq!(told(), Vec::<String>::new());
        assert_eq!(urls.owner(1), Some(root), "in flight till it is answered");
        urls.cancelled(3);
        urls.ended(3, &stopped);
        urls.ended_unsent(None, &stopped);
        urls.refused(None);
        assert_eq!(told(), Vec::<String>::new());
        urls.ended_unsent(asked("https://a.test/4"), &stopped);
        urls.refused(asked("https://a.test/5"));
        assert_eq!(told(), ["https://a.test/4", "https://a.test/5"]);
    }

    #[test]
    #[should_panic(expected = "sent twice")]
    #[cfg(debug_assertions)]
    fn a_number_sent_twice_is_a_bug() {
        let urls = RequestUrls::default();
        let root = LocalFrameToken([1; 16]);
        urls.sent_by_sink(1, root, false, None);
        urls.sent_by_sink(1, root, true, None);
    }

    #[test]
    fn a_subresource_goes_by_its_documents_load_unless_it_says() {
        use dom::SubresourceCacheMode as Mode;
        let request = |headers: &[(&str, &str)]| {
            let mut request =
                ResourceRequest::try_new("https://a.test/i", RequestDestination::Image).unwrap();
            request.headers = headers
                .iter()
                .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
                .collect();
            request
        };
        let plain = request(&[]);
        assert_eq!(
            subresource_load_flags(&plain, Mode::Default),
            LoadFlags::default()
        );
        let bypass = subresource_load_flags(&plain, Mode::BypassCache);
        assert!(bypass.bypass_cache && !bypass.skip_cache_validation);
        let force = subresource_load_flags(&plain, Mode::ForceCache);
        assert!(force.skip_cache_validation && !force.bypass_cache);
        // Its own validators: validated.
        for name in [
            "If-None-Match",
            "if-modified-since",
            "if-match",
            "if-range",
            "if-unmodified-since",
        ] {
            assert!(
                subresource_load_flags(&request(&[(name, "x")]), Mode::Default).validate_cache,
                "{name}"
            );
        }
        // One that says how keeps it.
        let mut no_store = plain.clone();
        no_store.load_flags = cache_load_flags(dom::RequestCache::NoStore);
        assert_eq!(
            subresource_load_flags(&no_store, Mode::ForceCache),
            no_store.load_flags
        );
    }

    #[test]
    fn devtools_cache_disabled_bypasses_it_or_misses() {
        let mut only = cache_load_flags(dom::RequestCache::OnlyIfCached);
        only = cache_disabled_load_flags(only);
        assert!(only.only_from_cache && only.bypass_cache && !only.skip_cache_validation);
        let force = cache_disabled_load_flags(cache_load_flags(dom::RequestCache::ForceCache));
        assert_eq!(
            force,
            LoadFlags {
                bypass_cache: true,
                ..LoadFlags::default()
            }
        );
    }

    #[test]
    fn a_fetchs_cache_mode_is_blinks_load_flags() {
        use dom::RequestCache;
        let flags = |set: fn(&mut LoadFlags)| {
            let mut flags = LoadFlags::default();
            set(&mut flags);
            flags
        };
        assert_eq!(
            cache_load_flags(RequestCache::Default),
            LoadFlags::default()
        );
        assert_eq!(
            cache_load_flags(RequestCache::NoStore),
            flags(|f| {
                f.disable_cache = true;
                f.bypass_cache = true;
            })
        );
        assert_eq!(
            cache_load_flags(RequestCache::Reload),
            flags(|f| f.bypass_cache = true)
        );
        assert_eq!(
            cache_load_flags(RequestCache::NoCache),
            flags(|f| f.validate_cache = true)
        );
        assert_eq!(
            cache_load_flags(RequestCache::ForceCache),
            flags(|f| f.skip_cache_validation = true)
        );
        assert_eq!(
            cache_load_flags(RequestCache::OnlyIfCached),
            flags(|f| {
                f.only_from_cache = true;
                f.skip_cache_validation = true;
            })
        );
    }

    /// A URL whose registration wasn't sent (the browser is gone) isn't
    /// live: its document going revokes nothing.
    #[test]
    fn a_blob_url_not_sent_is_not_live() {
        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let urls = BlobUrls::new(to_browser.into());
        drop(from_renderer);
        let blob = dom::BlobData::from_shared(std::sync::Arc::from(&b"hi"[..]), String::new());
        urls.register("blob:null/1", FrameId(1), 3, &blob);
        assert!(urls.state.borrow().live.is_empty());
    }

    /// A blob URL is registered with the browser at once, with the blob's
    /// type and bytes; a revoke is the renderer's at once (`is_revoked`,
    /// its fragment aside) and the browser's only once flushed, the
    /// renderer forgetting it then; a URL not registered locally (e.g. a
    /// worker's) is still forwarded so the browser can revoke within the
    /// shared partition, while duplicate revokes from the same loader in a
    /// task and loader 0 are suppressed; a frame's URLs are revoked when its
    /// document goes, the other frames' kept.
    #[test]
    fn blob_urls_are_registered_and_revoked() {
        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let urls = BlobUrls::new(to_browser.into());
        let bytes: std::sync::Arc<[u8]> = std::sync::Arc::from(&b"hi"[..]);
        let blob = dom::BlobData::from_shared(bytes.clone(), "a/b".to_owned());
        urls.register("blob:null/1", FrameId(1), 3, &blob);
        urls.register("blob:null/2", FrameId(2), 4, &blob);
        let registered: Vec<(u64, String, String, Vec<u8>)> = from_renderer
            .try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::RegisterBlobUrl {
                    worker: None,
                    loader,
                    url,
                    mime_type,
                    data: protocol::blob::BlobUrlData::Getter(getter),
                } => (
                    loader,
                    url.into(),
                    mime_type,
                    getter.own_bytes().unwrap().to_vec(),
                ),
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            registered,
            [
                (3, "blob:null/1".into(), "a/b".into(), b"hi".to_vec()),
                (4, "blob:null/2".into(), "a/b".into(), b"hi".to_vec()),
            ]
        );
        let first: url::Url = "blob:null/1#x".parse().unwrap();
        assert!(!urls.is_revoked(3, &first));
        // A `#fragment` does not match any stored entry (W3C File API exact match).
        urls.revoke(3, "blob:null/1#frag");
        assert!(!urls.is_revoked(3, &first));
        urls.revoke(3, "blob:null/1");
        urls.revoke(3, "blob:null/1");
        // Loader 0 (no browser loader) is never sent.
        urls.revoke(0, "blob:https://a.test/ignored");
        // A URL created elsewhere (e.g. a worker or peer renderer) is still
        // forwarded with the revoking loader when exact (no `#fragment`).
        urls.revoke(3, "blob:https://a.test/from-worker#part");
        urls.revoke(3, "blob:https://a.test/from-worker");
        assert!(urls.is_revoked(3, &first));
        assert!(
            !urls.is_revoked(4, &first),
            "opaque revoke from loader 3 must not poison loader 4"
        );
        let worker_blob: url::Url = "blob:https://a.test/from-worker".parse().unwrap();
        assert!(
            urls.is_revoked(4, &worker_blob),
            "pending tuple-origin revoke applies within the same task"
        );
        assert!(from_renderer.try_recv().is_err(), "not before the flush");
        urls.flush_revoked();
        assert!(
            !urls.is_revoked(4, &worker_blob),
            "after flush, other loaders defer to browser partition checks"
        );
        assert!(
            !urls.is_revoked(3, &worker_blob) && !urls.is_revoked(3, &first),
            "after flush, the revoking loader defers to the browser too"
        );
        let revoked = |rx: &crossbeam_channel::Receiver<
            protocol::renderer::Routed<RendererHostMsg>,
        >|
         -> Vec<(u64, String)> {
            rx.try_iter()
                .map(|routed| match routed.msg {
                    RendererHostMsg::RevokeBlobUrl {
                        worker: None,
                        loader,
                        url,
                    } => (loader, url.into()),
                    other => panic!("{other:?}"),
                })
                .collect()
        };
        assert_eq!(
            revoked(&from_renderer),
            [
                (3, "blob:null/1".into()),
                (3, "blob:https://a.test/from-worker".into()),
            ]
        );
        let blob = dom::BlobData::from_shared(bytes, "a/b".to_owned());
        urls.register("blob:null/3", FrameId(1), 3, &blob);
        urls.register("blob:null/4", FrameId(3), 5, &blob);
        let _ = from_renderer.try_iter().count();
        // Another loader revoking frame 3's URL must not drop frame 3's
        // ownership entry before frame 3 unloads.
        urls.revoke(4, "blob:null/4");
        urls.flush_revoked();
        assert_eq!(revoked(&from_renderer), [(4, "blob:null/4".into())]);
        assert!(!urls.is_revoked(5, &"blob:null/4".parse().unwrap()));
        urls.revoke_frame(FrameId(3));
        urls.flush_revoked();
        assert_eq!(
            revoked(&from_renderer),
            [(5, "blob:null/4".into())],
            "that frame's only"
        );
        assert!(!urls.is_revoked(4, &"blob:null/2".parse().unwrap()));
        // A revoke in a later task is sent again: the browser, which has
        // forgotten the URL, does nothing with it.
        urls.revoke(3, "blob:null/1");
        assert!(urls.is_revoked(3, &first));
        urls.flush_revoked();
        assert_eq!(revoked(&from_renderer), [(3, "blob:null/1".into())]);
        let state = urls.state.borrow();
        assert!(
            state.revoked_in_task.is_empty() && state.revoked.is_empty(),
            "nothing kept once the browser heard"
        );
    }

    #[test]
    fn beacon_fetch_resource_request_disables_streaming() {
        let base = dom::FetchRequest {
            id: 1,
            document: Some(dom::NodeId::from_raw(1)),
            url: "https://a.test/beacon".into(),
            method: "POST".into(),
            headers: Vec::new(),
            body: None,
            mode: dom::RequestMode::NoCors,
            credentials: dom::RequestCredentials::Include,
            redirect: dom::RequestRedirect::Follow,
            cache: dom::RequestCache::Default,
            initiator: "https://a.test".into(),
            referrer: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            keepalive: true,
            use_cors_preflight: false,
            upgrade_if_insecure: false,
            is_xhr: false,
            is_beacon: true,
            integrity: String::new(),
        };
        let beacon = fetch_resource_request(&base).unwrap();
        assert!(!beacon.stream_response);
        assert!(beacon.keepalive);

        let mut normal = base;
        normal.is_beacon = false;
        let fetched = fetch_resource_request(&normal).unwrap();
        assert!(fetched.stream_response);

        // Recognized SRI metadata disables streaming; unknown/malformed keeps it.
        let mut sri = normal.clone();
        sri.integrity = "sha256-KHIDZcXnR2oBHk9DrAA+5fFiR6JjudYjqoXtMR1zvzk=".into();
        assert!(!fetch_resource_request(&sri).unwrap().stream_response);

        let mut unknown_sri = normal;
        unknown_sri.integrity = "foo666-abc sha256-...".into();
        assert!(
            fetch_resource_request(&unknown_sri)
                .unwrap()
                .stream_response
        );
    }

    #[test]
    fn oversized_urls_are_rejected_locally_for_fetch_and_blob_urls() {
        let make_fetch = |url: String| dom::FetchRequest {
            id: 1,
            document: Some(dom::NodeId::from_raw(1)),
            url,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            mode: dom::RequestMode::Cors,
            credentials: dom::RequestCredentials::SameOrigin,
            redirect: dom::RequestRedirect::Follow,
            cache: dom::RequestCache::Default,
            initiator: "https://a.test".into(),
            referrer: None,
            referrer_policy: dom::ReferrerPolicy::Default,
            keepalive: false,
            use_cors_preflight: false,
            upgrade_if_insecure: false,
            is_xhr: false,
            is_beacon: false,
            integrity: String::new(),
        };
        let prefix = "https://a.test/";
        let exact = format!(
            "{prefix}{}",
            "a".repeat(protocol::MAX_URL_BYTES - prefix.len())
        );
        assert!(fetch_resource_request(&make_fetch(exact)).is_some());
        let over = format!(
            "{prefix}{}",
            "a".repeat(protocol::MAX_URL_BYTES - prefix.len() + 1)
        );
        assert!(fetch_resource_request(&make_fetch(over)).is_none());

        let (to_browser, from_renderer) = crossbeam_channel::unbounded();
        let urls = BlobUrls::new(to_browser.into());
        let blob = dom::BlobData::from_shared(std::sync::Arc::from(&b"hi"[..]), "a/b".to_owned());
        let huge_blob_url = format!(
            "blob:https://a.test/{}",
            "x".repeat(protocol::MAX_URL_BYTES)
        );
        urls.register(&huge_blob_url, FrameId(1), 3, &blob);
        urls.revoke(3, &huge_blob_url);
        urls.flush_revoked();
        assert!(
            from_renderer.try_recv().is_err(),
            "oversized blob URLs must not emit IPC"
        );
    }

    #[test]
    fn sanitize_referrer_for_request_bounds_and_enforces_empty_origin_lock() {
        use protocol::network::MAX_REFERRER_URL;

        let unwrap_ref = |v: Option<
            protocol::Unverified<protocol::network::BoundedReferrerUrl>,
        >| { v.map(|u| u.verify_with(|s| s.into_inner())) };

        // Long fragment is stripped before measuring the 4096-byte cap.
        let long_hash = format!(
            "https://user:pass@a.test/dir/page?q=1#{}",
            "h".repeat(64 * 1024)
        );
        assert_eq!(
            unwrap_ref(sanitize_referrer_for_request(
                Some(&long_hash),
                RequestDestination::Empty,
                Some("https://a.test"),
            ))
            .as_deref(),
            Some("https://a.test/dir/page?q=1")
        );

        // Exact 4096-byte URL is preserved; 4097-byte URL downgrades to origin.
        let prefix = "https://a.test/";
        let exact = format!("{prefix}{}", "p".repeat(MAX_REFERRER_URL - prefix.len()));
        assert_eq!(
            unwrap_ref(sanitize_referrer_for_request(
                Some(&exact),
                RequestDestination::Empty,
                Some("https://a.test"),
            ))
            .as_deref(),
            Some(exact.as_str())
        );
        let over = format!("{exact}x");
        assert_eq!(
            unwrap_ref(sanitize_referrer_for_request(
                Some(&over),
                RequestDestination::Empty,
                Some("https://a.test"),
            ))
            .as_deref(),
            Some("https://a.test/")
        );

        // Non-cross-origin destinations (`Empty`, `Worker`, `SharedWorker`)
        // reject opaque or mismatched initiators; `Script`/`Style`/`Image`/`Font`
        // allow cross-origin HTTP(S) referrers (e.g. external stylesheet/module).
        assert_eq!(
            sanitize_referrer_for_request(
                Some("https://a.test/page"),
                RequestDestination::Empty,
                Some("null"),
            ),
            None
        );
        assert_eq!(
            sanitize_referrer_for_request(
                Some("https://a.test/page"),
                RequestDestination::Empty,
                None,
            ),
            None
        );
        assert_eq!(
            sanitize_referrer_for_request(
                Some("https://other.test/page"),
                RequestDestination::Empty,
                Some("https://a.test"),
            ),
            None
        );
        assert_eq!(
            sanitize_referrer_for_request(
                Some("https://other.test/page"),
                RequestDestination::Worker,
                Some("https://a.test"),
            ),
            None
        );
        assert_eq!(
            sanitize_referrer_for_request(
                Some("https://a.test/page"),
                RequestDestination::Worker,
                Some("null"),
            ),
            None
        );
        assert_eq!(
            unwrap_ref(sanitize_referrer_for_request(
                Some("https://cdn.test/mod.js#top"),
                RequestDestination::Script,
                Some("https://a.test"),
            ))
            .as_deref(),
            Some("https://cdn.test/mod.js")
        );

        // `fetch_resource_request` applies the same sanitization end-to-end.
        let req = dom::FetchRequest {
            id: 1,
            document: Some(dom::NodeId::from_raw(1)),
            url: "https://a.test/tiny".into(),
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            mode: dom::RequestMode::Cors,
            credentials: dom::RequestCredentials::SameOrigin,
            redirect: dom::RequestRedirect::Follow,
            cache: dom::RequestCache::Default,
            initiator: "https://a.test".into(),
            referrer: Some(over),
            referrer_policy: dom::ReferrerPolicy::Default,
            keepalive: false,
            use_cors_preflight: false,
            upgrade_if_insecure: false,
            is_xhr: false,
            is_beacon: false,
            integrity: String::new(),
        };
        let resource = fetch_resource_request(&req).unwrap();
        assert_eq!(
            unwrap_ref(resource.referrer).as_deref(),
            Some("https://a.test/")
        );
    }
}
