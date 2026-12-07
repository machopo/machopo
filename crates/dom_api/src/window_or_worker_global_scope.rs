//! HTML's `btoa()` and `atob()` (https://html.spec.whatwg.org/#atob; Blink's
//! `WindowOrWorkerGlobalScope`): a window's and a worker's global's, the
//! same for both, of nothing but their argument; and `origin` and
//! `crossOriginIsolated`, of the global's realm.

use base64::Engine;
use dom::Window;
use elise::Gc;

use crate::{ApiCx, ApiError, DomStr, ExceptionName};

/// `btoa(data)`: `data`'s code points as bytes, base64 encoded; an
/// `InvalidCharacterError` for one past U+00FF (a lone surrogate, which
/// comes as U+FFFD, too).
pub(crate) fn btoa<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Window>,
    data: &str,
) -> Result<DomStr<'gc>, ApiError> {
    encode(data)
}

/// A worker's global's `btoa`, as a window's.
pub(crate) fn worker_btoa<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, dom::WorkerGlobalScope>,
    data: &str,
) -> Result<DomStr<'gc>, ApiError> {
    encode(data)
}

/// `atob(data)`: `data` forgiving-base64 decoded (Infra's: ASCII
/// whitespace dropped, the padding optional), each byte a code point; an
/// `InvalidCharacterError` for what doesn't decode.
pub(crate) fn atob<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, Window>,
    data: &str,
) -> Result<DomStr<'gc>, ApiError> {
    decode(data)
}

/// A worker's global's `atob`, as a window's.
pub(crate) fn worker_atob<'gc>(
    _: &ApiCx<'_, 'gc>,
    _: Gc<'gc, dom::WorkerGlobalScope>,
    data: &str,
) -> Result<DomStr<'gc>, ApiError> {
    decode(data)
}

/// `origin`: its realm's origin, serialized (`"null"` for an opaque one;
/// HTML's "the relevant settings object's origin, serialized").
pub(crate) fn origin<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(serialized_origin(cx, cx.window_context(this)))
}

/// A worker's global's `origin`, as a window's.
pub(crate) fn worker_origin<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::WorkerGlobalScope>,
) -> Result<DomStr<'gc>, ApiError> {
    Ok(serialized_origin(cx, cx.worker_global_context(this)))
}

/// `crossOriginIsolated`: whether its realm has the cross-origin isolated
/// capability, as its host committed its document.
pub(crate) fn cross_origin_isolated<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<bool, ApiError> {
    Ok(cx.context_cross_origin_isolated(cx.window_context(this)))
}

/// `Window.isSecureContext` (W3C Secure Contexts; Blink's
/// `ExecutionContext::IsSecureContext`).
pub(crate) fn is_secure_context<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<bool, ApiError> {
    Ok(cx.context_is_secure_context(cx.window_context(this)))
}

/// `Window.originAgentCluster` (HTML; Blink's
/// `LocalDOMWindow::originAgentCluster`): whether the window's surrounding
/// agent cluster is keyed by origin. Exposed on `Window` only, not workers.
pub(crate) fn origin_agent_cluster<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Window>,
) -> Result<bool, ApiError> {
    Ok(cx.document_origin_agent_cluster(cx.window_document(this)))
}

/// A worker's global's `crossOriginIsolated`: its owner's, as it was made.
pub(crate) fn worker_cross_origin_isolated<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::WorkerGlobalScope>,
) -> Result<bool, ApiError> {
    Ok(cx.context_cross_origin_isolated(cx.worker_global_context(this)))
}

/// `WorkerGlobalScope.isSecureContext` (W3C Secure Contexts; Blink's
/// `ExecutionContext::IsSecureContext`).
pub(crate) fn worker_is_secure_context<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, dom::WorkerGlobalScope>,
) -> Result<bool, ApiError> {
    Ok(cx.context_is_secure_context(cx.worker_global_context(this)))
}

fn serialized_origin<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, dom::ExecutionContext>,
) -> DomStr<'gc> {
    DomStr::fresh(
        cx.context_origin(context)
            .map_or_else(|| "null".to_owned(), |origin| origin.ascii_serialization()),
    )
}

fn encode(data: &str) -> Result<DomStr<'static>, ApiError> {
    let bytes = data
        .chars()
        .map(|c| u8::try_from(u32::from(c)))
        .collect::<Result<Vec<u8>, _>>()
        .map_err(|_| ApiError::dom(ExceptionName::InvalidCharacter))?;
    Ok(DomStr::fresh(
        base64::engine::general_purpose::STANDARD.encode(bytes),
    ))
}

fn decode(data: &str) -> Result<DomStr<'static>, ApiError> {
    // Not ASCII is no base64 symbol: none of its UTF-8 bytes is one either.
    let bytes = data_url::forgiving_base64::decode_to_vec(data.as_bytes())
        .map_err(|_| ApiError::dom(ExceptionName::InvalidCharacter))?;
    Ok(DomStr::fresh(
        bytes.into_iter().map(char::from).collect::<String>(),
    ))
}
