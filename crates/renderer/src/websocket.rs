//! Per-thread renderer WebSocket channel multiplexer (Blink's
//! `modules/websockets/websocket_channel_impl.cc`).
//!
//! Shared by the renderer main thread (`Window` realms) and each dedicated or
//! shared worker thread. Preserves strict FIFO ordering across immediate
//! `Text`/`Binary`/in-memory `Blob` sends, pull-driven streaming remote `Blob`
//! reads backed by [`BlobReaderManager`], and trailing `Close` frames. Outbound
//! traffic enforces the browser's `256 KiB` chunk cap, `64 MiB` message cap,
//! and `2 MiB` byte-quota flow-control window (`SendChunk` / `SendAck`) so
//! script can never trigger a browser `BadMessage`. Inbound payloads stream out
//! of per-connection `256 KiB` [`ipc::data_pipe::Consumer`] rings with 4-byte
//! in-band record headers, bounded per-turn drain budgets (`512 KiB` / `64`
//! messages), a `1 GiB` single-message cap, and zero-IPC local pending-event
//! backpressure (`2 MiB` / `64` messages).

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, Mutex, PoisonError};

use base::SequenceNumber;
use bytes::Bytes;
use dom::{BlobBacking, RemoteBlob, WebSocketCommand, WebSocketEvent, WebSocketSendPayload};
use dom_api::{BlobPullResult, BlobReadEvent};
use ipc::data_pipe::{Consumer, ReadInto};
use protocol::control_channel::BrowserSender;
use protocol::renderer::RendererHostMsg;
use protocol::websocket::{
    BoundedWebSocketChunk, BoundedWebSocketCloseReason, BoundedWebSocketProtocols,
    MAX_INBOUND_WEBSOCKET_MESSAGE_BYTES, MAX_WEBSOCKET_MESSAGE_BYTES, WEBSOCKET_CHUNK_BYTES,
    WEBSOCKET_FLOW_WINDOW_BYTES, WEBSOCKET_PIPE_HEADER_BYTES, WebSocketClientEvent,
    WebSocketHostRequest, WebSocketMessageKind, decode_pipe_record_header,
};
use protocol::{BigBuffer, WorkerToken};

use crate::blob::BlobReaderManager;

/// High-bit tag separating internal WebSocket remote-`Blob` stream read ids
/// from JS-originated `BlobReadSink` read ids sharing the same thread-local
/// [`BlobReaderManager`].
const WS_BLOB_READ_ID_BIT: u64 = 1 << 63;

const MAX_MESSAGE_BYTES_U64: u64 = MAX_WEBSOCKET_MESSAGE_BYTES as u64;

/// Maximum unacknowledged retirement epochs buffered before sending a
/// coalesced [`WebSocketHostRequest::AckEpoch`] mid-burst (well below the
/// browser's `MAX_RETIRED_ENTRIES`).
const ACK_EPOCH_COALESCE_WATERMARK: u64 = 64;

/// Maximum inbound payload bytes drained from one socket's `ipc::data_pipe`
/// during a single `WebSocketLocalEvents` turn so a flooding socket yields to
/// timers, input, and JS handlers.
const INBOUND_DRAIN_MAX_BYTES_PER_TURN: usize = 512 * 1024;

/// Maximum completed inbound messages drained from one socket during a single
/// `WebSocketLocalEvents` turn (prevents empty/tiny-frame floods from
/// monopolizing a turn).
const INBOUND_DRAIN_MAX_MESSAGES_PER_TURN: usize = 64;

/// High-watermark for queued-but-not-yet-dispatched inbound message bytes on a
/// single socket before pausing `ipc::data_pipe` reads (matches outbound
/// `WEBSOCKET_FLOW_WINDOW_BYTES` = 2 MiB).
const PENDING_EVENT_BYTES_HIGH_WATERMARK: usize = WEBSOCKET_FLOW_WINDOW_BYTES as usize;

/// High-watermark for queued-but-not-yet-dispatched inbound messages on a
/// single socket before pausing `ipc::data_pipe` reads (bounds 0-byte empty
/// message floods).
const PENDING_EVENT_COUNT_HIGH_WATERMARK: usize = 64;

enum OutboundEntry {
    Bytes {
        kind: WebSocketMessageKind,
        data: Bytes,
        offset: usize,
    },
    RemoteBlob {
        handle: RemoteBlob,
        offset: u64,
        len: u64,
        sent: u64,
        read_id: Option<u64>,
        waiting_pipe: bool,
    },
    FailLocally,
    Close {
        code: Option<u16>,
        reason: BoundedWebSocketCloseReason,
    },
}

struct InboundAssembly {
    kind: WebSocketMessageKind,
    bytes: Vec<u8>,
}

enum PipeDecodeState {
    Header {
        buf: [u8; WEBSOCKET_PIPE_HEADER_BYTES],
        filled: usize,
    },
    Payload {
        kind: WebSocketMessageKind,
        fin: bool,
        remaining: usize,
    },
}

impl PipeDecodeState {
    const fn header() -> Self {
        Self::Header {
            buf: [0; WEBSOCKET_PIPE_HEADER_BYTES],
            filled: 0,
        }
    }
}

struct PendingClosed {
    failed: bool,
    was_clean: bool,
    code: u16,
    reason: String,
    retire_epoch: u64,
}

#[derive(Default)]
struct ReadyPipes {
    queue: VecDeque<u64>,
    queued: HashSet<u64>,
    wake_scheduled: bool,
}

struct SocketEntry {
    opened: bool,
    close_queued: bool,
    /// Remaining outbound byte quota granted by the browser (starts at `2 MiB`).
    send_window: u32,
    outbound: VecDeque<OutboundEntry>,
    /// Dedicated inbound shared-memory pipe installed on `Opened` and dropped
    /// on EOF, failure, or `Abort`.
    pipe: Option<Consumer>,
    /// Current in-band 4-byte-header / payload parser state for `pipe`.
    decode: PipeDecodeState,
    /// Partially assembled inbound message across in-band slices.
    assembly: Option<InboundAssembly>,
    /// Completed inbound messages queued onto DOM tasks but not yet
    /// acknowledged by `WebSocketCommand::MessageDelivered`.
    pending_event_bytes: usize,
    pending_event_count: usize,
    /// True while `pipe` reads are paused by the pending-event watermarks.
    pipe_paused: bool,
    /// Buffered `Closing` waiting for `pipe` to drain cleanly to EOF.
    pending_closing: Option<(u16, String)>,
    /// Buffered non-failed `Closed` waiting for `pipe` to drain cleanly to EOF.
    /// Once set, the browser has already retired `socket_id`, so no further
    /// per-socket IPC (`SendChunk`, `Close`, `Abort`) may be sent.
    pending_closed: Option<PendingClosed>,
}

impl SocketEntry {
    fn new() -> Self {
        Self {
            opened: false,
            close_queued: false,
            send_window: WEBSOCKET_FLOW_WINDOW_BYTES,
            outbound: VecDeque::new(),
            pipe: None,
            decode: PipeDecodeState::header(),
            assembly: None,
            pending_event_bytes: 0,
            pending_event_count: 0,
            pipe_paused: false,
            pending_closing: None,
            pending_closed: None,
        }
    }

    fn is_backpressured(&self) -> bool {
        self.pending_event_bytes >= PENDING_EVENT_BYTES_HIGH_WATERMARK
            || self.pending_event_count >= PENDING_EVENT_COUNT_HIGH_WATERMARK
    }

    fn active_blob_read_id(&self) -> Option<u64> {
        self.outbound.iter().find_map(|item| match item {
            OutboundEntry::RemoteBlob { read_id, .. } => *read_id,
            _ => None,
        })
    }
}

/// Manages active WebSocket streams for a single renderer thread (either the
/// main thread or one worker thread). Wrapped in `Rc<RefCell<Self>>` so the
/// synchronous `dom::WebSocketSubmitter` installed on the same thread can feed
/// outbound commands immediately without touching `Dom` re-entrantly.
pub(crate) struct WebSocketManager {
    to_browser: BrowserSender,
    blob_readers: Rc<RefCell<BlobReaderManager>>,
    /// `None` on the main thread; `Some((token, creator_loader))` inside workers.
    worker: Option<(WorkerToken, u64)>,
    wake_local: Arc<dyn Fn() + Send + Sync>,
    ready_pipes: Arc<Mutex<ReadyPipes>>,
    header_scratch: Vec<u8>,
    max_inbound_message_bytes: usize,
    next_read_id: SequenceNumber<u64>,
    sockets: HashMap<u64, SocketEntry>,
    blob_reads: HashMap<u64, u64>,
    local_events: Vec<(u64, WebSocketEvent)>,
    ever_sent_open: bool,
    finished: bool,
    pending_retire_epoch: u64,
    acked_retire_epoch: u64,
}

impl WebSocketManager {
    pub(crate) fn new(
        to_browser: BrowserSender,
        blob_readers: Rc<RefCell<BlobReaderManager>>,
        worker: Option<(WorkerToken, u64)>,
        wake_local: Arc<dyn Fn() + Send + Sync>,
    ) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            to_browser,
            blob_readers,
            worker,
            wake_local,
            ready_pipes: Arc::new(Mutex::new(ReadyPipes::default())),
            header_scratch: Vec::with_capacity(WEBSOCKET_PIPE_HEADER_BYTES),
            max_inbound_message_bytes: MAX_INBOUND_WEBSOCKET_MESSAGE_BYTES,
            next_read_id: SequenceNumber::starting_at(WS_BLOB_READ_ID_BIT.saturating_add(1)),
            sockets: HashMap::new(),
            blob_reads: HashMap::new(),
            local_events: Vec::new(),
            ever_sent_open: false,
            finished: false,
            pending_retire_epoch: 0,
            acked_retire_epoch: 0,
        }))
    }

    #[cfg(test)]
    fn set_max_inbound_message_bytes_for_testing(&mut self, max_bytes: usize) {
        self.max_inbound_message_bytes = max_bytes;
    }

    /// Builds the thread-local [`dom::WebSocketSubmitter`] callback wired into `Dom`.
    pub(crate) fn submitter(this: &Rc<RefCell<Self>>) -> dom::WebSocketSubmitter {
        let manager = Rc::clone(this);
        Box::new(move |command| {
            manager.borrow_mut().handle_command(command);
        })
    }

    /// Handles an immediate command emitted by the DOM layer. Never re-enters `Dom`;
    /// synthetic failures are buffered in `local_events` and drained via `wake_local`.
    pub(crate) fn handle_command(&mut self, command: WebSocketCommand) {
        if self.finished {
            return;
        }
        match command {
            WebSocketCommand::Open {
                socket_id,
                loader,
                url,
                protocols,
            } => {
                let Some((resolved_loader, worker)) = (match self.worker {
                    Some((token, worker_loader)) => Some((worker_loader, Some(token))),
                    None => loader
                        .filter(|&doc_loader| doc_loader != 0)
                        .map(|doc_loader| (doc_loader, None)),
                }) else {
                    self.push_local_closed(socket_id);
                    return;
                };
                let Ok(url) = protocol::BoundedUrl::try_new(url) else {
                    self.push_local_closed(socket_id);
                    return;
                };
                let Ok(protocols) = BoundedWebSocketProtocols::try_encode(&protocols) else {
                    self.push_local_closed(socket_id);
                    return;
                };
                let earlier = self.sockets.insert(socket_id, SocketEntry::new());
                debug_assert!(earlier.is_none(), "request {socket_id} sent twice");
                let sent =
                    self.to_browser
                        .send(RendererHostMsg::WebSocket(WebSocketHostRequest::Open {
                            socket_id,
                            loader: resolved_loader,
                            worker,
                            url,
                            protocols,
                        }));
                // Not sent: the browser never had it, so nothing to abort;
                // it fails as the browser's failure would.
                if sent.is_err() {
                    self.sockets.remove(&socket_id);
                    self.push_local_closed(socket_id);
                } else {
                    self.ever_sent_open = true;
                }
            }
            WebSocketCommand::Send { socket_id, payload } => {
                let Some(entry) = self.sockets.get_mut(&socket_id) else {
                    return;
                };
                if entry.close_queued || entry.pending_closed.is_some() {
                    return;
                }
                let item = match payload {
                    WebSocketSendPayload::Text(text) => {
                        if text.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
                            OutboundEntry::FailLocally
                        } else {
                            OutboundEntry::Bytes {
                                kind: WebSocketMessageKind::Text,
                                data: Bytes::from(text.into_bytes()),
                                offset: 0,
                            }
                        }
                    }
                    WebSocketSendPayload::Binary(bytes) => {
                        if bytes.len() > MAX_WEBSOCKET_MESSAGE_BYTES {
                            OutboundEntry::FailLocally
                        } else {
                            OutboundEntry::Bytes {
                                kind: WebSocketMessageKind::Binary,
                                data: Bytes::from(bytes),
                                offset: 0,
                            }
                        }
                    }
                    WebSocketSendPayload::Blob(blob) => {
                        let size = blob.size();
                        if size > MAX_MESSAGE_BYTES_U64 {
                            OutboundEntry::FailLocally
                        } else {
                            match blob.backing() {
                                BlobBacking::InMemory { .. } => OutboundEntry::Bytes {
                                    kind: WebSocketMessageKind::Binary,
                                    data: Bytes::from_owner(blob.shared_bytes()),
                                    offset: 0,
                                },
                                BlobBacking::Remote { handle, range } => {
                                    if size == 0 {
                                        OutboundEntry::Bytes {
                                            kind: WebSocketMessageKind::Binary,
                                            data: Bytes::new(),
                                            offset: 0,
                                        }
                                    } else {
                                        OutboundEntry::RemoteBlob {
                                            handle: handle.clone(),
                                            offset: range.start,
                                            len: size,
                                            sent: 0,
                                            read_id: None,
                                            waiting_pipe: false,
                                        }
                                    }
                                }
                                BlobBacking::Broken => OutboundEntry::FailLocally,
                            }
                        }
                    }
                };
                entry.outbound.push_back(item);
                self.pump_outbound(socket_id);
            }
            WebSocketCommand::Close {
                socket_id,
                code,
                reason,
            } => {
                let Ok(reason) = BoundedWebSocketCloseReason::try_new(reason) else {
                    self.fail_locally(socket_id);
                    return;
                };
                let Some(entry) = self.sockets.get_mut(&socket_id) else {
                    return;
                };
                if entry.close_queued || entry.pending_closed.is_some() {
                    return;
                }
                entry.close_queued = true;
                if !entry.opened {
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self.to_browser.send(RendererHostMsg::WebSocket(
                        WebSocketHostRequest::Close {
                            socket_id,
                            code,
                            reason,
                        },
                    ));
                    return;
                }
                entry
                    .outbound
                    .push_back(OutboundEntry::Close { code, reason });
                self.pump_outbound(socket_id);
            }
            WebSocketCommand::MessageDelivered { socket_id, bytes } => {
                let resume = {
                    let Some(entry) = self.sockets.get_mut(&socket_id) else {
                        return;
                    };
                    let byte_len = usize::try_from(bytes).unwrap_or(usize::MAX);
                    entry.pending_event_bytes = entry.pending_event_bytes.saturating_sub(byte_len);
                    entry.pending_event_count = entry.pending_event_count.saturating_sub(1);
                    if entry.pipe_paused && !entry.is_backpressured() {
                        entry.pipe_paused = false;
                        entry.pipe.is_some()
                    } else {
                        false
                    }
                };
                if resume {
                    self.schedule_pipe_drain(socket_id);
                }
            }
            WebSocketCommand::Abort { socket_id } => {
                self.abort_and_remove_socket(socket_id);
            }
            // Its document's policy refused it as it was made (told to the
            // console then): the browser never hears of it, and it fails
            // as the browser failing it would.
            WebSocketCommand::Refused { socket_id } => {
                self.push_local_closed(socket_id);
            }
        }
    }

    /// Translates an inbound IPC [`WebSocketClientEvent`] into zero or more DOM
    /// events to queue onto the thread's execution context.
    pub(crate) fn on_client_event(
        &mut self,
        event: WebSocketClientEvent,
    ) -> Vec<(u64, WebSocketEvent)> {
        let mut out = self.take_local_only();
        match event {
            WebSocketClientEvent::Opened {
                socket_id,
                protocol,
                extensions,
                mut data_pipe,
            } => {
                if let Some(entry) = self.sockets.get_mut(&socket_id) {
                    entry.opened = true;
                    let ready_pipes = Arc::clone(&self.ready_pipes);
                    let wake_local = Arc::clone(&self.wake_local);
                    data_pipe.watch(move || {
                        let should_wake = {
                            let mut ready =
                                ready_pipes.lock().unwrap_or_else(PoisonError::into_inner);
                            if ready.queued.insert(socket_id) {
                                ready.queue.push_back(socket_id);
                            }
                            if ready.wake_scheduled {
                                false
                            } else {
                                ready.wake_scheduled = true;
                                true
                            }
                        };
                        if should_wake {
                            (wake_local)();
                        }
                    });
                    entry.pipe = Some(data_pipe);
                    out.push((
                        socket_id,
                        WebSocketEvent::Opened {
                            protocol: protocol.into_inner(),
                            extensions: extensions.into_inner(),
                        },
                    ));
                    self.pump_outbound(socket_id);
                }
            }
            WebSocketClientEvent::SendAck { socket_id, bytes } => {
                if let Some(entry) = self.sockets.get_mut(&socket_id) {
                    entry.send_window = entry
                        .send_window
                        .saturating_add(bytes)
                        .min(WEBSOCKET_FLOW_WINDOW_BYTES);
                    out.push((socket_id, WebSocketEvent::SendAck { bytes }));
                    self.pump_outbound(socket_id);
                }
            }
            WebSocketClientEvent::Closing {
                socket_id,
                code,
                reason,
            } => {
                let mut need_drain = false;
                if let Some(entry) = self.sockets.get_mut(&socket_id) {
                    if entry.pipe.is_some() {
                        entry.pending_closing = Some((code, reason.into_inner()));
                        need_drain = !entry.pipe_paused;
                    } else {
                        out.push((
                            socket_id,
                            WebSocketEvent::Closing {
                                code,
                                reason: reason.into_inner(),
                            },
                        ));
                    }
                }
                if need_drain {
                    self.schedule_pipe_drain(socket_id);
                }
            }
            WebSocketClientEvent::Closed {
                socket_id,
                failed,
                was_clean,
                code,
                reason,
                retire_epoch,
            } => {
                let defer = self
                    .sockets
                    .get(&socket_id)
                    .is_some_and(|entry| entry.pipe.is_some());
                if defer {
                    let mut need_drain = false;
                    let active_blob = if let Some(entry) = self.sockets.get_mut(&socket_id) {
                        let blob = entry.active_blob_read_id();
                        entry.outbound.clear();
                        entry.pending_closed = Some(PendingClosed {
                            failed,
                            was_clean,
                            code,
                            reason: reason.into_inner(),
                            retire_epoch,
                        });
                        need_drain = !entry.pipe_paused;
                        blob
                    } else {
                        None
                    };
                    if let Some(read_id) = active_blob {
                        self.blob_reads.remove(&read_id);
                        self.blob_readers.borrow_mut().cancel_read(read_id);
                    }
                    if need_drain {
                        self.schedule_pipe_drain(socket_id);
                    }
                } else {
                    if let Some(entry) = self.sockets.remove(&socket_id) {
                        self.cancel_entry_blob_read(&entry);
                        out.push((
                            socket_id,
                            WebSocketEvent::Closed {
                                failed,
                                was_clean,
                                code,
                                reason: reason.into_inner(),
                            },
                        ));
                    }
                    self.record_retire_epoch(retire_epoch);
                }
            }
        }
        out.extend(self.take_local_only());
        out
    }

    /// Whether `read_id` was allocated by `WebSocketManager` (high bit set).
    pub(crate) const fn owns_blob_read(read_id: u64) -> bool {
        read_id & WS_BLOB_READ_ID_BIT != 0
    }

    /// Consumes a [`BlobReadEvent`] belonging to an internal WebSocket remote
    /// `Blob` upload (`Self::owns_blob_read(read_id)` must hold).
    pub(crate) fn on_blob_read_event(
        &mut self,
        read_id: u64,
        event: BlobReadEvent,
    ) -> Vec<(u64, WebSocketEvent)> {
        let Some(&socket_id) = self.blob_reads.get(&read_id) else {
            return Vec::new();
        };
        match event {
            BlobReadEvent::Chunk(bytes) => {
                if let Some(entry) = self.sockets.get_mut(&socket_id)
                    && let Some(OutboundEntry::RemoteBlob {
                        read_id: active_id,
                        waiting_pipe,
                        ..
                    }) = entry.outbound.front_mut()
                    && *active_id == Some(read_id)
                {
                    *waiting_pipe = false;
                }
                if self.send_remote_blob_chunk(socket_id, read_id, bytes) {
                    self.pump_outbound(socket_id);
                }
            }
            BlobReadEvent::Eof => {
                self.blob_reads.remove(&read_id);
                let complete = self.sockets.get_mut(&socket_id).is_some_and(|entry| {
                    let done = matches!(
                        entry.outbound.front(),
                        Some(OutboundEntry::RemoteBlob {
                            read_id: Some(active_id),
                            sent,
                            len,
                            ..
                        }) if *active_id == read_id && sent == len
                    );
                    if done {
                        entry.outbound.pop_front();
                    }
                    done
                });
                if complete {
                    self.pump_outbound(socket_id);
                } else {
                    self.fail_locally(socket_id);
                }
            }
            BlobReadEvent::Error => {
                self.blob_reads.remove(&read_id);
                self.fail_locally(socket_id);
            }
            BlobReadEvent::Progress { .. } | BlobReadEvent::Complete(_) => {}
        }
        self.take_local_only()
    }

    /// Drains buffered synthetic local events and readable inbound
    /// `ipc::data_pipe` streams scheduled via `wake_local`.
    pub(crate) fn drain_pending_events(&mut self) -> Vec<(u64, WebSocketEvent)> {
        let ready_sockets: Vec<u64> = {
            let mut ready = self
                .ready_pipes
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            ready.wake_scheduled = false;
            ready.queued.clear();
            ready.queue.drain(..).collect()
        };
        let mut out = self.take_local_only();
        for socket_id in ready_sockets {
            self.drain_socket_pipe(socket_id, &mut out);
        }
        out.extend(self.take_local_only());
        out
    }

    /// Cancels every active remote `Blob` read and sends `Abort` for every
    /// tracked WebSocket (called when a worker thread shuts down).
    pub(crate) fn abort_all(&mut self) {
        let entries: Vec<(u64, SocketEntry)> = self.sockets.drain().collect();
        for (socket_id, entry) in entries {
            self.cancel_entry_blob_read(&entry);
            if let Some(closed) = entry.pending_closed {
                self.record_retire_epoch(closed.retire_epoch);
            } else {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ =
                    self.to_browser
                        .send(RendererHostMsg::WebSocket(WebSocketHostRequest::Abort {
                            socket_id,
                        }));
            }
        }
        self.blob_reads.clear();
        self.local_events.clear();
        let mut ready = self
            .ready_pipes
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        ready.queue.clear();
        ready.queued.clear();
        ready.wake_scheduled = false;
    }

    /// Sends a coalesced [`WebSocketHostRequest::AckEpoch`] when any
    /// browser-originated `Closed` retirement epochs are pending.
    pub(crate) fn flush_retire_epoch(&mut self) {
        if self.finished || self.pending_retire_epoch <= self.acked_retire_epoch {
            return;
        }
        let epoch = self.pending_retire_epoch;
        self.acked_retire_epoch = epoch;
        let worker = self.worker.map(|(token, _)| token);
        match self
            .to_browser
            .send(RendererHostMsg::WebSocket(WebSocketHostRequest::AckEpoch {
                worker,
                epoch,
            })) {
            Ok(()) | Err(_) => {}
        }
    }

    /// Marks a worker thread's WebSocket manager permanently done after
    /// `abort_all` and sends [`WebSocketHostRequest::WorkerDone`] if the worker
    /// ever issued an `Open` request.
    pub(crate) fn finish_worker(&mut self) {
        if self.finished {
            return;
        }
        self.finished = true;
        if let Some((worker, _)) = self.worker
            && self.ever_sent_open
        {
            match self.to_browser.send(RendererHostMsg::WebSocket(
                WebSocketHostRequest::WorkerDone { worker },
            )) {
                Ok(()) | Err(_) => {}
            }
        }
    }

    fn drain_socket_pipe(&mut self, socket_id: u64, out: &mut Vec<(u64, WebSocketEvent)>) {
        let mut turn_bytes: usize = 0;
        let mut turn_messages: usize = 0;
        loop {
            let max_message_bytes = self.max_inbound_message_bytes;
            enum DrainStep {
                Continue,
                Stop,
                Yield,
                Eof { record_truncated: bool },
                Fail,
            }

            let step = {
                let Some(entry) = self.sockets.get_mut(&socket_id) else {
                    return;
                };
                if entry.pipe.is_none() || entry.pipe_paused {
                    return;
                }
                if entry.is_backpressured() {
                    entry.pipe_paused = true;
                    return;
                }
                if turn_bytes >= INBOUND_DRAIN_MAX_BYTES_PER_TURN
                    || turn_messages >= INBOUND_DRAIN_MAX_MESSAGES_PER_TURN
                {
                    DrainStep::Yield
                } else {
                    let Some(pipe) = entry.pipe.as_mut() else {
                        return;
                    };
                    match entry.decode {
                        PipeDecodeState::Header {
                            mut buf,
                            mut filled,
                        } => {
                            let need = WEBSOCKET_PIPE_HEADER_BYTES.saturating_sub(filled);
                            self.header_scratch.clear();
                            match pipe.read_into(&mut self.header_scratch, need) {
                                Ok(ReadInto::Data(n)) => {
                                    let end = filled.saturating_add(n);
                                    if let (Some(dst), Some(src)) =
                                        (buf.get_mut(filled..end), self.header_scratch.get(..n))
                                    {
                                        dst.copy_from_slice(src);
                                        filled = end;
                                    } else {
                                        return self.fail_during_drain(socket_id, out);
                                    }
                                    if filled < WEBSOCKET_PIPE_HEADER_BYTES {
                                        entry.decode = PipeDecodeState::Header { buf, filled };
                                        DrainStep::Continue
                                    } else if let Some((kind, fin, chunk_len)) =
                                        decode_pipe_record_header(buf)
                                    {
                                        if entry
                                            .assembly
                                            .as_ref()
                                            .is_some_and(|asm| asm.kind != kind)
                                        {
                                            DrainStep::Fail
                                        } else {
                                            let current_len = entry
                                                .assembly
                                                .as_ref()
                                                .map_or(0, |a| a.bytes.len());
                                            let within_limit = current_len
                                                .checked_add(chunk_len)
                                                .is_some_and(|total| total <= max_message_bytes);
                                            if !within_limit {
                                                DrainStep::Fail
                                            } else if chunk_len == 0 {
                                                entry.decode = PipeDecodeState::header();
                                                if fin {
                                                    let bytes = entry
                                                        .assembly
                                                        .take()
                                                        .map_or_else(Vec::new, |a| a.bytes);
                                                    if Self::emit_completed_message(
                                                        socket_id, entry, kind, bytes, out,
                                                    ) {
                                                        turn_messages =
                                                            turn_messages.saturating_add(1);
                                                        DrainStep::Continue
                                                    } else {
                                                        DrainStep::Fail
                                                    }
                                                } else {
                                                    entry.assembly.get_or_insert_with(|| {
                                                        InboundAssembly {
                                                            kind,
                                                            bytes: Vec::new(),
                                                        }
                                                    });
                                                    DrainStep::Continue
                                                }
                                            } else {
                                                let reserved = if entry.assembly.is_none() {
                                                    let mut bytes = Vec::new();
                                                    let res = if fin {
                                                        bytes.try_reserve_exact(chunk_len)
                                                    } else {
                                                        // Multi-slice messages starting with a large
                                                        // slice reserve 256 KiB up front to skip the
                                                        // 64K->128K->256K realloc copies.
                                                        let initial = if chunk_len >= 32 * 1024 {
                                                            chunk_len
                                                                .max(256 * 1024)
                                                                .min(max_message_bytes)
                                                        } else {
                                                            chunk_len
                                                        };
                                                        bytes.try_reserve(initial)
                                                    };
                                                    if res.is_ok() {
                                                        entry.assembly =
                                                            Some(InboundAssembly { kind, bytes });
                                                        true
                                                    } else {
                                                        false
                                                    }
                                                } else {
                                                    true
                                                };
                                                if reserved {
                                                    entry.decode = PipeDecodeState::Payload {
                                                        kind,
                                                        fin,
                                                        remaining: chunk_len,
                                                    };
                                                    DrainStep::Continue
                                                } else {
                                                    DrainStep::Fail
                                                }
                                            }
                                        }
                                    } else {
                                        DrainStep::Fail
                                    }
                                }
                                Ok(ReadInto::Empty) => {
                                    entry.decode = PipeDecodeState::Header { buf, filled };
                                    DrainStep::Stop
                                }
                                Ok(ReadInto::Done) => DrainStep::Eof {
                                    record_truncated: filled > 0,
                                },
                                Err(_) => DrainStep::Fail,
                            }
                        }
                        PipeDecodeState::Payload {
                            kind,
                            fin,
                            remaining,
                        } => {
                            let budget = INBOUND_DRAIN_MAX_BYTES_PER_TURN
                                .saturating_sub(turn_bytes)
                                .max(1);
                            let max_read = remaining.min(budget);
                            if let Some(assembly) = entry.assembly.as_mut() {
                                match pipe.read_into(&mut assembly.bytes, max_read) {
                                    Ok(ReadInto::Data(n)) => {
                                        turn_bytes = turn_bytes.saturating_add(n);
                                        let next_remaining = remaining.saturating_sub(n);
                                        if next_remaining > 0 {
                                            entry.decode = PipeDecodeState::Payload {
                                                kind,
                                                fin,
                                                remaining: next_remaining,
                                            };
                                            DrainStep::Continue
                                        } else {
                                            entry.decode = PipeDecodeState::header();
                                            if fin {
                                                let bytes = entry
                                                    .assembly
                                                    .take()
                                                    .map_or_else(Vec::new, |a| a.bytes);
                                                if Self::emit_completed_message(
                                                    socket_id, entry, kind, bytes, out,
                                                ) {
                                                    turn_messages = turn_messages.saturating_add(1);
                                                    DrainStep::Continue
                                                } else {
                                                    DrainStep::Fail
                                                }
                                            } else {
                                                DrainStep::Continue
                                            }
                                        }
                                    }
                                    Ok(ReadInto::Empty) => DrainStep::Stop,
                                    Ok(ReadInto::Done) => DrainStep::Eof {
                                        record_truncated: true,
                                    },
                                    Err(_) => DrainStep::Fail,
                                }
                            } else {
                                DrainStep::Fail
                            }
                        }
                    }
                }
            };

            match step {
                DrainStep::Continue => {}
                DrainStep::Stop => return,
                DrainStep::Yield => {
                    self.schedule_pipe_drain(socket_id);
                    return;
                }
                DrainStep::Eof { record_truncated } => {
                    self.finish_pipe_eof(socket_id, record_truncated, out);
                    return;
                }
                DrainStep::Fail => {
                    self.fail_during_drain(socket_id, out);
                    return;
                }
            }
        }
    }

    fn emit_completed_message(
        socket_id: u64,
        entry: &mut SocketEntry,
        kind: WebSocketMessageKind,
        bytes: Vec<u8>,
        out: &mut Vec<(u64, WebSocketEvent)>,
    ) -> bool {
        let len = bytes.len();
        let byte_len = u32::try_from(len).unwrap_or(u32::MAX);
        match kind {
            WebSocketMessageKind::Text => match String::from_utf8(bytes) {
                Ok(text) => {
                    entry.pending_event_count = entry.pending_event_count.saturating_add(1);
                    entry.pending_event_bytes = entry.pending_event_bytes.saturating_add(len);
                    out.push((
                        socket_id,
                        WebSocketEvent::TextMessage {
                            data: text,
                            byte_len,
                        },
                    ));
                    true
                }
                Err(_) => false,
            },
            WebSocketMessageKind::Binary => {
                entry.pending_event_count = entry.pending_event_count.saturating_add(1);
                entry.pending_event_bytes = entry.pending_event_bytes.saturating_add(len);
                out.push((
                    socket_id,
                    WebSocketEvent::BinaryMessage {
                        data: bytes,
                        byte_len,
                    },
                ));
                true
            }
        }
    }

    fn finish_pipe_eof(
        &mut self,
        socket_id: u64,
        record_truncated: bool,
        out: &mut Vec<(u64, WebSocketEvent)>,
    ) {
        if record_truncated {
            self.fail_during_drain(socket_id, out);
            return;
        }
        let finalized = {
            let Some(entry) = self.sockets.get_mut(&socket_id) else {
                return;
            };
            entry.pipe = None;
            entry.pipe_paused = false;
            entry.decode = PipeDecodeState::header();
            // Any incomplete fragmented message when the peer closes cleanly is
            // discarded per RFC 6455; the final close status comes from `Closed`.
            entry.assembly = None;
            if let Some((code, reason)) = entry.pending_closing.take() {
                out.push((socket_id, WebSocketEvent::Closing { code, reason }));
            }
            entry.pending_closed.take()
        };
        if let Some(closed) = finalized {
            if let Some(entry) = self.sockets.remove(&socket_id) {
                self.cancel_entry_blob_read(&entry);
            }
            out.push((
                socket_id,
                WebSocketEvent::Closed {
                    failed: closed.failed,
                    was_clean: closed.was_clean,
                    code: closed.code,
                    reason: closed.reason,
                },
            ));
            self.record_retire_epoch(closed.retire_epoch);
        }
    }

    fn record_retire_epoch(&mut self, retire_epoch: u64) {
        if retire_epoch > self.pending_retire_epoch {
            self.pending_retire_epoch = retire_epoch;
            if self
                .pending_retire_epoch
                .saturating_sub(self.acked_retire_epoch)
                >= ACK_EPOCH_COALESCE_WATERMARK
            {
                self.flush_retire_epoch();
            }
        }
    }

    fn take_local_only(&mut self) -> Vec<(u64, WebSocketEvent)> {
        std::mem::take(&mut self.local_events)
    }

    fn schedule_local_wake(&self) {
        let should_wake = {
            let mut ready = self
                .ready_pipes
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if ready.wake_scheduled {
                false
            } else {
                ready.wake_scheduled = true;
                true
            }
        };
        if should_wake {
            (self.wake_local)();
        }
    }

    fn schedule_pipe_drain(&self, socket_id: u64) {
        let should_wake = {
            let mut ready = self
                .ready_pipes
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if ready.queued.insert(socket_id) {
                ready.queue.push_back(socket_id);
            }
            if ready.wake_scheduled {
                false
            } else {
                ready.wake_scheduled = true;
                true
            }
        };
        if should_wake {
            (self.wake_local)();
        }
    }

    fn pump_outbound(&mut self, socket_id: u64) {
        enum Step {
            Break,
            Continue,
            Fail,
            StartAndPull {
                read_id: u64,
                start: Option<(RemoteBlob, u64, u64)>,
                max_bytes: usize,
            },
        }
        loop {
            let step = {
                let Some(entry) = self.sockets.get_mut(&socket_id) else {
                    return;
                };
                if !entry.opened || entry.pending_closed.is_some() {
                    return;
                }
                match entry.outbound.front_mut() {
                    None => Step::Break,
                    Some(OutboundEntry::FailLocally) => Step::Fail,
                    Some(OutboundEntry::Close { .. }) => {
                        let Some(OutboundEntry::Close { code, reason }) =
                            entry.outbound.pop_front()
                        else {
                            return;
                        };
                        #[expect(
                            clippy::let_underscore_must_use,
                            reason = "legacy unhandled send result"
                        )]
                        let _ = self.to_browser.send(RendererHostMsg::WebSocket(
                            WebSocketHostRequest::Close {
                                socket_id,
                                code,
                                reason,
                            },
                        ));
                        Step::Break
                    }
                    Some(OutboundEntry::Bytes { kind, data, offset }) => {
                        if data.is_empty() {
                            let kind = *kind;
                            entry.outbound.pop_front();
                            #[expect(
                                clippy::let_underscore_must_use,
                                reason = "legacy unhandled send result"
                            )]
                            let _ = self.to_browser.send(RendererHostMsg::WebSocket(
                                WebSocketHostRequest::SendChunk {
                                    socket_id,
                                    kind,
                                    fin: true,
                                    data: BoundedWebSocketChunk::new(),
                                },
                            ));
                            Step::Continue
                        } else if entry.send_window == 0 {
                            Step::Break
                        } else {
                            let remaining = data.len().saturating_sub(*offset);
                            let budget = usize::try_from(entry.send_window).unwrap_or(usize::MAX);
                            let take = remaining.min(WEBSOCKET_CHUNK_BYTES).min(budget);
                            let take_u32 = u32::try_from(take).unwrap_or(u32::MAX);
                            let end = offset.saturating_add(take);
                            let chunk = data.slice(*offset..end);
                            let Ok(bounded) =
                                BoundedWebSocketChunk::try_new(BigBuffer::from(chunk))
                            else {
                                self.fail_locally(socket_id);
                                return;
                            };
                            let kind = *kind;
                            *offset = end;
                            let fin = *offset == data.len();
                            entry.send_window = entry.send_window.saturating_sub(take_u32);
                            if fin {
                                entry.outbound.pop_front();
                            }
                            #[expect(
                                clippy::let_underscore_must_use,
                                reason = "legacy unhandled send result"
                            )]
                            let _ = self.to_browser.send(RendererHostMsg::WebSocket(
                                WebSocketHostRequest::SendChunk {
                                    socket_id,
                                    kind,
                                    fin,
                                    data: bounded,
                                },
                            ));
                            Step::Continue
                        }
                    }
                    Some(OutboundEntry::RemoteBlob {
                        handle,
                        offset,
                        len,
                        sent,
                        read_id,
                        waiting_pipe,
                    }) => {
                        let start = if read_id.is_none() {
                            let allocated = self.next_read_id.get_next();
                            *read_id = Some(allocated);
                            self.blob_reads.insert(allocated, socket_id);
                            Some((handle.clone(), *offset, *len))
                        } else {
                            None
                        };
                        if *waiting_pipe || entry.send_window == 0 {
                            if let (Some(id), Some((blob, start_off, total_len))) =
                                (*read_id, start)
                            {
                                Step::StartAndPull {
                                    read_id: id,
                                    start: Some((blob, start_off, total_len)),
                                    max_bytes: 0,
                                }
                            } else {
                                Step::Break
                            }
                        } else {
                            let remaining = len.saturating_sub(*sent);
                            let budget = usize::try_from(entry.send_window).unwrap_or(usize::MAX);
                            let max_bytes = usize::try_from(remaining)
                                .unwrap_or(usize::MAX)
                                .min(WEBSOCKET_CHUNK_BYTES)
                                .min(budget);
                            let Some(id) = *read_id else {
                                return;
                            };
                            Step::StartAndPull {
                                read_id: id,
                                start,
                                max_bytes,
                            }
                        }
                    }
                }
            };
            match step {
                Step::Break => return,
                Step::Continue => {}
                Step::Fail => {
                    self.fail_locally(socket_id);
                    return;
                }
                Step::StartAndPull {
                    read_id,
                    start,
                    max_bytes,
                } => {
                    if let Some((handle, offset, len)) = start {
                        self.blob_readers
                            .borrow_mut()
                            .start_stream_read(read_id, handle, offset, len);
                    }
                    if max_bytes == 0 {
                        return;
                    }
                    let pulled = self.blob_readers.borrow_mut().pull_read(read_id, max_bytes);
                    match pulled {
                        BlobPullResult::Chunk(bytes) => {
                            if !self.send_remote_blob_chunk(socket_id, read_id, bytes) {
                                return;
                            }
                        }
                        BlobPullResult::Pending => {
                            if let Some(entry) = self.sockets.get_mut(&socket_id)
                                && let Some(OutboundEntry::RemoteBlob {
                                    read_id: active_id,
                                    waiting_pipe,
                                    ..
                                }) = entry.outbound.front_mut()
                                && *active_id == Some(read_id)
                            {
                                *waiting_pipe = true;
                            }
                            return;
                        }
                        BlobPullResult::Eof => {
                            self.blob_reads.remove(&read_id);
                            let done = self.sockets.get_mut(&socket_id).is_some_and(|entry| {
                                let matches_done = matches!(
                                    entry.outbound.front(),
                                    Some(OutboundEntry::RemoteBlob {
                                        read_id: Some(active_id),
                                        sent,
                                        len,
                                        ..
                                    }) if *active_id == read_id && sent == len
                                );
                                if matches_done {
                                    entry.outbound.pop_front();
                                }
                                matches_done
                            });
                            if !done {
                                self.fail_locally(socket_id);
                                return;
                            }
                        }
                        BlobPullResult::Error => {
                            self.blob_reads.remove(&read_id);
                            self.fail_locally(socket_id);
                            return;
                        }
                    }
                }
            }
        }
    }

    fn send_remote_blob_chunk(&mut self, socket_id: u64, read_id: u64, bytes: Vec<u8>) -> bool {
        let Ok(chunk_len_u32) = u32::try_from(bytes.len()) else {
            self.fail_locally(socket_id);
            return false;
        };
        let chunk_len_u64 = u64::from(chunk_len_u32);
        if chunk_len_u32 == 0 || bytes.len() > WEBSOCKET_CHUNK_BYTES {
            self.fail_locally(socket_id);
            return false;
        }
        let Ok(bounded) = BoundedWebSocketChunk::try_new(BigBuffer::from(bytes)) else {
            self.fail_locally(socket_id);
            return false;
        };
        let fin = {
            let Some(entry) = self.sockets.get_mut(&socket_id) else {
                return false;
            };
            if entry.pending_closed.is_some() {
                return false;
            }
            if chunk_len_u32 > entry.send_window {
                return {
                    self.fail_locally(socket_id);
                    false
                };
            }
            let Some(OutboundEntry::RemoteBlob {
                read_id: Some(active_id),
                len,
                sent,
                ..
            }) = entry.outbound.front_mut()
            else {
                return false;
            };
            if *active_id != read_id {
                return false;
            }
            let Some(next_sent) = sent.checked_add(chunk_len_u64) else {
                return {
                    self.fail_locally(socket_id);
                    false
                };
            };
            if next_sent > *len {
                return {
                    self.fail_locally(socket_id);
                    false
                };
            }
            *sent = next_sent;
            let fin = next_sent == *len;
            entry.send_window = entry.send_window.saturating_sub(chunk_len_u32);
            if fin {
                entry.outbound.pop_front();
            }
            fin
        };
        if fin {
            self.blob_reads.remove(&read_id);
            // Release the now-exhausted streaming entry immediately without
            // waiting for an extra trailing `Read::Done` poll.
            self.blob_readers.borrow_mut().cancel_read(read_id);
        }
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self.to_browser.send(RendererHostMsg::WebSocket(
            WebSocketHostRequest::SendChunk {
                socket_id,
                kind: WebSocketMessageKind::Binary,
                fin,
                data: bounded,
            },
        ));
        true
    }

    fn cancel_entry_blob_read(&mut self, entry: &SocketEntry) {
        if let Some(read_id) = entry.active_blob_read_id() {
            self.blob_reads.remove(&read_id);
            self.blob_readers.borrow_mut().cancel_read(read_id);
        }
    }

    fn abort_and_remove_socket(&mut self, socket_id: u64) {
        if let Some(entry) = self.sockets.remove(&socket_id) {
            self.cancel_entry_blob_read(&entry);
            if let Some(closed) = entry.pending_closed {
                self.record_retire_epoch(closed.retire_epoch);
            } else {
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ =
                    self.to_browser
                        .send(RendererHostMsg::WebSocket(WebSocketHostRequest::Abort {
                            socket_id,
                        }));
            }
        }
    }

    fn fail_locally(&mut self, socket_id: u64) {
        self.abort_and_remove_socket(socket_id);
        self.push_local_closed(socket_id);
    }

    fn fail_during_drain(&mut self, socket_id: u64, out: &mut Vec<(u64, WebSocketEvent)>) {
        self.abort_and_remove_socket(socket_id);
        out.push((
            socket_id,
            WebSocketEvent::Closed {
                failed: true,
                was_clean: false,
                code: 1006,
                reason: String::new(),
            },
        ));
    }

    /// Socket `id`'s request failed on the browser's side (an event of it
    /// the channel refused, or the browser let it go unanswered), if it is
    /// one of this thread's: it fails as one the network failed (1006),
    /// with `error` unless the page closed it already, and its end in the
    /// browser, which may go on, is aborted.
    pub(crate) fn request_failed(&mut self, id: u64) -> bool {
        let Some(entry) = self.sockets.remove(&id) else {
            return false;
        };
        self.cancel_entry_blob_read(&entry);
        if let Some(closed) = entry.pending_closed {
            self.record_retire_epoch(closed.retire_epoch);
        } else {
            match self
                .to_browser
                .send(RendererHostMsg::WebSocket(WebSocketHostRequest::Abort {
                    socket_id: id,
                })) {
                // Not sent: the renderer goes, and its sockets in the browser
                // with it.
                Ok(()) | Err(_) => {}
            }
        }
        self.push_closed(id, !entry.close_queued);
        true
    }

    fn push_local_closed(&mut self, socket_id: u64) {
        self.push_closed(socket_id, true);
    }

    fn push_closed(&mut self, socket_id: u64, failed: bool) {
        self.local_events.push((
            socket_id,
            WebSocketEvent::Closed {
                failed,
                was_clean: false,
                code: 1006,
                reason: String::new(),
            },
        ));
        self.schedule_local_wake();
    }
}

impl Drop for WebSocketManager {
    fn drop(&mut self) {
        if self.worker.is_some() {
            if !self.sockets.is_empty() {
                self.abort_all();
            }
            self.finish_worker();
        } else {
            let max_pending = self
                .sockets
                .values()
                .filter_map(|entry| entry.pending_closed.as_ref().map(|c| c.retire_epoch))
                .max()
                .unwrap_or(0);
            if max_pending > self.pending_retire_epoch {
                self.pending_retire_epoch = max_pending;
            }
            self.flush_retire_epoch();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use dom::BlobData;
    use ipc::data_pipe::{Producer, TryWriteError};
    use protocol::blob::{BlobClientEvent, WireBlobId};
    use protocol::websocket::{
        BoundedWebSocketProtocol, MAX_WEBSOCKET_CLOSE_REASON_BYTES, MAX_WEBSOCKET_PIPE_SLICE_BYTES,
        MAX_WEBSOCKET_PROTOCOLS_WIRE_BYTES, WEBSOCKET_DATA_PIPE_BYTES, encode_pipe_record_header,
    };

    use super::*;
    use crate::blob::RendererBlobTransport;

    type TestManager = (
        Rc<RefCell<WebSocketManager>>,
        Rc<RefCell<BlobReaderManager>>,
        Arc<RendererBlobTransport>,
        crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
        Arc<AtomicUsize>,
    );

    fn test_manager() -> TestManager {
        let (tx, rx) = crossbeam_channel::unbounded();
        let sender: BrowserSender = tx.into();
        let transport = Arc::new(RendererBlobTransport::new(sender.clone(), Arc::default()));
        let blob_readers = BlobReaderManager::new(
            Arc::clone(&transport),
            None,
            Arc::new(|_| {}),
            Box::new(|_, _| {}),
        );
        let wakes = Arc::new(AtomicUsize::new(0));
        let wakes_clone = Arc::clone(&wakes);
        let manager = WebSocketManager::new(
            sender,
            Rc::clone(&blob_readers),
            None,
            Arc::new(move || {
                wakes_clone.store(
                    wakes_clone.load(Ordering::Relaxed).saturating_add(1),
                    Ordering::Relaxed,
                );
            }),
        );
        (manager, blob_readers, transport, rx, wakes)
    }

    fn open_socket(
        manager: &Rc<RefCell<WebSocketManager>>,
        rx: &crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
        socket_id: u64,
        pipe_capacity: usize,
    ) -> Producer {
        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id,
            loader: Some(1),
            url: "ws://example.test/ws".to_owned(),
            protocols: Vec::new(),
        });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Open { socket_id: id, .. })
                if id == socket_id
        ));
        let (producer, consumer) = ipc::data_pipe::create(pipe_capacity);
        let events = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Opened {
                socket_id,
                protocol: BoundedWebSocketProtocol::new(),
                extensions: BoundedWebSocketProtocol::new(),
                data_pipe: consumer,
            });
        assert_eq!(events.len(), 1);
        producer
    }

    fn write_record(
        producer: &mut Producer,
        kind: WebSocketMessageKind,
        fin: bool,
        payload: &[u8],
    ) {
        let header = encode_pipe_record_header(kind, fin, payload.len()).unwrap();
        let mut buf = Vec::with_capacity(WEBSOCKET_PIPE_HEADER_BYTES + payload.len());
        buf.extend_from_slice(&header);
        buf.extend_from_slice(payload);
        producer.try_write(Bytes::from(buf)).unwrap();
    }

    #[test]
    fn remote_blob_streams_in_strict_fifo_before_following_text_and_close() {
        let (manager, blob_readers, transport, rx, _) = test_manager();
        let remote = transport.adopt_host_blob(WireBlobId::Host(9), 10, String::new());
        while rx.try_recv().is_ok() {}

        let _producer = open_socket(&manager, &rx, 7, WEBSOCKET_DATA_PIPE_BYTES);

        manager.borrow_mut().handle_command(WebSocketCommand::Send {
            socket_id: 7,
            payload: WebSocketSendPayload::Blob(remote),
        });
        manager.borrow_mut().handle_command(WebSocketCommand::Send {
            socket_id: 7,
            payload: WebSocketSendPayload::Text("after".to_owned()),
        });
        manager
            .borrow_mut()
            .handle_command(WebSocketCommand::Close {
                socket_id: 7,
                code: Some(1000),
                reason: "done".to_owned(),
            });

        // Only the blob read start request is sent until the pipe yields all 10 bytes.
        let request_id = match rx.try_recv().unwrap().msg {
            RendererHostMsg::Blob(protocol::blob::BlobHostRequest::Read { request_id, .. }) => {
                request_id
            }
            other => panic!("expected BlobHostRequest::Read, got {other:?}"),
        };
        assert!(
            rx.try_recv().is_err(),
            "text/close must wait for remote blob"
        );

        let (mut producer, consumer) = ipc::data_pipe::create(64);
        producer.try_write(Bytes::from_static(b"hello")).unwrap();
        let dispatch = BlobReaderManager::on_client_event(
            &blob_readers,
            BlobClientEvent::ReadStarted {
                request_id,
                result: Ok(10),
                pipe: Some(consumer),
            },
        );
        let crate::blob::BlobDispatch::Read(read_id, ev) = dispatch else {
            panic!("expected first blob chunk dispatch");
        };
        assert!(
            manager
                .borrow_mut()
                .on_blob_read_event(read_id, ev)
                .is_empty()
        );
        match rx.try_recv().unwrap().msg {
            RendererHostMsg::WebSocket(WebSocketHostRequest::SendChunk {
                kind: WebSocketMessageKind::Binary,
                fin: false,
                data,
                ..
            }) => assert_eq!(data.as_ref(), b"hello"),
            other => panic!("expected first binary blob fragment, got {other:?}"),
        }
        assert!(rx.try_recv().is_err(), "following text must wait for fin");

        producer.try_write(Bytes::from_static(b"world")).unwrap();
        drop(producer);
        let ev = BlobReaderManager::drain(&blob_readers, read_id).unwrap();
        assert!(
            manager
                .borrow_mut()
                .on_blob_read_event(read_id, ev)
                .is_empty()
        );
        // Popping the completed entry drops the last `RemoteBlob` handle right away.
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::Blob(protocol::blob::BlobHostRequest::Drop {
                id: WireBlobId::Host(9),
            })
        ));
        match rx.try_recv().unwrap().msg {
            RendererHostMsg::WebSocket(WebSocketHostRequest::SendChunk {
                kind: WebSocketMessageKind::Binary,
                fin: true,
                data,
                ..
            }) => assert_eq!(data.as_ref(), b"world"),
            other => panic!("expected final binary blob fragment, got {other:?}"),
        }
        match rx.try_recv().unwrap().msg {
            RendererHostMsg::WebSocket(WebSocketHostRequest::SendChunk {
                kind: WebSocketMessageKind::Text,
                fin: true,
                data,
                ..
            }) => assert_eq!(data.as_ref(), b"after"),
            other => panic!("expected trailing text after remote blob, got {other:?}"),
        }
        match rx.try_recv().unwrap().msg {
            RendererHostMsg::WebSocket(WebSocketHostRequest::Close {
                code: Some(1000),
                reason,
                ..
            }) => assert_eq!(reason.as_str(), "done"),
            other => panic!("expected trailing close after text, got {other:?}"),
        }
    }

    #[test]
    fn pipe_streams_split_headers_empty_messages_and_fragmented_utf8() {
        let (manager, _, _, rx, wakes) = test_manager();
        let mut producer = open_socket(&manager, &rx, 2, WEBSOCKET_DATA_PIPE_BYTES);

        // 1) Split 4-byte header across two writes + 0-byte empty text & binary messages.
        let text_payload = "你好🌍".as_bytes();
        let h1 = encode_pipe_record_header(WebSocketMessageKind::Text, false, 4).unwrap();
        producer
            .try_write(Bytes::copy_from_slice(&h1[..1]))
            .unwrap();
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(manager.borrow_mut().drain_pending_events().is_empty());

        // Remaining 3 header bytes + first 4 bytes (splits multi-byte UTF-8 sequence!).
        let mut second = Vec::new();
        second.extend_from_slice(&h1[1..]);
        second.extend_from_slice(&text_payload[..4]);
        producer.try_write(Bytes::from(second)).unwrap();
        assert!(manager.borrow_mut().drain_pending_events().is_empty());

        // Final fragment completing UTF-8, followed by empty text and empty binary messages.
        write_record(
            &mut producer,
            WebSocketMessageKind::Text,
            true,
            &text_payload[4..],
        );
        write_record(&mut producer, WebSocketMessageKind::Text, true, b"");
        write_record(&mut producer, WebSocketMessageKind::Binary, true, b"");

        let delivered = manager.borrow_mut().drain_pending_events();
        assert_eq!(
            delivered,
            vec![
                (
                    2,
                    WebSocketEvent::TextMessage {
                        data: "你好🌍".to_owned(),
                        byte_len: text_payload.len() as u32,
                    },
                ),
                (
                    2,
                    WebSocketEvent::TextMessage {
                        data: String::new(),
                        byte_len: 0,
                    },
                ),
                (
                    2,
                    WebSocketEvent::BinaryMessage {
                        data: Vec::new(),
                        byte_len: 0,
                    },
                ),
            ]
        );
        assert!(rx.try_recv().is_err(), "inbound path emits zero IPC");
    }

    #[test]
    fn pipe_eof_and_closing_closed_rendezvous_in_both_orders() {
        // Order A: Closing & clean Closed arrive on control channel BEFORE pipe drains.
        let (manager, _, _, rx, _) = test_manager();
        let mut producer = open_socket(&manager, &rx, 11, WEBSOCKET_DATA_PIPE_BYTES);
        write_record(&mut producer, WebSocketMessageKind::Text, true, b"hello");
        // Also leave a valid RFC 6455 incomplete fragment before clean close.
        write_record(&mut producer, WebSocketMessageKind::Text, false, b"partial");
        drop(producer);

        let evs1 = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Closing {
                socket_id: 11,
                code: 1000,
                reason: BoundedWebSocketCloseReason::try_new("bye".to_owned()).unwrap(),
            });
        assert!(evs1.is_empty(), "Closing must wait for pipe EOF");

        let evs2 = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Closed {
                socket_id: 11,
                failed: false,
                was_clean: true,
                code: 1000,
                reason: BoundedWebSocketCloseReason::try_new("bye".to_owned()).unwrap(),
                retire_epoch: 5,
            });
        assert!(evs2.is_empty(), "clean Closed must wait for pipe EOF");
        // Epoch must not advance until Closed is finalized after pipe EOF.
        manager.borrow_mut().flush_retire_epoch();
        assert!(rx.try_recv().is_err());

        let drained = manager.borrow_mut().drain_pending_events();
        assert_eq!(
            drained,
            vec![
                (
                    11,
                    WebSocketEvent::TextMessage {
                        data: "hello".to_owned(),
                        byte_len: 5,
                    },
                ),
                (
                    11,
                    WebSocketEvent::Closing {
                        code: 1000,
                        reason: "bye".to_owned(),
                    },
                ),
                (
                    11,
                    WebSocketEvent::Closed {
                        failed: false,
                        was_clean: true,
                        code: 1000,
                        reason: "bye".to_owned(),
                    },
                ),
            ]
        );
        manager.borrow_mut().flush_retire_epoch();
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch: 5,
            })
        ));

        // Order B: pipe hits ReadInto::Done BEFORE Closing & Closed arrive.
        let mut producer2 = open_socket(&manager, &rx, 12, WEBSOCKET_DATA_PIPE_BYTES);
        write_record(&mut producer2, WebSocketMessageKind::Binary, true, b"ok");
        drop(producer2);

        let drained2 = manager.borrow_mut().drain_pending_events();
        assert_eq!(
            drained2,
            vec![(
                12,
                WebSocketEvent::BinaryMessage {
                    data: b"ok".to_vec(),
                    byte_len: 2,
                },
            )]
        );
        let closing = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Closing {
                socket_id: 12,
                code: 1000,
                reason: BoundedWebSocketCloseReason::new(),
            });
        assert_eq!(
            closing,
            vec![(
                12,
                WebSocketEvent::Closing {
                    code: 1000,
                    reason: String::new(),
                },
            )]
        );
        let closed = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Closed {
                socket_id: 12,
                failed: false,
                was_clean: true,
                code: 1000,
                reason: BoundedWebSocketCloseReason::new(),
                retire_epoch: 6,
            });
        assert_eq!(
            closed,
            vec![(
                12,
                WebSocketEvent::Closed {
                    failed: false,
                    was_clean: true,
                    code: 1000,
                    reason: String::new(),
                },
            )]
        );
    }

    #[test]
    fn failed_closed_drains_preceding_messages_while_abort_discards_immediately() {
        let (manager, _, _, rx, _) = test_manager();
        let mut producer = open_socket(&manager, &rx, 15, WEBSOCKET_DATA_PIPE_BYTES);
        write_record(&mut producer, WebSocketMessageKind::Text, true, b"test");
        write_record(&mut producer, WebSocketMessageKind::Text, false, b"partial");
        drop(producer);

        // Failed Closed arriving on the control channel before the pipe drains
        // must still deliver complete preceding messages, discard any
        // incomplete fragment, and then emit error + close(1006).
        assert!(
            manager
                .borrow_mut()
                .on_client_event(WebSocketClientEvent::Closed {
                    socket_id: 15,
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    reason: BoundedWebSocketCloseReason::new(),
                    retire_epoch: 9,
                })
                .is_empty()
        );
        let evs = manager.borrow_mut().drain_pending_events();
        assert_eq!(
            evs,
            vec![
                (
                    15,
                    WebSocketEvent::TextMessage {
                        data: "test".to_owned(),
                        byte_len: 4,
                    },
                ),
                (
                    15,
                    WebSocketEvent::Closed {
                        failed: true,
                        was_clean: false,
                        code: 1006,
                        reason: String::new(),
                    },
                ),
            ]
        );
        manager.borrow_mut().flush_retire_epoch();
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::AckEpoch { epoch: 9, .. })
        ));

        // Renderer-initiated Abort immediately drops Consumer and discards unread data.
        let mut producer2 = open_socket(&manager, &rx, 16, WEBSOCKET_DATA_PIPE_BYTES);
        write_record(&mut producer2, WebSocketMessageKind::Text, true, b"unread");
        manager
            .borrow_mut()
            .handle_command(WebSocketCommand::Abort { socket_id: 16 });
        assert!(matches!(
            producer2.try_write(Bytes::from_static(b"x")),
            Err(TryWriteError::Closed)
        ));
        assert!(manager.borrow_mut().drain_pending_events().is_empty());
    }

    #[test]
    fn truncated_record_and_invalid_header_or_utf8_abort_single_socket() {
        let (manager, _, _, rx, _) = test_manager();

        // 1) Truncated header before EOF.
        let mut p1 = open_socket(&manager, &rx, 20, WEBSOCKET_DATA_PIPE_BYTES);
        p1.try_write(Bytes::from_static(&[0x01, 0x02])).unwrap();
        drop(p1);
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                20,
                WebSocketEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            )]
        ));
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 20 })
        ));

        // 2) Truncated payload before EOF even when clean Closed is parked.
        let mut p2 = open_socket(&manager, &rx, 21, WEBSOCKET_DATA_PIPE_BYTES);
        let hdr = encode_pipe_record_header(WebSocketMessageKind::Binary, true, 10).unwrap();
        let mut partial = hdr.to_vec();
        partial.extend_from_slice(&[1, 2, 3, 4]);
        p2.try_write(Bytes::from(partial)).unwrap();
        drop(p2);
        assert!(
            manager
                .borrow_mut()
                .on_client_event(WebSocketClientEvent::Closed {
                    socket_id: 21,
                    failed: false,
                    was_clean: true,
                    code: 1000,
                    reason: BoundedWebSocketCloseReason::new(),
                    retire_epoch: 21,
                })
                .is_empty()
        );
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                21,
                WebSocketEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            )]
        ));
        // Browser already closed socket 21, so no redundant Abort IPC is sent.
        assert!(rx.try_recv().is_err());

        // 3) Invalid header (chunk_len > MAX_WEBSOCKET_PIPE_SLICE_BYTES).
        let mut p3 = open_socket(&manager, &rx, 22, WEBSOCKET_DATA_PIPE_BYTES);
        let bad = ((MAX_WEBSOCKET_PIPE_SLICE_BYTES as u32) + 1).to_le_bytes();
        p3.try_write(Bytes::copy_from_slice(&bad)).unwrap();
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                22,
                WebSocketEvent::Closed {
                    failed: true,
                    code: 1006,
                    ..
                }
            )]
        ));
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 22 })
        ));

        // 4) Mid-message kind switch (Text fin=0 followed by Binary fin=1).
        let mut p4 = open_socket(&manager, &rx, 23, WEBSOCKET_DATA_PIPE_BYTES);
        write_record(&mut p4, WebSocketMessageKind::Text, false, b"hi");
        write_record(&mut p4, WebSocketMessageKind::Binary, true, b"!");
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                23,
                WebSocketEvent::Closed {
                    failed: true,
                    code: 1006,
                    ..
                }
            )]
        ));
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 23 })
        ));

        // 5) Invalid UTF-8 in Text message.
        let mut p5 = open_socket(&manager, &rx, 24, WEBSOCKET_DATA_PIPE_BYTES);
        write_record(&mut p5, WebSocketMessageKind::Text, true, &[0xFF, 0xFE]);
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                24,
                WebSocketEvent::Closed {
                    failed: true,
                    code: 1006,
                    ..
                }
            )]
        ));
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 24 })
        ));
    }

    #[test]
    fn inbound_per_turn_budget_yields_and_reschedules_drain() {
        let (manager, _, _, rx, wakes) = test_manager();
        // Large enough local pipe to stage 1 MiB at once without async awaits.
        let mut producer = open_socket(&manager, &rx, 30, 2 * 1024 * 1024);
        let slice = vec![0xAB; MAX_WEBSOCKET_PIPE_SLICE_BYTES];
        for i in 0..16 {
            write_record(&mut producer, WebSocketMessageKind::Binary, i == 15, &slice);
        }
        assert_eq!(wakes.load(Ordering::Relaxed), 1);

        // First turn drains 512 KiB and yields by scheduling another wake.
        assert!(manager.borrow_mut().drain_pending_events().is_empty());
        assert_eq!(
            wakes.load(Ordering::Relaxed),
            2,
            "yielding at 512 KiB per-turn cap must reschedule wake_local"
        );

        // Second turn finishes the remaining 512 KiB and emits the 1 MiB message.
        let events = manager.borrow_mut().drain_pending_events();
        assert!(matches!(
            events.as_slice(),
            [(30, WebSocketEvent::BinaryMessage { data, byte_len })]
                if data.len() == 1024 * 1024 && *byte_len == (1024 * 1024) as u32
        ));
    }

    #[test]
    fn dual_watermark_pauses_pipe_and_message_delivered_resumes_without_ipc() {
        let (manager, _, _, rx, wakes) = test_manager();

        // Part A: byte watermark (2 MiB). Stage 34 × 64 KiB messages (> 2 MiB).
        let mut p_bytes = open_socket(&manager, &rx, 40, 4 * 1024 * 1024);
        let chunk = vec![7u8; MAX_WEBSOCKET_PIPE_SLICE_BYTES];
        for _ in 0..34 {
            write_record(&mut p_bytes, WebSocketMessageKind::Binary, true, &chunk);
        }
        // Drain turns until paused at the 2 MiB watermark (32 × 64 KiB = 2 MiB).
        let mut total = 0usize;
        for _ in 0..16 {
            let evs = manager.borrow_mut().drain_pending_events();
            if evs.is_empty() {
                break;
            }
            total += evs.len();
        }
        assert_eq!(total, 32, "must pause at 2 MiB pending-event watermark");
        let wakes_while_paused = wakes.load(Ordering::Relaxed);
        assert!(manager.borrow_mut().drain_pending_events().is_empty());

        // Delivering one 64 KiB message locally drops below 2 MiB and resumes with zero IPC.
        manager
            .borrow_mut()
            .handle_command(WebSocketCommand::MessageDelivered {
                socket_id: 40,
                bytes: MAX_WEBSOCKET_PIPE_SLICE_BYTES as u32,
            });
        assert!(
            rx.try_recv().is_err(),
            "MessageDelivered must emit zero IPC"
        );
        assert_eq!(wakes.load(Ordering::Relaxed), wakes_while_paused + 1);
        let resumed = manager.borrow_mut().drain_pending_events();
        assert_eq!(resumed.len(), 1);

        // Part B: count watermark (64 messages) bounds 0-byte empty message floods!
        let mut p_empty = open_socket(&manager, &rx, 41, WEBSOCKET_DATA_PIPE_BYTES);
        for _ in 0..70 {
            write_record(&mut p_empty, WebSocketMessageKind::Text, true, b"");
        }
        let first_batch = manager.borrow_mut().drain_pending_events();
        assert_eq!(first_batch.len(), PENDING_EVENT_COUNT_HIGH_WATERMARK);
        // Next turn sees pipe_paused and drains nothing even though 6 empty messages remain.
        assert!(manager.borrow_mut().drain_pending_events().is_empty());

        // Releasing 6 × 0-byte messages resumes and delivers the remaining 6 empty messages.
        for _ in 0..6 {
            manager
                .borrow_mut()
                .handle_command(WebSocketCommand::MessageDelivered {
                    socket_id: 41,
                    bytes: 0,
                });
        }
        assert!(
            rx.try_recv().is_err(),
            "0-byte MessageDelivered emits zero IPC"
        );
        let rest = manager.borrow_mut().drain_pending_events();
        assert_eq!(rest.len(), 6);
    }

    #[test]
    fn inbound_message_exceeding_limit_aborts_single_socket_cleanly() {
        assert_eq!(MAX_INBOUND_WEBSOCKET_MESSAGE_BYTES, 1024 * 1024 * 1024);
        let (manager, _, _, rx, _) = test_manager();
        manager
            .borrow_mut()
            .set_max_inbound_message_bytes_for_testing(128 * 1024);

        let mut producer = open_socket(&manager, &rx, 50, 512 * 1024);
        // Exact-limit 128 KiB message succeeds.
        let slice = vec![1u8; MAX_WEBSOCKET_PIPE_SLICE_BYTES];
        write_record(&mut producer, WebSocketMessageKind::Binary, false, &slice);
        write_record(&mut producer, WebSocketMessageKind::Binary, true, &slice);
        let ok = manager.borrow_mut().drain_pending_events();
        assert!(matches!(
            ok.as_slice(),
            [(50, WebSocketEvent::BinaryMessage { data, byte_len })]
                if data.len() == 128 * 1024 && *byte_len == (128 * 1024) as u32
        ));

        // 128 KiB + 1 byte aborts only this socket with error + close(1006).
        write_record(&mut producer, WebSocketMessageKind::Binary, false, &slice);
        write_record(&mut producer, WebSocketMessageKind::Binary, false, &slice);
        write_record(&mut producer, WebSocketMessageKind::Binary, true, &[2u8]);
        let failed = manager.borrow_mut().drain_pending_events();
        assert_eq!(
            failed,
            vec![(
                50,
                WebSocketEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    reason: String::new(),
                },
            )]
        );
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 50 })
        ));
        assert!(matches!(
            producer.try_write(Bytes::from_static(b"x")),
            Err(TryWriteError::Closed)
        ));
    }

    fn open(manager: &Rc<RefCell<WebSocketManager>>, socket_id: u64) {
        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id,
            loader: Some(1),
            url: "ws://example.test/".to_owned(),
            protocols: Vec::new(),
        });
    }

    /// A socket whose request failed on the browser's side fails as one
    /// the network failed: `error` (unless the page closed it), then
    /// `close` with 1006, and its end in the browser is aborted. A number
    /// no socket has isn't one of its.
    #[test]
    fn a_socket_whose_request_failed_fails_in_place() {
        let (manager, _, _, rx, wakes) = test_manager();
        open(&manager, 5);
        open(&manager, 6);
        manager
            .borrow_mut()
            .handle_command(WebSocketCommand::Close {
                socket_id: 6,
                code: Some(1000),
                reason: String::new(),
            });
        while rx.try_recv().is_ok() {}

        assert!(!manager.borrow_mut().request_failed(99));
        assert!(rx.try_recv().is_err());
        assert_eq!(wakes.load(Ordering::Relaxed), 0);
        for socket_id in [5, 6] {
            assert!(manager.borrow_mut().request_failed(socket_id));
            assert!(matches!(
                rx.try_recv().unwrap().msg,
                RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: aborted })
                    if aborted == socket_id
            ));
        }
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        let events = manager.borrow_mut().drain_pending_events();
        assert!(
            matches!(
                events.as_slice(),
                [
                    (
                        5,
                        WebSocketEvent::Closed {
                            failed: true,
                            was_clean: false,
                            code: 1006,
                            ..
                        }
                    ),
                    (
                        6,
                        WebSocketEvent::Closed {
                            failed: false,
                            was_clean: false,
                            code: 1006,
                            ..
                        }
                    ),
                ]
            ),
            "{events:?}"
        );
        // It went: a later failure of the number isn't its.
        assert!(!manager.borrow_mut().request_failed(5));
    }

    /// A socket whose `Open` isn't sent fails at once, as the browser's
    /// failure would, and leaves nothing to abort: the browser never had
    /// it.
    #[test]
    fn a_socket_not_sent_fails_with_nothing_to_abort() {
        let (manager, _, _, rx, wakes) = test_manager();
        drop(rx);
        open(&manager, 3);
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                3,
                WebSocketEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            )]
        ));
        assert!(!manager.borrow_mut().request_failed(3));
    }

    #[test]
    fn broken_blob_and_missing_loader_fail_locally_without_bad_message() {
        let (manager, _, _, rx, wakes) = test_manager();
        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id: 3,
            loader: None,
            url: "ws://example.test/no-loader".to_owned(),
            protocols: Vec::new(),
        });
        assert!(rx.try_recv().is_err());
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                3,
                WebSocketEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            )]
        ));

        let _producer = open_socket(&manager, &rx, 4, WEBSOCKET_DATA_PIPE_BYTES);
        manager.borrow_mut().handle_command(WebSocketCommand::Send {
            socket_id: 4,
            payload: WebSocketSendPayload::Blob(BlobData::broken(12, String::new())),
        });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 4 })
        ));
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                4,
                WebSocketEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            )]
        ));
    }

    #[test]
    fn oversized_url_protocols_and_close_reason_fail_locally_without_bad_message() {
        let (manager, _, _, rx, wakes) = test_manager();
        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id: 9,
            loader: Some(1),
            url: format!("ws://example.test/{}", "a".repeat(protocol::MAX_URL_BYTES)),
            protocols: Vec::new(),
        });
        assert!(
            rx.try_recv().is_err(),
            "oversized WebSocket URL must not send Open IPC"
        );
        assert_eq!(wakes.load(Ordering::Relaxed), 1);
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                9,
                WebSocketEvent::Closed {
                    failed: true,
                    was_clean: false,
                    code: 1006,
                    ..
                }
            )]
        ));

        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id: 10,
            loader: Some(1),
            url: "ws://example.test/".to_owned(),
            protocols: vec!["p".repeat(MAX_WEBSOCKET_PROTOCOLS_WIRE_BYTES)],
        });
        assert!(
            rx.try_recv().is_err(),
            "oversized WebSocket protocols must not send Open IPC"
        );
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                10,
                WebSocketEvent::Closed {
                    failed: true,
                    code: 1006,
                    ..
                }
            )]
        ));

        let _producer = open_socket(&manager, &rx, 11, WEBSOCKET_DATA_PIPE_BYTES);
        manager
            .borrow_mut()
            .handle_command(WebSocketCommand::Close {
                socket_id: 11,
                code: Some(1000),
                reason: "r".repeat(MAX_WEBSOCKET_CLOSE_REASON_BYTES + 1),
            });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 11 })
        ));
        assert!(matches!(
            manager.borrow_mut().drain_pending_events().as_slice(),
            [(
                11,
                WebSocketEvent::Closed {
                    failed: true,
                    code: 1006,
                    ..
                }
            )]
        ));
    }

    #[test]
    fn closed_events_coalesce_retire_epoch_and_flush_at_watermark() {
        let (manager, _, _, rx, _) = test_manager();
        for epoch in 1..=3u64 {
            let _ = manager
                .borrow_mut()
                .on_client_event(WebSocketClientEvent::Closed {
                    socket_id: epoch,
                    failed: false,
                    was_clean: true,
                    code: 1000,
                    reason: BoundedWebSocketCloseReason::new(),
                    retire_epoch: epoch,
                });
        }
        // Coalesced: nothing sent before flush below watermark.
        assert!(rx.try_recv().is_err());
        manager.borrow_mut().flush_retire_epoch();
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch: 3,
            })
        ));
        assert!(rx.try_recv().is_err());

        // Reaching watermark triggers an automatic mid-burst flush.
        let target = 3 + ACK_EPOCH_COALESCE_WATERMARK;
        let _ = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Closed {
                socket_id: target,
                failed: false,
                was_clean: true,
                code: 1000,
                reason: BoundedWebSocketCloseReason::new(),
                retire_epoch: target,
            });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::AckEpoch {
                worker: None,
                epoch,
            }) if epoch == target
        ));
    }

    #[test]
    fn worker_finish_sends_worker_done_after_abort_all() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let to_browser: BrowserSender = tx.into();
        let transport = Arc::new(RendererBlobTransport::new(
            to_browser.clone(),
            Arc::default(),
        ));
        let blob_readers =
            BlobReaderManager::new(transport, None, Arc::new(|_| {}), Box::new(|_, _| {}));
        let worker_token = WorkerToken::Dedicated(
            protocol::DedicatedWorkerToken::parse("0000000000000000000000000000002a").unwrap(),
        );
        let manager = WebSocketManager::new(
            to_browser,
            blob_readers,
            Some((worker_token, 1)),
            Arc::new(|| {}),
        );
        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id: 10,
            loader: Some(1),
            url: "ws://example.test/worker".to_owned(),
            protocols: Vec::new(),
        });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Open { socket_id: 10, .. })
        ));
        manager.borrow_mut().abort_all();
        manager.borrow_mut().finish_worker();
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 10 })
        ));
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::WorkerDone { worker })
                if worker == worker_token
        ));
        // Idempotent on drop: no duplicate WorkerDone.
        drop(manager);
        assert!(rx.try_recv().is_err());
    }
}
