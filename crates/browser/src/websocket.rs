//! Per-renderer browser-side WebSocket manager (Chromium's
//! `services/network/websocket.cc` / `WebSocketConnectorImpl` enforcement layer).
//!
//! Owned per renderer process via [`WebSockets`] so the renderer's IO thread
//! validates every [`WebSocketHostRequest`] against authoritative loader state
//! while UI-thread `SharedWorker` shutdown can also abort worker sockets
//! immediately without an IPC round-trip.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use net::{NetworkContext, WebSocketEvents, WebSocketHandle, WebSocketOpenParams};
use protocol::WorkerToken;
use protocol::renderer::RendererMsg;
use protocol::request::Responder;
use protocol::retirement::{MAX_RETIRED_ENTRIES, RetiredOverflow, RetiredSet};
use protocol::websocket::{
    BoundedWebSocketCloseReason, BoundedWebSocketProtocols, MAX_WEBSOCKET_MESSAGE_BYTES,
    MAX_WEBSOCKETS_PER_RENDERER, WEBSOCKET_CHUNK_BYTES, WebSocketClientEvent, WebSocketHostRequest,
    WebSocketMessageKind, is_valid_client_close, is_valid_subprotocol_list,
};
use renderer::RendererSender;
use url::{Origin, Url};

use crate::BadMessageReason;

/// Cheaply cloned per-renderer handle wrapping [`WebSocketHost`].
#[derive(Clone, Default)]
pub(crate) struct WebSockets(Arc<Mutex<WebSocketHost>>);

impl WebSockets {
    /// Immediately aborts every live socket belonging to `worker` and retires
    /// their IDs under `Some(worker)` until the worker thread sends
    /// [`WebSocketHostRequest::WorkerDone`].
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

    /// Retires `answer.id()` under `worker` and answers its `Open` with a
    /// failed `Closed` (1006) carrying the retirement barrier epoch (used when
    /// a worker terminates while its `Open` races over IPC).
    pub(crate) fn retire_and_answer_failed(
        &self,
        answer: Responder<RendererSender>,
        worker: Option<WorkerToken>,
    ) -> Result<(), BadMessageReason> {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retire_and_answer_failed(answer, worker)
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
        protocols: BoundedWebSocketProtocols,
        origin: Origin,
        top_frame_origin: Option<Origin>,
        prohibits_mixed_security_contexts: bool,
        trusted: protocol::network::TrustedParams,
    ) -> Result<(), BadMessageReason> {
        let Ok(protocols) = protocols.decode() else {
            return Err(BadMessageReason::InvalidWebSocketRequest);
        };
        let socket_id = answer.id();
        let url = {
            let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
            if guard.retired_overflowed {
                answer.forget();
                return Err(BadMessageReason::InvalidWebSocketRequest);
            }
            let Ok(url) = Url::parse(raw_url) else {
                return Err(BadMessageReason::InvalidWebSocketRequest);
            };
            if !matches!(url.scheme(), "ws" | "wss")
                || url.fragment().is_some()
                || !is_valid_subprotocol_list(&protocols)
                || guard.active.contains_key(&socket_id)
            {
                return Err(BadMessageReason::InvalidWebSocketRequest);
            }
            if guard.active.len() >= MAX_WEBSOCKETS_PER_RENDERER {
                return guard.retire_and_answer_failed(answer, worker);
            }
            guard.remove_retired(socket_id);
            guard
                .active
                .insert(socket_id, LiveSocket::Opening { worker });
            url
        };
        // Connect outside the mutex: if `NetworkContext` has already shut down,
        // `connect_websocket` invokes `ToRenderer::event(Closed)` synchronously
        // on this thread, which re-acquires the mutex to retire `socket_id`.
        let handle = network.connect_websocket(
            WebSocketOpenParams {
                socket_id,
                url,
                protocols,
                origin,
                top_frame_origin,
                prohibits_mixed_security_contexts,
                trusted,
            },
            Box::new(ToRenderer {
                answer: Some(answer),
                worker,
                host: Some(self.clone()),
            }),
        );
        let mut guard = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        match guard.active.get_mut(&socket_id) {
            Some(slot @ LiveSocket::Opening { .. }) => {
                *slot = LiveSocket::Open(ActiveSocket {
                    worker,
                    handle,
                    outbound: None,
                    client_closed: false,
                });
            }
            _ => {
                // Already closed synchronously/asynchronously or aborted by
                // worker shutdown while connecting.
                handle.abort();
            }
        }
        Ok(())
    }

    /// Handles a post-open [`WebSocketHostRequest`] (`SendChunk`, `Close`,
    /// `Abort`, `AckEpoch`, or `WorkerDone`).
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
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active
            .len()
    }

    #[cfg(test)]
    pub(crate) fn retired_count(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .retired_lookup
            .len()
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
                LiveSocket::Open(ActiveSocket {
                    worker,
                    handle,
                    outbound: None,
                    client_closed: false,
                }),
            );
    }
}

enum LiveSocket {
    Opening { worker: Option<WorkerToken> },
    Open(ActiveSocket),
}

impl LiveSocket {
    const fn worker(&self) -> Option<WorkerToken> {
        match self {
            Self::Opening { worker } => *worker,
            Self::Open(entry) => entry.worker,
        }
    }

    fn abort(self) {
        if let Self::Open(entry) = self {
            entry.handle.abort();
        }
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
struct WebSocketHost {
    active: HashMap<u64, LiveSocket>,
    /// Per-thread (`None` = renderer main thread, `Some(w)` = worker thread)
    /// retired socket IDs awaiting an explicit `AckEpoch` or `WorkerDone`
    /// barrier. Separating scopes prevents a fast thread from reclaiming IDs
    /// still live on a slower thread.
    retired: HashMap<Option<WorkerToken>, RetiredSet<u64>>,
    /// O(1) secondary lookup mapping each currently retired `socket_id` to its
    /// owning thread scope; `retired_lookup.len()` also enforces the global
    /// per-renderer [`MAX_RETIRED_ENTRIES`] cap across all workers.
    retired_lookup: HashMap<u64, Option<WorkerToken>>,
    /// Sticky overflow flag when a retirement exceeded [`MAX_RETIRED_ENTRIES`]
    /// on a network or worker-teardown callback; surfaced as
    /// [`BadMessageReason::InvalidWebSocketRequest`] on the next renderer
    /// request.
    retired_overflowed: bool,
}

impl WebSocketHost {
    fn try_retire(
        &mut self,
        worker: Option<WorkerToken>,
        socket_id: u64,
    ) -> Result<u64, RetiredOverflow> {
        if self.retired_overflowed {
            return Err(RetiredOverflow {
                len: self.retired_lookup.len(),
                capacity: MAX_RETIRED_ENTRIES,
            });
        }
        let is_new_global = !self.retired_lookup.contains_key(&socket_id);
        if is_new_global && self.retired_lookup.len() >= MAX_RETIRED_ENTRIES {
            self.retired_overflowed = true;
            return Err(RetiredOverflow {
                len: self.retired_lookup.len(),
                capacity: MAX_RETIRED_ENTRIES,
            });
        }
        if !self.retired.contains_key(&worker) && self.retired.len() >= MAX_RETIRED_ENTRIES {
            self.retired_overflowed = true;
            return Err(RetiredOverflow {
                len: self.retired.len(),
                capacity: MAX_RETIRED_ENTRIES,
            });
        }
        if let Some(&old_owner) = self.retired_lookup.get(&socket_id)
            && old_owner != worker
            && let Some(old_set) = self.retired.get_mut(&old_owner)
        {
            old_set.remove(&socket_id);
        }
        let epoch = match self
            .retired
            .entry(worker)
            .or_default()
            .try_retire(socket_id)
        {
            Ok(epoch) => epoch,
            Err(overflow) => {
                self.retired_overflowed = true;
                return Err(overflow);
            }
        };
        self.retired_lookup.insert(socket_id, worker);
        Ok(epoch)
    }

    fn is_retired(&self, socket_id: u64) -> bool {
        self.retired_lookup.contains_key(&socket_id)
    }

    fn remove_retired(&mut self, socket_id: u64) {
        if let Some(owner) = self.retired_lookup.remove(&socket_id)
            && let Some(set) = self.retired.get_mut(&owner)
        {
            set.remove(&socket_id);
        }
    }

    fn ack_epoch(
        &mut self,
        worker: Option<WorkerToken>,
        epoch: u64,
    ) -> Result<(), BadMessageReason> {
        if self.retired_overflowed {
            return Err(BadMessageReason::InvalidWebSocketRequest);
        }
        let Some(set) = self.retired.get_mut(&worker) else {
            return if epoch == 0 {
                Ok(())
            } else {
                Err(BadMessageReason::InvalidWebSocketRequest)
            };
        };
        let Ok(reclaimed) = set.ack_reclaimed(epoch) else {
            return Err(BadMessageReason::InvalidWebSocketRequest);
        };
        for key in reclaimed {
            if self.retired_lookup.get(&key) == Some(&worker) {
                self.retired_lookup.remove(&key);
            }
        }
        Ok(())
    }

    fn finish_worker(&mut self, worker: WorkerToken) -> Result<(), BadMessageReason> {
        if self.retired_overflowed {
            return Err(BadMessageReason::InvalidWebSocketRequest);
        }
        let mut doomed = Vec::new();
        for (&socket_id, entry) in &self.active {
            if entry.worker() == Some(worker) {
                doomed.push(socket_id);
            }
        }
        for socket_id in doomed {
            if let Some(entry) = self.active.remove(&socket_id) {
                entry.abort();
            }
        }
        if let Some(set) = self.retired.remove(&Some(worker)) {
            for key in set.keys() {
                if self.retired_lookup.get(key) == Some(&Some(worker)) {
                    self.retired_lookup.remove(key);
                }
            }
        }
        Ok(())
    }

    fn abort_worker(&mut self, worker: WorkerToken) {
        let mut doomed = Vec::new();
        for (&socket_id, entry) in &self.active {
            if entry.worker() == Some(worker) {
                doomed.push(socket_id);
            }
        }
        for socket_id in doomed {
            if let Some(entry) = self.active.remove(&socket_id) {
                entry.abort();
                // Overflow sets the sticky `retired_overflowed` flag and is
                // reported on the renderer's next WebSocket request.
                if self.try_retire(Some(worker), socket_id).is_err() {
                    break;
                }
            }
        }
    }

    fn abort_all(&mut self) {
        for (_, entry) in self.active.drain() {
            entry.abort();
        }
        self.retired.clear();
        self.retired_lookup.clear();
        self.retired_overflowed = false;
    }

    fn retire_and_answer_failed(
        &mut self,
        answer: Responder<RendererSender>,
        worker: Option<WorkerToken>,
    ) -> Result<(), BadMessageReason> {
        if self.retired_overflowed {
            answer.forget();
            return Err(BadMessageReason::InvalidWebSocketRequest);
        }
        let socket_id = answer.id();
        let Ok(retire_epoch) = self.try_retire(worker, socket_id) else {
            answer.forget();
            return Err(BadMessageReason::InvalidWebSocketRequest);
        };
        answer_failed_with_epoch(answer, worker, retire_epoch);
        Ok(())
    }

    fn handle_existing(&mut self, request: WebSocketHostRequest) -> Result<(), BadMessageReason> {
        if self.retired_overflowed {
            return Err(BadMessageReason::InvalidWebSocketRequest);
        }
        match request {
            WebSocketHostRequest::Open { .. } => Err(BadMessageReason::InvalidWebSocketRequest),
            WebSocketHostRequest::AckEpoch { worker, epoch } => self.ack_epoch(worker, epoch),
            WebSocketHostRequest::WorkerDone { worker } => self.finish_worker(worker),
            WebSocketHostRequest::SendChunk {
                socket_id,
                kind,
                fin,
                data,
            } => {
                let Some(LiveSocket::Open(entry)) = self.active.get_mut(&socket_id) else {
                    return if self.is_retired(socket_id) {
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
                if !is_valid_client_close(code, reason.as_str()) {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                let Some(LiveSocket::Open(entry)) = self.active.get_mut(&socket_id) else {
                    return if self.is_retired(socket_id) {
                        Ok(())
                    } else {
                        Err(BadMessageReason::InvalidWebSocketRequest)
                    };
                };
                if entry.client_closed || entry.outbound.is_some() {
                    return Err(BadMessageReason::InvalidWebSocketRequest);
                }
                entry.client_closed = true;
                entry.handle.close(code, reason.into_inner());
                Ok(())
            }
            WebSocketHostRequest::Abort { socket_id } => {
                if let Some(entry) = self.active.remove(&socket_id) {
                    // Renderer-initiated abort: the renderer already dropped
                    // `socket_id` before sending `Abort` on the FIFO channel,
                    // so no retirement entry is needed.
                    entry.abort();
                    Ok(())
                } else if self.is_retired(socket_id) {
                    Ok(())
                } else {
                    Err(BadMessageReason::InvalidWebSocketRequest)
                }
            }
        }
    }
}

/// Answers the `Open` `answer` is of with a failed connection (1006) carrying
/// `retire_epoch`: the page sees `error`, then `close`.
fn answer_failed_with_epoch(
    answer: Responder<RendererSender>,
    worker: Option<WorkerToken>,
    retire_epoch: u64,
) {
    answer.respond(|socket_id| RendererMsg::WebSocket {
        worker,
        event: WebSocketClientEvent::Closed {
            socket_id,
            failed: true,
            was_clean: false,
            code: 1006,
            reason: BoundedWebSocketCloseReason::default(),
            retire_epoch,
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
    host: Option<WebSockets>,
}

impl WebSocketEvents for ToRenderer {
    fn event(&mut self, event: WebSocketClientEvent) -> bool {
        // None after a part the channel didn't take: the rest goes nowhere.
        let Some(answer) = self.answer.take() else {
            return false;
        };
        let worker = self.worker;
        if let WebSocketClientEvent::Closed {
            socket_id,
            failed,
            was_clean,
            code,
            reason,
            ..
        } = event
        {
            if let Some(host) = &self.host {
                // Serialize retirement + channel enqueue under the host lock so
                // `Closed` events for the same renderer always arrive in
                // strictly monotonic `retire_epoch` order across network tasks.
                let mut guard = host.0.lock().unwrap_or_else(PoisonError::into_inner);
                let retire_epoch = if guard.active.remove(&socket_id).is_some() {
                    guard.try_retire(worker, socket_id).unwrap_or(0)
                } else {
                    0
                };
                answer.respond(move |_| RendererMsg::WebSocket {
                    worker,
                    event: WebSocketClientEvent::Closed {
                        socket_id,
                        failed,
                        was_clean,
                        code,
                        reason,
                        retire_epoch,
                    },
                });
            } else {
                answer.respond(move |_| RendererMsg::WebSocket {
                    worker,
                    event: WebSocketClientEvent::Closed {
                        socket_id,
                        failed,
                        was_clean,
                        code,
                        reason,
                        retire_epoch: 0,
                    },
                });
            }
            true
        } else {
            let socket_id = answer.id();
            let msg = move |_| RendererMsg::WebSocket { worker, event };
            match answer.send_part(msg) {
                Ok(still_open) => {
                    self.answer = Some(still_open);
                    true
                }
                Err(_) => {
                    // `Responder::send_part` already emitted `RequestFailed` on
                    // `Refused` (e.g. `RING_LIMIT` reached for `Opened`'s data
                    // pipe). Remove and retire `socket_id` now so racing client
                    // requests are absorbed cleanly, and signal `net` to shut
                    // down the underlying socket immediately.
                    if let Some(host) = &self.host {
                        let mut guard = host.0.lock().unwrap_or_else(PoisonError::into_inner);
                        if guard.active.remove(&socket_id).is_some() {
                            // `try_retire` records `retired_overflowed` on overflow so the
                            // next renderer IPC terminates cleanly.
                            match guard.try_retire(worker, socket_id) {
                                Ok(_) | Err(_) => {}
                            }
                        }
                    }
                    false
                }
            }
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
            host: None,
        }
    }

    fn opened(socket_id: u64) -> WebSocketClientEvent {
        let (_producer, data_pipe) = ipc::data_pipe::create(16);
        WebSocketClientEvent::Opened {
            socket_id,
            protocol: protocol::websocket::BoundedWebSocketProtocol::default(),
            extensions: protocol::websocket::BoundedWebSocketProtocol::default(),
            data_pipe,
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
        assert!(answered.event(opened(1)));
        assert!(answered.event(WebSocketClientEvent::Closed {
            socket_id: 1,
            failed: false,
            was_clean: true,
            code: 1000,
            reason: BoundedWebSocketCloseReason::default(),
            retire_epoch: 0,
        }));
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
        assert!(aborted.event(opened(2)));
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
        assert!(dropped.event(opened(3)));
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

    #[test]
    fn retired_set_survives_more_than_1500_closes_and_reclaims_on_ack() {
        let websockets = WebSockets::default();
        let (to_renderer, _, renderer) = renderer::channel();
        let mut last_epoch = 0u64;
        for id in 1..=1500u64 {
            let answer = Responder::new(to_renderer.clone(), id, RequestRoute::default());
            assert_eq!(websockets.retire_and_answer_failed(answer, None), Ok(()));
        }
        for (_, msg) in renderer.drain_browser_messages_for_testing() {
            if let RendererMsg::WebSocket {
                event: WebSocketClientEvent::Closed { retire_epoch, .. },
                ..
            } = msg
            {
                assert!(retire_epoch > last_epoch);
                last_epoch = retire_epoch;
            }
        }
        assert_eq!(last_epoch, 1500);
        assert_eq!(websockets.retired_count(), 1500);

        // Even the oldest socket (ID 1, past the old 1,024 FIFO window) is
        // still absorbed until acknowledged.
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::Close {
                socket_id: 1,
                code: Some(1000),
                reason: BoundedWebSocketCloseReason::new(),
            }),
            Ok(())
        );

        // Partial ack reclaims 1..=1000 while keeping 1001..=1500.
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch: 1000,
            }),
            Ok(())
        );
        assert_eq!(websockets.retired_count(), 500);
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::Close {
                socket_id: 1,
                code: Some(1000),
                reason: BoundedWebSocketCloseReason::new(),
            }),
            Err(BadMessageReason::InvalidWebSocketRequest)
        );
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::Close {
                socket_id: 1001,
                code: Some(1000),
                reason: BoundedWebSocketCloseReason::new(),
            }),
            Ok(())
        );

        // Full ack reclaims the rest; forged future epoch is rejected.
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch: last_epoch,
            }),
            Ok(())
        );
        assert_eq!(websockets.retired_count(), 0);
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch: last_epoch + 1,
            }),
            Err(BadMessageReason::InvalidWebSocketRequest)
        );
    }

    #[test]
    fn retired_overflow_terminates_instead_of_silently_evicting() {
        let websockets = WebSockets::default();
        let (to_renderer, _, _renderer) = renderer::channel();
        for id in 1..=(MAX_RETIRED_ENTRIES as u64) {
            let answer = Responder::new(to_renderer.clone(), id, RequestRoute::default());
            assert_eq!(websockets.retire_and_answer_failed(answer, None), Ok(()));
        }
        assert_eq!(websockets.retired_count(), MAX_RETIRED_ENTRIES);
        // Entry 1 must still be retained (no silent FIFO eviction).
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::Abort { socket_id: 1 }),
            Ok(())
        );
        // One more unacknowledged retirement overflows and rejects the renderer.
        let extra = Responder::new(
            to_renderer,
            (MAX_RETIRED_ENTRIES as u64) + 1,
            RequestRoute::default(),
        );
        assert_eq!(
            websockets.retire_and_answer_failed(extra, None),
            Err(BadMessageReason::InvalidWebSocketRequest)
        );
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::Abort { socket_id: 1 }),
            Err(BadMessageReason::InvalidWebSocketRequest)
        );
    }

    #[test]
    fn retired_overflow_enforces_global_cap_across_multiple_workers() {
        let websockets = WebSockets::default();
        let (to_renderer, _, _renderer) = renderer::channel();
        let half = (MAX_RETIRED_ENTRIES / 2) as u64;
        let worker_a = Some(WorkerToken::Dedicated(
            protocol::DedicatedWorkerToken::parse("0000000000000000000000000000000a").unwrap(),
        ));
        let worker_b = Some(WorkerToken::Dedicated(
            protocol::DedicatedWorkerToken::parse("0000000000000000000000000000000b").unwrap(),
        ));
        for id in 1..=half {
            let answer = Responder::new(to_renderer.clone(), id, RequestRoute::default());
            assert_eq!(websockets.retire_and_answer_failed(answer, None), Ok(()));
        }
        for id in (half + 1)..=(MAX_RETIRED_ENTRIES as u64) {
            let answer = Responder::new(to_renderer.clone(), id, RequestRoute::default());
            assert_eq!(
                websockets.retire_and_answer_failed(answer, worker_a),
                Ok(())
            );
        }
        assert_eq!(websockets.retired_count(), MAX_RETIRED_ENTRIES);
        // Each individual bucket is only half full, yet the next retirement on
        // a third scope must trip the per-renderer global cap.
        let extra = Responder::new(
            to_renderer,
            (MAX_RETIRED_ENTRIES as u64) + 1,
            RequestRoute::default(),
        );
        assert_eq!(
            websockets.retire_and_answer_failed(extra, worker_b),
            Err(BadMessageReason::InvalidWebSocketRequest)
        );
    }

    #[test]
    fn to_renderer_retires_socket_and_returns_false_when_send_part_fails() {
        let websockets = WebSockets::default();
        let (to_renderer, _, renderer) = renderer::channel();
        // Mark the renderer closed so `send_part` fails as when a channel refuses
        // or disconnects on `Opened` (e.g. `RING_LIMIT` reached).
        renderer.close_for_testing();
        {
            let mut guard = websockets.0.lock().unwrap_or_else(PoisonError::into_inner);
            guard
                .active
                .insert(42, LiveSocket::Opening { worker: None });
        }
        let mut sink = ToRenderer {
            answer: Some(Responder::new(to_renderer, 42, RequestRoute::default())),
            worker: None,
            host: Some(websockets.clone()),
        };
        assert!(!sink.event(opened(42)));
        assert_eq!(websockets.retired_count(), 1);
        // Racing Abort/Close after retirement is absorbed cleanly, not BadMessage.
        assert_eq!(
            websockets.handle_existing(WebSocketHostRequest::Abort { socket_id: 42 }),
            Ok(())
        );
    }
}
