//! WHATWG XMLHttpRequest (`XMLHttpRequest`, `XMLHttpRequestEventTarget`,
//! `XMLHttpRequestUpload`; https://xhr.spec.whatwg.org/, Blink's
//! `core/xmlhttprequest/xml_http_request.cc`).
//!
//! Async and synchronous `XMLHttpRequest` run across `Window`,
//! `DedicatedWorker`, and `SharedWorker` realms. Async requests use the
//! `FetchHostRequest` queue with `is_xhr = true` and stream headers and body
//! chunks from the browser/network process over an IPC `data_pipe`. Synchronous
//! requests dispatch through `ScriptHost::fetch_xhr_sync`.

use std::sync::Arc;

use dom::{
    Blob, BlobData, EventFlags, EventTargetImpl, FetchRequest, GlobalRoot, NativeAction, NodeRef,
    RequestCache, RequestCredentials, RequestMode, RequestRedirect, TargetRoot, XhrReadyState,
    XhrResponseType, XhrState, names,
};
use elise::{Gc, Persistent};
use encoding_rs::{CoderResult, Encoding};
use protocol::header_list;
use protocol::network::{CredentialsMode, ResponseTainting, cors_filtered_headers};
use url::Url;

use crate::form_data::{extract_mime_type, parse_mime_type, replace_mime_charset_utf8};
use crate::typed::{BodyArg, DomStr, OpFront, Root, ScriptHost, ThenScript, XhrBodyArg};
use crate::{ApiCx, ApiError, DomException, ExceptionName, dispatch};

/// Minimum interval (in ms) between successive download `progress` events
/// during streaming (WHATWG XHR §4.5.7).
const PROGRESS_THROTTLE_MS: f64 = 50.0;

/// Maximum prefix length scanned for an HTML `<meta charset>` declaration when
/// constructing an HTML `responseXML` document (HTML §13.2.3.2).
const HTML_PRESCAN_LIMIT: usize = 1024;

/// Response head delivered when an `XMLHttpRequest` receives HTTP headers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XhrResponseHead {
    pub tainting: ResponseTainting,
    pub url: String,
    pub status: u16,
    pub status_text: String,
    pub headers: Vec<(String, String)>,
}

/// Final outcome returned synchronously by `ScriptHost::fetch_xhr_sync`
/// (`LoadSink::fetch_sync` on `Window`, `WorkerGlobalHost::fetch_xhr_sync` on
/// workers).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SyncXhrOutcome {
    Response {
        head: XhrResponseHead,
        body: Vec<u8>,
    },
    NetworkError,
    Timeout,
    Aborted,
}

/// What a synchronous `XMLHttpRequest`'s load gives back (Chromium's
/// `SyncLoadResponse`): how it went, and what the browser found of its
/// document's Content Security Policy at the redirects it followed (no
/// renderer sees them), for the caller to tell before the call returns.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncXhrAnswer {
    pub outcome: SyncXhrOutcome,
    pub csp_violations: Vec<site::csp::Violation>,
}

impl From<SyncXhrOutcome> for SyncXhrAnswer {
    fn from(outcome: SyncXhrOutcome) -> Self {
        Self {
            outcome,
            csp_violations: Vec::new(),
        }
    }
}

/// Materialized value returned by `XMLHttpRequest.response` (`typed::XhrResponse`).
pub enum XhrResponseValue<'gc> {
    Null,
    Text(String),
    Blob(Gc<'gc, Blob>),
    Document(NodeRef<'gc>),
    /// Cached V8 `ArrayBuffer` or parsed JSON value materialized via
    /// `Front::finish_xhr_response`.
    Js(Gc<'gc, EventTargetImpl>),
}

/// Post-operation work returned by `open()` when `readyState` transitioned to
/// `OPENED` and a synchronous `readystatechange` event must fire outside the
/// DOM borrow.
pub(crate) struct OpenScript<'gc>(Gc<'gc, EventTargetImpl>);

pub(crate) struct OpenScriptRoot(Persistent<EventTargetImpl>);

impl<'gc> Root<'gc> for OpenScript<'gc> {
    type Rooted = OpenScriptRoot;

    fn root(self, cx: &ApiCx<'_, 'gc>) -> OpenScriptRoot {
        OpenScriptRoot(Persistent::new(cx.gc, self.0))
    }
}

impl ThenScript for OpenScriptRoot {
    fn run<H: ScriptHost>(self, host: &mut H) {
        fire_simple_event(host, &self.0, names::event::READYSTATECHANGE);
    }
}

/// Post-operation work returned by `send()` so async `loadstart` events and
/// blocking synchronous fetches execute outside any DOM borrow.
pub(crate) struct SendScript<'gc> {
    xhr: Gc<'gc, EventTargetImpl>,
    generation: u64,
    synchronous: bool,
    timeout_ms: u32,
    upload_loadstart: Option<u64>,
    request: FetchRequest,
}

pub(crate) struct SendScriptRoot {
    xhr: Persistent<EventTargetImpl>,
    generation: u64,
    synchronous: bool,
    timeout_ms: u32,
    upload_loadstart: Option<u64>,
    request: FetchRequest,
}

impl<'gc> Root<'gc> for SendScript<'gc> {
    type Rooted = SendScriptRoot;

    fn root(self, cx: &ApiCx<'_, 'gc>) -> SendScriptRoot {
        SendScriptRoot {
            xhr: Persistent::new(cx.gc, self.xhr),
            generation: self.generation,
            synchronous: self.synchronous,
            timeout_ms: self.timeout_ms,
            upload_loadstart: self.upload_loadstart,
            request: self.request,
        }
    }
}

impl ThenScript for SendScriptRoot {
    fn run<H: ScriptHost>(self, host: &mut H) {
        if self.synchronous {
            let timeout = (self.timeout_ms > 0)
                .then(|| std::time::Duration::from_millis(u64::from(self.timeout_ms)));
            // Fetch §4.1: apply `upgrade-insecure-requests`, then `connect-src`
            // CSP (`Report-Only` on pre-upgrade URL), then Mixed Content before
            // blocking.
            let mut request = self.request;
            let allowed = host.mutate(|cx| {
                cx.xhr_context(self.xhr.get(cx.gc)).is_none_or(|context| {
                    let mut pre_upgrade_url = None;
                    if let Some(at) = cx.csp_context(context) {
                        let prepared = cx.prepare_request_url(
                            at,
                            site::mixed_content::ResourceKind::Xhr,
                            &request.url,
                        );
                        request.url = prepared.url;
                        request.upgrade_if_insecure = prepared.upgrade_if_insecure;
                        pre_upgrade_url = prepared.pre_upgrade_url;
                    }
                    let csp_ok = cx.csp_context(context).is_none_or(|at| {
                        cx.csp_allows_request_with_pre_upgrade(
                            at,
                            site::csp::RequestDestination::Empty,
                            &site::csp::FetchMetadata::default(),
                            &request.url,
                            pre_upgrade_url.as_deref(),
                        )
                    });
                    csp_ok
                        && cx.mixed_content_allows_fetch(
                            context,
                            site::mixed_content::ResourceKind::Xhr,
                            &request,
                        )
                })
            });
            let answer = if allowed {
                host.fetch_xhr_sync(&request, timeout)
            } else {
                // A load that was over as it began.
                if dom::EndedLoad::tells_of(&request.url) {
                    host.mutate(|cx| {
                        let Some(context) = cx.xhr_context(self.xhr.get(cx.gc)) else {
                            return;
                        };
                        let (url, now) = (request.url.clone(), std::time::Instant::now());
                        let by = request.resource_initiator();
                        let refused = dom::EndedLoad::unknown(request.document, url, by, now, now);
                        crate::add_ended_load_in(cx, context, refused);
                    });
                }
                SyncXhrOutcome::NetworkError.into()
            };
            // What was found at its redirects (by the browser, which
            // follows a document's; by a worker's thread, which follows
            // its own), told before the call returns or throws, as the
            // checks before it are.
            if !answer.csp_violations.is_empty() {
                host.mutate(|cx| {
                    if let Some(at) = cx
                        .xhr_context(self.xhr.get(cx.gc))
                        .and_then(|context| cx.csp_context(context))
                    {
                        cx.report_csp_violations(at, answer.csp_violations);
                    }
                });
            }
            finish_sync_send(
                host,
                &self.xhr,
                self.generation,
                &request.url,
                answer.outcome,
            );
            return;
        }
        fire_xhr_progress(host, &self.xhr, names::event::LOADSTART, 0, 0);
        if !generation_matches(host, &self.xhr, self.generation) {
            return;
        }
        if let Some(upload_total) = self.upload_loadstart {
            if let Some(upload) = upload_target_if_created(host, &self.xhr) {
                fire_xhr_progress(host, &upload, names::event::LOADSTART, 0, upload_total);
            }
            if !generation_matches(host, &self.xhr, self.generation) {
                return;
            }
        }
        let request = self.request;
        let fetch_id = request.id;
        host.mutate(|cx| {
            let xhr = self.xhr.get(cx.gc);
            let Some(context) = cx.xhr_context(xhr) else {
                return;
            };
            let now = cx.now_in(Some(context));
            let schedule = cx.with_xhr_state(xhr, |state| {
                if state.generation != self.generation {
                    return None;
                }
                state.send_start_ms = now;
                state.active_fetch_id = Some(fetch_id);
                if state.timeout_ms > 0 {
                    state.timeout_token = state.timeout_token.wrapping_add(1);
                    Some((state.timeout_token, now + f64::from(state.timeout_ms)))
                } else {
                    Some((0, f64::NAN))
                }
            });
            let Some((token, due)) = schedule else {
                return;
            };
            cx.xhr_register_active(xhr);
            if due.is_finite() {
                cx.add_target_timer_at(context, xhr, NativeAction::XhrTimeout, token, due);
            }
            cx.request_fetch(context, request);
        });
    }
}

fn dom_error(name: ExceptionName, message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name,
        message: message.into(),
    })
}

fn normalize_method(method: &str) -> String {
    const KNOWN: &[&str] = &["DELETE", "GET", "HEAD", "OPTIONS", "POST", "PUT"];
    KNOWN
        .iter()
        .find(|known| known.eq_ignore_ascii_case(method))
        .map_or_else(|| method.to_owned(), |known| (*known).to_owned())
}

fn strip_url_fragment(raw: &str) -> String {
    match raw.find('#') {
        Some(idx) => raw[..idx].to_owned(),
        None => raw.to_owned(),
    }
}

fn cancel_active_load<'gc>(cx: &ApiCx<'_, 'gc>, xhr: Gc<'gc, EventTargetImpl>) {
    let fetch_id = cx.with_xhr_state(xhr, |state| {
        state.timeout_token = state.timeout_token.wrapping_add(1);
        state.active_fetch_id.take()
    });
    if let Some(context) = cx.xhr_context(xhr) {
        cx.cancel_target_timers(context, xhr, NativeAction::XhrTimeout);
    }
    cx.xhr_unregister_active(xhr);
    if let Some(id) = fetch_id {
        cx.cancel_fetch_request(id);
    }
}

fn generation_matches<H: ScriptHost>(
    host: &mut H,
    xhr: &Persistent<EventTargetImpl>,
    expected: u64,
) -> bool {
    host.read(|cx| cx.with_xhr_state(xhr.get(cx.gc), |state| state.generation == expected))
}

fn upload_target_if_created<H: ScriptHost>(
    host: &mut H,
    xhr: &Persistent<EventTargetImpl>,
) -> Option<Persistent<EventTargetImpl>> {
    host.read(|cx| {
        cx.xhr_upload_if_created(xhr.get(cx.gc))
            .map(|upload| Persistent::new(cx.gc, upload))
    })
}

fn fire_simple_event<H: ScriptHost>(
    host: &mut H,
    target: &Persistent<EventTargetImpl>,
    event_type: names::NameId,
) {
    let event = host.mutate(|cx| {
        let target_ref = dom::TargetRef::EventTarget(target.get(cx.gc));
        let event = cx.create_event(
            event_type,
            EventFlags {
                bubbles: false,
                cancelable: false,
                composed: false,
                trusted: true,
            },
            cx.target_context(target_ref),
        );
        Persistent::new(cx.gc, event)
    });
    dispatch(host, &TargetRoot::EventTarget(target.clone()), &event);
}

/// Fires a `ProgressEvent` per WHATWG XHR §4.1 ("fire a progress event named
/// `e` at `target`, given `transmitted` and `length`"): `lengthComputable` is
/// `true` iff `length != 0`.
fn fire_xhr_progress<H: ScriptHost>(
    host: &mut H,
    target: &Persistent<EventTargetImpl>,
    event_type: names::NameId,
    transmitted: u64,
    length: u64,
) {
    #[expect(
        clippy::cast_precision_loss,
        reason = "ProgressEvent.loaded and .total are WebIDL double as in Blink"
    )]
    crate::file_reader::fire_progress_event(
        host,
        target,
        event_type,
        length != 0,
        transmitted as f64,
        length as f64,
    );
}

/// `new XMLHttpRequest()` in the current realm.
pub(crate) fn construct<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = crate::request::current_context(op, cx, "XMLHttpRequest")?;
    Ok(cx.create_xhr(context))
}

/// `readyState`.
pub(crate) fn ready_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u16, ApiError> {
    Ok(cx.with_xhr_state(this, |state| state.ready_state as u16))
}

/// `upload`: lazy `XMLHttpRequestUpload` associated with `this`.
pub(crate) fn upload<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    Ok(cx.xhr_upload(this))
}

/// `timeout` getter.
pub(crate) fn timeout<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u32, ApiError> {
    Ok(cx.with_xhr_state(this, |state| state.timeout_ms))
}

/// `timeout` setter: updates `timeout_ms` and reschedules or cancels the
/// active async timeout timer relative to `send_start_ms`.
pub(crate) fn set_timeout<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    value: u32,
) -> Result<(), ApiError> {
    let in_worker = cx.xhr_in_worker(this);
    let reschedule = cx.with_xhr_state(this, |state| {
        if !in_worker && state.synchronous {
            return Err(dom_error(
                ExceptionName::InvalidAccess,
                "Failed to set the 'timeout' property on 'XMLHttpRequest': Timeouts cannot be set for synchronous requests made from a document.",
            ));
        }
        state.timeout_ms = value;
        if state.send_flag && !state.synchronous && state.active_fetch_id.is_some() {
            state.timeout_token = state.timeout_token.wrapping_add(1);
            let due = (value > 0).then(|| state.send_start_ms + f64::from(value));
            Ok(Some((state.timeout_token, due)))
        } else {
            Ok(None)
        }
    })?;
    if let Some((token, due)) = reschedule
        && let Some(context) = cx.xhr_context(this)
    {
        cx.cancel_target_timers(context, this, NativeAction::XhrTimeout);
        if let Some(due) = due {
            cx.add_target_timer_at(context, this, NativeAction::XhrTimeout, token, due);
        }
    }
    Ok(())
}

/// `withCredentials` getter.
pub(crate) fn with_credentials<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<bool, ApiError> {
    Ok(cx.with_xhr_state(this, |state| state.cross_origin_credentials))
}

/// `withCredentials` setter (WHATWG XHR §4.5.4).
pub(crate) fn set_with_credentials<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    value: bool,
) -> Result<(), ApiError> {
    cx.with_xhr_state(this, |state| {
        if !matches!(
            state.ready_state,
            XhrReadyState::Unsent | XhrReadyState::Opened
        ) || state.send_flag
        {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Failed to set the 'withCredentials' property on 'XMLHttpRequest': The value may only be set if the object's state is UNSENT or OPENED.",
            ));
        }
        state.cross_origin_credentials = value;
        Ok(())
    })
}

/// `responseType` getter.
pub(crate) fn response_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    let text = cx.with_xhr_state(this, |state| state.response_type.as_str());
    Ok(DomStr::fresh(text))
}

/// `responseType` setter (WHATWG XHR §4.6.5).
pub(crate) fn set_response_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    value: &str,
) -> Result<(), ApiError> {
    let Some(parsed) = XhrResponseType::parse(value) else {
        // Invalid WebIDL enum assignments to `responseType` are ignored silently.
        return Ok(());
    };
    let in_worker = cx.xhr_in_worker(this);
    if parsed == XhrResponseType::Document && in_worker {
        return Ok(());
    }
    cx.with_xhr_state(this, |state| {
        if matches!(
            state.ready_state,
            XhrReadyState::Loading | XhrReadyState::Done
        ) {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be set if the object's state is LOADING or DONE.",
            ));
        }
        if !in_worker && state.synchronous {
            return Err(dom_error(
                ExceptionName::InvalidAccess,
                "Failed to set the 'responseType' property on 'XMLHttpRequest': The response type cannot be changed for synchronous requests made from a document.",
            ));
        }
        state.response_type = parsed;
        Ok(())
    })
}

/// `responseURL` getter (WHATWG XHR §4.6): fragment-excluded final URL.
pub(crate) fn response_url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    let url = cx.with_xhr_state(this, |state| {
        if state.network_error
            || matches!(
                state.ready_state,
                XhrReadyState::Unsent | XhrReadyState::Opened
            )
        {
            String::new()
        } else {
            state.response_url.clone()
        }
    });
    Ok(DomStr::fresh(url))
}

/// `status` getter.
pub(crate) fn status<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u16, ApiError> {
    Ok(cx.with_xhr_state(this, |state| {
        if state.network_error
            || matches!(
                state.ready_state,
                XhrReadyState::Unsent | XhrReadyState::Opened
            )
        {
            0
        } else {
            state.status
        }
    }))
}

/// `statusText` getter.
pub(crate) fn status_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    let text = cx.with_xhr_state(this, |state| {
        if state.network_error
            || matches!(
                state.ready_state,
                XhrReadyState::Unsent | XhrReadyState::Opened
            )
        {
            String::new()
        } else {
            state.status_text.clone()
        }
    });
    Ok(DomStr::fresh(text))
}

/// `getResponseHeader(name)` (WHATWG XHR §4.6.1).
pub(crate) fn get_response_header<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &str,
) -> Result<Option<DomStr<'gc>>, ApiError> {
    if !header_list::is_header_name(name) || header_list::is_forbidden_response_header_name(name) {
        return Ok(None);
    }
    let value = cx.with_xhr_state(this, |state| {
        if state.network_error
            || matches!(
                state.ready_state,
                XhrReadyState::Unsent | XhrReadyState::Opened
            )
        {
            return None;
        }
        header_list::get(&state.response_headers, name)
    });
    Ok(value.map(DomStr::fresh))
}

/// `getAllResponseHeaders()` (WHATWG XHR §4.6.2): sorted byte-wise by
/// lowercased name, duplicates combined with `", "`, forbidden headers omitted.
pub(crate) fn get_all_response_headers<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    let formatted = cx.with_xhr_state(this, |state| {
        if state.network_error
            || matches!(
                state.ready_state,
                XhrReadyState::Unsent | XhrReadyState::Opened
            )
        {
            return String::new();
        }
        let sorted = header_list::sort_and_combine(&state.response_headers);
        let mut out = String::new();
        for (name, value) in sorted {
            if header_list::is_forbidden_response_header_name(&name) {
                continue;
            }
            out.push_str(&name);
            out.push_str(": ");
            out.push_str(&value);
            out.push_str("\r\n");
        }
        out
    });
    Ok(DomStr::fresh(formatted))
}

/// `overrideMimeType(mime)` (WHATWG XHR §4.6.3).
pub(crate) fn override_mime_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    mime: &str,
) -> Result<(), ApiError> {
    cx.with_xhr_state(this, |state| {
        if matches!(
            state.ready_state,
            XhrReadyState::Loading | XhrReadyState::Done
        ) {
            return Err(dom_error(
                ExceptionName::InvalidState,
                "Failed to execute 'overrideMimeType' on 'XMLHttpRequest': MimeType cannot be overridden when the state is LOADING or DONE.",
            ));
        }
        if let Some(parsed) = parse_mime_type(mime) {
            state.override_mime_type = Some(parsed.serialize());
            state.override_mime_charset = parsed.charset().map(str::to_owned);
            state.override_mime_essence = Some(parsed.essence);
        } else {
            state.override_mime_type = Some("application/octet-stream".to_owned());
            state.override_mime_essence = Some("application/octet-stream".to_owned());
            state.override_mime_charset = None;
        }
        state.reset_text_cache();
        Ok(())
    })?;
    cx.clear_xhr_response_cache(this);
    Ok(())
}

/// Two-argument `open(method, url)` overload (`async` defaults to `true`).
pub(crate) fn open_async<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    method: &str,
    url: &str,
) -> Result<Option<OpenScript<'gc>>, ApiError> {
    open(cx, this, method, url, true, None, None)
}

/// Five-argument `open(method, url, async, username?, password?)` overload
/// (WHATWG XHR §4.5.1).
pub(crate) fn open<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    method: &str,
    url: &str,
    is_async: bool,
    username: Option<&str>,
    password: Option<&str>,
) -> Result<Option<OpenScript<'gc>>, ApiError> {
    let Some(context) = cx.xhr_context(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'open' on 'XMLHttpRequest': The object has no execution context.",
        ));
    };
    if let Some(owner_doc) = cx.xhr_owner_document(this)
        && !crate::history::is_fully_active(cx, owner_doc)
    {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'open' on 'XMLHttpRequest': The object's document is not fully active.",
        ));
    }
    if !header_list::is_header_name(method) {
        return Err(dom_error(
            ExceptionName::Syntax,
            format!(
                "Failed to execute 'open' on 'XMLHttpRequest': '{method}' is not a valid HTTP method."
            ),
        ));
    }
    if protocol::network::is_forbidden_method(method) {
        return Err(dom_error(
            ExceptionName::Security,
            format!(
                "Failed to execute 'open' on 'XMLHttpRequest': '{method}' HTTP method is unsupported."
            ),
        ));
    }
    let normalized = normalize_method(method);
    let base = cx.context_base_url(context);
    let mut parsed = Url::options()
        .base_url(base.as_ref())
        .parse(url)
        .map_err(|_| {
            dom_error(
                ExceptionName::Syntax,
                format!("Failed to execute 'open' on 'XMLHttpRequest': Invalid URL '{url}'."),
            )
        })?;
    if parsed.host().is_some() && !parsed.cannot_be_a_base() {
        if let Some(user) = username {
            let _ = parsed.set_username(user);
        }
        if let Some(pass) = password {
            let _ = parsed.set_password(Some(pass));
        }
    }
    if !is_async && !cx.xhr_in_worker(this) {
        let forbidden = cx.with_xhr_state(this, |state| {
            state.timeout_ms != 0 || state.response_type != XhrResponseType::Empty
        });
        if forbidden {
            return Err(dom_error(
                ExceptionName::InvalidAccess,
                "Failed to execute 'open' on 'XMLHttpRequest': Synchronous requests from a document must not set a timeout or responseType.",
            ));
        }
    }

    // Terminate any ongoing fetch without firing `abort`.
    cancel_active_load(cx, this);
    cx.clear_xhr_response_cache(this);

    let fire_readystatechange = cx.with_xhr_state(this, |state| {
        let prev = state.ready_state;
        state.send_flag = false;
        state.synchronous = !is_async;
        state.upload_listener = false;
        state.upload_complete = false;
        state.upload_total = 0;
        state.timed_out = false;
        state.aborted = false;
        state.request_method = normalized;
        state.request_url = parsed.into();
        state.author_headers.clear();
        state.reset_response();
        state.generation = state.generation.wrapping_add(1);
        state.ready_state = XhrReadyState::Opened;
        prev != XhrReadyState::Opened
    });
    Ok(fire_readystatechange.then_some(OpenScript(this)))
}

/// `setRequestHeader(name, value)` (WHATWG XHR §4.5.2).
pub(crate) fn set_request_header<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    name: &str,
    value: &str,
) -> Result<(), ApiError> {
    let can_set = cx.with_xhr_state(this, |state| {
        state.ready_state == XhrReadyState::Opened && !state.send_flag
    });
    if !can_set {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': The object's state must be OPENED.",
        ));
    }
    if !header_list::is_header_name(name) {
        return Err(dom_error(
            ExceptionName::Syntax,
            format!(
                "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': '{name}' is not a valid HTTP header field name."
            ),
        ));
    }
    let normalized = header_list::normalize(value);
    if !header_list::is_header_value(normalized) {
        return Err(dom_error(
            ExceptionName::Syntax,
            format!(
                "Failed to execute 'setRequestHeader' on 'XMLHttpRequest': '{value}' is not a valid HTTP header field value."
            ),
        ));
    }
    if protocol::network::is_forbidden_request_header(name, normalized) {
        return Ok(());
    }
    cx.with_xhr_state(this, |state| {
        if let Some((_, existing)) = state
            .author_headers
            .iter_mut()
            .find(|(existing_name, _)| existing_name.eq_ignore_ascii_case(name))
        {
            existing.push_str(", ");
            existing.push_str(normalized);
        } else {
            state
                .author_headers
                .push((name.to_owned(), normalized.to_owned()));
        }
    });
    Ok(())
}

/// `send(body?)` (WHATWG XHR §4.5.7).
pub(crate) fn send<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    body: Option<&XhrBodyArg<O::Node>>,
) -> Result<Option<SendScript<'gc>>, ApiError> {
    let Some(context) = cx.xhr_context(this) else {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'send' on 'XMLHttpRequest': The object has no execution context.",
        ));
    };
    let (method, url, mut req_headers, cross_origin_credentials, synchronous, timeout_ms) =
        cx.with_xhr_state(this, |state| {
            if state.ready_state != XhrReadyState::Opened || state.send_flag {
                return Err(dom_error(
                    ExceptionName::InvalidState,
                    "Failed to execute 'send' on 'XMLHttpRequest': The object's state must be OPENED.",
                ));
            }
            Ok((
                state.request_method.clone(),
                state.request_url.clone(),
                state.author_headers.clone(),
                state.cross_origin_credentials,
                state.synchronous,
                state.timeout_ms,
            ))
        })?;

    let ignore_body = matches!(method.as_str(), "GET" | "HEAD");
    let body_bytes: Option<dom::BodyData> = if ignore_body {
        None
    } else if let Some(body) = body {
        let (bytes, extracted_ct, rewrite_charset_utf8) = match body {
            XhrBodyArg::Document(node_handle) => {
                let doc = op.node(cx, node_handle);
                if cx.is_html_document(doc) {
                    let html = html::parser::serialize_children(cx, doc, false);
                    (
                        dom::BodyData::from_bytes(Arc::<[u8]>::from(html.into_bytes())),
                        Some("text/html;charset=UTF-8".to_owned()),
                        true,
                    )
                } else {
                    let xml = html::parser::serialize_xml_document(cx, doc);
                    (
                        dom::BodyData::from_bytes(Arc::<[u8]>::from(xml.into_bytes())),
                        Some("application/xml;charset=UTF-8".to_owned()),
                        true,
                    )
                }
            }
            XhrBodyArg::Body(body_arg) => {
                let rewrite_charset =
                    matches!(body_arg, BodyArg::String(_) | BodyArg::SearchParams(_));
                let (bytes, ct) = match crate::body::extract(op, cx, body_arg) {
                    crate::body::ExtractedBody::Static(bytes, ct) => (bytes, ct),
                    crate::body::ExtractedBody::Stream => {
                        return Err(ApiError::type_error(
                            "XMLHttpRequest.send() does not accept a ReadableStream",
                        ));
                    }
                };
                (bytes, ct, rewrite_charset)
            }
        };
        if let Some((_, existing_ct)) = req_headers
            .iter_mut()
            .find(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        {
            if rewrite_charset_utf8 && let Some(updated) = replace_mime_charset_utf8(existing_ct) {
                *existing_ct = updated;
            }
        } else if let Some(ct) = extracted_ct {
            req_headers.push(("Content-Type".to_owned(), ct));
        }
        Some(bytes)
    } else {
        None
    };

    // Per WHATWG XHR §4.5.7 step 6, upload listeners are ignored (and do not
    // force a CORS preflight) when the synchronous flag is set.
    let upload_listener = !synchronous && cx.xhr_upload_has_listeners(this);
    let upload_total = body_bytes.as_ref().map_or(0u64, dom::BodyData::len);
    // Per WHATWG XHR §4.5.7 and WPT `xhr/send-entity-body-empty.htm`, empty
    // request bodies (`send()` / `send("")` / 0-byte buffers) start with
    // `upload_complete = true` and do not fire `upload.loadstart`.
    let upload_complete = upload_total == 0;

    let owner_doc = cx.xhr_owner_document(this);
    if let Some(doc) = owner_doc
        && !crate::history::is_fully_active(cx, doc)
    {
        return Err(dom_error(
            ExceptionName::InvalidState,
            "Failed to execute 'send' on 'XMLHttpRequest': The object's document is not fully active.",
        ));
    }
    if synchronous
        && let Some(doc) = owner_doc
        && !cx.document_allows_feature(doc, site::PermissionsPolicyFeature::SyncXhr)
    {
        return Err(dom_error(
            ExceptionName::Network,
            "Failed to execute 'send' on 'XMLHttpRequest': Synchronous requests are disabled by permissions policy.",
        ));
    }
    let document_id = owner_doc.map(|doc| cx.node_id(doc));
    let origin = match owner_doc {
        Some(doc) => crate::frame::origin(cx, doc),
        None => cx.context_origin(context),
    };
    let is_tuple_origin = origin.as_ref().is_some_and(url::Origin::is_tuple);
    let initiator = match origin {
        Some(origin) if origin.is_tuple() => origin.ascii_serialization(),
        _ => "null".to_owned(),
    };
    let referrer = if is_tuple_origin {
        crate::fetch::client_referrer_url(cx, context, document_id)
    } else {
        None
    };
    let referrer_policy = if document_id.is_some() {
        cx.context_referrer_policy(context).effective()
    } else {
        dom::ReferrerPolicy::Default
    };
    let credentials = if cross_origin_credentials {
        RequestCredentials::Include
    } else {
        RequestCredentials::SameOrigin
    };
    let fetch_id = cx.new_promise_number();
    cx.clear_xhr_response_cache(this);

    let generation = cx.with_xhr_state(this, |state| {
        state.send_flag = true;
        state.upload_listener = upload_listener;
        state.upload_complete = upload_complete;
        state.upload_total = upload_total;
        state.timed_out = false;
        state.aborted = false;
        state.reset_response();
        state.generation = state.generation.wrapping_add(1);
        state.generation
    });

    let request = FetchRequest {
        id: fetch_id,
        document: document_id,
        url,
        method,
        headers: req_headers,
        body: body_bytes,
        mode: RequestMode::Cors,
        credentials,
        redirect: RequestRedirect::Follow,
        cache: RequestCache::Default,
        initiator,
        referrer,
        referrer_policy,
        keepalive: false,
        use_cors_preflight: upload_listener,
        is_xhr: true,
        is_beacon: false,
        integrity: String::new(),
        upgrade_if_insecure: false,
    };

    Ok(Some(SendScript {
        xhr: this,
        generation,
        synchronous,
        timeout_ms,
        upload_loadstart: (!synchronous && !upload_complete && upload_listener)
            .then_some(upload_total),
        request,
    }))
}

/// `abort()` (WHATWG XHR §4.5.8).
pub(crate) fn abort<H: ScriptHost>(
    host: &mut H,
    this: Persistent<EventTargetImpl>,
) -> Result<(), ApiError> {
    let fire_info = host.mutate(|cx| {
        let xhr = this.get(cx.gc);
        cancel_active_load(cx, xhr);
        cx.clear_xhr_response_cache(xhr);
        cx.with_xhr_state(xhr, |state| {
            let should_fire = (state.ready_state == XhrReadyState::Opened && state.send_flag)
                || matches!(
                    state.ready_state,
                    XhrReadyState::HeadersReceived | XhrReadyState::Loading
                );
            state.generation = state.generation.wrapping_add(1);
            let generation = state.generation;
            state.aborted = true;
            state.reset_response();
            if should_fire {
                state.ready_state = XhrReadyState::Done;
                state.send_flag = false;
                Some(generation)
            } else {
                if state.ready_state == XhrReadyState::Done {
                    state.ready_state = XhrReadyState::Unsent;
                }
                state.send_flag = false;
                None
            }
        })
    });

    if let Some(generation) = fire_info {
        host.send_fetches();
        // WHATWG XHR §4.5.8 step 4: dispatch `readystatechange`, then
        // re-check `upload_complete` / `upload_listener` live (an `open()`
        // inside `readystatechange` resets them), then unconditionally fire
        // `abort` and `loadend` on `this`, and only reset `readyState` to
        // `UNSENT` if `open()` did not restart the object.
        fire_simple_event(host, &this, names::event::READYSTATECHANGE);
        let fire_upload = host.mutate(|cx| {
            cx.with_xhr_state(this.get(cx.gc), |state| {
                if !state.upload_complete {
                    state.upload_complete = true;
                    state.upload_listener
                } else {
                    false
                }
            })
        });
        if fire_upload && let Some(upload) = upload_target_if_created(host, &this) {
            fire_xhr_progress(host, &upload, names::event::ABORT, 0, 0);
            if generation_matches(host, &this, generation) {
                fire_xhr_progress(host, &upload, names::event::LOADEND, 0, 0);
            }
        }
        fire_xhr_progress(host, &this, names::event::ABORT, 0, 0);
        fire_xhr_progress(host, &this, names::event::LOADEND, 0, 0);
        host.mutate(|cx| {
            cx.with_xhr_state(this.get(cx.gc), |state| {
                if state.generation == generation && state.ready_state == XhrReadyState::Done {
                    state.ready_state = XhrReadyState::Unsent;
                }
            });
        });
    }
    Ok(())
}

/// `responseText` getter (WHATWG XHR §4.6.6).
pub(crate) fn response_text<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    let text = cx.with_xhr_state(this, |state| {
        if !matches!(
            state.response_type,
            XhrResponseType::Empty | XhrResponseType::Text
        ) {
            return Err(dom_error(
                ExceptionName::InvalidState,
                format!(
                    "Failed to read the 'responseText' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'text' (was '{}').",
                    state.response_type.as_str()
                ),
            ));
        }
        if state.network_error
            || !matches!(
                state.ready_state,
                XhrReadyState::Loading | XhrReadyState::Done
            )
        {
            return Ok(String::new());
        }
        Ok(decode_text_incremental(state))
    })?;
    Ok(DomStr::fresh(text))
}

/// `responseXML` getter (WHATWG XHR §4.6.7, `[Exposed=Window]`).
pub(crate) fn response_xml<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<Option<NodeRef<'gc>>, ApiError> {
    let allowed = cx.with_xhr_state(this, |state| {
        matches!(
            state.response_type,
            XhrResponseType::Empty | XhrResponseType::Document
        )
    });
    if !allowed {
        let current = cx.with_xhr_state(this, |state| state.response_type.as_str());
        return Err(dom_error(
            ExceptionName::InvalidState,
            format!(
                "Failed to read the 'responseXML' property from 'XMLHttpRequest': The value is only accessible if the object's 'responseType' is '' or 'document' (was '{current}')."
            ),
        ));
    }
    Ok(get_or_parse_document_response(cx, this))
}

/// `response` getter (WHATWG XHR §4.6.5).
pub(crate) fn response<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<XhrResponseValue<'gc>, ApiError> {
    let (response_type, ready_state, network_error) = cx.with_xhr_state(this, |state| {
        (state.response_type, state.ready_state, state.network_error)
    });
    match response_type {
        XhrResponseType::Empty | XhrResponseType::Text => {
            if network_error || !matches!(ready_state, XhrReadyState::Loading | XhrReadyState::Done)
            {
                return Ok(XhrResponseValue::Text(String::new()));
            }
            let text = cx.with_xhr_state(this, decode_text_incremental);
            Ok(XhrResponseValue::Text(text))
        }
        XhrResponseType::Blob => {
            if network_error || ready_state != XhrReadyState::Done {
                return Ok(XhrResponseValue::Null);
            }
            if let Some(blob) = cx.xhr_response_blob(this) {
                return Ok(XhrResponseValue::Blob(blob));
            }
            let (bytes, mime) = cx.with_xhr_state(this, |state| {
                let mime = if let Some(overridden) = state.override_mime_type.as_ref() {
                    overridden.clone()
                } else if !state.response_mime_serialized.is_empty() {
                    state.response_mime_serialized.clone()
                } else {
                    "text/xml".to_owned()
                };
                (state.received_bytes.clone(), mime)
            });
            let blob = cx.create_blob(BlobData::new(bytes, mime));
            cx.set_xhr_response_blob(this, Some(blob));
            cx.with_xhr_state(this, |state| {
                state.response_object_computed = true;
                state.response_object_is_null = false;
            });
            Ok(XhrResponseValue::Blob(blob))
        }
        XhrResponseType::Document => {
            if network_error || ready_state != XhrReadyState::Done || cx.xhr_in_worker(this) {
                return Ok(XhrResponseValue::Null);
            }
            Ok(match get_or_parse_document_response(cx, this) {
                Some(doc) => XhrResponseValue::Document(doc),
                None => XhrResponseValue::Null,
            })
        }
        XhrResponseType::ArrayBuffer | XhrResponseType::Json => {
            if network_error || ready_state != XhrReadyState::Done {
                return Ok(XhrResponseValue::Null);
            }
            Ok(XhrResponseValue::Js(this))
        }
    }
}

/// Returns `true` while `bytes` is still short enough to turn into a UTF-8 or
/// UTF-16 BOM once more bytes arrive.
fn could_be_bom_prefix(bytes: &[u8]) -> bool {
    matches!(bytes, [] | [0xEF] | [0xEF, 0xBB] | [0xFE] | [0xFF])
}

fn final_charset_encoding(state: &XhrState) -> Option<&'static Encoding> {
    if let Some(label) = state.override_mime_charset.as_deref() {
        // An explicit `charset` parameter in `overrideMimeType()` blocks
        // fallback to the response's `Content-Type` charset even when unknown.
        return Some(Encoding::for_label(label.as_bytes()).unwrap_or(encoding_rs::UTF_8));
    }
    state
        .response_mime_charset
        .as_deref()
        .and_then(|label| Encoding::for_label(label.as_bytes()))
}

fn final_mime_for_document(state: &XhrState) -> &str {
    if let Some(essence) = state.override_mime_essence.as_deref() {
        essence
    } else if state.has_response_content_type && !state.response_mime_essence.is_empty() {
        state.response_mime_essence.as_str()
    } else {
        "text/xml"
    }
}

fn is_xml_mime_essence(essence: &str) -> bool {
    essence == "text/xml" || essence == "application/xml" || essence.ends_with("+xml")
}

/// Incrementally decodes `state.received_bytes` into `state.decoded_text` using
/// `encoding_rs::Decoder` (flushing trailing incomplete sequences at `DONE`).
fn decode_text_incremental(state: &mut XhrState) -> String {
    let is_done = state.ready_state == XhrReadyState::Done;
    if !state.bom_resolved {
        if !is_done && could_be_bom_prefix(&state.received_bytes) {
            return String::new();
        }
        let header_enc = final_charset_encoding(state);
        let sniff_xml = state.response_type == XhrResponseType::Empty
            && header_enc.is_none()
            && is_xml_mime_essence(final_mime_for_document(state));
        if !is_done
            && sniff_xml
            && state.received_bytes.len() < 128
            && (state.received_bytes == b"<" || state.received_bytes.starts_with(b"<?"))
            && !state.received_bytes.contains(&b'>')
        {
            return String::new();
        }
        let fallback = header_enc
            .or_else(|| {
                sniff_xml
                    .then(|| html::parser::xml_declaration_encoding(&state.received_bytes))
                    .flatten()
                    .and_then(|label| Encoding::for_label(label.as_bytes()))
            })
            .unwrap_or(encoding_rs::UTF_8);
        let (encoding, bom_len) = match Encoding::for_bom(&state.received_bytes) {
            Some((enc, len)) => (enc, len),
            None => (fallback, 0),
        };
        state.decoded_offset = bom_len;
        state.text_decoder = Some(encoding.new_decoder_without_bom_handling());
        state.bom_resolved = true;
    }

    if let Some(mut decoder) = state.text_decoder.take() {
        while state.decoded_offset < state.received_bytes.len() || is_done {
            let remaining = &state.received_bytes[state.decoded_offset..];
            let needed = decoder
                .max_utf8_buffer_length(remaining.len())
                .unwrap_or(remaining.len().saturating_mul(4).saturating_add(16));
            state.decoded_text.reserve(needed.max(16));
            let (result, read, _) =
                decoder.decode_to_string(remaining, &mut state.decoded_text, is_done);
            state.decoded_offset = state.decoded_offset.saturating_add(read);
            match result {
                CoderResult::InputEmpty => break,
                CoderResult::OutputFull => {
                    state.decoded_text.reserve(64);
                }
            }
        }
        if !is_done {
            state.text_decoder = Some(decoder);
        }
    }
    state.decoded_text.clone()
}

/// Lightweight HTML §13.2.3.2 `<meta charset>` / `<meta http-equiv=content-type>`
/// prescan over the first [`HTML_PRESCAN_LIMIT`] bytes for HTML `responseXML`.
fn prescan_html_charset(bytes: &[u8]) -> Option<&'static Encoding> {
    let slice = &bytes[..bytes.len().min(HTML_PRESCAN_LIMIT)];
    let lower: String = slice
        .iter()
        .map(|&b| {
            if b.is_ascii() {
                char::from(b.to_ascii_lowercase())
            } else {
                ' '
            }
        })
        .collect();
    let mut pos = 0usize;
    while let Some(rel) = lower[pos..].find("<meta") {
        let tag_start = pos.saturating_add(rel).saturating_add(5);
        let next = lower.as_bytes().get(tag_start).copied();
        if !matches!(next, Some(b' ' | b'\t' | b'\n' | b'\r' | b'/' | b'\x0c')) {
            pos = tag_start;
            continue;
        }
        let Some(end_rel) = lower[tag_start..].find('>') else {
            break;
        };
        let tag = &lower[tag_start..tag_start.saturating_add(end_rel)];
        pos = tag_start.saturating_add(end_rel).saturating_add(1);
        if let Some(label) = extract_meta_charset_attr(tag)
            && let Some(enc) = Encoding::for_label(label.as_bytes())
        {
            // Per HTML §13.2.3.2, UTF-16 declared in `<meta>` maps to UTF-8.
            return Some(
                if enc == encoding_rs::UTF_16LE || enc == encoding_rs::UTF_16BE {
                    encoding_rs::UTF_8
                } else {
                    enc
                },
            );
        }
    }
    None
}

fn extract_meta_charset_attr(tag: &str) -> Option<&str> {
    let idx = tag.find("charset")?;
    let after = tag[idx.saturating_add(7)..].trim_start();
    let after_eq = after.strip_prefix('=')?.trim_start();
    if let Some(rest) = after_eq.strip_prefix('"') {
        rest.split('"').next().map(str::trim)
    } else if let Some(rest) = after_eq.strip_prefix('\'') {
        rest.split('\'').next().map(str::trim)
    } else {
        after_eq
            .split(|c: char| c.is_ascii_whitespace() || matches!(c, ';' | '"' | '\'' | '/'))
            .next()
            .filter(|s| !s.is_empty())
    }
}

fn get_or_parse_document_response<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Option<NodeRef<'gc>> {
    let (ready, network_error, computed, is_null) = cx.with_xhr_state(this, |state| {
        (
            state.ready_state,
            state.network_error,
            state.response_object_computed,
            state.response_object_is_null,
        )
    });
    if ready != XhrReadyState::Done || network_error {
        return None;
    }
    if computed {
        return (!is_null).then(|| cx.xhr_response_document(this)).flatten();
    }

    let window = cx
        .xhr_owner_document(this)
        .and_then(|owner| cx.window_of(owner));
    let parsed_doc: Option<(NodeRef<'gc>, String, &'static Encoding, String)> = {
        let (response_type, final_mime, response_url, header_encoding, bytes) =
            cx.with_xhr_state(this, |state| {
                (
                    state.response_type,
                    final_mime_for_document(state).to_owned(),
                    state.response_url.clone(),
                    final_charset_encoding(state),
                    state.received_bytes.clone(),
                )
            });
        if final_mime == "text/html" {
            if response_type != XhrResponseType::Document {
                None
            } else {
                let (enc, slice) = match Encoding::for_bom(&bytes) {
                    Some((bom_enc, bom_len)) => (bom_enc, &bytes[bom_len..]),
                    None => (
                        header_encoding
                            .or_else(|| prescan_html_charset(&bytes))
                            .unwrap_or(encoding_rs::UTF_8),
                        bytes.as_slice(),
                    ),
                };
                let (text, _) = enc.decode_without_bom_handling(slice);
                let doc = html::parser::parse_document_safe_in(cx, window, &text);
                Some((doc, final_mime, enc, response_url))
            }
        } else if is_xml_mime_essence(&final_mime) {
            let (enc, slice) = match Encoding::for_bom(&bytes) {
                Some((bom_enc, bom_len)) => (bom_enc, &bytes[bom_len..]),
                None => {
                    let enc = header_encoding
                        .or_else(|| {
                            html::parser::xml_declaration_encoding(&bytes)
                                .and_then(|label| Encoding::for_label(label.as_bytes()))
                        })
                        .unwrap_or(encoding_rs::UTF_8);
                    (enc, bytes.as_slice())
                }
            };
            let (text, _) = enc.decode_without_bom_handling(slice);
            html::parser::parse_xml_document_checked_in(cx, &text)
                .map(|doc| (doc, final_mime, enc, response_url))
        } else {
            None
        }
    };

    if let Some((doc, content_type, encoding, response_url)) = parsed_doc {
        let owner_doc = cx.xhr_owner_document(this);
        cx.set_document_relevant_window(doc, window);
        cx.set_document_content_type(doc, &content_type);
        cx.set_document_encoding(doc, encoding);
        let url_opt = (!response_url.is_empty()).then_some(response_url.as_str());
        crate::frame::commit_document(
            cx,
            doc,
            url_opt,
            protocol::sandbox::SandboxFlags::NONE,
            owner_doc,
        );
        cx.set_xhr_response_document(this, Some(doc));
        cx.with_xhr_state(this, |state| {
            state.response_object_computed = true;
            state.response_object_is_null = false;
        });
        Some(doc)
    } else {
        cx.with_xhr_state(this, |state| {
            state.response_object_computed = true;
            state.response_object_is_null = true;
        });
        None
    }
}

fn has_decoded_content_encoding(headers: &[(String, String)]) -> bool {
    headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-encoding"))
        .any(|(_, value)| {
            value.split(',').any(|token| {
                let t = token.trim();
                t.eq_ignore_ascii_case("gzip")
                    || t.eq_ignore_ascii_case("x-gzip")
                    || t.eq_ignore_ascii_case("deflate")
                    || t.eq_ignore_ascii_case("br")
            })
        })
}

fn parse_content_length(headers: &[(String, String)]) -> Option<u64> {
    if has_decoded_content_encoding(headers) {
        return None;
    }
    let mut parsed: Option<u64> = None;
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-length") {
            continue;
        }
        for part in value.split(',') {
            let trimmed = part.trim();
            let len = trimmed.parse::<u64>().ok()?;
            if let Some(prev) = parsed {
                if prev != len {
                    return None;
                }
            } else {
                parsed = Some(len);
            }
        }
    }
    parsed
}

fn find_active<H: ScriptHost>(
    host: &mut H,
    global: &GlobalRoot,
    fetch_id: u64,
) -> Option<Persistent<EventTargetImpl>> {
    host.read(|cx| {
        let context = cx.global_context(global.get(cx.gc));
        cx.find_active_xhr(context, fetch_id)
            .map(|xhr| Persistent::new(cx.gc, xhr))
    })
}

fn apply_response_head(state: &mut XhrState, head: XhrResponseHead) {
    let response_total_bytes = parse_content_length(&head.headers);
    let ct_values: Vec<&str> = head
        .headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
        .collect();
    let has_ct = !ct_values.is_empty();
    let extracted_mime = extract_mime_type(&ct_values);
    let base_headers: Vec<(String, String)> = head
        .headers
        .into_iter()
        .filter(|(name, _)| !header_list::is_forbidden_response_header_name(name))
        .collect();
    let filtered = match head.tainting {
        ResponseTainting::Cors => cors_filtered_headers(
            base_headers,
            if state.cross_origin_credentials {
                CredentialsMode::Include
            } else {
                CredentialsMode::SameOrigin
            },
        ),
        _ => base_headers,
    };
    state.network_error = false;
    state.headers_received = true;
    state.response_url = strip_url_fragment(&head.url);
    state.status = head.status;
    state.status_text = head.status_text;
    state.response_headers = filtered;
    state.response_total_bytes = response_total_bytes;
    state.has_response_content_type = has_ct;
    if let Some(mime) = extracted_mime {
        state.response_mime_serialized = mime.serialize();
        state.response_mime_charset = mime.charset().map(str::to_owned);
        state.response_mime_essence = mime.essence;
    } else {
        state.response_mime_serialized.clear();
        state.response_mime_charset = None;
        state.response_mime_essence.clear();
    }
}

/// Applies the completed result of a synchronous `XMLHttpRequest.send()`
/// (WHATWG XHR §4.5.7 step 12 and §4.5.6 "request error steps").
fn finish_sync_send<H: ScriptHost>(
    host: &mut H,
    xhr: &Persistent<EventTargetImpl>,
    generation: u64,
    url: &str,
    outcome: SyncXhrOutcome,
) {
    match outcome {
        SyncXhrOutcome::Response { head, body } if head.tainting != ResponseTainting::Opaque => {
            let progress = host.mutate(|cx| {
                let xhr_gc = xhr.get(cx.gc);
                cx.with_xhr_state(xhr_gc, |state| {
                    if state.generation != generation {
                        return None;
                    }
                    apply_response_head(state, head);
                    state.received_bytes = body;
                    state.send_flag = false;
                    state.ready_state = XhrReadyState::Done;
                    let loaded = u64::try_from(state.received_bytes.len()).unwrap_or(u64::MAX);
                    let total = state.response_total_bytes.unwrap_or(0);
                    Some((loaded, total))
                })
            });
            let Some((loaded, total)) = progress else {
                return;
            };
            fire_simple_event(host, xhr, names::event::READYSTATECHANGE);
            if !generation_matches(host, xhr, generation) {
                return;
            }
            fire_xhr_progress(host, xhr, names::event::LOAD, loaded, total);
            if !generation_matches(host, xhr, generation) {
                return;
            }
            fire_xhr_progress(host, xhr, names::event::LOADEND, loaded, total);
        }
        other => {
            let timed_out = matches!(other, SyncXhrOutcome::Timeout);
            host.mutate(|cx| {
                let xhr_gc = xhr.get(cx.gc);
                cx.clear_xhr_response_cache(xhr_gc);
                cx.with_xhr_state(xhr_gc, |state| {
                    state.send_flag = false;
                    state.timed_out = timed_out;
                    state.reset_response();
                    state.network_error = true;
                    state.ready_state = XhrReadyState::Done;
                });
            });
            let error = match other {
                SyncXhrOutcome::Timeout => dom_error(
                    ExceptionName::Timeout,
                    "Failed to execute 'send' on 'XMLHttpRequest': The request timed out.",
                ),
                SyncXhrOutcome::Aborted => dom_error(
                    ExceptionName::Abort,
                    "Failed to execute 'send' on 'XMLHttpRequest': The request was aborted.",
                ),
                SyncXhrOutcome::NetworkError | SyncXhrOutcome::Response { .. } => dom_error(
                    ExceptionName::Network,
                    format!(
                        "Failed to execute 'send' on 'XMLHttpRequest': Failed to load '{url}'."
                    ),
                ),
            };
            host.throw_error(error);
        }
    }
}

/// Host callback invoked when response headers arrive for an active async XHR
/// (`RendererMsg::ResourceResponseHead`).
pub fn xhr_did_receive_head<H: ScriptHost>(
    host: &mut H,
    global: &GlobalRoot,
    fetch_id: u64,
    head: XhrResponseHead,
) {
    let Some(xhr) = find_active(host, global, fetch_id) else {
        return;
    };
    if head.tainting == ResponseTainting::Opaque {
        xhr_did_complete(host, global, fetch_id, false);
        return;
    }

    let upload_info = host.mutate(|cx| {
        cx.with_xhr_state(xhr.get(cx.gc), |state| {
            if state.active_fetch_id != Some(fetch_id) || state.headers_received {
                return None;
            }
            let fire_upload = !state.upload_complete && state.upload_listener;
            state.upload_complete = true;
            Some((state.generation, fire_upload, state.upload_total))
        })
    });
    let Some((generation, fire_upload, upload_total)) = upload_info else {
        return;
    };

    // Synthetic upload completion fires synchronously when the final response
    // head arrives while `readyState` is `OPENED`.
    if fire_upload && let Some(upload) = upload_target_if_created(host, &xhr) {
        fire_xhr_progress(
            host,
            &upload,
            names::event::PROGRESS,
            upload_total,
            upload_total,
        );
        if !generation_matches(host, &xhr, generation) {
            return;
        }
        fire_xhr_progress(
            host,
            &upload,
            names::event::LOAD,
            upload_total,
            upload_total,
        );
        if !generation_matches(host, &xhr, generation) {
            return;
        }
        fire_xhr_progress(
            host,
            &upload,
            names::event::LOADEND,
            upload_total,
            upload_total,
        );
        if !generation_matches(host, &xhr, generation) {
            return;
        }
    }

    let transitioned = host.mutate(|cx| {
        let xhr_gc = xhr.get(cx.gc);
        cx.with_xhr_state(xhr_gc, |state| {
            if state.generation != generation || state.active_fetch_id != Some(fetch_id) {
                return false;
            }
            apply_response_head(state, head);
            state.ready_state = XhrReadyState::HeadersReceived;
            true
        })
    });
    if transitioned {
        fire_simple_event(host, &xhr, names::event::READYSTATECHANGE);
    }
}

/// Host callback invoked as each decoded body chunk is read from the streaming
/// `data_pipe` for an active async XHR.
pub fn xhr_did_receive_chunk<H: ScriptHost>(
    host: &mut H,
    global: &GlobalRoot,
    fetch_id: u64,
    bytes: &[u8],
) {
    if bytes.is_empty() {
        return;
    }
    let Some(xhr) = find_active(host, global, fetch_id) else {
        return;
    };
    let action = host.mutate(|cx| {
        let xhr_gc = xhr.get(cx.gc);
        let now = cx
            .xhr_context(xhr_gc)
            .map_or(0.0, |context| cx.now_in(Some(context)));
        cx.with_xhr_state(xhr_gc, |state| {
            if state.active_fetch_id != Some(fetch_id) || !state.headers_received {
                return None;
            }
            state.received_bytes.extend_from_slice(bytes);
            let entering_loading = state.ready_state == XhrReadyState::HeadersReceived;
            if entering_loading {
                state.ready_state = XhrReadyState::Loading;
            }
            let loaded = u64::try_from(state.received_bytes.len()).unwrap_or(u64::MAX);
            let total = state.response_total_bytes.unwrap_or(0);
            let should_progress = entering_loading
                || state
                    .last_progress_ms
                    .is_none_or(|prev| now - prev >= PROGRESS_THROTTLE_MS);
            if should_progress {
                state.last_progress_ms = Some(now);
                state.last_progress_loaded = Some(loaded);
            }
            Some((state.generation, should_progress, loaded, total))
        })
    });
    let Some((generation, should_progress, loaded, total)) = action else {
        return;
    };
    if should_progress {
        fire_simple_event(host, &xhr, names::event::READYSTATECHANGE);
        if !generation_matches(host, &xhr, generation) {
            return;
        }
        fire_xhr_progress(host, &xhr, names::event::PROGRESS, loaded, total);
    }
}

/// Host callback invoked when an active async XHR finishes (`ok = true`) or
/// fails with a network / CORS / decode error (`ok = false`).
pub fn xhr_did_complete<H: ScriptHost>(host: &mut H, global: &GlobalRoot, fetch_id: u64, ok: bool) {
    let Some(xhr) = find_active(host, global, fetch_id) else {
        return;
    };
    if !ok {
        fail_active_request(host, &xhr, Some(fetch_id), names::event::ERROR);
        return;
    }

    let info = host.mutate(|cx| {
        let xhr_gc = xhr.get(cx.gc);
        let context = cx.xhr_context(xhr_gc);
        let result = cx.with_xhr_state(xhr_gc, |state| {
            if state.active_fetch_id != Some(fetch_id) {
                return None;
            }
            state.active_fetch_id = None;
            state.timeout_token = state.timeout_token.wrapping_add(1);
            let loaded = u64::try_from(state.received_bytes.len()).unwrap_or(u64::MAX);
            let total = state.response_total_bytes.unwrap_or(0);
            let fire_final_rs3 = loaded > 0 && state.last_progress_loaded != Some(loaded);
            let fire_final_progress = state.last_progress_loaded != Some(loaded);
            if fire_final_progress {
                state.last_progress_loaded = Some(loaded);
            }
            Some((
                state.generation,
                fire_final_rs3,
                fire_final_progress,
                loaded,
                total,
            ))
        });
        if result.is_some() {
            if let Some(context) = context {
                cx.cancel_target_timers(context, xhr_gc, NativeAction::XhrTimeout);
            }
            cx.xhr_unregister_active(xhr_gc);
        }
        result
    });
    let Some((generation, fire_final_rs3, fire_final_progress, loaded, total)) = info else {
        return;
    };

    if fire_final_rs3 {
        fire_simple_event(host, &xhr, names::event::READYSTATECHANGE);
        if !generation_matches(host, &xhr, generation) {
            return;
        }
    }
    if fire_final_progress {
        fire_xhr_progress(host, &xhr, names::event::PROGRESS, loaded, total);
        if !generation_matches(host, &xhr, generation) {
            return;
        }
    }

    let transitioned = host.mutate(|cx| {
        cx.with_xhr_state(xhr.get(cx.gc), |state| {
            if state.generation != generation {
                return false;
            }
            state.ready_state = XhrReadyState::Done;
            state.send_flag = false;
            true
        })
    });
    if !transitioned {
        return;
    }
    fire_simple_event(host, &xhr, names::event::READYSTATECHANGE);
    if !generation_matches(host, &xhr, generation) {
        return;
    }
    fire_xhr_progress(host, &xhr, names::event::LOAD, loaded, total);
    if !generation_matches(host, &xhr, generation) {
        return;
    }
    fire_xhr_progress(host, &xhr, names::event::LOADEND, loaded, total);
}

/// Native timer callback for `NativeAction::XhrTimeout`.
pub(crate) fn timeout_fired<H: ScriptHost>(
    host: &mut H,
    xhr: &Persistent<EventTargetImpl>,
    token: u64,
) {
    let matches = host.read(|cx| {
        cx.with_xhr_state(xhr.get(cx.gc), |state| {
            state.send_flag && state.timeout_token == token && state.active_fetch_id.is_some()
        })
    });
    if !matches {
        return;
    }
    fail_active_request(host, xhr, None, names::event::TIMEOUT);
}

/// Shared request-error steps (WHATWG XHR §4.5.7 "request error steps") for
/// network `error` and `timeout`.
fn fail_active_request<H: ScriptHost>(
    host: &mut H,
    xhr: &Persistent<EventTargetImpl>,
    expected_fetch_id: Option<u64>,
    event_type: names::NameId,
) {
    let is_timeout = event_type == names::event::TIMEOUT;
    let info = host.mutate(|cx| {
        let xhr_gc = xhr.get(cx.gc);
        let ok = cx.with_xhr_state(xhr_gc, |state| match expected_fetch_id {
            Some(id) => state.active_fetch_id == Some(id),
            None => state.send_flag && state.active_fetch_id.is_some(),
        });
        if !ok {
            return None;
        }
        if is_timeout {
            cancel_active_load(cx, xhr_gc);
        } else {
            let context = cx.xhr_context(xhr_gc);
            cx.with_xhr_state(xhr_gc, |state| {
                state.active_fetch_id = None;
                state.timeout_token = state.timeout_token.wrapping_add(1);
            });
            if let Some(context) = context {
                cx.cancel_target_timers(context, xhr_gc, NativeAction::XhrTimeout);
            }
            cx.xhr_unregister_active(xhr_gc);
        }
        cx.clear_xhr_response_cache(xhr_gc);
        cx.with_xhr_state(xhr_gc, |state| {
            let fire_upload = !state.upload_complete && state.upload_listener;
            state.upload_complete = true;
            state.timed_out = is_timeout;
            state.send_flag = false;
            state.ready_state = XhrReadyState::Done;
            state.reset_response();
            Some((state.generation, fire_upload))
        })
    });
    let Some((generation, fire_upload)) = info else {
        return;
    };
    if is_timeout {
        host.send_fetches();
    }

    fire_simple_event(host, xhr, names::event::READYSTATECHANGE);
    if !generation_matches(host, xhr, generation) {
        return;
    }
    if fire_upload && let Some(upload) = upload_target_if_created(host, xhr) {
        fire_xhr_progress(host, &upload, event_type, 0, 0);
        if !generation_matches(host, xhr, generation) {
            return;
        }
        fire_xhr_progress(host, &upload, names::event::LOADEND, 0, 0);
        if !generation_matches(host, xhr, generation) {
            return;
        }
    }
    fire_xhr_progress(host, xhr, event_type, 0, 0);
    if !generation_matches(host, xhr, generation) {
        return;
    }
    fire_xhr_progress(host, xhr, names::event::LOADEND, 0, 0);
}
