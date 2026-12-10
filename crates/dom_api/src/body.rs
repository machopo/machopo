//! Fetch's body mixin (https://fetch.spec.whatwg.org/#body-mixin, Blink's
//! `core/fetch/body.cc`), which `Request` and `Response` share: a body is
//! whole bytes, read at most once (no streams). "Extract" a body of what script gave, and "consume" one: its
//! bytes as text, JSON (parsed by the front end), a buffer, a view or a
//! blob, the promise resolved at once.

use dom::{BodyData, DomString, Request, Response};
use elise::Gc;
use protocol::header_list;

use crate::blob::{BlobReadKind, start_promise_blob_read};
use crate::typed::{BodyArg, BodyOutcome, OpFront};
use crate::{ApiCx, ApiError};

/// What has a body: a `Request` or a `Response`.
#[derive(Clone, Copy)]
pub(crate) enum Body<'gc> {
    Request(Gc<'gc, Request>),
    Response(Gc<'gc, Response>),
}

impl<'gc> Body<'gc> {
    /// Whether it has a body (not a null one), and whether that was read.
    fn state(self, cx: &ApiCx<'_, 'gc>) -> (bool, bool) {
        match self {
            Body::Request(request) => {
                cx.with_request_data(request, |data| (data.body.is_some(), data.body_used))
            }
            Body::Response(response) => {
                cx.with_response_data(response, |data| (data.body.is_some(), data.body_used))
            }
        }
    }

    /// Marks the body read and gives its payload; none for a null body.
    fn take(self, cx: &ApiCx<'_, 'gc>) -> Option<BodyData> {
        let take = |body: &mut Option<BodyData>, used: &mut bool| {
            *used = body.is_some();
            body.clone()
        };
        match self {
            Body::Request(request) => {
                cx.with_request_data(request, |data| take(&mut data.body, &mut data.body_used))
            }
            Body::Response(response) => {
                cx.with_response_data(response, |data| take(&mut data.body, &mut data.body_used))
            }
        }
    }

    /// Its `Content-Type`, the values joined.
    fn content_type(self, cx: &ApiCx<'_, 'gc>) -> String {
        let headers = match self {
            Body::Request(request) => cx.request_headers(request),
            Body::Response(response) => cx.response_headers(response),
        };
        cx.with_header_list(headers, |list| header_list::get(list, "Content-Type"))
            .unwrap_or_default()
    }

    /// Its `Content-Type` header values in order (for MIME type extraction).
    fn content_type_values(self, cx: &ApiCx<'_, 'gc>) -> Vec<String> {
        let headers = match self {
            Body::Request(request) => cx.request_headers(request),
            Body::Response(response) => cx.response_headers(response),
        };
        cx.with_header_list(headers, |list| {
            list.iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.clone())
                .collect()
        })
    }
}

/// Fetch's "extract" a body (the parts without a stream): its bytes, and
/// the `Content-Type` it implies, if any (a buffer's has none, nor has a
/// blob of no type).
pub(crate) fn extract<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    body: &BodyArg<O::Node>,
) -> (BodyData, Option<String>) {
    match body {
        BodyArg::Blob(blob) => {
            let data = cx.blob_data(op.object::<dom::Blob>(cx, blob));
            let content_type = (!data.type_().is_empty()).then(|| data.type_().to_owned());
            (BodyData::from_blob(data), content_type)
        }
        BodyArg::FormData(form_data) => {
            let form_data = op.object::<dom::FormData>(cx, form_data);
            let (body, content_type) = crate::form_data::serialize_for_fetch(cx, form_data);
            (body, Some(content_type))
        }
        BodyArg::Bytes(bytes) => (BodyData::from_bytes(bytes.as_slice().into()), None),
        BodyArg::SearchParams(params) => {
            let params = op.object::<dom::UrlSearchParams>(cx, params);
            let text = cx.with_search_params(params, |list| crate::url::serialize(list));
            (
                BodyData::from_bytes(text.into_bytes().into()),
                Some("application/x-www-form-urlencoded;charset=UTF-8".to_owned()),
            )
        }
        BodyArg::String(text) => (
            BodyData::from_bytes(text.as_bytes().into()),
            Some("text/plain;charset=UTF-8".to_owned()),
        ),
    }
}

/// `bodyUsed`: its body was read (Fetch's "disturbed").
pub(crate) fn body_used<'gc>(cx: &ApiCx<'_, 'gc>, body: Body<'gc>) -> bool {
    let (has_body, used) = body.state(cx);
    has_body && used
}

/// Fetch's "consume body", to its bytes: a body read already is a
/// `TypeError`; a response's whose `fetch()` was aborted rejects with the
/// reason (its stream errored); a null body is an empty one.
fn consume<'gc>(cx: &ApiCx<'_, 'gc>, body: Body<'gc>, member: &str) -> Result<BodyData, ApiError> {
    if body_used(cx, body) {
        let interface = match body {
            Body::Request(_) => "Request",
            Body::Response(_) => "Response",
        };
        return Err(ApiError::type_error(format!(
            "Failed to execute '{member}' on '{interface}': body stream already read"
        )));
    }
    if let Body::Response(response) = body
        && body.state(cx).0
        && let Some(signal) = cx
            .response_signal(response)
            .filter(|&signal| cx.abort_reason(signal).is_some())
    {
        return Err(ApiError::aborted(cx, signal));
    }
    Ok(body
        .take(cx)
        .unwrap_or_else(|| BodyData::from_bytes(std::sync::Arc::from(&[][..]))))
}

fn consume_async<'gc, O: OpFront, T>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    body: Body<'gc>,
    member: &str,
    kind: BlobReadKind,
    package_inline: impl FnOnce(&[u8]) -> Result<T, ApiError>,
) -> Result<BodyOutcome<T>, ApiError> {
    let payload = consume(cx, body, member)?;
    match &payload {
        BodyData::Bytes(bytes) => package_inline(bytes).map(BodyOutcome::Ready),
        BodyData::Broken => Err(ApiError::type_error("Failed to read body")),
        BodyData::Parts { .. } => {
            let context = op
                .current_context(cx)
                .ok_or_else(|| ApiError::type_error("reading a body needs a realm"))?;
            let blob = payload.to_blob_data(String::new());
            let promise = start_promise_blob_read(op, cx, context, &blob, kind)?;
            Ok(BodyOutcome::Pending(promise))
        }
    }
}

/// Encoding's "UTF-8 decode": a leading BOM goes, an invalid sequence is
/// U+FFFD.
fn utf8_decode(bytes: &[u8]) -> DomString {
    crate::blob::decode_utf8(bytes)
}

/// `text()`.
pub(crate) fn text<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    body: Body<'gc>,
) -> Result<BodyOutcome<DomString>, ApiError> {
    consume_async(op, cx, body, "text", BlobReadKind::BodyText, |bytes| {
        Ok(utf8_decode(bytes))
    })
}

/// `json()`: the text, which the front end parses.
pub(crate) fn json<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    body: Body<'gc>,
) -> Result<BodyOutcome<DomString>, ApiError> {
    consume_async(op, cx, body, "json", BlobReadKind::BodyJson, |bytes| {
        Ok(utf8_decode(bytes))
    })
}

/// `arrayBuffer()` and `bytes()`: a copy of the bytes, the buffer's.
pub(crate) fn bytes<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    body: Body<'gc>,
    member: &str,
    view: bool,
) -> Result<BodyOutcome<Vec<u8>>, ApiError> {
    let kind = if view {
        BlobReadKind::BodyBytes
    } else {
        BlobReadKind::BodyArrayBuffer
    };
    consume_async(op, cx, body, member, kind, |bytes| Ok(bytes.to_vec()))
}

/// `blob()`: a new blob of the body (zero-copy and zero-IPC for inline bytes
/// or a single remote blob slice), its type the `Content-Type` header value,
/// lowercased.
pub(crate) fn blob<'gc>(
    cx: &ApiCx<'_, 'gc>,
    body: Body<'gc>,
) -> Result<Gc<'gc, dom::Blob>, ApiError> {
    let type_ = crate::blob::normalize_type(&body.content_type(cx));
    let payload = consume(cx, body, "blob")?;
    Ok(cx.create_blob(payload.to_blob_data(type_)))
}

/// `formData()`: consumes the body first (so rejections still disturb it),
/// then parses per Fetch's "package data" using the extracted `Content-Type`.
pub(crate) fn form_data<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    body: Body<'gc>,
) -> Result<BodyOutcome<Gc<'gc, dom::FormData>>, ApiError> {
    let values = body.content_type_values(cx);
    consume_async(
        op,
        cx,
        body,
        "formData",
        BlobReadKind::BodyFormData {
            content_type_values: values.clone(),
        },
        |bytes| {
            let refs: Vec<&str> = values.iter().map(String::as_str).collect();
            crate::form_data::parse_body_form_data(cx, &refs, bytes)
        },
    )
}
