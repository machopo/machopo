//! WHATWG WebSockets API (`WebSocket` and `CloseEvent`; Blink's
//! `modules/websockets/dom_websocket.cc` and `close_event.cc`).
//!
//! Synchronous argument parsing, URL resolution (`http:` → `ws:`,
//! `https:` → `wss:`), subprotocol validation, `close()` code/reason checks,
//! and `bufferedAmount` updates live here while keeping `dom` and `dom_api`
//! free of V8 and transport details.

use std::borrow::Cow;
use std::sync::Arc;

use dom::{
    Blob, BlobData, CloseEventFields, DomString, Event, EventFlags, EventTargetImpl,
    ExecutionContext, GlobalRoot, MessageEventInit, TargetRoot, WebSocketBinaryType,
    WebSocketCommand, WebSocketEvent, WebSocketReadyState, WebSocketSendPayload, names,
};
use elise::{Gc, Persistent};
use protocol::websocket::{MAX_WEBSOCKET_CLOSE_REASON_BYTES, is_valid_subprotocol_list};
use url::Url;

use crate::interfaces::CloseEventInit;
use crate::typed::{DomStr, OpFront, ScriptHost, WebSocketMessageData, WebSocketSendArg};
use crate::{ApiCx, ApiError, DomException, ExceptionName, dispatch};

fn fresh_str<'gc>(text: impl Into<Cow<'static, str>>) -> Result<DomStr<'gc>, ApiError> {
    Ok(DomStr::fresh(text))
}

fn syntax_error(message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::Syntax,
        message: message.into(),
    })
}

fn invalid_access_error(message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::InvalidAccess,
        message: message.into(),
    })
}

fn invalid_state_error(message: impl Into<String>) -> ApiError {
    ApiError::Dom(DomException {
        name: ExceptionName::InvalidState,
        message: message.into(),
    })
}

/// Resolves `raw_url` against `base_url`, maps `http:` → `ws:` and
/// `https:` → `wss:`, rejects non-WS(S) schemes and any fragment component
/// (including an empty `#`), and returns `(serialized_url, serialized_origin)`.
pub(crate) fn resolve_websocket_url(
    raw_url: &str,
    base_url: Option<&Url>,
) -> Result<(String, String), ApiError> {
    let mut parsed = match base_url {
        Some(base) => base.join(raw_url),
        None => Url::parse(raw_url),
    }
    .map_err(|_| syntax_error(format!("The URL '{raw_url}' is invalid.")))?;
    match parsed.scheme() {
        "http" => {
            if parsed.set_scheme("ws").is_err() {
                return Err(syntax_error(format!("The URL '{raw_url}' is invalid.")));
            }
        }
        "https" => {
            if parsed.set_scheme("wss").is_err() {
                return Err(syntax_error(format!("The URL '{raw_url}' is invalid.")));
            }
        }
        "ws" | "wss" => {}
        scheme => {
            return Err(syntax_error(format!(
                "The URL's scheme must be either 'ws', 'wss', 'http', or 'https'. '{scheme}:' is not allowed."
            )));
        }
    }
    if parsed.fragment().is_some() {
        return Err(syntax_error(format!(
            "The URL contains a fragment identifier ('{}'). Fragment identifiers are not allowed in WebSocket URLs.",
            parsed.fragment().unwrap_or("")
        )));
    }
    let origin = parsed.origin().ascii_serialization();
    Ok((parsed.into(), origin))
}

/// `new WebSocket(url, protocols = [])` (WHATWG WebSockets §9.2).
pub(crate) fn construct<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    raw_url: &str,
    protocols: &[String],
) -> Result<Gc<'gc, EventTargetImpl>, ApiError> {
    let context = crate::request::current_context(op, cx, "WebSocket")?;
    let base_url = cx.context_base_url(context);
    let (mut url, mut origin) = resolve_websocket_url(raw_url, base_url.as_ref())?;
    if !is_valid_subprotocol_list(protocols) {
        return Err(syntax_error(
            "The subprotocol list contains an invalid, duplicate, or oversized entry.",
        ));
    }
    let loader = cx.websocket_loader(context);
    // Fetch §4.1: `upgrade-insecure-requests` (`ws:` -> `wss:`), then
    // `connect-src` CSP (`Report-Only` on pre-upgrade URL), then Mixed Content
    // before the handshake (Blink's `DOMWebSocket::Connect`).
    let refused = cx.csp_context(context).is_some_and(|at| {
        let prepared = cx.prepare_request_url(
            at,
            site::mixed_content::ResourceKind::WebSocket,
            false,
            &url,
        );
        if prepared.url != url {
            if let Ok(parsed) = url::Url::parse(&prepared.url) {
                origin = parsed.origin().ascii_serialization();
            }
            url = prepared.url;
        }
        !cx.csp_allows_request_with_pre_upgrade(
            at,
            site::csp::RequestDestination::Empty,
            &site::csp::FetchMetadata::default(),
            &url,
            prepared.pre_upgrade_url.as_deref(),
        ) || !cx.mixed_content_allows_request(
            at,
            site::mixed_content::ResourceKind::WebSocket,
            &url,
        )
    });
    let (ws, socket_id) = cx.create_websocket(context, url.clone(), origin);
    cx.submit_websocket_command(if refused {
        WebSocketCommand::Refused { socket_id }
    } else {
        WebSocketCommand::Open {
            socket_id,
            loader,
            url,
            protocols: protocols.to_vec(),
        }
    });
    Ok(ws)
}

/// `WebSocket.prototype.url`.
pub(crate) fn url<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    cx.with_websocket_state(this, |state| fresh_str(state.url.clone()))
}

/// `WebSocket.prototype.readyState`.
pub(crate) fn ready_state<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<u16, ApiError> {
    Ok(cx.with_websocket_state(this, |state| state.ready_state as u16))
}

/// `WebSocket.prototype.bufferedAmount`.
pub(crate) fn buffered_amount<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<f64, ApiError> {
    #[expect(
        clippy::cast_precision_loss,
        reason = "WebIDL unsigned long long widens to IEEE 754 double on the JS boundary"
    )]
    Ok(cx.with_websocket_state(this, |state| state.buffered_amount as f64))
}

/// `WebSocket.prototype.extensions` (always empty while no extension is negotiated).
pub(crate) fn extensions<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    cx.with_websocket_state(this, |state| fresh_str(state.extensions.clone()))
}

/// `WebSocket.prototype.protocol`.
pub(crate) fn protocol<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    cx.with_websocket_state(this, |state| fresh_str(state.protocol.clone()))
}

/// `WebSocket.prototype.binaryType` getter.
pub(crate) fn binary_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
) -> Result<DomStr<'gc>, ApiError> {
    fresh_str(cx.with_websocket_state(this, |state| state.binary_type.as_str()))
}

/// `WebSocket.prototype.binaryType` setter (unknown values are silently ignored).
pub(crate) fn set_binary_type<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    value: &str,
) -> Result<(), ApiError> {
    if let Some(parsed) = WebSocketBinaryType::parse(value) {
        cx.with_websocket_state(this, |state| {
            state.binary_type = parsed;
        });
    }
    Ok(())
}

/// `WebSocket.prototype.close(code?, reason = "")` (WHATWG WebSockets §9.2).
pub(crate) fn close<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    code: Option<u16>,
    reason: &str,
) -> Result<(), ApiError> {
    if let Some(value) = code
        && value != 1000
        && !(3000..=4999).contains(&value)
    {
        return Err(invalid_access_error(format!(
            "The close code must be either 1000, or between 3000 and 4999. {value} is neither."
        )));
    }
    if reason.len() > MAX_WEBSOCKET_CLOSE_REASON_BYTES {
        return Err(syntax_error(format!(
            "The close reason must not be greater than {MAX_WEBSOCKET_CLOSE_REASON_BYTES} UTF-8 bytes."
        )));
    }
    let command = cx.with_websocket_state(this, |state| {
        if matches!(
            state.ready_state,
            WebSocketReadyState::Closing | WebSocketReadyState::Closed
        ) {
            return None;
        }
        state.ready_state = WebSocketReadyState::Closing;
        // RFC 6455 §5.5.1 forbids a Close frame body without a 2-byte code.
        let wire_reason = if code.is_some() {
            reason.to_owned()
        } else {
            String::new()
        };
        Some(WebSocketCommand::Close {
            socket_id: state.socket_id,
            code,
            reason: wire_reason,
        })
    });
    if let Some(command) = command {
        cx.submit_websocket_command(command);
    }
    Ok(())
}

/// `WebSocket.prototype.send(data)` (WHATWG WebSockets §9.2).
pub(crate) fn send<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, EventTargetImpl>,
    data: &WebSocketSendArg<O::Node>,
) -> Result<(), ApiError> {
    let payload = match data {
        WebSocketSendArg::Text(text) => WebSocketSendPayload::Text(text.clone()),
        WebSocketSendArg::Binary(bytes) => WebSocketSendPayload::Binary(bytes.clone()),
        WebSocketSendArg::Blob(handle) => {
            let blob = op.object::<Blob>(cx, handle);
            WebSocketSendPayload::Blob(cx.blob_data(blob).clone())
        }
    };
    let byte_len = payload.byte_len();
    let socket_id = cx.with_websocket_state(this, |state| match state.ready_state {
        WebSocketReadyState::Connecting => Err(invalid_state_error("Still in CONNECTING state.")),
        WebSocketReadyState::Open => {
            state.buffered_amount = state.buffered_amount.saturating_add(byte_len);
            Ok(Some(state.socket_id))
        }
        WebSocketReadyState::Closing | WebSocketReadyState::Closed => {
            state.buffered_amount = state.buffered_amount.saturating_add(byte_len);
            Ok(None)
        }
    })?;
    if let Some(socket_id) = socket_id {
        cx.submit_websocket_command(WebSocketCommand::Send { socket_id, payload });
    }
    Ok(())
}

/// `new CloseEvent(type, eventInitDict = {})` (WHATWG WebSockets §9.5).
pub(crate) fn construct_close_event<'gc, O: OpFront>(
    op: &mut O,
    cx: &ApiCx<'_, 'gc>,
    event_type: &str,
    init: &CloseEventInit,
) -> Result<Gc<'gc, Event>, ApiError> {
    let event = cx.create_event(
        names::intern(event_type),
        EventFlags {
            bubbles: init.bubbles,
            cancelable: init.cancelable,
            composed: init.composed,
            trusted: false,
        },
        op.current_context(cx),
    );
    cx.set_close_event_data(
        event,
        CloseEventFields {
            was_clean: init.wasClean,
            code: init.code,
            reason: init.reason.clone(),
        },
    );
    Ok(event)
}

/// `CloseEvent.prototype.wasClean`.
pub(crate) fn close_was_clean<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<bool, ApiError> {
    Ok(cx.close_event_fields(this).is_some_and(|f| f.was_clean))
}

/// `CloseEvent.prototype.code`.
pub(crate) fn close_code<'gc>(cx: &ApiCx<'_, 'gc>, this: Gc<'gc, Event>) -> Result<u16, ApiError> {
    Ok(cx.close_event_fields(this).map_or(0, |f| f.code))
}

/// `CloseEvent.prototype.reason`.
pub(crate) fn close_reason<'gc>(
    cx: &ApiCx<'_, 'gc>,
    this: Gc<'gc, Event>,
) -> Result<DomStr<'gc>, ApiError> {
    fresh_str(
        cx.close_event_fields(this)
            .map_or_else(String::new, |f| f.reason),
    )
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

/// Executes one queued `ElementTaskKind::WebSocket` step for `target`.
pub(crate) fn run_task<H: ScriptHost>(host: &mut H, target: &Persistent<EventTargetImpl>) {
    let next = host.mutate(|cx| {
        let ws = target.get(cx.gc);
        if !cx.is_websocket(ws) {
            return None;
        }
        let event = cx.pop_websocket_event(ws)?;
        let socket_id = cx.with_websocket_state(ws, |state| state.socket_id);
        let global = cx
            .websocket_context(ws)
            .and_then(|context| global_root_of(cx, context));
        Some((socket_id, global, event))
    });
    let Some((socket_id, global, event)) = next else {
        return;
    };
    let target_root = TargetRoot::EventTarget(target.clone());
    match event {
        WebSocketEvent::Opened {
            protocol,
            extensions,
        } => {
            let open_event = host.mutate(|cx| {
                let ws = target.get(cx.gc);
                let opened = cx.with_websocket_state(ws, |state| {
                    if state.ready_state != WebSocketReadyState::Connecting {
                        return false;
                    }
                    state.ready_state = WebSocketReadyState::Open;
                    state.protocol = protocol;
                    state.extensions = extensions;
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
                    cx.websocket_context(ws),
                );
                Some(Persistent::new(cx.gc, event))
            });
            if let Some(open_event) = open_event {
                dispatch(host, &target_root, &open_event);
            }
        }
        WebSocketEvent::SendAck { bytes } => {
            host.mutate(|cx| {
                let ws = target.get(cx.gc);
                cx.with_websocket_state(ws, |state| {
                    if state.ready_state != WebSocketReadyState::Closed {
                        state.buffered_amount =
                            state.buffered_amount.saturating_sub(u64::from(bytes));
                    }
                });
            });
        }
        WebSocketEvent::TextMessage { data, byte_len } => {
            let prepared = host.mutate(|cx| {
                cx.submit_websocket_command(WebSocketCommand::MessageDelivered {
                    socket_id,
                    bytes: byte_len,
                });
                let ws = target.get(cx.gc);
                cx.with_websocket_state(ws, |state| {
                    (state.ready_state == WebSocketReadyState::Open).then(|| state.origin.clone())
                })
            });
            if let (Some(origin), Some(global)) = (prepared, global) {
                dispatch_message(
                    host,
                    target,
                    &target_root,
                    &global,
                    origin,
                    WebSocketMessageData::Text(data),
                );
            }
        }
        WebSocketEvent::BinaryMessage { data, byte_len } => {
            let prepared = host.mutate(|cx| {
                cx.submit_websocket_command(WebSocketCommand::MessageDelivered {
                    socket_id,
                    bytes: byte_len,
                });
                let ws = target.get(cx.gc);
                let info = cx.with_websocket_state(ws, |state| {
                    (state.ready_state == WebSocketReadyState::Open)
                        .then(|| (state.origin.clone(), state.binary_type))
                })?;
                let payload = match info.1 {
                    WebSocketBinaryType::Blob => {
                        let blob_data = BlobData::from_shared(
                            Arc::from(data.into_boxed_slice()),
                            String::new(),
                        );
                        let blob = cx.create_blob(blob_data);
                        WebSocketMessageData::Blob(Persistent::new(cx.gc, blob))
                    }
                    WebSocketBinaryType::ArrayBuffer => WebSocketMessageData::ArrayBuffer(data),
                };
                Some((info.0, payload))
            });
            if let (Some((origin, payload)), Some(global)) = (prepared, global) {
                dispatch_message(host, target, &target_root, &global, origin, payload);
            }
        }
        WebSocketEvent::Closing { .. } => {
            host.mutate(|cx| {
                let ws = target.get(cx.gc);
                cx.with_websocket_state(ws, |state| {
                    if matches!(
                        state.ready_state,
                        WebSocketReadyState::Connecting | WebSocketReadyState::Open
                    ) {
                        state.ready_state = WebSocketReadyState::Closing;
                    }
                });
            });
        }
        WebSocketEvent::Closed {
            failed,
            was_clean,
            code,
            reason,
        } => {
            let events = host.mutate(|cx| {
                let ws = target.get(cx.gc);
                let transitioned = cx.with_websocket_state(ws, |state| {
                    if state.ready_state == WebSocketReadyState::Closed {
                        return false;
                    }
                    state.ready_state = WebSocketReadyState::Closed;
                    true
                });
                if !transitioned {
                    return None;
                }
                let context = cx.websocket_context(ws);
                let error_event = failed.then(|| {
                    let event = cx.create_event(
                        names::event::ERROR,
                        EventFlags {
                            trusted: true,
                            ..EventFlags::default()
                        },
                        context,
                    );
                    Persistent::new(cx.gc, event)
                });
                let close_event = cx.create_event(
                    names::event::CLOSE,
                    EventFlags {
                        trusted: true,
                        ..EventFlags::default()
                    },
                    context,
                );
                cx.set_close_event_data(
                    close_event,
                    CloseEventFields {
                        was_clean,
                        code,
                        reason,
                    },
                );
                Some((error_event, Persistent::new(cx.gc, close_event)))
            });
            if let Some((error_event, close_event)) = events {
                if let Some(error_event) = error_event {
                    dispatch(host, &target_root, &error_event);
                }
                dispatch(host, &target_root, &close_event);
                host.mutate(|cx| cx.websocket_unregister_active(target.get(cx.gc)));
            }
        }
    }
}

fn dispatch_message<H: ScriptHost>(
    host: &mut H,
    target: &Persistent<EventTargetImpl>,
    target_root: &TargetRoot,
    global: &GlobalRoot,
    origin: String,
    payload: WebSocketMessageData,
) {
    let value = host.websocket_message_value(global, payload);
    let event = host.mutate_storing(|cx, store| {
        let context = cx.websocket_context(target.get(cx.gc));
        let event = cx.create_message_event(
            names::event::MESSAGE,
            EventFlags {
                trusted: true,
                ..EventFlags::default()
            },
            context,
            MessageEventInit {
                origin: DomString::from(origin),
                last_event_id: DomString::new(""),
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
    dispatch(host, target_root, &event);
}

#[cfg(test)]
mod tests {
    use dom::{Dom, WebSocketCommand, WebSocketEvent};
    use elise::Persistent;

    use super::run_task;
    use crate::typed::ScriptHost;
    use crate::{ApiCx, FrameEngine, FrameId, Frames, RealmOrigin, WindowRoot};

    struct NoFrames;

    impl FrameEngine for NoFrames {
        type Frame = ();
        type Root = ();
        const OPENS_WINDOWS: bool = false;
    }

    struct TestHost {
        dom: Dom,
    }

    impl ScriptHost for TestHost {
        type Engine = NoFrames;
        type Value = ();
        type Callback = ();
        type Lifecycle = ();

        fn with_frames<R>(&mut self, _: impl FnOnce(&mut Frames<NoFrames>, &mut Dom) -> R) -> R {
            unreachable!()
        }

        fn script_stack(&mut self) -> Option<std::rc::Rc<str>> {
            None
        }

        fn new_root_realms(&mut self) -> Option<()> {
            None
        }

        fn create_window_realm(
            &mut self,
            _: bool,
            _: bool,
            _: Option<&WindowRoot>,
            _: RealmOrigin,
        ) -> ((), dom::NodeRoot) {
            unreachable!()
        }

        fn realm_made(
            &mut self,
            _: &(),
            _: FrameId,
            _: bool,
            _: crate::DevToolsFrameToken,
            _: &dom::NodeRoot,
        ) {
        }

        fn read<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
            self.dom.read(|cx| f(&ApiCx::new(cx)))
        }

        fn mutate<R>(&mut self, f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>) -> R) -> R {
            self.dom.mutate(|cx| f(&ApiCx::new(cx)))
        }

        fn mutate_storing<R>(
            &mut self,
            f: impl for<'gc> FnOnce(&ApiCx<'_, 'gc>, &mut dyn FnMut(&elise::JsEdge, ())) -> R,
        ) -> R {
            self.dom.mutate(|cx| f(&ApiCx::new(cx), &mut |_, ()| {}))
        }

        fn call_listener(&mut self, _: &Persistent<dom::Event>, _: usize) {}

        fn call_timer(&mut self, _: &dom::GlobalRoot, _: &Persistent<dom::Timer>) {}

        fn call_mutation_callback(
            &mut self,
            _: &Persistent<dom::MutationObserver>,
            _: &[Persistent<dom::MutationRecord>],
        ) {
        }

        fn match_validity_pattern(
            &mut self,
            _: &dom::NodeRoot,
            _: &dom::PendingPattern,
        ) -> dom::PatternOutcome {
            unreachable!()
        }
    }

    #[test]
    fn run_task_always_emits_message_delivered_including_zero_byte_messages() {
        let mut host = TestHost { dom: Dom::new() };
        let (target, socket_id) = host.dom.mutate(|cx| {
            let doc = cx.create_document(true);
            let window = cx.create_window(doc);
            let context = cx.window_context(window);
            let (ws, id) = cx.create_websocket(
                context,
                "wss://example.test/".to_owned(),
                "https://example.test".to_owned(),
            );
            cx.queue_websocket_event(
                id,
                WebSocketEvent::Opened {
                    protocol: String::new(),
                    extensions: String::new(),
                },
            );
            cx.queue_websocket_event(
                id,
                WebSocketEvent::TextMessage {
                    data: "hi".to_owned(),
                    byte_len: 2,
                },
            );
            cx.queue_websocket_event(
                id,
                WebSocketEvent::TextMessage {
                    data: String::new(),
                    byte_len: 0,
                },
            );
            cx.queue_websocket_event(
                id,
                WebSocketEvent::BinaryMessage {
                    data: Vec::new(),
                    byte_len: 0,
                },
            );
            (Persistent::new(cx.gc, ws), id)
        });

        for _ in 0..4 {
            run_task(&mut host, &target);
        }

        assert_eq!(
            host.dom.take_websocket_commands(),
            vec![
                WebSocketCommand::MessageDelivered {
                    socket_id,
                    bytes: 2,
                },
                WebSocketCommand::MessageDelivered {
                    socket_id,
                    bytes: 0,
                },
                WebSocketCommand::MessageDelivered {
                    socket_id,
                    bytes: 0,
                },
            ]
        );
    }
}
