//! WHATWG HTML Server-Sent Events API (`EventSource`; Blink's
//! `modules/eventsource/event_source.cc`).
//!
//! Handles constructor URL resolution, `EventSourceInit`, MIME and status
//! validation, incremental `EventSourceParser` dispatch, reconnect scheduling,
//! `close()`, and `window.stop()` cancellation while keeping `dom` and
//! `dom_api` independent of V8 and transport details.

use std::borrow::Cow;

use dom::{
    DomString, EventFlags, EventSourceCommand, EventSourceParseError, EventSourceParsed,
    EventSourceParser, EventSourceReadyState, EventSourceTaskEvent, EventTargetImpl,
    ExecutionContext, GlobalRoot, MAX_EVENT_SOURCE_LAST_EVENT_ID_BYTES, MessageEventInit,
    NativeAction, NodeRoot, TargetRoot, names,
};
use elise::{Gc, Persistent};
use protocol::network::{MAX_LAST_EVENT_ID_BYTES, NetError, NetErrorCode, ResponseHead};
use url::Url;

use crate::interfaces::EventSourceInit;
use crate::typed::{DomStr, OpFront, ScriptHost};
use crate::{ApiCx, ApiError, DomException, ExceptionName, dispatch};

const _: () = assert!(MAX_EVENT_SOURCE_LAST_EVENT_ID_BYTES == MAX_LAST_EVENT_ID_BYTES);

fn fresh_str<'gc>(text: impl Into<Cow<'static, str>>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(text))
}

fn syntax_error(message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::Syntax,
        message: message.into(),
    })
}

/// Resolves `raw_url` against `base_url` per WHATWG HTML §9.2.2. Unlike
/// `WebSocket`, `EventSource` accepts any parseable URL scheme and preserves
/// fragments in the serialized `url` attribute.
pub(crate) fn resolve_event_source_url(
    raw_url: &str,
    base_url: Option<&Url>,
) -> Result<String, ApiError> {
    let parsed = match base_url {
        Some(base) => base.join(raw_url),
        None => Url::parse(raw_url),
    }
    .map_err(|_| syntax_error(format!("Cannot parse URL '{raw_url}'.")))?;
    Ok(parsed.into())
}

fn context_document<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
) -> Option<dom::NodeRef<'gc>> {
    cx.context_window(context)
        .map(|window| cx.window_document(window))
}

fn build_connect_command<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
    connection_id: u64,
    url: String,
    with_credentials: bool,
    last_event_id: String,
) -> EventSourceCommand {
    let owner_doc = context_document(cx, context);
    let document = owner_doc.map(|doc| cx.node_id(doc));
    let loader = cx.event_source_loader(context);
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
        crate::fetch::client_referrer_url(cx, context, document)
    } else {
        None
    };
    let referrer_policy = if document.is_some() {
        cx.context_referrer_policy(context).effective()
    } else {
        dom::ReferrerPolicy::Default
    };
    // Fetch §4.1: `upgrade-insecure-requests`, then `connect-src` CSP
    // (`Report-Only` on pre-upgrade URL), then Mixed Content Level 2, as it
    // is made and as it reconnects (Blink's `EventSource::Connect`).
    let mut url = url;
    let mut upgrade_if_insecure = false;
    if let Some(at) = cx.csp_context(context) {
        let prepared =
            cx.prepare_request_url(at, site::mixed_content::ResourceKind::EventSource, &url);
        url = prepared.url;
        upgrade_if_insecure = prepared.upgrade_if_insecure;
        if !cx.csp_allows_request_with_pre_upgrade(
            at,
            site::csp::RequestDestination::Empty,
            &site::csp::FetchMetadata::default(),
            &url,
            prepared.pre_upgrade_url.as_deref(),
        ) {
            return EventSourceCommand::Refused {
                connection_id,
                document,
                url,
                reason: dom::RefusalReason::Csp,
            };
        }
        if !cx.mixed_content_allows_request(
            at,
            site::mixed_content::ResourceKind::EventSource,
            &url,
        ) {
            return EventSourceCommand::Refused {
                connection_id,
                document,
                url,
                reason: dom::RefusalReason::MixedContent,
            };
        }
    }
    EventSourceCommand::Connect {
        connection_id,
        document,
        loader,
        url,
        with_credentials,
        last_event_id,
        initiator,
        referrer,
        referrer_policy,
        upgrade_if_insecure,
    }
}

/// `new EventSource(url, eventSourceInitDict = {})` (WHATWG HTML §9.2.2).
pub(crate) fn construct<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    raw_url: &str,
    init: &EventSourceInit,
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = crate::request::current_context(op, cx, "EventSource")?;
    let base_url = cx.context_base_url(context);
    let url = resolve_event_source_url(raw_url, base_url.as_ref())?;
    let with_credentials = init.withCredentials;
    let (es, connection_id) = cx.create_event_source(context, url.clone(), with_credentials);
    let command = build_connect_command(
        cx,
        context,
        connection_id,
        url,
        with_credentials,
        String::new(),
    );
    cx.submit_event_source_command(command);
    Ok(es)
}

/// `EventSource.prototype.url`.
pub(crate) fn url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    cx.with_event_source_state(this, |state| fresh_str(state.url.clone()))
}

/// `EventSource.prototype.withCredentials`.
pub(crate) fn with_credentials<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<bool, ApiError> {
    Ok(cx.with_event_source_state(this, |state| state.with_credentials))
}

/// `EventSource.prototype.readyState`.
pub(crate) fn ready_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u16, ApiError> {
    Ok(cx.with_event_source_state(this, |state| state.ready_state as u16))
}

/// `EventSource.prototype.close()` (WHATWG HTML §9.2.2).
pub(crate) fn close<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<(), ApiError> {
    let conn = cx.with_event_source_state(this, |state| {
        if state.ready_state == EventSourceReadyState::Closed {
            return None;
        }
        state.ready_state = EventSourceReadyState::Closed;
        state.failing = true;
        state.opened_current = false;
        state.parser = None;
        state.pending_events.clear();
        state.reconnect_token = state.reconnect_token.wrapping_add(1);
        state.active_connection.take()
    });
    if let Some(context) = cx.event_source_context(this) {
        cx.cancel_target_timers(context, this, NativeAction::EventSourceReconnect);
    }
    cx.event_source_unregister_active(this);
    if let Some(connection_id) = conn {
        cx.unregister_event_source_connection(connection_id);
        cx.submit_event_source_command(EventSourceCommand::Cancel { connection_id });
    }
    Ok(())
}

/// Stops all active `EventSource` instances owned by `document` in response to
/// `window.stop()`.
pub(crate) fn stop_document_event_sources<H: ScriptHost>(host: &mut H, document: &NodeRoot) {
    host.mutate(|cx| {
        cx.stop_document_event_sources(document.get(cx.gc));
    });
}

fn is_event_stream_mime(headers: &[(String, String)]) -> bool {
    let values: Vec<&str> = headers
        .iter()
        .filter(|(name, _)| name.eq_ignore_ascii_case("content-type"))
        .map(|(_, value)| value.as_str())
        .collect();
    crate::form_data::extract_mime_type(&values)
        .is_some_and(|mime| mime.essence == "text/event-stream")
}

/// Delivers response headers for `connection_id` from the transport layer.
/// Returns `true` if the response is a valid `200 text/event-stream` stream
/// whose body pipe should be streamed; `false` if the connection failed and
/// was cancelled.
pub fn on_response_head(cx: &dom::Cx<'_, '_>, connection_id: u64, head: ResponseHead) -> bool {
    let Some(es) = cx.event_source_for_connection(connection_id) else {
        return false;
    };
    let valid_head = head.status == 200 && is_event_stream_mime(&head.headers);
    let action = cx.with_event_source_state(es, |state| {
        if state.active_connection != Some(connection_id)
            || state.ready_state == EventSourceReadyState::Closed
            || state.failing
            || state.opened_current
        {
            return None;
        }
        if valid_head {
            state.opened_current = true;
            if let Some(perm) = head.permanent_redirect_url {
                state.current_url = perm;
            }
            state.response_origin = Url::parse(&head.url)
                .map_or_else(|_| "null".to_owned(), |u| u.origin().ascii_serialization());
            state.parser = Some(EventSourceParser::new(state.last_event_id.clone()));
            Some(true)
        } else {
            state.failing = true;
            state.opened_current = false;
            state.parser = None;
            state.active_connection = None;
            Some(false)
        }
    });
    match action {
        Some(true) => {
            let _ = cx.queue_event_source_task_event(es, EventSourceTaskEvent::Open);
            true
        }
        Some(false) => {
            cx.unregister_event_source_connection(connection_id);
            cx.submit_event_source_command(EventSourceCommand::Cancel { connection_id });
            let _ = cx.queue_event_source_task_event(es, EventSourceTaskEvent::FailConnection);
            false
        }
        None => false,
    }
}

/// Delivers a raw body chunk for an open `EventSource` stream. Returns `false`
/// if the stream was aborted or hit a local parser limit and was cancelled.
pub fn on_chunk(cx: &dom::Cx<'_, '_>, connection_id: u64, bytes: &[u8]) -> bool {
    let Some(es) = cx.event_source_for_connection(connection_id) else {
        return false;
    };
    enum Outcome {
        Ignore,
        Parsed(Vec<EventSourceTaskEvent>),
        Fatal,
    }
    let outcome = cx.with_event_source_state(es, |state| {
        if state.active_connection != Some(connection_id)
            || !state.opened_current
            || state.ready_state == EventSourceReadyState::Closed
            || state.failing
        {
            return Outcome::Ignore;
        }
        let Some(parser) = state.parser.as_mut() else {
            return Outcome::Ignore;
        };
        match parser.feed(bytes) {
            Ok(items) => {
                let mut tasks = Vec::new();
                for item in items {
                    match item {
                        EventSourceParsed::Retry(ms) => {
                            state.reconnection_time_ms = ms;
                        }
                        EventSourceParsed::LastEventId(id) => {
                            state.last_event_id = id;
                        }
                        EventSourceParsed::Event {
                            event_type,
                            data,
                            last_event_id,
                        } => {
                            state.last_event_id = last_event_id.clone();
                            tasks.push(EventSourceTaskEvent::Message {
                                event_type,
                                data,
                                last_event_id,
                                origin: state.response_origin.clone(),
                            });
                        }
                    }
                }
                Outcome::Parsed(tasks)
            }
            Err(
                EventSourceParseError::BufferLimitExceeded
                | EventSourceParseError::LastEventIdTooLong,
            ) => {
                state.failing = true;
                state.opened_current = false;
                state.parser = None;
                state.active_connection = None;
                Outcome::Fatal
            }
        }
    });
    match outcome {
        Outcome::Ignore => false,
        Outcome::Parsed(tasks) => {
            for task in tasks {
                let _ = cx.queue_event_source_task_event(es, task);
            }
            true
        }
        Outcome::Fatal => {
            cx.unregister_event_source_connection(connection_id);
            cx.submit_event_source_command(EventSourceCommand::Cancel { connection_id });
            let _ = cx.queue_event_source_task_event(es, EventSourceTaskEvent::FailConnection);
            false
        }
    }
}

/// Classifies whether an `EventSource` completion should trigger automatic
/// reconnection (`CONNECTING` + `error` + retry timer) or permanently fail
/// (`CLOSED` + `error`).
pub(crate) fn should_reconnect(opened: bool, error: Option<&NetError>) -> bool {
    let Some(err) = error else {
        return opened;
    };
    if err.is_cors_error {
        return false;
    }
    if opened {
        return err.code != NetErrorCode::Aborted;
    }
    matches!(
        err.code,
        NetErrorCode::NameNotResolved
            | NetErrorCode::ConnectionRefused
            | NetErrorCode::ConnectionReset
            | NetErrorCode::ConnectionFailed
            | NetErrorCode::TimedOut
    )
}

/// Delivers stream completion (clean EOF or network error) for `connection_id`.
pub fn on_complete(cx: &dom::Cx<'_, '_>, connection_id: u64, error: Option<NetError>) {
    let Some(es) = cx.event_source_for_connection(connection_id) else {
        return;
    };
    cx.unregister_event_source_connection(connection_id);
    let event = cx.with_event_source_state(es, |state| {
        if state.active_connection != Some(connection_id)
            || state.ready_state == EventSourceReadyState::Closed
            || state.failing
        {
            return None;
        }
        state.active_connection = None;
        if let Some(mut parser) = state.parser.take() {
            parser.finish();
        }
        let opened = std::mem::replace(&mut state.opened_current, false);
        if should_reconnect(opened, error.as_ref()) {
            Some(EventSourceTaskEvent::Reconnect)
        } else {
            state.failing = true;
            Some(EventSourceTaskEvent::FailConnection)
        }
    });
    if let Some(event) = event {
        let _ = cx.queue_event_source_task_event(es, event);
    }
}

fn global_root_of<'gc>(
    cx: &ApiCx<'_, 'gc>,
    context: Gc<'gc, ExecutionContext>,
) -> Option<GlobalRoot> {
    if let Some(window) = cx.context_window(context) {
        Some(GlobalRoot::Window(Persistent::new(cx.gc, window)))
    } else {
        cx.context_worker_global(context)
            .map(|worker| GlobalRoot::WorkerGlobal(Persistent::new(cx.gc, worker)))
    }
}

/// Executes one queued `ElementTaskKind::EventSource` task for `target`.
pub(crate) fn run_task<H: ScriptHost>(host: &mut H, target: &Persistent<EventTargetImpl>) {
    let next = host.mutate(|cx| {
        let es = target.get(cx.gc);
        if !cx.is_event_source(es) {
            return None;
        }
        let event = cx.pop_event_source_task_event(es)?;
        let global = cx
            .event_source_context(es)
            .and_then(|context| global_root_of(cx, context));
        Some((global, event))
    });
    let Some((global, event)) = next else {
        return;
    };
    let target_root = TargetRoot::EventTarget(target.clone());
    match event {
        EventSourceTaskEvent::Open => {
            let open_event = host.mutate(|cx| {
                let es = target.get(cx.gc);
                let opened = cx.with_event_source_state(es, |state| {
                    if state.ready_state != EventSourceReadyState::Connecting || state.failing {
                        return false;
                    }
                    state.ready_state = EventSourceReadyState::Open;
                    true
                });
                if !opened {
                    return None;
                }
                let event = cx.create_event(
                    names::event::OPEN,
                    EventFlags {
                        trusted: true,
                        ..EventFlags::default()
                    },
                    cx.event_source_context(es),
                );
                Some(Persistent::new(cx.gc, event))
            });
            if let Some(open_event) = open_event {
                dispatch(host, &target_root, &open_event);
            }
        }
        EventSourceTaskEvent::Message {
            event_type,
            data,
            last_event_id,
            origin,
        } => {
            let should_dispatch = host.read(|cx| {
                let es = target.get(cx.gc);
                cx.with_event_source_state(es, |state| {
                    state.ready_state != EventSourceReadyState::Closed
                })
            });
            if !should_dispatch {
                return;
            }
            let Some(global) = global else {
                return;
            };
            let value = host.event_source_message_value(&global, data);
            let event = host.mutate_storing(|cx, store| {
                let context = cx.event_source_context(target.get(cx.gc));
                let event = cx.create_message_event(
                    names::intern(&event_type),
                    EventFlags {
                        trusted: true,
                        ..EventFlags::default()
                    },
                    context,
                    MessageEventInit {
                        origin: DomString::from(origin),
                        last_event_id: DomString::from(last_event_id),
                        source: None,
                        remote_source: None,
                        ports: Vec::new(),
                    },
                );
                if let (Some(data), Some(value)) = (cx.message_event_data(event), value) {
                    store(cx.message_data_edge(data), value);
                }
                Persistent::new(cx.gc, event)
            });
            dispatch(host, &target_root, &event);
        }
        EventSourceTaskEvent::Reconnect => {
            let error_event = host.mutate(|cx| {
                let es = target.get(cx.gc);
                let should_fire = cx.with_event_source_state(es, |state| {
                    if state.ready_state == EventSourceReadyState::Closed || state.failing {
                        return false;
                    }
                    state.ready_state = EventSourceReadyState::Connecting;
                    true
                });
                if !should_fire {
                    return None;
                }
                let event = cx.create_event(
                    names::event::ERROR,
                    EventFlags {
                        trusted: true,
                        ..EventFlags::default()
                    },
                    cx.event_source_context(es),
                );
                Some(Persistent::new(cx.gc, event))
            });
            let Some(error_event) = error_event else {
                return;
            };
            dispatch(host, &target_root, &error_event);
            host.mutate(|cx| {
                let es = target.get(cx.gc);
                let Some(context) = cx.event_source_context(es) else {
                    return;
                };
                if context_document(cx, context).is_some_and(|doc| cx.is_discarded(doc)) {
                    return;
                }
                let scheduled = cx.with_event_source_state(es, |state| {
                    if state.ready_state != EventSourceReadyState::Connecting
                        || state.failing
                        || state.active_connection.is_some()
                    {
                        return None;
                    }
                    state.reconnect_token = state.reconnect_token.wrapping_add(1);
                    Some((state.reconnect_token, state.reconnection_time_ms))
                });
                if let Some((token, delay_ms)) = scheduled {
                    #[expect(
                        clippy::cast_precision_loss,
                        reason = "timer deadlines are represented in f64 milliseconds"
                    )]
                    let delay = delay_ms as f64;
                    let due = cx.now_in(Some(context)) + delay;
                    cx.cancel_target_timers(context, es, NativeAction::EventSourceReconnect);
                    cx.add_target_timer_at(
                        context,
                        es,
                        NativeAction::EventSourceReconnect,
                        token,
                        due,
                    );
                }
            });
        }
        EventSourceTaskEvent::FailConnection => {
            let error_event = host.mutate(|cx| {
                let es = target.get(cx.gc);
                let transitioned = cx.with_event_source_state(es, |state| {
                    if state.ready_state == EventSourceReadyState::Closed {
                        return false;
                    }
                    state.ready_state = EventSourceReadyState::Closed;
                    state.failing = true;
                    state.opened_current = false;
                    state.parser = None;
                    state.pending_events.clear();
                    state.reconnect_token = state.reconnect_token.wrapping_add(1);
                    true
                });
                if !transitioned {
                    return None;
                }
                let context = cx.event_source_context(es);
                if let Some(context) = context {
                    cx.cancel_target_timers(context, es, NativeAction::EventSourceReconnect);
                }
                let event = cx.create_event(
                    names::event::ERROR,
                    EventFlags {
                        trusted: true,
                        ..EventFlags::default()
                    },
                    context,
                );
                Some(Persistent::new(cx.gc, event))
            });
            if let Some(error_event) = error_event {
                dispatch(host, &target_root, &error_event);
                host.mutate(|cx| cx.event_source_unregister_active(target.get(cx.gc)));
            }
        }
    }
}

/// Native timer callback for `NativeAction::EventSourceReconnect`.
pub(crate) fn reconnect_fired<H: ScriptHost>(
    host: &mut H,
    target: &Persistent<EventTargetImpl>,
    token: u64,
) {
    host.mutate(|cx| {
        let es = target.get(cx.gc);
        if !cx.is_event_source(es) {
            return;
        }
        let Some(context) = cx.event_source_context(es) else {
            return;
        };
        if context_document(cx, context).is_some_and(|doc| cx.is_discarded(doc)) {
            return;
        }
        let connection_id = cx.next_event_source_connection_id();
        let params = cx.with_event_source_state(es, |state| {
            if state.ready_state != EventSourceReadyState::Connecting
                || state.failing
                || state.reconnect_token != token
                || state.active_connection.is_some()
            {
                return None;
            }
            state.active_connection = Some(connection_id);
            state.opened_current = false;
            state.parser = None;
            Some((
                state.current_url.clone(),
                state.with_credentials,
                state.last_event_id.clone(),
            ))
        });
        let Some((url, with_credentials, last_event_id)) = params else {
            return;
        };
        cx.register_event_source_connection(connection_id, es);
        let command = build_connect_command(
            cx,
            context,
            connection_id,
            url,
            with_credentials,
            last_event_id,
        );
        cx.submit_event_source_command(command);
    });
}

#[cfg(test)]
mod tests {
    use dom::{EventSourceParseError, EventSourceParsed, EventSourceParser};
    use protocol::network::{NetError, NetErrorCode};

    use super::{is_event_stream_mime, resolve_event_source_url, should_reconnect};

    #[test]
    fn resolves_relative_empty_and_preserves_fragments_and_rejects_bogus() {
        let base = url::Url::parse("https://example.test/dir/page.html").unwrap();
        assert_eq!(
            resolve_event_source_url("stream#frag", Some(&base)).unwrap(),
            "https://example.test/dir/stream#frag"
        );
        assert_eq!(
            resolve_event_source_url("", Some(&base)).unwrap(),
            "https://example.test/dir/page.html"
        );
        assert_eq!(
            resolve_event_source_url("ftp://example.test/feed", Some(&base)).unwrap(),
            "ftp://example.test/feed"
        );
        assert!(resolve_event_source_url("http://this is invalid/", Some(&base)).is_err());
    }

    #[test]
    fn mime_validation_matches_fetch_extraction() {
        assert!(is_event_stream_mime(&[(
            "Content-Type".to_owned(),
            "text/event-stream".to_owned(),
        )]));
        assert!(is_event_stream_mime(&[(
            "content-type".to_owned(),
            "TEXT/EVENT-STREAM; charset=windows-1252".to_owned(),
        )]));
        assert!(is_event_stream_mime(&[(
            "Content-Type".to_owned(),
            "text/event-stream;".to_owned(),
        )]));
        assert!(!is_event_stream_mime(&[]));
        assert!(!is_event_stream_mime(&[(
            "Content-Type".to_owned(),
            "x bogus".to_owned(),
        )]));
        assert!(!is_event_stream_mime(&[(
            "Content-Type".to_owned(),
            "text/x-bogus".to_owned(),
        )]));
        assert!(!is_event_stream_mime(&[(
            "Content-Type".to_owned(),
            "text/plain".to_owned(),
        )]));
    }

    #[test]
    fn reconnect_classification_matches_fatal_and_transient_rules() {
        assert!(should_reconnect(true, None));
        assert!(!should_reconnect(false, None));

        for transient in [
            NetErrorCode::NameNotResolved,
            NetErrorCode::ConnectionRefused,
            NetErrorCode::ConnectionReset,
            NetErrorCode::ConnectionFailed,
            NetErrorCode::TimedOut,
        ] {
            assert!(
                should_reconnect(false, Some(&NetError::new(transient, "transient"))),
                "{transient:?} should reconnect pre-open"
            );
            assert!(
                should_reconnect(true, Some(&NetError::new(transient, "transient"))),
                "{transient:?} should reconnect post-open"
            );
        }

        for fatal in [
            NetErrorCode::Aborted,
            NetErrorCode::BlockedByClient,
            NetErrorCode::BlockedByMixedContent,
            NetErrorCode::UnsafePort,
            NetErrorCode::AccessDenied,
            NetErrorCode::UnknownUrlScheme,
            NetErrorCode::InvalidUrl,
            NetErrorCode::UnsafeRedirect,
            NetErrorCode::InvalidRedirect,
            NetErrorCode::TooManyRedirects,
            NetErrorCode::FileNotFound,
            NetErrorCode::BlockedByResponse,
            NetErrorCode::BlockedByOrb,
            NetErrorCode::SslProtocolError,
            NetErrorCode::CertAuthorityInvalid,
            NetErrorCode::Failed,
        ] {
            assert!(
                !should_reconnect(false, Some(&NetError::new(fatal, "fatal"))),
                "{fatal:?} must be fatal pre-open"
            );
        }
        assert!(!should_reconnect(
            true,
            Some(&NetError::new(NetErrorCode::Aborted, "stopped"))
        ));
        assert!(!should_reconnect(
            false,
            Some(&NetError::cors_blocked("cors"))
        ));
        assert!(!should_reconnect(
            true,
            Some(&NetError::cors_blocked("cors"))
        ));
    }

    #[test]
    fn parser_strips_only_single_leading_bom_and_handles_split_utf8() {
        let mut p = EventSourceParser::new(String::new());
        // Split BOM (\xEF, \xBB, \xBF) and split ellipsis (\xE2, \x80, \xA6).
        assert!(p.feed(b"\xEF").unwrap().is_empty());
        assert!(p.feed(b"\xBB\xBFdata: \xE2").unwrap().is_empty());
        let events = p.feed(b"\x80\xA6\n\n").unwrap();
        assert_eq!(
            events,
            vec![EventSourceParsed::Event {
                event_type: "message".to_owned(),
                data: "\u{2026}".to_owned(),
                last_event_id: String::new(),
            }]
        );

        // Second BOM is NOT stripped: `\u{FEFF}data: 1` is an unknown field.
        let mut p2 = EventSourceParser::new(String::new());
        let events = p2
            .feed(b"\xEF\xBB\xBF\xEF\xBB\xBFdata: 1\n\ndata: 2\n\n")
            .unwrap();
        assert_eq!(
            events,
            vec![
                EventSourceParsed::LastEventId(String::new()),
                EventSourceParsed::Event {
                    event_type: "message".to_owned(),
                    data: "2".to_owned(),
                    last_event_id: String::new(),
                },
            ]
        );
    }

    #[test]
    fn parser_handles_cr_lf_crlf_comments_spacing_and_custom_events() {
        let mut p = EventSourceParser::new(String::new());
        let mut items = p.feed(b":ignored comment\r").unwrap();
        items.extend(p.feed(b"\nevent: ping\rdata:  a\r\ndata:\tb\r").unwrap());
        items.extend(p.feed(b"\n\r").unwrap());
        assert_eq!(
            items,
            vec![EventSourceParsed::Event {
                event_type: "ping".to_owned(),
                data: " a\n\tb".to_owned(),
                last_event_id: String::new(),
            }]
        );

        // Consecutive \r\r dispatches immediately without waiting for \n.
        let items = p.feed(b"data: one\r\r").unwrap();
        assert_eq!(
            items,
            vec![EventSourceParsed::Event {
                event_type: "message".to_owned(),
                data: "one".to_owned(),
                last_event_id: String::new(),
            }]
        );

        // Empty `data:` and bare `data` dispatch empty string; event resets after empty data.
        let items = p
            .feed(b"event: ignored\n\ndata:\n\ndata\n\ndata:\ndata:\n\n")
            .unwrap();
        assert_eq!(
            items,
            vec![
                EventSourceParsed::LastEventId(String::new()),
                EventSourceParsed::Event {
                    event_type: "message".to_owned(),
                    data: String::new(),
                    last_event_id: String::new(),
                },
                EventSourceParsed::Event {
                    event_type: "message".to_owned(),
                    data: String::new(),
                    last_event_id: String::new(),
                },
                EventSourceParsed::Event {
                    event_type: "message".to_owned(),
                    data: "\n".to_owned(),
                    last_event_id: String::new(),
                },
            ]
        );
    }

    #[test]
    fn parser_handles_id_persistence_reset_nul_empty_data_and_incomplete_eof() {
        // Initial persistent id survives when a subsequent event omits `id:`.
        let mut p = EventSourceParser::new("prev".to_owned());
        let items = p.feed(b"data: first\n\n").unwrap();
        assert_eq!(
            items,
            vec![EventSourceParsed::Event {
                event_type: "message".to_owned(),
                data: "first".to_owned(),
                last_event_id: "prev".to_owned(),
            }]
        );

        // `id:` containing NUL is ignored; empty `id:` and bare `id` reset to "".
        let items = p
            .feed(b"id: a\x00b\ndata: still-prev\n\nid:\ndata: empty1\n\nid: 7\n\nid\ndata: empty2\n\nid: uncommitted\ndata: eof")
            .unwrap();
        p.finish();
        assert_eq!(
            items,
            vec![
                EventSourceParsed::Event {
                    event_type: "message".to_owned(),
                    data: "still-prev".to_owned(),
                    last_event_id: "prev".to_owned(),
                },
                EventSourceParsed::Event {
                    event_type: "message".to_owned(),
                    data: "empty1".to_owned(),
                    last_event_id: String::new(),
                },
                EventSourceParsed::LastEventId("7".to_owned()),
                EventSourceParsed::Event {
                    event_type: "message".to_owned(),
                    data: "empty2".to_owned(),
                    last_event_id: String::new(),
                },
            ]
        );
    }

    #[test]
    fn parser_validates_retry_and_enforces_id_and_buffer_limits() {
        let mut p = EventSourceParser::new_with_limits(String::new(), 64, 8);
        let items = p
            .feed(b"retry: 250\nretry: 1000x\nretry:\nretry: -5\nretry: 0\n")
            .unwrap();
        assert_eq!(
            items,
            vec![EventSourceParsed::Retry(250), EventSourceParsed::Retry(0)]
        );

        assert_eq!(
            p.feed(b"id: 123456789\n"),
            Err(EventSourceParseError::LastEventIdTooLong)
        );

        let mut p_buf = EventSourceParser::new_with_limits(String::new(), 32, 16);
        // Unterminated line (no `\n`, even a comment) must trip the line buffer cap immediately.
        assert_eq!(
            p_buf.feed(b": 0123456789012345678901234567890123456789"),
            Err(EventSourceParseError::BufferLimitExceeded)
        );
        // Accumulated `data:` across multiple short lines must trip the data buffer cap too.
        let mut p_data = EventSourceParser::new_with_limits(String::new(), 32, 16);
        assert!(p_data.feed(b"data: 0123456789012345\n").unwrap().is_empty());
        assert_eq!(
            p_data.feed(b"data: 0123456789012345\n"),
            Err(EventSourceParseError::BufferLimitExceeded)
        );
    }
}
