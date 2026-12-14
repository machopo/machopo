//! Per-renderer browser-side WebSocket manager (Chromium's
//! `services/network/websocket.cc` / `WebSocketConnectorImpl` enforcement layer).
//!
//! Owned per renderer process via [`WebSockets`] so the renderer's IO thread
//! validates every [`WebSocketHostRequest`] against authoritative loader state
//! while UI-thread `SharedWorker` shutdown can also abort worker sockets
//! immediately without an IPC round-trip.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, PoisonError};

use net::{NetworkContext, WebSocketEvents, WebSocketHandle, WebSocketOpenParams};
use protocol::WorkerToken;
use protocol::renderer::RendererMsg;
use protocol::request::Responder;
use protocol::websocket::{
    MAX_WEBSOCKET_MESSAGE_BYTES, MAX_WEBSOCKETS_PER_RENDERER, WEBSOCKET_CHUNK_BYTES,
    WebSocketClientEvent, WebSocketHostRequest, WebSocketMessageKind, is_valid_client_close,
    is_valid_subprotocol_list,
};
use renderer::RendererSender;
use url::{Origin, Url};

use crate::BadMessageReason;

/// Bounded history of socket IDs recently closed or aborted on the browser
/// side so legitimate in-flight messages that crossed `Closed` on the wire are
/// dropped rather than falsely flagging a [`BadMessageReason`].
const RECENTLY_CLOSED_LIMIT: usize = 1024;

/// Cheaply cloned per-renderer handle wrapping [`WebSocketHost`].
#[derive(Clone, Default)]
pub(crate) struct WebSockets(Arc<Mutex<WebSocketHost>>);

impl WebSockets {
    /// Immediately aborts every live socket belonging to `worker`.
    pub(crate) fn abort_worker(&self, worker: WorkerToken) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .abort_worker(worker);
    }

    /// Immediately aborts every live socket owned by the renderer (called when
    /// the IO thread disconnects).
    pub(crate) fn abort_all(&self) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .abort_all();
    }

    /// Opens a WebSocket after the caller has authorized `(loader, worker)`
    /// against [`super::render_process_host::Loaders`].
    #[expect(
        clippy::too_many_arguments,
        reason = "keeps authoritative origin, top_frame_origin, and trusted params explicit"
    )]
    pub(crate) fn open(
        &self,
        network: &NetworkContext,
        answer: Responder<RendererSender>,
        worker: Option<WorkerToken>,
        raw_url: &str,
        protocols: Vec<String>,
        origin: Origin,
        top_frame_origin: Option<Origin>,
        trusted: protocol::network::TrustedParams,
    ) -> Result<(), BadMessageReason> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).open(
            network,
            answer,
            worker,
            raw_url,
            protocols,
            origin,
            top_frame_origin,
            trusted,
        )
    }

    /// Handles a post-open [`WebSocketHostRequest`] (`SendChunk`, `Close`,
    /// `AddReceiveQuota`, or `Abort`).
    pub(crate) fn handle_existing(
        &self,
        request: WebSocketHostRequest,
    ) -> Result<(), BadMessageReason> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .handle_existing(request)
    }

    #[cfg(test)]
    pub(crate) fn active_count(&self) -> usize {
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        guard.reap_terminated();
        guard.active.len()
    }

    #[cfg(test)]
    pub(crate) fn insert_pending_for_test(
        &self,
        socket_id: u64,
        worker: Option<WorkerToken>,
        handle: WebSocketHandle,
    ) {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .insert(
                socket_id,
                ActiveSocket {
                    worker,
                    handle,
                    outbound: None,
                    client_closed: false,
                },
            );
    }
}

struct ActiveSocket {
    worker: Option<WorkerToken>,
    handle: WebSocketHandle,
    outbound: Option<OutboundMessage>,
    client_closed: bool,
}

impl Drop for ActiveSocket {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

struct OutboundMessage {
    kind: WebSocketMessageKind,
    total_bytes: usize,
    utf8_tail: [u8; 3],
    utf8_tail_len: u8,
}

impl OutboundMessage {
    const fn new(kind: WebSocketMessageKind, initial_bytes: usize) -> Self {
        Self {
            kind,
            total_bytes: initial_bytes,
            utf8_tail: [0u8; 3],
            utf8_tail_len: 0,
        }
    }

    /// Incrementally validates UTF-8 across arbitrarily split IPC chunks,
    /// retaining at most three trailing bytes of an incomplete scalar value
    /// until the next chunk and rejecting any dangling bytes when `fin` is set.
    fn push_utf8(&mut self, mut input: &[u8], fin: bool) -> bool {
        if self.utf8_tail_len > 0 {
            let tail_len = usize::from(self.utf8_tail_len);
            let take = input.len().min(4_usize.saturating_sub(tail_len));
            let mut scratch = [0u8; 4];
            let combined_len = tail_len.saturating_add(take);
            let (Some(dst_head), Some(src_head)) =
                (scratch.get_mut(..tail_len), self.utf8_tail.get(..tail_len))
            else {
                return false;
            };
            dst_head.copy_from_slice(src_head);
            let (Some(dst_tail), Some(src_tail)) =
                (scratch.get_mut(tail_len..combined_len), input.get(..take))
            else {
                return false;
            };
            dst_tail.copy_from_slice(src_tail);
            let Some(combined) = scratch.get(..combined_len) else {
                return false;
            };
            match std::str::from_utf8(combined) {
                Ok(_) => {
                    self.utf8_tail_len = 0;
                    input = input.get(take..).unwrap_or(&[]);
                }
                Err(err) if err.valid_up_to() > 0 => {
                    let consumed_from_input = err.valid_up_to().saturating_sub(tail_len);
                    self.utf8_tail_len = 0;
                    input = input.get(consumed_from_input..).unwrap_or(&[]);
                }
                Err(err) if err.error_len().is_none() => {
                    if fin || combined_len > 3 {
                        return false;
                    }
                    if let Some(dst) = self.utf8_tail.get_mut(..combined_len) {
                        dst.copy_from_slice(combined);
                    } else {
                        return false;
                    }
                    self.utf8_tail_len = u8::try_from(combined_len).unwrap_or(4);
                    return true;
                }
                Err(_) => return false,
            }
        }
        match std::str::from_utf8(input) {
            Ok(_) => true,
            Err(err) if err.error_len().is_none() => {
                if fin {
                    return false;
                }
                let rest = input.get(err.valid_up_to()..).unwrap_or(&[]);
                let Ok(rest_len) = u8::try_from(rest.len()) else {
                    return false;
                };
                let Some(dst) = self.utf8_tail.get_mut(..rest.len()) else {
                    return false;
                };
                dst.copy_from_slice(rest);
                self.utf8_tail_len = rest_len;
                true
            }
            Err(_) => false,
        }
    }
}

#[derive(Default)]
struct RecentlyClosed {
    set: HashSet<u64>,
    order: VecDeque<u64>,
}

impl RecentlyClosed {
    fn insert(&mut self, socket_id: u64) {
        if !self.set.insert(socket_id) {
            return;
        }
        self.order.push_back(socket_id);
        while self.order.len() > RECENTLY_CLOSED_LIMIT {
            if let Some(oldest) = self.order.pop_front() {
                self.set.remove(&oldest);
            }
        }
    }

    fn contains(&self, socket_id: u64) -> bool {
        self.set.contains(&socket_id)
    }

    fn remove(&mut self, socket_id: u64) {
        self.set.remove(&socket_id);
    }
}

#[derive(Default)]
struct WebSocketHost {
    active: HashMap<u64, ActiveSocket>,
    recently_closed: RecentlyClosed,
}

impl WebSocketHost {
    fn reap_terminated(&mut self) {
        let mut finished = Vec::new();
        for (&socket_id, entry) in &self.active {
            if entry.handle.is_terminated() {
                finished.push(socket_id);
            }
        }
        for socket_id in finished {
            self.active.remove(&socket_id);
            self.recently_closed.insert(socket_id);
        }
    }

    fn abort_worker(&mut self, worker: WorkerToken) {
        let mut doomed = Vec::new();
        for (&socket_id, entry) in &self.active {
            if entry.worker == Some(worker) {
                doomed.push(socket_id);
            }
        }
        for socket_id in doomed {
            if let Some(entry) = self.active.remove(&socket_id) {
                entry.handle.abort();
                self.recently_closed.insert(socket_id);
            }
        }
    }

    fn abort_all(&mut self) {
        for (socket_id, entry) in self.active.drain() {
            entry.handle.abort();
            self.recently_closed.insert(socket_id);
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "keeps authoritative origin, top_frame_origin, and trusted params explicit"
    )]
    fn open(
        &mut self,
        network: &NetworkContext,
        answer: Responder<RendererSender>,
        worker: Option<WorkerToken>,
        raw_url: &str,
        protocols: Vec<String>,
        origin: Origin,
        top_frame_origin: Option<Origin>,
        trusted: protocol::network::TrustedParams,
    ) -> Result<(), BadMessageReason> {
        self.reap_terminated();
        let socket_id = answer.id();
        let Ok(url) = Url::parse(raw_url) else {
            return Err(BadMessageReason::InvalidWebSocketRequest);
        };
        if !matches!(url.scheme(), "ws" | "wss")
            || url.fragment().is_some()
            || !is_valid_subprotocol_list(&protocols)
            || self.active.contains_key(&socket_id)
        {
            return Err(BadMessageReason::InvalidWebSocketRequest);
        }
        if self.active.len() >= MAX_WEBSOCKETS_PER_RENDERER {
            self.recently_closed.insert(socket_id);
            answer_failed(answer, worker);
            return Ok(());
        }
        self.recently_closed.remove(socket_id);
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id,
                url,
                protocols,
                origin,
                top_frame_origin,
                trusted,
            },
            Box::new(ToRenderer {
                answer: Some(answer),
                worker,
            }),
        );
        self.active.insert(
            socket_id,
            ActiveSocket {
                worker,
                handle,
                outbound: None,
                client_closed: false,
            },
        );
        Ok(())
    }

    fn handle_existing(&mut self, request: WebSocketHostRequest) -> Result<(), BadMessageReason> {
        self.reap_terminated();
        match request {
            WebSocketHostRequest::Open { .. } => Err(BadMessageReason::InvalidWebSocketRequest),
            WebSocketHostRequest::SendChunk {
                socket_id,
                kind,
                fin,
                data,
            } => {
                let Some(entry) = self.active.get_mut(&socket_id) else {
                    return if self.recently_closed.contains(socket_id) {
                        Ok(())
                    } else {
                        Err(BadMessageReason::InvalidWebSocketRequest)
                    };
                };
                if entry.client_closed
                    || !entry.handle.is_opened()
                    || data.len() > WEBSOCKET_CHUNK_BYTES
                {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                let first = match entry.outbound.as_mut() {
                    Some(current) => {
                        if current.kind != kind {
                            return Err(BadMessageReason::InvalidWebSocketRequest);
                        }
                        let Some(next_total) = current
                            .total_bytes
                            .checked_add(data.len())
                            .filter(|&n| n <= MAX_WEBSOCKET_MESSAGE_BYTES)
                        else {
                            return Err(BadMessageReason::InvalidWebSocketRequest);
                        };
                        current.total_bytes = next_total;
                        false
                    }
                    None => {
                        if data.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
                            return Err(BadMessageReason::InvalidWebSocketRequest);
                        }
                        entry.outbound = Some(OutboundMessage::new(kind, data.len()));
                        true
                    }
                };
                if kind == WebSocketMessageKind::Text
                    && let Some(current) = entry.outbound.as_mut()
                    && !current.push_utf8(data.as_bytes(), fin)
                {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                if !entry
                    .handle
                    .try_send_chunk(kind, first, fin, data.into_bytes())
                {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                if fin {
                    entry.outbound = None;
                }
                Ok(())
            }
            WebSocketHostRequest::Close {
                socket_id,
                code,
                reason,
            } => {
                if !is_valid_client_close(code, &reason) {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                let Some(entry) = self.active.get_mut(&socket_id) else {
                    return if self.recently_closed.contains(socket_id) {
                        Ok(())
                    } else {
                        Err(BadMessageReason::InvalidWebSocketRequest)
                    };
                };
                if entry.client_closed || entry.outbound.is_some() {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                entry.client_closed = true;
                entry.handle.close(code, reason);
                Ok(())
            }
            WebSocketHostRequest::AddReceiveQuota { socket_id, bytes } => {
                let Some(entry) = self.active.get(&socket_id) else {
                    return if self.recently_closed.contains(socket_id) {
                        Ok(())
                    } else {
                        Err(BadMessageReason::InvalidWebSocketRequest)
                    };
                };
                if !entry.handle.try_add_receive_quota(bytes) {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                Ok(())
            }
            WebSocketHostRequest::Abort { socket_id } => {
                if let Some(entry) = self.active.remove(&socket_id) {
                    entry.handle.abort();
                    self.recently_closed.insert(socket_id);
                    Ok(())
                } else if self.recently_closed.contains(socket_id) {
                    Ok(())
                } else {
                    Err(BadMessageReason::InvalidWebSocketRequest)
                }
            }
        }
    }
}

/// Answers the `Open` `answer` is of with a failed connection (1006): the
/// page sees `error`, then `close`.
pub(crate) fn answer_failed(answer: Responder<RendererSender>, worker: Option<WorkerToken>) {
    answer.respond(|socket_id| RendererMsg::WebSocket {
        worker,
        event: WebSocketClientEvent::Closed {
            socket_id,
            failed: true,
            was_clean: false,
            code: 1006,
            reason: String::new(),
        },
    });
}

/// What tells the renderer of one socket's events, as the network service
/// has them: the parts of the answer to its `Open`, `Closed` the answer.
/// One the channel refuses fails the socket, and the renderer aborts it
/// then; one aborted (by the renderer, or as its worker or the renderer
/// went) tells no one, as no one waits.
struct ToRenderer {
    answer: Option<Responder<RendererSender>>,
    worker: Option<WorkerToken>,
}

impl WebSocketEvents for ToRenderer {
    fn event(&mut self, event: WebSocketClientEvent) {
        // None after a part the channel didn't take: the rest goes nowhere.
        let Some(answer) = self.answer.take() else {
            return;
        };
        let last = matches!(event, WebSocketClientEvent::Closed { .. });
        let worker = self.worker;
        let msg = move |_| RendererMsg::WebSocket { worker, event };
        if last {
            answer.respond(msg);
        } else {
            self.answer = answer.send_part(msg).ok();
        }
    }

    fn aborted(&mut self) {
        if let Some(answer) = self.answer.take() {
            answer.forget();
        }
    }
}

#[cfg(test)]
mod tests {
    use protocol::request::{RequestFailure, RequestRoute};

    use super::*;

    fn socket_answer(to_renderer: &RendererSender, socket_id: u64) -> ToRenderer {
        ToRenderer {
            answer: Some(Responder::new(
                to_renderer.clone(),
                socket_id,
                RequestRoute::default(),
            )),
            worker: None,
        }
    }

    fn opened(socket_id: u64) -> WebSocketClientEvent {
        WebSocketClientEvent::Opened {
            socket_id,
            protocol: String::new(),
            extensions: String::new(),
        }
    }

    /// A socket's events go to the renderer as the parts of the answer to
    /// its `Open`, `Closed` the answer: nothing follows it, not even a
    /// failure as the connection lets go of its sink. One aborted tells the
    /// renderer nothing; one let go of before its `Closed` (the network
    /// service went) tells it the socket failed.
    #[test]
    fn a_sockets_events_answer_its_open() {
        let (to_renderer, _, renderer) = renderer::channel();
        let mut answered = socket_answer(&to_renderer, 1);
        answered.event(opened(1));
        answered.event(WebSocketClientEvent::Closed {
            socket_id: 1,
            failed: false,
            was_clean: true,
            code: 1000,
            reason: String::new(),
        });
        answered.event(opened(1));
        drop(answered);
        let sent = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                sent.as_slice(),
                [
                    (
                        None,
                        RendererMsg::WebSocket {
                            worker: None,
                            event: WebSocketClientEvent::Opened { socket_id: 1, .. },
                        }
                    ),
                    (
                        None,
                        RendererMsg::WebSocket {
                            worker: None,
                            event: WebSocketClientEvent::Closed { socket_id: 1, .. },
                        }
                    ),
                ]
            ),
            "{sent:?}"
        );

        let mut aborted = socket_answer(&to_renderer, 2);
        aborted.event(opened(2));
        aborted.aborted();
        drop(aborted);
        let sent = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                sent.as_slice(),
                [(
                    None,
                    RendererMsg::WebSocket {
                        event: WebSocketClientEvent::Opened { socket_id: 2, .. },
                        ..
                    }
                )]
            ),
            "{sent:?}"
        );

        let mut dropped = socket_answer(&to_renderer, 3);
        dropped.event(opened(3));
        drop(dropped);
        let sent = renderer.drain_browser_messages_for_testing();
        assert!(
            matches!(
                sent.as_slice(),
                [
                    (_, RendererMsg::WebSocket { .. }),
                    (
                        None,
                        RendererMsg::RequestFailed {
                            id: 3,
                            worker: None,
                            reason: RequestFailure::Dropped,
                        }
                    ),
                ]
            ),
            "{sent:?}"
        );
    }

    #[test]
    fn outbound_utf8_validator_handles_multibyte_splits_and_rejects_invalid_sequences() {
        // 3-byte euro sign (E2 82 AC) split 1 + 1 + 1 bytes.
        let mut msg = OutboundMessage::new(WebSocketMessageKind::Text, 3);
        assert!(msg.push_utf8(&[0xE2], false));
        assert!(msg.push_utf8(&[0x82], false));
        assert!(msg.push_utf8(&[0xAC], true));

        // Two consecutive 3-byte euro signs spanning a single chunk boundary.
        let mut two = OutboundMessage::new(WebSocketMessageKind::Text, 6);
        assert!(two.push_utf8(&[0xE2], false));
        assert!(two.push_utf8(&[0x82, 0xAC, 0xE2], false));
        assert!(two.push_utf8(&[0x82, 0xAC], true));

        // 4-byte emoji (F0 9F 9A 80) split 2 + 2 bytes.
        let mut emoji = OutboundMessage::new(WebSocketMessageKind::Text, 4);
        assert!(emoji.push_utf8(&[0xF0, 0x9F], false));
        assert!(emoji.push_utf8(&[0x9A, 0x80], true));

        // Dangling incomplete multibyte sequence rejected on fin = true (both
        // carried from a prior chunk and ending a single final chunk).
        let mut dangling = OutboundMessage::new(WebSocketMessageKind::Text, 2);
        assert!(dangling.push_utf8(&[0xE2, 0x82], false));
        assert!(!dangling.push_utf8(&[], true));

        let mut single_dangling = OutboundMessage::new(WebSocketMessageKind::Text, 4);
        assert!(!single_dangling.push_utf8(b"ok\xE2\x82", true));

        // Invalid continuation byte across chunk boundary rejected immediately.
        let mut invalid = OutboundMessage::new(WebSocketMessageKind::Text, 2);
        assert!(invalid.push_utf8(&[0xE2], false));
        assert!(!invalid.push_utf8(&[0xFF], false));

        // Overlong encoding rejected cleanly inside a single chunk.
        let mut overlong = OutboundMessage::new(WebSocketMessageKind::Text, 2);
        assert!(!overlong.push_utf8(&[0xC0, 0xAF], true));
    }
}
