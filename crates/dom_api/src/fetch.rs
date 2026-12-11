//! Fetch's `fetch()` from a window or a worker's global
//! (https://fetch.spec.whatwg.org/#fetch-method, Blink's `global_fetch.cc`
//! and `FetchManager`): a new `Request` of its arguments, then a
//! `FetchRecord` in the global's execution context, and its request queued
//! for the host (`FetchHostRequest::Start`), which the engine hands its
//! host before the call returns (a window's frame's load sink, a worker's
//! global's host). The response comes back in a task of its own
//! (`did_receive_response`). Another origin's
//! resource goes by CORS, in the network service (which a renderer can't
//! skip): the response comes filtered for its tainting.
//!
//! The request's signal aborts it (`abort_fetch`): the promise rejects
//! with the signal's reason and the host cancels the request, or, once the
//! response came, its body can't be read.

use std::sync::Arc;

use dom::{
    EventTargetImpl, ExecutionContext, FetchHostRequest, FetchRecord, FetchRequest, GlobalRoot,
    HeadersGuard, NodeId, ObjectRef, RequestCredentials, RequestRedirect, ResponseData,
    ResponseType, Window, WorkerGlobalScope,
};
use elise::{Gc, Persistent};
use protocol::header_list;
use protocol::network::{CredentialsMode, ResponseTainting, cors_filtered_headers};

use crate::typed::{FetchRequestInitTaken, FetchStartOutcome, OpFront, RequestInput, ScriptHost};
use crate::{ApiCx, ApiError};

/// Pull-driven outcome shared by streaming `Blob` and `fetch()` response reads.
pub type StreamPullResult = crate::BlobPullResult;

/// Asynchronous chunk or terminal outcome emitted for an active pull-driven
/// `fetch()` response body stream.
#[derive(Debug, PartialEq, Eq)]
pub enum StreamReadEvent {
    Chunk(Vec<u8>),
    Eof,
    Error,
}

impl StreamReadEvent {
    /// Converts a completed [`StreamPullResult`] into an event (`None` for
    /// [`StreamPullResult::Pending`]).
    pub fn from_pull(result: StreamPullResult) -> Option<Self> {
        match result {
            StreamPullResult::Chunk(bytes) => Some(Self::Chunk(bytes)),
            StreamPullResult::Eof => Some(Self::Eof),
            StreamPullResult::Error => Some(Self::Error),
            StreamPullResult::Pending => None,
        }
    }
}

/// Per-thread outbound handle provided by the renderer to pull slices of an
/// open `fetch()` response `ipc::data_pipe` without coupling `dom_api` or
/// script engines to `ipc` or `protocol` transport types.
pub trait FetchStreamSink {
    /// Pulls up to `max_bytes` from streaming `fetch()` response `stream_id`.
    /// Returns immediately when buffered data or a terminal state is already
    /// available, or [`StreamPullResult::Pending`] once armed for an
    /// asynchronous `fetch_stream_event`.
    fn pull_stream(&self, stream_id: u64, max_bytes: usize) -> StreamPullResult;

    /// Cancels `stream_id` immediately, dropping its `ipc::data_pipe` consumer
    /// and sending `CancelResource` when the load has not yet completed.
    fn cancel_stream(&self, stream_id: u64);
}

/// Payload handed alongside a network response's headers in [`FetchedResponse`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FetchedResponseBody {
    /// Complete response body already materialized in renderer memory (or empty
    /// for null-body responses).
    Inline(Arc<[u8]>),
    /// Open pull-driven response stream registered with [`FetchStreamSink`].
    Stream(u64),
}

/// A response from the network, for `did_receive_response`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedResponse {
    /// What it is to the request's origin, the network service having
    /// filtered it for that (an opaque one has nothing of its own).
    pub tainting: ResponseTainting,
    /// The final URL, after redirects.
    pub url: String,
    pub redirected: bool,
    pub status: u16,
    pub status_text: String,
    /// In order, as sent.
    pub headers: Vec<(String, String)>,
    pub body: FetchedResponseBody,
}

/// The `TypeError` a network error rejects with (Chrome's message).
fn failed_to_fetch() -> ApiError {
    ApiError::type_error("Failed to fetch")
}

/// `window.fetch(input, init)`: of its document, as its origin.
pub(crate) fn fetch<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
    input: RequestInput<'_, 'gc>,
    init: &FetchRequestInitTaken<O::Node>,
) -> Result<FetchStartOutcome, ApiError> {
    let document = cx.window_document(this);
    let initiator = crate::frame::origin(cx, document);
    let client = (Some(cx.node_id(document)), initiator);
    start(op, cx, cx.window_context(this), client, input, init)
}

/// A worker's global's `fetch(input, init)`: of no document, as the
/// worker's origin.
pub(crate) fn worker_fetch<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, WorkerGlobalScope>,
    input: RequestInput<'_, 'gc>,
    init: &FetchRequestInitTaken<O::Node>,
) -> Result<FetchStartOutcome, ApiError> {
    let initiator = Some(cx.worker_global_origin(this).clone());
    start(
        op,
        cx,
        cx.worker_global_context(this),
        (None, initiator),
        input,
        init,
    )
}

/// `fetch(input, init)` of `context`'s global, of its document (if a
/// window's) and as its origin (`client`): a new `Request` of them (its
/// errors reject), then the request queued for the host, if machopo may
/// send it; the promise's number, pending.
fn start<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    client: (Option<NodeId>, Option<url::Origin>),
    input: RequestInput<'_, 'gc>,
    init: &FetchRequestInitTaken<O::Node>,
) -> Result<FetchStartOutcome, ApiError> {
    let constructed = crate::request::new_request(op, cx, context, input, init)?;
    let request = constructed.request;
    let moved_input = constructed.moved_input.map(|r| Persistent::new(cx.gc, r));
    let reject = |error: ApiError, moved_input| {
        Ok(FetchStartOutcome {
            result: Err(error),
            moved_input,
            disturb_request: None,
        })
    };
    let signal = cx.request_signal(request);
    // Aborted already: the promise rejects with the reason, nothing goes.
    if cx.abort_reason(signal).is_some() {
        return reject(ApiError::aborted(cx, signal), moved_input);
    }
    let data = cx.with_request_data(request, |data| data.clone());
    if data.body_is_stream {
        return reject(
            ApiError::type_error(
                "Failed to fetch: ReadableStream request bodies are not supported.",
            ),
            moved_input,
        );
    }
    let url = match url::Url::parse(&data.url) {
        Ok(url) => url,
        Err(_) => return reject(failed_to_fetch(), moved_input),
    };
    match url.scheme() {
        "data" | "http" | "https" | "blob" => {}
        "file" => {
            return reject(
                ApiError::type_error(format!(
                    "Failed to fetch: URL scheme \"file\" is not supported ({url})"
                )),
                moved_input,
            );
        }
        // A scheme fetch doesn't load.
        _ => return reject(failed_to_fetch(), moved_input),
    }
    let disturb_request = data.body.is_some().then(|| Persistent::new(cx.gc, request));
    // Headers of one name go as one, their values joined, in the name's
    // first case (Blink's `FetchHeaderList` does the same for the network).
    let headers = cx.with_header_list(cx.request_headers(request), |list| {
        let mut headers: Vec<(String, String)> = Vec::new();
        for (name, _) in list.iter() {
            if !header_list::contains(&headers, name) {
                let value = header_list::get(list, name).expect("a name of the list");
                headers.push((name.clone(), value));
            }
        }
        headers
    });
    let (document, origin) = client;
    let is_tuple_origin = origin.as_ref().is_some_and(url::Origin::is_tuple);
    let initiator = match origin {
        Some(origin) if origin.is_tuple() => origin.ascii_serialization(),
        _ => "null".to_owned(),
    };
    let referrer = if !is_tuple_origin {
        None
    } else {
        match data.referrer {
            dom::Referrer::NoReferrer => None,
            dom::Referrer::Url(url) => Some(url),
            dom::Referrer::Client => client_referrer_url(cx, context, document),
        }
    };
    let promise = cx.new_promise_number();
    let record = cx.add_fetch(context, signal, promise, data.redirect, data.credentials);
    // (Making the `Request` moved the input's body: script can't reach
    // this one.)
    // For Window clients, snapshot the active document's referrer policy now
    // (Fetch's request snapshot) so an in-flight `FetchResource` cannot race
    // with a subsequent `<meta name="referrer">` `DidUpdateReferrerPolicy`
    // update on the main IPC channel. Workers have no `<meta>` and leave
    // `Default` to fall back to the browser's `TrustedParams::referrer_policy`.
    let referrer_policy = if document.is_some() {
        data.referrer_policy
            .or_fallback(cx.context_referrer_policy(context))
            .effective()
    } else {
        data.referrer_policy
    };
    cx.request_fetch(FetchHostRequest::Start(FetchRequest {
        id: cx.fetch_state(record).id,
        document,
        url: data.url,
        method: data.method,
        headers,
        body: data.body,
        mode: data.mode,
        credentials: data.credentials,
        redirect: data.redirect,
        cache: data.cache,
        initiator,
        referrer,
        referrer_policy,
        keepalive: data.keepalive,
        use_cors_preflight: false,
        is_xhr: false,
    }));
    Ok(FetchStartOutcome {
        result: Ok(promise),
        moved_input,
        disturb_request,
    })
}

/// Resolves a Window document's HTTP(S) referrer source URL (W3C Referrer
/// Policy §8.3), walking up past any `about:srcdoc` ancestor. Returns `None`
/// for opaque origins or non-HTTP(S) URLs.
pub(crate) fn document_referrer_url<'gc>(
    cx: &dom::Cx<'_, 'gc>,
    document: dom::NodeRef<'gc>,
) -> Option<String> {
    if !crate::origin(cx, document).is_some_and(|origin| origin.is_tuple()) {
        return None;
    }
    let mut current = document;
    let raw = loop {
        let url = cx.document_url(current)?.to_string();
        let is_srcdoc = url::Url::parse(&url)
            .is_ok_and(|parsed| parsed.scheme() == "about" && parsed.path() == "srcdoc");
        if !is_srcdoc {
            break url;
        }
        let owner = cx.frame_owner(current)?;
        current = cx.document_of(owner);
    };
    let parsed = url::Url::parse(&raw).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(raw)
}

/// Resolves Fetch's `"client"` referrer source URL (W3C Referrer Policy §8.3):
/// for a window, its document's URL walking up past any `about:srcdoc`
/// ancestor; for a worker, its global's final response URL after redirects.
/// Non-HTTP(S) URLs return `None`.
pub(crate) fn client_referrer_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    document: Option<NodeId>,
) -> Option<String> {
    if let Some(doc_id) = document {
        let doc = cx.node_by_id(doc_id)?;
        return document_referrer_url(cx, doc);
    }
    let raw = cx.context_url(context)?.to_string();
    let parsed = url::Url::parse(&raw).ok()?;
    matches!(parsed.scheme(), "http" | "https").then_some(raw)
}

/// A `fetch()`'s signal aborted (Fetch's "abort the `fetch()` call"): if
/// its request still waits for the response, the host cancels it and the
/// promise rejects with the signal's reason. Once the response came, its
/// body can't be read instead (the body mixin checks the response's
/// signal).
pub(crate) fn abort_fetch<H: ScriptHost>(
    host: &mut H,
    record: &Persistent<FetchRecord>,
    signal: &Persistent<EventTargetImpl>,
) {
    let promise = host.mutate(|cx| {
        let record = record.get(cx.gc);
        if !cx.finish_fetch(record) {
            return None;
        }
        let state = cx.fetch_state(record);
        cx.request_fetch(FetchHostRequest::Cancel(state.id));
        Some(state.promise)
    });
    if let Some(promise) = promise {
        host.reject_promise_with_reason(promise, signal);
    }
}

/// The response to `global`'s fetch numbered `id` came (Fetch's "fetch
/// response handover"; `Err` a network error), in a task of its own in the
/// global's realm: its promise resolves with a new `Response` of its
/// tainting (a basic or CORS one: `Set-Cookie` filtered out, its headers
/// immutable, a null body for a null body status; a CORS one keeping the
/// headers the server exposes to a request of its credentials mode
/// (Blink's `FetchResponseData::CreateCorsFilteredResponse`); an opaque one
/// with nothing of its own; for a `manual` request's redirect, an
/// opaque-redirect one, with nothing of it but its URL), or a network
/// error rejects it with a `TypeError`. Nothing if it was aborted.
pub fn did_receive_response<H: ScriptHost>(
    host: &mut H,
    global: &GlobalRoot,
    id: u64,
    response: Result<FetchedResponse, ()>,
) {
    let incoming_stream = response.as_ref().ok().and_then(|res| match res.body {
        FetchedResponseBody::Stream(stream_id) => Some(stream_id),
        FetchedResponseBody::Inline(_) => None,
    });
    let settled = host.mutate(|cx| {
        let context = cx.global_context(global.get(cx.gc));
        let record = cx.context_fetch(context, id)?;
        cx.finish_fetch(record);
        let state = cx.fetch_state(record);
        let signal = cx.fetch_signal(record);
        let Ok(response) = response else {
            return Some((state.promise, None));
        };
        let (response, stream_id) =
            make_response(cx, context, state.redirect, state.credentials, response);
        if cx.with_response_data(response, |data| {
            matches!(data.response_type, ResponseType::Basic | ResponseType::Cors)
        }) {
            cx.set_response_signal(response, signal);
        }
        Some((
            state.promise,
            Some((
                Persistent::new(cx.gc, response),
                Persistent::new(cx.gc, signal),
                cx.root_object(ObjectRef::Response(response)),
                stream_id,
            )),
        ))
    });
    match settled {
        None => {
            if let Some(stream_id) = incoming_stream {
                host.cancel_fetch_stream(stream_id);
            }
        }
        Some((promise, Some((response_gc, signal, response_root, stream_id)))) => {
            if let Some(stream_id) = stream_id {
                host.bind_fetch_response_stream(&response_gc, &signal, stream_id);
            } else if let Some(stream_id) = incoming_stream {
                host.cancel_fetch_stream(stream_id);
            }
            host.resolve_promise_with(promise, &response_root);
        }
        Some((promise, None)) => {
            if let Some(stream_id) = incoming_stream {
                host.cancel_fetch_stream(stream_id);
            }
            host.settle_promises(&[promise], Some(failed_to_fetch()));
        }
    }
}

fn make_response<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, dom::ExecutionContext>,
    redirect: RequestRedirect,
    credentials: RequestCredentials,
    response: FetchedResponse,
) -> (Gc<'gc, dom::Response>, Option<u64>) {
    let immutable = cx.create_headers(HeadersGuard::Immutable);
    if redirect == RequestRedirect::Manual && crate::response::is_redirect_status(response.status) {
        let data = ResponseData {
            response_type: ResponseType::OpaqueRedirect,
            url: Some(response.url),
            status: 0,
            ..ResponseData::default()
        };
        return (cx.create_response(context, data, immutable), None);
    }
    // An opaque response: nothing of it but its type (no URL either).
    if response.tainting == ResponseTainting::Opaque {
        let data = ResponseData {
            response_type: ResponseType::Opaque,
            status: 0,
            ..ResponseData::default()
        };
        return (cx.create_response(context, data, immutable), None);
    }
    let headers: Vec<(String, String)> = response
        .headers
        .into_iter()
        .filter(|(name, _)| !header_list::is_forbidden_response_header_name(name))
        .collect();
    let headers = match response.tainting {
        ResponseTainting::Cors => cors_filtered_headers(
            headers,
            match credentials {
                RequestCredentials::Omit => CredentialsMode::Omit,
                RequestCredentials::SameOrigin => CredentialsMode::SameOrigin,
                RequestCredentials::Include => CredentialsMode::Include,
            },
        ),
        _ => headers,
    };
    cx.with_header_list(immutable, |list| *list = headers);
    let (body, body_is_stream, bound_stream) =
        if crate::response::is_null_body_status(response.status) {
            (None, false, None)
        } else {
            match response.body {
                FetchedResponseBody::Inline(bytes) => {
                    (Some(dom::BodyData::from_bytes(bytes)), false, None)
                }
                FetchedResponseBody::Stream(stream_id) => (None, true, Some(stream_id)),
            }
        };
    let data = ResponseData {
        response_type: match response.tainting {
            ResponseTainting::Cors => ResponseType::Cors,
            _ => ResponseType::Basic,
        },
        url: Some(response.url),
        redirected: response.redirected,
        status: response.status,
        status_text: response.status_text,
        body,
        body_is_stream,
        body_used: false,
    };
    (cx.create_response(context, data, immutable), bound_stream)
}
