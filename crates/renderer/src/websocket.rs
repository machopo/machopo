//! Per-thread renderer WebSocket channel multiplexer (Blink's
//! `modules/websockets/websocket_channel_impl.cc`).
//!
//! Shared by the renderer main thread (`Window` realms) and each dedicated or
//! shared worker thread. Preserves strict FIFO ordering across immediate
//! `Text`/`Binary`/in-memory `Blob` sends, pull-driven streaming remote `Blob`
//! reads backed by [`BlobReaderManager`], and trailing `Close` frames. Enforces
//! the browser's `256 KiB` chunk cap, `64 MiB` message cap, and symmetric
//! `2 MiB` byte-quota flow-control windows so script can never trigger a
//! browser `BadMessage`.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;

use base::SequenceNumber;
use bytes::Bytes;
use dom::{BlobBacking, RemoteBlob, WebSocketCommand, WebSocketEvent, WebSocketSendPayload};
use dom_api::{BlobPullResult, BlobReadEvent};
use protocol::control_channel::BrowserSender;
use protocol::renderer::RendererHostMsg;
use protocol::websocket::{
    MAX_WEBSOCKET_MESSAGE_BYTES, WEBSOCKET_CHUNK_BYTES, WEBSOCKET_FLOW_WINDOW_BYTES,
    WebSocketClientEvent, WebSocketHostRequest, WebSocketMessageKind,
};
use protocol::{BigBuffer, WorkerToken};

use crate::blob::BlobReaderManager;

/// High-bit tag separating internal WebSocket remote-`Blob` stream read ids
/// from JS-originated `BlobReadSink` read ids sharing the same thread-local
/// [`BlobReaderManager`].
const WS_BLOB_READ_ID_BIT: u64 = 1 << 63;

const MAX_MESSAGE_BYTES_U64: u64 = MAX_WEBSOCKET_MESSAGE_BYTES as u64;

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
        reason: String,
    },
}

struct InboundAssembly {
    kind: WebSocketMessageKind,
    bytes: Vec<u8>,
    /// Flow-control byte quota accounted to this incomplete message.
    held_quota: u32,
}

struct SocketEntry {
    opened: bool,
    close_queued: bool,
    /// Remaining outbound byte quota granted by the browser (starts at `2 MiB`).
    send_window: u32,
    outbound: VecDeque<OutboundEntry>,
    /// Inbound flow-control accounting satisfying:
    /// `remaining_net_quota + held_for_queued_tasks + inbound.held_quota == 2 MiB`.
    remaining_net_quota: u32,
    held_for_queued_tasks: u32,
    inbound: Option<InboundAssembly>,
}

impl SocketEntry {
    fn new() -> Self {
        Self {
            opened: false,
            close_queued: false,
            send_window: WEBSOCKET_FLOW_WINDOW_BYTES,
            outbound: VecDeque::new(),
            remaining_net_quota: WEBSOCKET_FLOW_WINDOW_BYTES,
            held_for_queued_tasks: 0,
            inbound: None,
        }
    }

    fn active_blob_read_id(&self) -> Option<u64> {
        self.outbound.iter().find_map(|item| match item {
            OutboundEntry::RemoteBlob { read_id, .. } => *read_id,
            _ => None,
        })
    }
}

/// Maximum unacknowledged retirement epochs buffered before sending a
/// coalesced [`WebSocketHostRequest::AckEpoch`] mid-burst (well below the
/// browser's `MAX_RETIRED_ENTRIES`).
const ACK_EPOCH_COALESCE_WATERMARK: u64 = 64;

/// Manages active WebSocket streams for a single renderer thread (either the
/// main thread or one worker thread). Wrapped in `Rc<RefCell<Self>>` so the
/// synchronous `dom::WebSocketSubmitter` installed on the same thread can feed
/// outbound commands immediately without touching `Dom` re-entrantly.
pub(crate) struct WebSocketManager {
    to_browser: BrowserSender,
    blob_readers: Rc<RefCell<BlobReaderManager>>,
    /// `None` on the main thread; `Some((token, creator_loader))` inside workers.
    worker: Option<(WorkerToken, u64)>,
    wake_local: Box<dyn Fn()>,
    next_read_id: SequenceNumber<u64>,
    sockets: HashMap<u64, SocketEntry>,
    blob_reads: HashMap<u64, u64>,
    local_events: Vec<(u64, WebSocketEvent)>,
    local_wake_pending: bool,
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
        wake_local: Box<dyn Fn()>,
    ) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            to_browser,
            blob_readers,
            worker,
            wake_local,
            next_read_id: SequenceNumber::starting_at(WS_BLOB_READ_ID_BIT.saturating_add(1)),
            sockets: HashMap::new(),
            blob_reads: HashMap::new(),
            local_events: Vec::new(),
            local_wake_pending: false,
            ever_sent_open: false,
            finished: false,
            pending_retire_epoch: 0,
            acked_retire_epoch: 0,
        }))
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
                if entry.close_queued {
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
                let Some(entry) = self.sockets.get_mut(&socket_id) else {
                    return;
                };
                if entry.close_queued {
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
            WebSocketCommand::AddReceiveQuota { socket_id, bytes } => {
                if bytes == 0 {
                    return;
                }
                let Some(entry) = self.sockets.get_mut(&socket_id) else {
                    return;
                };
                let release = bytes.min(entry.held_for_queued_tasks);
                if release == 0 {
                    return;
                }
                entry.held_for_queued_tasks = entry.held_for_queued_tasks.saturating_sub(release);
                entry.remaining_net_quota = entry.remaining_net_quota.saturating_add(release);
                #[expect(
                    clippy::let_underscore_must_use,
                    reason = "legacy unhandled send result"
                )]
                let _ = self.to_browser.send(RendererHostMsg::WebSocket(
                    WebSocketHostRequest::AddReceiveQuota {
                        socket_id,
                        bytes: release,
                    },
                ));
            }
            WebSocketCommand::Abort { socket_id } => {
                if let Some(entry) = self.sockets.remove(&socket_id) {
                    self.cancel_entry_blob_read(&entry);
                    #[expect(
                        clippy::let_underscore_must_use,
                        reason = "legacy unhandled send result"
                    )]
                    let _ = self.to_browser.send(RendererHostMsg::WebSocket(
                        WebSocketHostRequest::Abort { socket_id },
                    ));
                }
            }
        }
    }

    /// Translates an inbound IPC [`WebSocketClientEvent`] into zero or more DOM
    /// events to queue onto the thread's execution context.
    pub(crate) fn on_client_event(
        &mut self,
        event: WebSocketClientEvent,
    ) -> Vec<(u64, WebSocketEvent)> {
        let mut out = self.take_local_events();
        match event {
            WebSocketClientEvent::Opened {
                socket_id,
                protocol,
                extensions,
            } => {
                if let Some(entry) = self.sockets.get_mut(&socket_id) {
                    entry.opened = true;
                    out.push((
                        socket_id,
                        WebSocketEvent::Opened {
                            protocol,
                            extensions,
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
            WebSocketClientEvent::MessageChunk {
                socket_id,
                kind,
                fin,
                data,
            } => {
                let bytes = data.as_bytes();
                let chunk_len_u32 = u32::try_from(bytes.len()).unwrap_or(u32::MAX);
                let action = {
                    let Some(entry) = self.sockets.get_mut(&socket_id) else {
                        return out;
                    };
                    entry.remaining_net_quota =
                        entry.remaining_net_quota.saturating_sub(chunk_len_u32);
                    let assembly = entry.inbound.get_or_insert_with(|| InboundAssembly {
                        kind,
                        bytes: Vec::new(),
                        held_quota: 0,
                    });
                    if assembly.kind != kind
                        || assembly
                            .bytes
                            .len()
                            .checked_add(bytes.len())
                            .is_none_or(|total| total > MAX_WEBSOCKET_MESSAGE_BYTES)
                    {
                        Err(())
                    } else {
                        assembly.bytes.extend_from_slice(bytes);
                        assembly.held_quota = assembly.held_quota.saturating_add(chunk_len_u32);
                        if fin {
                            let finished = entry.inbound.take();
                            if let Some(finished) = finished {
                                entry.held_for_queued_tasks = entry
                                    .held_for_queued_tasks
                                    .saturating_add(finished.held_quota);
                                Ok(Some(finished))
                            } else {
                                Ok(None)
                            }
                        } else {
                            // Only replenish quota mid-message once no completed messages
                            // remain queued for JS delivery and the 2 MiB window is full,
                            // preventing deadlock on single messages in (2 MiB, 64 MiB]
                            // without weakening backpressure for queued small messages.
                            if entry.held_for_queued_tasks == 0
                                && entry.remaining_net_quota == 0
                                && let Some(assembly) = entry.inbound.as_mut()
                                && assembly.held_quota > 0
                            {
                                let release = assembly.held_quota;
                                assembly.held_quota = 0;
                                entry.remaining_net_quota =
                                    entry.remaining_net_quota.saturating_add(release);
                                #[expect(
                                    clippy::let_underscore_must_use,
                                    reason = "legacy unhandled send result"
                                )]
                                let _ = self.to_browser.send(RendererHostMsg::WebSocket(
                                    WebSocketHostRequest::AddReceiveQuota {
                                        socket_id,
                                        bytes: release,
                                    },
                                ));
                            }
                            Ok(None)
                        }
                    }
                };
                match action {
                    Ok(Some(finished)) => match finished.kind {
                        WebSocketMessageKind::Text => match String::from_utf8(finished.bytes) {
                            Ok(text) => out.push((
                                socket_id,
                                WebSocketEvent::TextMessage {
                                    data: text,
                                    quota_bytes: finished.held_quota,
                                },
                            )),
                            Err(_) => self.fail_locally(socket_id),
                        },
                        WebSocketMessageKind::Binary => out.push((
                            socket_id,
                            WebSocketEvent::BinaryMessage {
                                data: finished.bytes,
                                quota_bytes: finished.held_quota,
                            },
                        )),
                    },
                    Ok(None) => {}
                    Err(()) => self.fail_locally(socket_id),
                }
            }
            WebSocketClientEvent::Closing {
                socket_id,
                code,
                reason,
            } => {
                if self.sockets.contains_key(&socket_id) {
                    out.push((socket_id, WebSocketEvent::Closing { code, reason }));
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
                if let Some(entry) = self.sockets.remove(&socket_id) {
                    self.cancel_entry_blob_read(&entry);
                    out.push((
                        socket_id,
                        WebSocketEvent::Closed {
                            failed,
                            was_clean,
                            code,
                            reason,
                        },
                    ));
                }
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
        }
        out.extend(self.take_local_events());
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
        self.take_local_events()
    }

    /// Drains buffered synthetic local events scheduled via `wake_local`.
    pub(crate) fn take_local_events(&mut self) -> Vec<(u64, WebSocketEvent)> {
        self.local_wake_pending = false;
        std::mem::take(&mut self.local_events)
    }

    /// Cancels every active remote `Blob` read and sends `Abort` for every
    /// tracked WebSocket (called when a worker thread shuts down).
    pub(crate) fn abort_all(&mut self) {
        let entries: Vec<(u64, SocketEntry)> = self.sockets.drain().collect();
        for (socket_id, entry) in entries {
            self.cancel_entry_blob_read(&entry);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .to_browser
                .send(RendererHostMsg::WebSocket(WebSocketHostRequest::Abort {
                    socket_id,
                }));
        }
        self.blob_reads.clear();
        self.local_events.clear();
        self.local_wake_pending = false;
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
                if !entry.opened {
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
                                    data: BigBuffer::default(),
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
                                    data: BigBuffer::from(chunk),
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
        let fin = {
            let Some(entry) = self.sockets.get_mut(&socket_id) else {
                return false;
            };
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
                data: BigBuffer::from(bytes),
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

    fn fail_locally(&mut self, socket_id: u64) {
        if let Some(entry) = self.sockets.remove(&socket_id) {
            self.cancel_entry_blob_read(&entry);
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = self
                .to_browser
                .send(RendererHostMsg::WebSocket(WebSocketHostRequest::Abort {
                    socket_id,
                }));
        }
        self.push_local_closed(socket_id);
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
        match self
            .to_browser
            .send(RendererHostMsg::WebSocket(WebSocketHostRequest::Abort {
                socket_id: id,
            })) {
            // Not sent: the renderer goes, and its sockets in the browser
            // with it.
            Ok(()) | Err(_) => {}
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
        if !self.local_wake_pending {
            self.local_wake_pending = true;
            (self.wake_local)();
        }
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
            self.flush_retire_epoch();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    type TestManager = (
        Rc<RefCell<WebSocketManager>>,
        Rc<RefCell<BlobReaderManager>>,
        Arc<RendererBlobTransport>,
        crossbeam_channel::Receiver<protocol::renderer::Routed<RendererHostMsg>>,
        Arc<AtomicUsize>,
    );

    use dom::BlobData;
    use protocol::blob::{BlobClientEvent, WireBlobId};

    use super::*;
    use crate::blob::RendererBlobTransport;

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
            Box::new(move || {
                wakes_clone.store(
                    wakes_clone.load(Ordering::Relaxed).saturating_add(1),
                    Ordering::Relaxed,
                );
            }),
        );
        (manager, blob_readers, transport, rx, wakes)
    }

    #[test]
    fn remote_blob_streams_in_strict_fifo_before_following_text_and_close() {
        let (manager, blob_readers, transport, rx, _) = test_manager();
        let remote = transport.adopt_host_blob(WireBlobId::Host(9), 10, String::new());
        // Drain any registration message if emitted.
        while rx.try_recv().is_ok() {}

        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id: 7,
            loader: Some(1),
            url: "ws://example.test/chat".to_owned(),
            protocols: Vec::new(),
        });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Open { socket_id: 7, .. })
        ));
        let events = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Opened {
                socket_id: 7,
                protocol: String::new(),
                extensions: String::new(),
            });
        assert_eq!(events.len(), 1);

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
            }) => assert_eq!(data.as_bytes().as_ref(), b"hello"),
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
            }) => assert_eq!(data.as_bytes().as_ref(), b"world"),
            other => panic!("expected final binary blob fragment, got {other:?}"),
        }
        match rx.try_recv().unwrap().msg {
            RendererHostMsg::WebSocket(WebSocketHostRequest::SendChunk {
                kind: WebSocketMessageKind::Text,
                fin: true,
                data,
                ..
            }) => assert_eq!(data.as_bytes().as_ref(), b"after"),
            other => panic!("expected trailing text after remote blob, got {other:?}"),
        }
        match rx.try_recv().unwrap().msg {
            RendererHostMsg::WebSocket(WebSocketHostRequest::Close {
                code: Some(1000),
                reason,
                ..
            }) => assert_eq!(reason, "done"),
            other => panic!("expected trailing close after text, got {other:?}"),
        }
    }

    #[test]
    fn inbound_quota_holds_completed_messages_but_replenishes_oversized_single_message() {
        let (manager, _, _, rx, _) = test_manager();
        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id: 2,
            loader: Some(1),
            url: "ws://example.test/stream".to_owned(),
            protocols: Vec::new(),
        });
        let _ = rx.try_recv().unwrap();

        // A completed 256 KiB message withholds its quota until the DOM task runs.
        let chunk = vec![7u8; WEBSOCKET_CHUNK_BYTES];
        let delivered = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::MessageChunk {
                socket_id: 2,
                kind: WebSocketMessageKind::Binary,
                fin: true,
                data: BigBuffer::from(chunk.clone()),
            });
        assert!(matches!(
            delivered.as_slice(),
            [(2, WebSocketEvent::BinaryMessage { quota_bytes, .. })]
                if *quota_bytes == WEBSOCKET_CHUNK_BYTES as u32
        ));
        assert!(rx.try_recv().is_err());

        manager
            .borrow_mut()
            .handle_command(WebSocketCommand::AddReceiveQuota {
                socket_id: 2,
                bytes: WEBSOCKET_CHUNK_BYTES as u32,
            });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::AddReceiveQuota {
                socket_id: 2,
                bytes,
            }) if bytes == WEBSOCKET_CHUNK_BYTES as u32
        ));

        // A single incomplete message that consumes the full 2 MiB window while no
        // completed messages await JS delivery replenishes 2 MiB immediately so
        // messages in (2 MiB, 64 MiB] never deadlock.
        let chunks_per_window = WEBSOCKET_FLOW_WINDOW_BYTES as usize / WEBSOCKET_CHUNK_BYTES;
        for i in 0..chunks_per_window {
            let out = manager
                .borrow_mut()
                .on_client_event(WebSocketClientEvent::MessageChunk {
                    socket_id: 2,
                    kind: WebSocketMessageKind::Binary,
                    fin: false,
                    data: BigBuffer::from(chunk.clone()),
                });
            assert!(out.is_empty());
            if i + 1 < chunks_per_window {
                assert!(rx.try_recv().is_err());
            }
        }
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::AddReceiveQuota {
                socket_id: 2,
                bytes: WEBSOCKET_FLOW_WINDOW_BYTES,
            })
        ));
        let final_out = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::MessageChunk {
                socket_id: 2,
                kind: WebSocketMessageKind::Binary,
                fin: true,
                data: BigBuffer::from(vec![9u8; 16]),
            });
        assert!(matches!(
            final_out.as_slice(),
            [(2, WebSocketEvent::BinaryMessage { data, quota_bytes: 16 })]
                if data.len() == WEBSOCKET_FLOW_WINDOW_BYTES as usize + 16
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
        let events = manager.borrow_mut().take_local_events();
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
            manager.borrow_mut().take_local_events().as_slice(),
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
            manager.borrow_mut().take_local_events().as_slice(),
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

        manager.borrow_mut().handle_command(WebSocketCommand::Open {
            socket_id: 4,
            loader: Some(1),
            url: "ws://example.test/broken-blob".to_owned(),
            protocols: Vec::new(),
        });
        let _ = rx.try_recv().unwrap();
        let _ = manager
            .borrow_mut()
            .on_client_event(WebSocketClientEvent::Opened {
                socket_id: 4,
                protocol: String::new(),
                extensions: String::new(),
            });
        manager.borrow_mut().handle_command(WebSocketCommand::Send {
            socket_id: 4,
            payload: WebSocketSendPayload::Blob(BlobData::broken(12, String::new())),
        });
        assert!(matches!(
            rx.try_recv().unwrap().msg,
            RendererHostMsg::WebSocket(WebSocketHostRequest::Abort { socket_id: 4 })
        ));
        assert!(matches!(
            manager.borrow_mut().take_local_events().as_slice(),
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
    fn oversized_url_fails_locally_without_sending_ipc() {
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
            manager.borrow_mut().take_local_events().as_slice(),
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
                    reason: String::new(),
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
                reason: String::new(),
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
            Box::new(|| {}),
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
