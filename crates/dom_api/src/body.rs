//! Fetch's body mixin (https://fetch.spec.whatwg.org/#body-mixin, Blink's
//! `core/fetch/body.cc`), shared by `Request` and `Response`. Static `BodyData`
//! stays unmaterialized until `.body` is accessed so existing inline/blob fast
//! paths avoid JS stream allocations; once a `body_stream` slot is populated
//! (either lazily or from a caller-supplied `ReadableStream`), disturbed/locked
//! state and consumption delegate to the front end's stream hooks.

use dom::{BodyData, DomString, ExecutionContext, ObjectRef, ObjectRoot, Request, Response};
use elise::Persistent;

use crate::blob::{BlobReadKind, start_promise_blob_read_host};
use crate::typed::{BodyArg, BodyOutcome, BodyStreamState, OpFront, ScriptHost};
use crate::{ApiCx, ApiError};

/// Result of Fetch's body extraction for a non-null [`BodyArg`].
pub(crate) enum ExtractedBody {
    Static(BodyData, Option<String>),
    Stream,
}

/// Rooted `Request` or `Response` passed to `#[calls_script]` body mixin ops.
pub(crate) enum BodyRoot {
    Request(Persistent<Request>),
    Response(Persistent<Response>),
}

impl BodyRoot {
    fn interface(&self) -> &'static str {
        match self {
            Self::Request(_) => "Request",
            Self::Response(_) => "Response",
        }
    }

    pub(crate) fn object_root<H: ScriptHost>(&self, host: &mut H) -> ObjectRoot {
        host.read(|cx| match self {
            Self::Request(req) => cx.root_object(ObjectRef::Request(req.get(cx.gc))),
            Self::Response(res) => cx.root_object(ObjectRef::Response(res.get(cx.gc))),
        })
    }

    /// Whether it has a body (static payload or external stream), and whether
    /// its static flag marks it disturbed.
    fn state(&self, cx: &ApiCx<'_, '_>) -> (bool, bool) {
        match self {
            Self::Request(request) => cx.with_request_data(request.get(cx.gc), |data| {
                (data.body.is_some() || data.body_is_stream, data.body_used)
            }),
            Self::Response(response) => cx.with_response_data(response.get(cx.gc), |data| {
                (data.body.is_some() || data.body_is_stream, data.body_used)
            }),
        }
    }

    fn context(&self, cx: &ApiCx<'_, '_>) -> Persistent<ExecutionContext> {
        let context = match self {
            Self::Request(request) => cx.request_context(request.get(cx.gc)),
            Self::Response(response) => cx.response_context(response.get(cx.gc)),
        };
        Persistent::new(cx.gc, context)
    }

    /// Marks an unmaterialized static body read and returns its payload, or
    /// `None` for a null body.
    fn take_static(&self, cx: &ApiCx<'_, '_>) -> Option<BodyData> {
        let take = |body: &mut Option<BodyData>, is_stream: bool, used: &mut bool| {
            *used = body.is_some() || is_stream;
            body.clone()
        };
        match self {
            Self::Request(request) => cx.with_request_data(request.get(cx.gc), |data| {
                take(&mut data.body, data.body_is_stream, &mut data.body_used)
            }),
            Self::Response(response) => cx.with_response_data(response.get(cx.gc), |data| {
                take(&mut data.body, data.body_is_stream, &mut data.body_used)
            }),
        }
    }

    /// Its `Content-Type` header values in order (for MIME type extraction).
    fn content_type_values(&self, cx: &ApiCx<'_, '_>) -> Vec<String> {
        let headers = match self {
            Self::Request(request) => cx.request_headers(request.get(cx.gc)),
            Self::Response(response) => cx.response_headers(response.get(cx.gc)),
        };
        cx.with_header_list(headers, |list| {
            list.iter()
                .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
                .map(|(_, value)| value.clone())
                .collect()
        })
    }

    /// Returns the abort error if this is a non-null static `Response` whose
    /// originating `fetch()` signal has already aborted.
    fn aborted_static_response(&self, cx: &ApiCx<'_, '_>) -> Option<ApiError> {
        let Self::Response(response) = self else {
            return None;
        };
        let response = response.get(cx.gc);
        let has_static = cx.with_response_data(response, |d| d.body.is_some() && !d.body_is_stream);
        if !has_static {
            return None;
        }
        let signal = cx
            .response_signal(response)
            .filter(|&signal| cx.abort_reason(signal).is_some())?;
        Some(ApiError::aborted(cx, signal))
    }
}

/// Fetch's "extract" a body: either static bytes paired with the implicit
/// `Content-Type` (if any), or [`ExtractedBody::Stream`] (no implicit type).
pub(crate) fn extract<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    body: &BodyArg<O::Node>,
) -> ExtractedBody {
    match body {
        BodyArg::Blob(blob) => {
            let data = cx.blob_data(op.object::<dom::Blob>(cx, blob));
            let content_type = (!data.type_().is_empty()).then(|| data.type_().to_owned());
            ExtractedBody::Static(BodyData::from_blob(data), content_type)
        }
        BodyArg::FormData(form_data) => {
            let form_data = op.object::<dom::FormData>(cx, form_data);
            let (body, content_type) = crate::form_data::serialize_for_fetch(cx, form_data);
            ExtractedBody::Static(body, Some(content_type))
        }
        BodyArg::Bytes(bytes) => {
            ExtractedBody::Static(BodyData::from_bytes(bytes.as_slice().into()), None)
        }
        BodyArg::SearchParams(params) => {
            let params = op.object::<dom::UrlSearchParams>(cx, params);
            let text = cx.with_search_params(params, |list| crate::url::serialize(list));
            ExtractedBody::Static(
                BodyData::from_bytes(text.into_bytes().into()),
                Some("application/x-www-form-urlencoded;charset=UTF-8".to_owned()),
            )
        }
        BodyArg::String(text) => ExtractedBody::Static(
            BodyData::from_bytes(text.as_bytes().into()),
            Some("text/plain;charset=UTF-8".to_owned()),
        ),
        BodyArg::Stream(_) => ExtractedBody::Stream,
    }
}

/// `bodyUsed`: whether the body is disturbed (locked alone remains `false`).
pub(crate) fn body_used<H: ScriptHost>(host: &mut H, body: &BodyRoot) -> bool {
    let target = body.object_root(host);
    match host.body_stream_state(&target) {
        BodyStreamState::Empty => host.read(|cx| {
            let (has_body, used) = body.state(cx);
            has_body && used
        }),
        BodyStreamState::Readable => false,
        BodyStreamState::Unusable { disturbed, .. } => disturbed,
    }
}

/// Returns the observed [`BodyStreamState`] alongside whether `body` is
/// unusable (disturbed or locked) per Fetch's "body is unusable".
pub(crate) fn check_usable<H: ScriptHost>(
    host: &mut H,
    body: &BodyRoot,
) -> (ObjectRoot, BodyStreamState, bool) {
    let target = body.object_root(host);
    let stream_state = host.body_stream_state(&target);
    let unusable = match stream_state {
        BodyStreamState::Empty => host.read(|cx| {
            let (has_body, used) = body.state(cx);
            has_body && used
        }),
        BodyStreamState::Readable => false,
        BodyStreamState::Unusable { .. } => true,
    };
    (target, stream_state, unusable)
}

enum ConsumeSource {
    Static(BodyData),
    Stream(ObjectRoot),
}

fn consume<H: ScriptHost>(
    host: &mut H,
    body: &BodyRoot,
    member: &str,
) -> Result<ConsumeSource, ApiError> {
    let (target, stream_state, unusable) = check_usable(host, body);
    if unusable {
        let reason = match stream_state {
            BodyStreamState::Unusable {
                locked: true,
                disturbed: false,
            } => "body stream is locked",
            _ => "body stream already read",
        };
        return Err(ApiError::type_error(format!(
            "Failed to execute '{member}' on '{}': {reason}",
            body.interface()
        )));
    }
    if let Some(error) = host.read(|cx| body.aborted_static_response(cx)) {
        return Err(error);
    }
    if stream_state == BodyStreamState::Readable {
        return Ok(ConsumeSource::Stream(target));
    }
    let payload = host.mutate(|cx| {
        body.take_static(cx)
            .unwrap_or_else(|| BodyData::from_bytes(std::sync::Arc::from(&[][..])))
    });
    Ok(ConsumeSource::Static(payload))
}

fn consume_async<H: ScriptHost, T>(
    host: &mut H,
    body: &BodyRoot,
    member: &str,
    kind: BlobReadKind,
    package_inline: impl FnOnce(&mut H, &[u8]) -> Result<T, ApiError>,
) -> Result<BodyOutcome<T>, ApiError> {
    match consume(host, body, member)? {
        ConsumeSource::Stream(target) => {
            let promise = host.mutate(|cx| cx.new_promise_number());
            Ok(BodyOutcome::PendingStream {
                target,
                promise,
                kind,
            })
        }
        ConsumeSource::Static(payload) => match &payload {
            BodyData::Bytes(bytes) => package_inline(host, bytes).map(BodyOutcome::Ready),
            BodyData::Broken => Err(ApiError::type_error("Failed to read body")),
            BodyData::Parts { .. } => {
                let context = host.read(|cx| body.context(cx));
                let blob = payload.to_blob_data(String::new());
                let promise = start_promise_blob_read_host(host, context, &blob, kind)?;
                Ok(BodyOutcome::Pending(promise))
            }
        },
    }
}

/// A `Response` that WebAssembly compiles as it comes ([`wasm_source`]).
pub struct WasmSource {
    /// The response's URL, which the module's functions are said to be of;
    /// empty for one script made.
    pub url: String,
    pub body: WasmBody,
}

/// A [`WasmSource`]'s bytes, no longer the response's to give.
pub enum WasmBody {
    /// All of them: of a body that is no stream.
    Static(BodyData),
    /// This response's `ReadableStream` gives them.
    Stream(ObjectRoot),
}

/// What `WebAssembly.compileStreaming()` and `instantiateStreaming()` make a
/// module of, of the `Response` they were given (WebAssembly Web API's
/// "compile a potential WebAssembly response", Blink's
/// `StreamFromResponseCallback`): one whose status is ok, which an opaque
/// one's isn't, and whose `Content-Type` is exactly WebAssembly's, with no
/// parameter; and its body is read from now on.
pub fn wasm_source<H: ScriptHost>(
    host: &mut H,
    response: Persistent<Response>,
) -> Result<WasmSource, ApiError> {
    let refuse = |why: &str| {
        ApiError::type_error(format!(
            "Failed to execute 'compile' on 'WebAssembly': {why}"
        ))
    };
    let body = BodyRoot::Response(response);
    let (url, is_ok, content_type) = host.read(|cx| {
        let BodyRoot::Response(response) = &body else {
            unreachable!();
        };
        let response = response.get(cx.gc);
        let (url, status) = cx.with_response_data(response, |data| (data.url.clone(), data.status));
        let is_ok = (200..=299).contains(&status);
        (url, is_ok, body.content_type_values(cx).join(", "))
    });
    if !is_ok {
        return Err(refuse("HTTP status code is not ok"));
    }
    if !content_type.eq_ignore_ascii_case("application/wasm") {
        return Err(refuse(
            "Incorrect response MIME type. Expected 'application/wasm'.",
        ));
    }
    if check_usable(host, &body).2 {
        return Err(refuse(
            "Cannot compile WebAssembly.Module from an already read Response",
        ));
    }
    Ok(WasmSource {
        url: url.unwrap_or_default(),
        body: match consume(host, &body, "compile")? {
            ConsumeSource::Static(data) => WasmBody::Static(data),
            ConsumeSource::Stream(target) => WasmBody::Stream(target),
        },
    })
}

/// Encoding's "UTF-8 decode": a leading BOM goes, an invalid sequence is
/// U+FFFD.
fn utf8_decode(bytes: &[u8]) -> DomString {
    crate::blob::decode_utf8(bytes)
}

/// `text()`.
pub(crate) fn text<H: ScriptHost>(
    host: &mut H,
    body: &BodyRoot,
) -> Result<BodyOutcome<DomString>, ApiError> {
    consume_async(host, body, "text", BlobReadKind::BodyText, |_, bytes| {
        Ok(utf8_decode(bytes))
    })
}

/// `json()`: the text, which the front end parses.
pub(crate) fn json<H: ScriptHost>(
    host: &mut H,
    body: &BodyRoot,
) -> Result<BodyOutcome<DomString>, ApiError> {
    consume_async(host, body, "json", BlobReadKind::BodyJson, |_, bytes| {
        Ok(utf8_decode(bytes))
    })
}

/// `arrayBuffer()` and `bytes()`: a copy of the bytes, the buffer's.
pub(crate) fn bytes<H: ScriptHost>(
    host: &mut H,
    body: &BodyRoot,
    member: &str,
    view: bool,
) -> Result<BodyOutcome<Vec<u8>>, ApiError> {
    let kind = if view {
        BlobReadKind::BodyBytes
    } else {
        BlobReadKind::BodyArrayBuffer
    };
    consume_async(host, body, member, kind, |_, bytes| Ok(bytes.to_vec()))
}

/// `blob()`: zero-copy and zero-IPC for unmaterialized static bodies, or
/// drained via native `ReadableStream` collection once materialized/streaming.
pub(crate) fn blob<H: ScriptHost>(
    host: &mut H,
    body: &BodyRoot,
) -> Result<BodyOutcome<Persistent<dom::Blob>>, ApiError> {
    // Fetch §5.2 ("package data"): use the extracted and serialized MIME type
    // from the `Content-Type` header list, or empty string on failure.
    let content_type = host.read(|cx| extract_blob_mime_type(&body.content_type_values(cx)));
    match consume(host, body, "blob")? {
        ConsumeSource::Stream(target) => {
            let promise = host.mutate(|cx| cx.new_promise_number());
            Ok(BodyOutcome::PendingStream {
                target,
                promise,
                kind: BlobReadKind::BodyBlob { content_type },
            })
        }
        ConsumeSource::Static(payload) => {
            let blob = host.mutate(|cx| {
                Persistent::new(cx.gc, cx.create_blob(payload.to_blob_data(content_type)))
            });
            Ok(BodyOutcome::Ready(blob))
        }
    }
}

/// `formData()`: consumes the body first (so rejections still disturb it),
/// then parses per Fetch's "package data" using the extracted `Content-Type`.
pub(crate) fn form_data<H: ScriptHost>(
    host: &mut H,
    body: &BodyRoot,
) -> Result<BodyOutcome<Persistent<dom::FormData>>, ApiError> {
    let values = host.read(|cx| body.content_type_values(cx));
    consume_async(
        host,
        body,
        "formData",
        BlobReadKind::BodyFormData {
            content_type_values: values.clone(),
        },
        |host, bytes| {
            host.mutate(|cx| {
                let refs: Vec<&str> = values.iter().map(String::as_str).collect();
                crate::form_data::parse_body_form_data(cx, &refs, bytes)
                    .map(|fd| Persistent::new(cx.gc, fd))
            })
        },
    )
}

fn extract_blob_mime_type(values: &[String]) -> String {
    let refs: Vec<&str> = values.iter().map(String::as_str).collect();
    site::mime::extract_mime_type(&refs)
        .map(|mime| mime.serialize())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::extract_blob_mime_type;

    #[test]
    fn body_blob_extracts_and_serializes_mime_type() {
        assert_eq!(
            extract_blob_mime_type(&[r#"Text/HTML; Charset="UTF-8""#.to_owned()]),
            "text/html;charset=UTF-8"
        );
        assert_eq!(
            extract_blob_mime_type(&["text/html;x=\"".to_owned(), "text/plain".to_owned()]),
            "text/html;x=\", text/plain\""
        );
        assert_eq!(extract_blob_mime_type(&["not-a-mime".to_owned()]), "");
        assert_eq!(extract_blob_mime_type(&[]), "");
    }
}
