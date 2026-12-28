//! Per-renderer outbound transport for browser-managed `Blob` capability
//! grants and per-thread incremental `ipc::data_pipe` stream draining.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use base::AtomicSequenceNumber;
use dom::{
    BlobBacking, BlobData, BodyData, BodyPart, FileInfo, MAX_REMOTE_BLOB_BYTE_LENGTH,
    MAX_REMOTE_BLOB_ITEMS, MAX_REMOTE_INLINE_UPLOAD_BYTES, RemoteBlob, RemoteBlobId,
    RemoteBlobPart, RemoteBlobTransport,
};
use dom_api::{BlobPullResult, BlobReadEvent, StreamPullResult, StreamSink};
use ipc::data_pipe::{Consumer, Read};
use protocol::blob::{
    BLOB_READ_CHUNK_BYTES, BlobClientEvent, BlobDataWire, BlobError, BlobHostRequest, BlobPartWire,
    BlobUrlData, MAX_BLOB_BYTE_LENGTH, MAX_BLOB_ITEMS, MAX_INLINE_BLOB_UPLOAD_BYTES,
    SerializedBlob, WireBlobId, WireFileInfo,
};
use protocol::control_channel::{BrowserSender, SendError};
use protocol::network::{PostData, RequestBody, RequestBodyPart, Upload};
use protocol::renderer::RendererHostMsg;
use protocol::request::{RequestIds, RequestOwner, Responder};
use protocol::{BigBuffer, WorkerToken};

const _: () = assert!(MAX_REMOTE_BLOB_BYTE_LENGTH == MAX_BLOB_BYTE_LENGTH);
const _: () = assert!(MAX_REMOTE_BLOB_ITEMS == MAX_BLOB_ITEMS);
const _: () = assert!(MAX_REMOTE_INLINE_UPLOAD_BYTES == MAX_INLINE_BLOB_UPLOAD_BYTES);

/// Maximum number of `64 KiB` chunks drained per event-loop turn before
/// yielding so `FileReader.abort()` and peer tasks remain responsive.
const MAX_CHUNKS_PER_DRAIN: usize = 16;

/// Converts a `dom`-layer remote blob handle identifier to its IPC wire form.
pub(crate) const fn to_wire_id(id: RemoteBlobId) -> WireBlobId {
    match id {
        RemoteBlobId::Host(raw) => WireBlobId::Host(raw),
        RemoteBlobId::Client(raw) => WireBlobId::Client(raw),
    }
}

/// Converts an IPC wire blob grant identifier into the `dom`-layer form.
pub(crate) const fn from_wire_id(id: WireBlobId) -> RemoteBlobId {
    match id {
        WireBlobId::Host(raw) => RemoteBlobId::Host(raw),
        WireBlobId::Client(raw) => RemoteBlobId::Client(raw),
    }
}

/// Serializes a structured-clone `Blob`/`File` side table for IPC, returning
/// both the wire descriptors and keep-alive [`RemoteBlob`] guards that the
/// caller must drop only after enqueueing the message on the ordered browser
/// channel. Returns `None` if entry count, byte length, or cumulative inline
/// byte limits are exceeded.
pub(crate) fn to_serialized_blobs(
    blobs: &[BlobData],
) -> Option<(Vec<SerializedBlob>, Vec<RemoteBlob>)> {
    if blobs.len() > MAX_BLOB_ITEMS {
        return None;
    }
    let mut inline_total: usize = 0;
    let mut wire = Vec::with_capacity(blobs.len());
    let mut guards = Vec::new();
    for blob in blobs {
        let size = blob.size();
        if size > MAX_BLOB_BYTE_LENGTH {
            return None;
        }
        let data = match blob.backing() {
            BlobBacking::InMemory { .. } => {
                let shared = blob.shared_bytes();
                inline_total = inline_total.checked_add(shared.len())?;
                if inline_total > MAX_INLINE_BLOB_UPLOAD_BYTES {
                    return None;
                }
                BlobDataWire::Data(shared.into())
            }
            BlobBacking::Remote { handle, range } => {
                if size == 0 {
                    BlobDataWire::Data(BigBuffer::default())
                } else {
                    let id = to_wire_id(handle.id());
                    if !id.is_valid() || range.start.checked_add(size).is_none() {
                        return None;
                    }
                    guards.push(handle.clone());
                    BlobDataWire::Blob {
                        id,
                        offset: range.start,
                        len: size,
                    }
                }
            }
            BlobBacking::Broken => BlobDataWire::Broken,
        };
        let file = blob.file().map(|info| WireFileInfo {
            name: info.name.clone(),
            last_modified: info.last_modified,
        });
        wire.push(SerializedBlob {
            size,
            content_type: blob.type_().to_owned(),
            file,
            data,
        });
    }
    Some((wire, guards))
}

/// Converts a browser-delivered `SerializedBlob` side table into [`BlobData`]
/// entries, immediately wrapping every valid wire grant into an RAII
/// [`RemoteBlob`] so early drops release the browser reference.
pub(crate) fn from_serialized_blobs(
    transport: Option<&Arc<RendererBlobTransport>>,
    blobs: Vec<SerializedBlob>,
) -> Vec<BlobData> {
    blobs
        .into_iter()
        .map(|entry| {
            let blob = match entry.data {
                BlobDataWire::Data(bytes) => {
                    BlobData::new(bytes.into_bytes().to_vec(), entry.content_type)
                }
                BlobDataWire::Blob { id, offset, len } => match transport {
                    Some(transport) if id.is_valid() => {
                        let shared: Arc<dyn RemoteBlobTransport> = Arc::clone(transport) as _;
                        let handle = RemoteBlob::new(from_wire_id(id), shared);
                        match offset.checked_add(len) {
                            Some(end) => {
                                BlobData::from_remote_range(handle, offset..end, entry.content_type)
                            }
                            None => {
                                drop(handle);
                                BlobData::broken(entry.size, entry.content_type)
                            }
                        }
                    }
                    _ => BlobData::broken(entry.size, entry.content_type),
                },
                BlobDataWire::Broken => BlobData::broken(entry.size, entry.content_type),
            };
            match entry.file {
                Some(info) => blob.with_file(FileInfo {
                    name: info.name,
                    last_modified: info.last_modified,
                }),
                None => blob,
            }
        })
        .collect()
}

/// Adopts every valid browser-exported `WireBlobId::Host` entry in `blobs`
/// into an RAII [`RemoteBlob`] guard without decoding the full descriptor.
pub(crate) fn adopt_wire_blob_guards(
    transport: Option<&Arc<RendererBlobTransport>>,
    blobs: &[SerializedBlob],
) -> Vec<RemoteBlob> {
    let Some(transport) = transport else {
        return Vec::new();
    };
    blobs
        .iter()
        .filter_map(|entry| match entry.data {
            BlobDataWire::Blob {
                id: id @ WireBlobId::Host(_),
                ..
            } if id.is_valid() => {
                let shared: Arc<dyn RemoteBlobTransport> = Arc::clone(transport) as _;
                Some(RemoteBlob::new(from_wire_id(id), shared))
            }
            _ => None,
        })
        .collect()
}

/// Releases browser-exported host grants attached to a discarded inbound wire
/// payload.
pub(crate) fn drop_unadopted_blobs(
    transport: Option<&Arc<RendererBlobTransport>>,
    blobs: &[SerializedBlob],
) {
    drop(adopt_wire_blob_guards(transport, blobs));
}

/// Takes and adopts a [`protocol::renderer::HistoryEntryParams`]'s serialized
/// state and blob side table immediately at message receipt so discarded
/// commits and failed traversals never leak host grants.
pub(crate) fn adopt_history_state(
    transport: &Arc<RendererBlobTransport>,
    history: &mut protocol::renderer::HistoryEntryParams,
) -> Option<dom::StoredSerializedValue> {
    let blobs = from_serialized_blobs(
        Some(transport),
        std::mem::take(&mut history.blobs).into_inner(),
    );
    history
        .state
        .take()
        .map(|bytes| dom::StoredSerializedValue {
            bytes: bytes.into_bytes().to_vec(),
            blobs,
        })
}

/// Attaches `blobs` onto an outbound IndexedDB `Put` or `CursorUpdate` op and
/// encodes [`protocol::indexed_db::BoundedIdbOp`] once right before sending
/// over IPC, returning keep-alive [`RemoteBlob`] guards that the caller must
/// drop only after enqueueing the message on the ordered browser channel.
///
/// When blob limits are exceeded (`to_serialized_blobs` returns `None`),
/// attaches a single [`BlobDataWire::Broken`] entry so `IndexedDbHost` fails
/// the operation cleanly with `UnknownError` instead of dropping the message
/// and stalling the transaction. If the encoded `IdbWireOp` itself exceeds
/// `MAX_IDB_OP_WIRE_BYTES`, drops the guards and returns `Err(IdbNotSent)` so
/// the caller fails the request locally (and aborts the transaction for
/// request-less internal steps) without hitting a channel limit.
pub(crate) fn pack_idb_host_request(
    request: dom_api::OutboundIdbRequest,
) -> (
    Result<protocol::indexed_db::IdbHostRequest, IdbNotSent>,
    Vec<RemoteBlob>,
) {
    use protocol::indexed_db::{BoundedIdbOp, IdbHostRequest, IdbWireOp};

    match request {
        dom_api::OutboundIdbRequest::Ready(wire) => (Ok(wire), Vec::new()),
        dom_api::OutboundIdbRequest::SubmitOp {
            source,
            transaction_id,
            request_id,
            mut op,
            blobs,
        } => {
            let guards = if blobs.is_empty() {
                Vec::new()
            } else if let IdbWireOp::Put {
                blobs: wire_slot, ..
            }
            | IdbWireOp::CursorUpdate {
                blobs: wire_slot, ..
            } = &mut op
            {
                match to_serialized_blobs(&blobs) {
                    Some((encoded, guards)) => {
                        *wire_slot = encoded;
                        guards
                    }
                    None => {
                        *wire_slot = vec![SerializedBlob {
                            size: 0,
                            content_type: String::new(),
                            file: None,
                            data: BlobDataWire::Broken,
                        }];
                        Vec::new()
                    }
                }
            } else {
                Vec::new()
            };
            match BoundedIdbOp::try_encode(&op) {
                Ok(bounded_op) => (
                    Ok(IdbHostRequest::SubmitOp {
                        source,
                        transaction_id,
                        request_id,
                        op: bounded_op,
                    }),
                    guards,
                ),
                Err(_) => {
                    drop(guards);
                    let failed = if request_id == 0 {
                        IdbNotSent {
                            id: transaction_id,
                            abort: Some((source, transaction_id)),
                        }
                    } else {
                        IdbNotSent {
                            id: request_id,
                            abort: None,
                        }
                    };
                    (Err(failed), Vec::new())
                }
            }
        }
    }
}

/// What fails if an IndexedDB request isn't sent ([`idb_not_sent`]).
#[derive(Debug)]
pub(crate) struct IdbNotSent {
    /// The request numbered so: the request, or the transaction a step of
    /// its own (a backfill, its commit or abort) is of.
    pub(crate) id: u64,
    /// The transaction to abort in the browser, which waits on the step.
    pub(crate) abort: Option<(protocol::indexed_db::IdbSource, u64)>,
}

impl IdbNotSent {
    /// What tells the browser to let go of the transaction that waits on
    /// the step that wasn't sent.
    pub(crate) fn abort_request(&self) -> Option<protocol::indexed_db::IdbHostRequest> {
        let (source, transaction_id) = self.abort?;
        Some(protocol::indexed_db::IdbHostRequest::AbortTransaction {
            source,
            transaction_id,
            error: protocol::indexed_db::IdbWireError::unknown_empty(),
        })
    }
}

/// What fails if `request` isn't sent (the channel refuses one longer than
/// a message may be): none for one nothing waits on (acknowledging a
/// `versionchange`, closing a connection, forgetting a scope).
pub(crate) fn idb_not_sent(request: &protocol::indexed_db::IdbHostRequest) -> Option<IdbNotSent> {
    use protocol::indexed_db::IdbHostRequest;
    let (id, abort) = match *request {
        IdbHostRequest::Databases { request_id, .. }
        | IdbHostRequest::Open { request_id, .. }
        | IdbHostRequest::DeleteDatabase { request_id, .. } => (request_id, None),
        // A backfill, numbered 0, is the transaction's own step.
        IdbHostRequest::SubmitOp {
            source,
            transaction_id,
            request_id: 0,
            ..
        }
        | IdbHostRequest::CommitTransaction {
            source,
            transaction_id,
        } => (transaction_id, Some((source, transaction_id))),
        IdbHostRequest::SubmitOp { request_id, .. } => (request_id, None),
        IdbHostRequest::BeginTransaction { transaction_id, .. }
        | IdbHostRequest::AbortTransaction { transaction_id, .. } => (transaction_id, None),
        IdbHostRequest::AckVersionChange { .. }
        | IdbHostRequest::CloseConnection { .. }
        | IdbHostRequest::ForgetScope { .. }
        | IdbHostRequest::AckResults { .. } => return None,
    };
    Some(IdbNotSent { id, abort })
}

/// Default renderer-side cap on unacknowledged in-flight IndexedDB `SubmitOp`
/// payload bytes before holding additional ops in the renderer sandbox queue
/// (32 MiB — half of the browser's 64 MiB per-renderer queue limit).
pub(crate) const IDB_SUBMIT_THROTTLE_MAX_BYTES: usize = 32 * 1024 * 1024;

/// Default renderer-side cap on unacknowledged in-flight IndexedDB `SubmitOp`
/// count before holding additional ops in the renderer sandbox queue.
pub(crate) const IDB_SUBMIT_THROTTLE_MAX_OPS: usize = 1_024;

struct QueuedIdbRequest {
    scope_id: u64,
    transaction_id: u64,
    request_id: u64,
    estimated_bytes: usize,
    request: dom_api::OutboundIdbRequest,
}

/// Per-thread outbound IndexedDB `SubmitOp` throttle that caps in-flight
/// unacknowledged `SubmitOp` payload bytes and count sent to the browser,
/// holding excess ops (and dependent `CommitTransaction` calls) in FIFO order
/// inside renderer sandbox memory until existing `OpResult` / transaction-end
/// events free window space.
pub(crate) struct IdbSubmitThrottle {
    to_browser: BrowserSender,
    on_not_sent: NotSent,
    max_bytes: usize,
    max_ops: usize,
    in_flight: HashMap<(u64, u64, u64), usize>,
    in_flight_bytes: usize,
    queued: VecDeque<QueuedIdbRequest>,
    queued_per_tx: HashMap<(u64, u64), usize>,
}

impl IdbSubmitThrottle {
    pub(crate) fn new(to_browser: BrowserSender, on_not_sent: NotSent) -> Self {
        Self::with_limits(
            to_browser,
            on_not_sent,
            IDB_SUBMIT_THROTTLE_MAX_BYTES,
            IDB_SUBMIT_THROTTLE_MAX_OPS,
        )
    }

    pub(crate) fn with_limits(
        to_browser: BrowserSender,
        on_not_sent: NotSent,
        max_bytes: usize,
        max_ops: usize,
    ) -> Self {
        Self {
            to_browser,
            on_not_sent,
            max_bytes,
            max_ops,
            in_flight: HashMap::new(),
            in_flight_bytes: 0,
            queued: VecDeque::new(),
            queued_per_tx: HashMap::new(),
        }
    }

    /// Sends `request` immediately when within the in-flight window, or holds
    /// it in FIFO order until earlier `SubmitOp`s receive `OpResult`.
    pub(crate) fn send(&mut self, request: dom_api::OutboundIdbRequest) {
        use protocol::indexed_db::IdbHostRequest;

        match &request {
            dom_api::OutboundIdbRequest::Ready(IdbHostRequest::AbortTransaction {
                source,
                transaction_id,
                ..
            }) => {
                let scope_id = idb_source_scope_id(*source);
                let tx_id = *transaction_id;
                self.drop_queued_tx(scope_id, tx_id);
                self.send_untracked(request);
                self.flush();
            }
            dom_api::OutboundIdbRequest::Ready(IdbHostRequest::ForgetScope { scope_id }) => {
                let scope = *scope_id;
                self.drop_scope(scope);
                self.send_untracked(request);
                self.flush();
            }
            dom_api::OutboundIdbRequest::Ready(IdbHostRequest::CommitTransaction {
                source,
                transaction_id,
            }) => {
                let scope_id = idb_source_scope_id(*source);
                let tx_id = *transaction_id;
                if self.queued_per_tx.contains_key(&(scope_id, tx_id)) {
                    self.enqueue(QueuedIdbRequest {
                        scope_id,
                        transaction_id: tx_id,
                        request_id: 0,
                        estimated_bytes: 0,
                        request,
                    });
                } else {
                    self.send_untracked(request);
                }
            }
            dom_api::OutboundIdbRequest::SubmitOp {
                source,
                transaction_id,
                request_id,
                op,
                blobs,
            } => {
                let scope_id = idb_source_scope_id(*source);
                let tx_id = *transaction_id;
                let req_id = *request_id;
                let estimated_bytes = outbound_submit_op_bytes(op, blobs);
                let tx_has_queued = self.queued_per_tx.contains_key(&(scope_id, tx_id));
                let must_queue = tx_has_queued
                    || (req_id != 0
                        && (!self.queued.is_empty() || !self.can_send_op(estimated_bytes)));
                if must_queue {
                    self.enqueue(QueuedIdbRequest {
                        scope_id,
                        transaction_id: tx_id,
                        request_id: req_id,
                        estimated_bytes,
                        request,
                    });
                } else {
                    self.send_submit_op_now(scope_id, tx_id, req_id, estimated_bytes, request);
                }
            }
            dom_api::OutboundIdbRequest::Ready(_) => {
                self.send_untracked(request);
            }
        }
    }

    /// Settles in-flight accounting on inbound browser IndexedDB events and
    /// flushes queued requests whenever window space opens up.
    pub(crate) fn on_client_event(
        &mut self,
        scope_id: u64,
        event: &protocol::indexed_db::IdbClientEvent,
    ) {
        use protocol::indexed_db::IdbClientEvent;

        match event {
            IdbClientEvent::OpResult {
                transaction_id,
                request_id,
                ..
            } => {
                if let Some(bytes) =
                    self.in_flight
                        .remove(&(scope_id, *transaction_id, *request_id))
                {
                    self.in_flight_bytes = self.in_flight_bytes.saturating_sub(bytes);
                    self.flush();
                }
            }
            IdbClientEvent::TransactionComplete { transaction_id } => {
                if self.release_in_flight_tx(scope_id, *transaction_id) {
                    self.flush();
                }
            }
            IdbClientEvent::TransactionAbort { transaction_id, .. } => {
                let freed = self.release_in_flight_tx(scope_id, *transaction_id);
                let dropped = self.drop_queued_tx(scope_id, *transaction_id);
                if freed || dropped {
                    self.flush();
                }
            }
            _ => {}
        }
    }

    /// Settles any in-flight `SubmitOp` whose `request_id` or `transaction_id`
    /// matches a `RendererMsg::RequestFailed` notification.
    pub(crate) fn on_request_failed(&mut self, id: u64) {
        let mut freed = 0_usize;
        let before = self.in_flight.len();
        self.in_flight.retain(|&(_, tx_id, req_id), &mut bytes| {
            if req_id == id || tx_id == id {
                freed = freed.saturating_add(bytes);
                false
            } else {
                true
            }
        });
        if self.in_flight.len() != before {
            self.in_flight_bytes = self.in_flight_bytes.saturating_sub(freed);
            self.flush();
        }
    }

    fn can_send_op(&self, estimated_bytes: usize) -> bool {
        if self.in_flight.is_empty() {
            return true;
        }
        if self.in_flight.len() >= self.max_ops {
            return false;
        }
        self.in_flight_bytes
            .checked_add(estimated_bytes)
            .is_some_and(|total| total <= self.max_bytes)
    }

    fn enqueue(&mut self, item: QueuedIdbRequest) {
        let count = self
            .queued_per_tx
            .entry((item.scope_id, item.transaction_id))
            .or_insert(0);
        *count = count.saturating_add(1);
        self.queued.push_back(item);
    }

    fn decrement_queued_tx(&mut self, scope_id: u64, transaction_id: u64) {
        let empty = if let Some(count) = self.queued_per_tx.get_mut(&(scope_id, transaction_id)) {
            *count = count.saturating_sub(1);
            *count == 0
        } else {
            false
        };
        if empty {
            self.queued_per_tx.remove(&(scope_id, transaction_id));
        }
    }

    fn drop_queued_tx(&mut self, scope_id: u64, transaction_id: u64) -> bool {
        if self
            .queued_per_tx
            .remove(&(scope_id, transaction_id))
            .is_none()
        {
            return false;
        }
        self.queued
            .retain(|item| !(item.scope_id == scope_id && item.transaction_id == transaction_id));
        true
    }

    fn drop_scope(&mut self, scope_id: u64) {
        self.queued.retain(|item| item.scope_id != scope_id);
        self.queued_per_tx.retain(|&(s, _), _| s != scope_id);
        let mut freed = 0_usize;
        self.in_flight.retain(|&(s, _, _), &mut bytes| {
            if s == scope_id {
                freed = freed.saturating_add(bytes);
                false
            } else {
                true
            }
        });
        self.in_flight_bytes = self.in_flight_bytes.saturating_sub(freed);
    }

    fn release_in_flight_tx(&mut self, scope_id: u64, transaction_id: u64) -> bool {
        let before = self.in_flight.len();
        let mut freed = 0_usize;
        self.in_flight.retain(|&(s, tx, _), &mut bytes| {
            if s == scope_id && tx == transaction_id {
                freed = freed.saturating_add(bytes);
                false
            } else {
                true
            }
        });
        if self.in_flight.len() != before {
            self.in_flight_bytes = self.in_flight_bytes.saturating_sub(freed);
            true
        } else {
            false
        }
    }

    fn flush(&mut self) {
        while let Some(front) = self.queued.front() {
            let needs_window =
                matches!(front.request, dom_api::OutboundIdbRequest::SubmitOp { .. })
                    && front.request_id != 0;
            if needs_window && !self.can_send_op(front.estimated_bytes) {
                break;
            }
            let Some(item) = self.queued.pop_front() else {
                break;
            };
            self.decrement_queued_tx(item.scope_id, item.transaction_id);
            if matches!(item.request, dom_api::OutboundIdbRequest::SubmitOp { .. }) {
                self.send_submit_op_now(
                    item.scope_id,
                    item.transaction_id,
                    item.request_id,
                    item.estimated_bytes,
                    item.request,
                );
            } else {
                self.send_untracked(item.request);
            }
        }
    }

    fn send_submit_op_now(
        &mut self,
        scope_id: u64,
        transaction_id: u64,
        request_id: u64,
        estimated_bytes: usize,
        request: dom_api::OutboundIdbRequest,
    ) {
        if self.send_untracked(request) && request_id != 0 {
            if let Some(prev) = self
                .in_flight
                .insert((scope_id, transaction_id, request_id), estimated_bytes)
            {
                self.in_flight_bytes = self.in_flight_bytes.saturating_sub(prev);
            }
            self.in_flight_bytes = self.in_flight_bytes.saturating_add(estimated_bytes);
        }
    }

    fn send_untracked(&mut self, request: dom_api::OutboundIdbRequest) -> bool {
        let (packed, guards) = pack_idb_host_request(request);
        let (error, failed) = match packed {
            Ok(wire_request) => {
                let failed = idb_not_sent(&wire_request);
                let sent = self
                    .to_browser
                    .send(RendererHostMsg::IndexedDb(wire_request));
                drop(guards);
                match (sent, failed) {
                    (Ok(()), _) => return true,
                    (Err(error), Some(failed)) => (error, failed),
                    (Err(_), None) => return false,
                }
            }
            Err(failed) => {
                drop(guards);
                (SendError::Refused, failed)
            }
        };
        if let Some(abort) = failed.abort_request()
            && let Err(abort_err) = self.to_browser.send(RendererHostMsg::IndexedDb(abort))
        {
            tracing::debug!(?abort_err, "an IndexedDB abort was not sent");
        }
        (self.on_not_sent)(failed.id, error);
        false
    }
}

fn idb_source_scope_id(source: protocol::indexed_db::IdbSource) -> u64 {
    match source {
        protocol::indexed_db::IdbSource::Document { scope_id, .. } => scope_id,
        protocol::indexed_db::IdbSource::Worker { .. } => 0,
    }
}

fn outbound_submit_op_bytes(op: &protocol::indexed_db::IdbWireOp, blobs: &[BlobData]) -> usize {
    use protocol::indexed_db::{IdbKeyPath, IdbWireIndexKey, IdbWireOp};

    fn key_path_bytes(kp: &IdbKeyPath) -> usize {
        match kp {
            IdbKeyPath::Single(s) => s.0.len().saturating_mul(2),
            IdbKeyPath::Sequence(items) => items
                .iter()
                .map(|s| s.0.len().saturating_mul(2))
                .fold(0_usize, usize::saturating_add),
        }
    }

    fn wire_idx_bytes(key: &IdbWireIndexKey) -> usize {
        match key {
            IdbWireIndexKey::Exact(k) => k.as_bytes().len(),
            IdbWireIndexKey::GeneratedPrimaryKey => 8,
            IdbWireIndexKey::Array(items) => items
                .iter()
                .map(wire_idx_bytes)
                .fold(0_usize, usize::saturating_add),
        }
    }

    let inline_blobs = blobs
        .iter()
        .map(|b| match b.backing() {
            BlobBacking::InMemory { .. } => usize::try_from(b.size()).unwrap_or(usize::MAX),
            BlobBacking::Remote { .. } | BlobBacking::Broken => 0,
        })
        .fold(0_usize, usize::saturating_add);

    match op {
        IdbWireOp::CreateObjectStore { name, key_path, .. } => name
            .0
            .len()
            .saturating_mul(2)
            .saturating_add(key_path.as_ref().map_or(0, key_path_bytes)),
        IdbWireOp::RenameObjectStore { new_name, .. } | IdbWireOp::RenameIndex { new_name, .. } => {
            new_name.0.len().saturating_mul(2)
        }
        IdbWireOp::CreateIndex { name, key_path, .. } => name
            .0
            .len()
            .saturating_mul(2)
            .saturating_add(key_path_bytes(key_path)),
        IdbWireOp::PopulateIndex { entries, .. } => entries
            .iter()
            .map(|e| {
                e.primary_key.as_bytes().len().saturating_add(
                    e.keys
                        .iter()
                        .map(|k| k.as_bytes().len())
                        .fold(0_usize, usize::saturating_add),
                )
            })
            .fold(0_usize, usize::saturating_add),
        IdbWireOp::Put {
            key,
            value,
            index_keys,
            ..
        } => {
            let k_len = key.as_ref().map_or(0, |k| k.as_bytes().len());
            let idx_len = index_keys
                .iter()
                .flat_map(|e| e.keys.iter())
                .map(wire_idx_bytes)
                .fold(0_usize, usize::saturating_add);
            k_len
                .saturating_add(value.len())
                .saturating_add(inline_blobs)
                .saturating_add(idx_len)
        }
        IdbWireOp::CursorUpdate {
            value, index_keys, ..
        } => {
            let idx_len = index_keys
                .iter()
                .flat_map(|e| e.keys.iter())
                .map(|k| k.as_bytes().len())
                .fold(0_usize, usize::saturating_add);
            value
                .len()
                .saturating_add(inline_blobs)
                .saturating_add(idx_len)
        }
        IdbWireOp::Delete { range, .. }
        | IdbWireOp::Get { range, .. }
        | IdbWireOp::GetKey { range, .. }
        | IdbWireOp::GetAll { range, .. }
        | IdbWireOp::GetAllKeys { range, .. }
        | IdbWireOp::Count { range, .. }
        | IdbWireOp::OpenCursor { range, .. } => range.encoded_len().unwrap_or(usize::MAX),
        IdbWireOp::CursorContinue {
            key, primary_key, ..
        } => key
            .as_ref()
            .map_or(0, |k| k.as_bytes().len())
            .saturating_add(primary_key.as_ref().map_or(0, |k| k.as_bytes().len())),
        IdbWireOp::DeleteObjectStore { .. }
        | IdbWireOp::DeleteIndex { .. }
        | IdbWireOp::Clear { .. }
        | IdbWireOp::ScanStoreRecords { .. }
        | IdbWireOp::CursorAdvance { .. }
        | IdbWireOp::CursorDelete { .. } => 0,
    }
}

/// What answers the browser's `VersionChange` (its request of the renderer
/// by `browser_request_id`): the connection's ack, which its thread sends;
/// let go of unanswered, the browser hears the request failed.
#[derive(Debug)]
struct VersionChangeAnswer(Responder<BrowserSender>);

impl dom_api::IdbEventAnswer for VersionChangeAnswer {
    fn answered(self: Box<Self>) {
        // The ack is the answer, sent on its own way.
        self.0.forget();
    }
}

/// Immediately extracts and adopts every `SerializedBlob` attached to an
/// inbound [`protocol::indexed_db::IdbClientEvent`] in record order so dropping
/// the event on a torn-down or inactive context deterministically releases all
/// browser-exported host grants. A `VersionChange`, which the browser waits
/// on, gets what answers it as it comes, so the browser hears whichever way
/// it goes.
pub(crate) fn adopt_idb_client_event(
    transport: Option<&Arc<RendererBlobTransport>>,
    event: protocol::indexed_db::IdbClientEvent,
) -> dom_api::AdoptedIdbEvent {
    use protocol::indexed_db::{IdbClientEvent, IdbWireError, IdbWireOpResult};

    match event {
        IdbClientEvent::OpResult {
            transaction_id,
            request_id,
            result,
        } => {
            let mut record_blobs = Vec::new();
            let mut decoded = result.and_then(|wire| {
                wire.decode()
                    .map_err(|_| IdbWireError::unknown("corrupt IndexedDB result"))
            });
            if let Ok(op_result) = &mut decoded {
                match op_result {
                    IdbWireOpResult::OptionalValue(Some(entry)) => {
                        record_blobs.push(from_serialized_blobs(
                            transport,
                            std::mem::take(&mut entry.blobs),
                        ));
                    }
                    IdbWireOpResult::OptionalRecord(Some(record)) => {
                        record_blobs.push(from_serialized_blobs(
                            transport,
                            std::mem::take(&mut record.blobs),
                        ));
                    }
                    IdbWireOpResult::Values(entries) => {
                        record_blobs.reserve(entries.len());
                        for entry in entries {
                            record_blobs.push(from_serialized_blobs(
                                transport,
                                std::mem::take(&mut entry.blobs),
                            ));
                        }
                    }
                    IdbWireOpResult::Records(records) => {
                        record_blobs.reserve(records.len());
                        for record in records {
                            record_blobs.push(from_serialized_blobs(
                                transport,
                                std::mem::take(&mut record.blobs),
                            ));
                        }
                    }
                    IdbWireOpResult::Cursor(Some(cursor)) => {
                        record_blobs.push(from_serialized_blobs(
                            transport,
                            std::mem::take(&mut cursor.blobs),
                        ));
                    }
                    IdbWireOpResult::Unit
                    | IdbWireOpResult::Key(_)
                    | IdbWireOpResult::OptionalValue(None)
                    | IdbWireOpResult::OptionalRecord(None)
                    | IdbWireOpResult::OptionalKey(_)
                    | IdbWireOpResult::Keys(_)
                    | IdbWireOpResult::Count(_)
                    | IdbWireOpResult::Cursor(None) => {}
                }
            }
            dom_api::AdoptedIdbEvent {
                event: dom_api::AdoptedIdbEventKind::OpResult {
                    transaction_id,
                    request_id,
                    result: decoded,
                },
                record_blobs,
                answer: None,
            }
        }
        other => {
            let answer = match (&other, transport) {
                (
                    IdbClientEvent::VersionChange {
                        browser_request_id, ..
                    },
                    Some(transport),
                ) => Some(Box::new(VersionChangeAnswer(Responder::new(
                    transport.to_browser.clone(),
                    *browser_request_id,
                    RequestOwner::IndexedDb,
                ))) as Box<dyn dom_api::IdbEventAnswer>),
                _ => None,
            };
            dom_api::AdoptedIdbEvent {
                event: dom_api::AdoptedIdbEventKind::Wire(other),
                record_blobs: Vec::new(),
                answer,
            }
        }
    }
}

/// Releases every browser-exported host grant carried by a discarded inbound
/// IndexedDB client event.
pub(crate) fn drop_unadopted_idb_event(
    transport: Option<&Arc<RendererBlobTransport>>,
    event: protocol::indexed_db::IdbClientEvent,
) {
    drop(adopt_idb_client_event(transport, event));
}

/// Serializes `data` for `RendererHostMsg::RegisterBlobUrl` without reading
/// remote blob bytes back into the renderer: one this renderer keeps the
/// browser pulls through a getter of the bytes it shares, not copied.
pub(crate) fn to_blob_url_data(data: &BlobData) -> BlobUrlData {
    match data.backing() {
        BlobBacking::InMemory { .. } => BlobUrlData::Getter(ipc::getter::Getter::new(
            bytes::Bytes::from_owner(data.shared_bytes()),
        )),
        BlobBacking::Remote { handle, range } => BlobUrlData::Blob {
            id: to_wire_id(handle.id()),
            offset: range.start,
            len: data.size(),
        },
        BlobBacking::Broken => BlobUrlData::Broken,
    }
}

// A keepalive request (a beacon is one) is sent even once its renderer is
// gone, when nothing is left here to pull from: its body is all in the
// message, as the keepalive bodies a context has in flight are 64 KiB at
// most, which the message carries.
const _: () = assert!(dom::MAX_KEEPALIVE_BYTES <= protocol::network::MAX_INLINE_UPLOAD_BYTES);

/// A request's body as it goes to the browser: of its bytes, the message
/// carries 64 KiB, and the rest stay here, not copied, for the browser to
/// pull. `None` past [`MAX_BLOB_ITEMS`] parts, so the caller fails the
/// request locally without sending an invalid message.
pub(crate) fn to_request_body(body: &BodyData) -> Option<RequestBody> {
    let bytes = |bytes: &Arc<[u8]>| Upload::Data(Arc::clone(bytes).into());
    match body {
        BodyData::Bytes(whole) => RequestBody::of([bytes(whole)]),
        BodyData::Parts { parts, .. } => RequestBody::of(parts.iter().map(|part| match part {
            BodyPart::Bytes(part) => bytes(part),
            BodyPart::Remote { handle, range } => Upload::Blob {
                id: to_wire_id(handle.id()),
                offset: range.start,
                len: range.end.saturating_sub(range.start),
            },
        })),
        BodyData::Broken => RequestBody::of([Upload::Broken]),
    }
}

/// Converts a structured [`BodyData`] into IPC upload body parts for a
/// form's `POST` carrying browser-managed or broken blobs. Returns `None` when the body
/// exceeds [`MAX_BLOB_ITEMS`] or [`MAX_INLINE_BLOB_UPLOAD_BYTES`] so the
/// caller fails the request locally without sending an invalid message.
pub(crate) fn to_request_body_parts(body: &BodyData) -> Option<Vec<RequestBodyPart>> {
    if body.part_count() > MAX_BLOB_ITEMS
        || body
            .inline_bytes_len()
            .is_none_or(|len| len > MAX_INLINE_BLOB_UPLOAD_BYTES)
    {
        return None;
    }
    Some(match body {
        BodyData::Bytes(bytes) => vec![RequestBodyPart::Data(BigBuffer::copy_from_slice(bytes))],
        BodyData::Parts { parts, .. } => parts
            .iter()
            .map(|part| match part {
                BodyPart::Bytes(bytes) => RequestBodyPart::Data(BigBuffer::copy_from_slice(bytes)),
                BodyPart::Remote { handle, range } => RequestBodyPart::Blob {
                    id: to_wire_id(handle.id()),
                    offset: range.start,
                    len: range.end.saturating_sub(range.start),
                },
            })
            .collect(),
        BodyData::Broken => vec![RequestBodyPart::Broken],
    })
}

/// Encodes an HTML `<form method="post">` body into [`PostData`], returning
/// `None` if the body exceeds [`MAX_BLOB_ITEMS`] or
/// [`protocol::network::MAX_FORM_POST_BODY_BYTES`].
pub(crate) fn to_post_data(content_type: String, body: &BodyData) -> Option<PostData> {
    if body.part_count() > MAX_BLOB_ITEMS
        || body
            .inline_bytes_len()
            .is_none_or(|len| len > protocol::network::MAX_FORM_POST_BODY_BYTES)
    {
        return None;
    }
    Some(match body {
        BodyData::Bytes(bytes) => PostData::inline(content_type, BigBuffer::copy_from_slice(bytes)),
        BodyData::Parts { .. } | BodyData::Broken => PostData {
            content_type,
            body: BigBuffer::default(),
            parts: to_request_body_parts(body)?,
            resolved_token: None,
        },
    })
}

/// Shared outbound Blob registry transport backed by one renderer instance's
/// sequence-ordered [`BrowserSender`].
///
/// One `Arc<RendererBlobTransport>` is shared by the renderer main thread and
/// all of its worker threads so `Client` alias IDs remain unique within the
/// browser's per-renderer table. `register_composite` submits
/// `BlobHostRequest::Register` before returning the alias, and `drop_blob`
/// sends directly from whichever thread drops the final [`RemoteBlob`] clone.
pub(crate) struct RendererBlobTransport {
    to_browser: BrowserSender,
    next_client_id: AtomicSequenceNumber<u64>,
    /// The renderer's count of requests waiting for the browser's answer:
    /// what numbers a read and each thread's `WebSocket`s, as every such
    /// request, so the browser tells one failed by its number alone.
    request_ids: Arc<RequestIds>,
    /// Shared across the main thread and every worker thread in one renderer
    /// so `BroadcastChannel` ids never collide on the single browser control
    /// channel.
    next_broadcast_channel_id: Arc<AtomicSequenceNumber<u64>>,
    /// Shared process-local attachment table keeping in-flight same-renderer
    /// `BroadcastChannel` payloads alive until `ReleaseLocalAttachment`.
    broadcast_attachments: Arc<crate::broadcast_channel::LocalBroadcastAttachments>,
}

impl RendererBlobTransport {
    /// Creates a per-renderer transport sending Blob registry IPC messages on
    /// `to_browser`.
    pub(crate) fn new(to_browser: BrowserSender, request_ids: Arc<RequestIds>) -> Self {
        Self {
            to_browser,
            next_client_id: AtomicSequenceNumber::<u64>::starting_at(1),
            request_ids,
            next_broadcast_channel_id: Arc::new(AtomicSequenceNumber::<u64>::starting_at(1)),
            broadcast_attachments: Arc::new(
                crate::broadcast_channel::LocalBroadcastAttachments::default(),
            ),
        }
    }

    /// Where a thread's `WebSocket`s take their ids: the renderer's count of
    /// requests.
    pub(crate) fn websocket_ids(&self) -> dom::WebSocketIds {
        let ids = Arc::clone(&self.request_ids);
        Box::new(move || ids.next())
    }

    /// Where a thread's IndexedDB requests and transactions take their
    /// numbers: the renderer's count of requests.
    pub(crate) fn indexed_db_ids(&self) -> dom_api::IndexedDbIds {
        let ids = Arc::clone(&self.request_ids);
        Box::new(move || ids.next())
    }

    /// Returns this renderer's shared `BroadcastChannel` identifier allocator.
    pub(crate) fn broadcast_channel_ids(&self) -> Arc<AtomicSequenceNumber<u64>> {
        Arc::clone(&self.next_broadcast_channel_id)
    }

    /// Returns this renderer's shared local `BroadcastChannel` attachment table.
    pub(crate) fn broadcast_attachments(
        &self,
    ) -> &Arc<crate::broadcast_channel::LocalBroadcastAttachments> {
        &self.broadcast_attachments
    }

    /// Adopts one browser-exported capability grant into a [`BlobData`].
    pub(crate) fn adopt_host_blob(
        self: &Arc<Self>,
        id: WireBlobId,
        size: u64,
        type_: String,
    ) -> BlobData {
        let transport: Arc<dyn RemoteBlobTransport> = Arc::clone(self) as _;
        BlobData::from_remote(RemoteBlob::new(from_wire_id(id), transport), size, type_)
    }

    /// Sends a streaming range-read request: its number, and whether it
    /// went.
    pub(crate) fn request_read(
        &self,
        worker: Option<WorkerToken>,
        id: RemoteBlobId,
        offset: u64,
        len: u64,
    ) -> (u64, Result<(), SendError>) {
        let request_id = self.request_ids.next();
        let sent = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Read {
                request_id,
                worker,
                id: to_wire_id(id),
                offset,
                len,
            }));
        (request_id, sent)
    }

    /// Sends a `web_tests`-only request to export a named fixture blob: its
    /// number, and whether it went.
    pub(crate) fn acquire_test_blob(
        &self,
        worker: Option<WorkerToken>,
        name: String,
    ) -> (u64, Result<(), SendError>) {
        let request_id = self.request_ids.next();
        let sent = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::AcquireTestBlob {
                request_id,
                worker,
                name,
            }));
        (request_id, sent)
    }
}

impl RemoteBlobTransport for RendererBlobTransport {
    fn register_composite(&self, parts: Vec<RemoteBlobPart>) -> Option<RemoteBlobId> {
        if parts.len() > MAX_BLOB_ITEMS {
            return None;
        }
        let client_id = self.next_client_id.get_next();
        let wire_parts = parts
            .into_iter()
            .map(|part| match part {
                RemoteBlobPart::Data(bytes) => BlobPartWire::Data(BigBuffer::from(bytes)),
                RemoteBlobPart::Blob { id, offset, len } => BlobPartWire::Blob {
                    id: to_wire_id(id),
                    offset,
                    len,
                },
            })
            .collect();
        self.to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Register {
                client_id,
                parts: wire_parts,
            }))
            .ok()?;
        Some(RemoteBlobId::Client(client_id))
    }

    fn drop_blob(&self, id: RemoteBlobId) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "legacy unhandled send result"
        )]
        let _ = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Drop {
                id: to_wire_id(id),
            }));
    }
}

/// Event yielded to the thread's script engine after updating
/// [`BlobReaderManager`] (returned outside the `RefCell` borrow so JS handlers
/// may safely start or cancel reads re-entrantly).
pub(crate) enum BlobDispatch {
    None,
    Read(u64, BlobReadEvent),
    TestBlob {
        request_id: u64,
        blob: Option<BlobData>,
    },
}

/// Terminal outcome received in `ReadStarted` before a pull-driven caller
/// submits its first `pull_read`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PendingStreamOutcome {
    Eof,
    Error,
}

impl PendingStreamOutcome {
    const fn into_event(self) -> BlobReadEvent {
        match self {
            Self::Eof => BlobReadEvent::Eof,
            Self::Error => BlobReadEvent::Error,
        }
    }

    const fn into_pull_result(self) -> BlobPullResult {
        match self {
            Self::Eof => BlobPullResult::Eof,
            Self::Error => BlobPullResult::Error,
        }
    }
}

fn pull_result_to_event(result: BlobPullResult) -> Option<BlobReadEvent> {
    match result {
        BlobPullResult::Chunk(bytes) => Some(BlobReadEvent::Chunk(bytes)),
        BlobPullResult::Eof => Some(BlobReadEvent::Eof),
        BlobPullResult::Error => Some(BlobReadEvent::Error),
        BlobPullResult::Pending => None,
    }
}

enum ActiveReadMode {
    Buffered {
        report_progress: bool,
        buf: Vec<u8>,
    },
    Streaming {
        read_so_far: u64,
        pending_max: Option<usize>,
        early_outcome: Option<PendingStreamOutcome>,
    },
}

struct ActiveRead {
    /// Pins the capability grant until the stream terminates or is cancelled.
    _handle: RemoteBlob,
    ipc_request_id: u64,
    expected_len: u64,
    consumer: Option<Consumer>,
    mode: ActiveReadMode,
}

/// Process- or worker-thread outbound IndexedDB request sink backed by an
/// [`IdbSubmitThrottle`].
pub(crate) struct RendererIndexedDbSink(Rc<RefCell<IdbSubmitThrottle>>);

impl RendererIndexedDbSink {
    pub(crate) fn boxed(
        throttle: &Rc<RefCell<IdbSubmitThrottle>>,
    ) -> Box<dyn dom_api::IndexedDbSink> {
        Box::new(Self(Rc::clone(throttle)))
    }
}

impl dom_api::IndexedDbSink for RendererIndexedDbSink {
    fn send(&self, request: dom_api::OutboundIdbRequest) {
        self.0.borrow_mut().send(request);
    }
}

/// Single-threaded owner of in-flight remote blob reads on `CrRendererMain` or
/// a dedicated/shared worker thread. Wrapped in `Rc<RefCell<_>>` solely so the
/// thread-local [`StreamSink`] implementation can enqueue and cancel streams
/// synchronously; borrows are never held across callbacks into script.
pub(crate) struct BlobReaderManager {
    transport: Arc<RendererBlobTransport>,
    worker: Option<WorkerToken>,
    wake: Arc<dyn Fn(u64) + Send + Sync>,
    /// Fails a request of this thread's that didn't go, in a task of its
    /// own (the caller may be in script).
    not_sent: NotSent,
    active: HashMap<u64, ActiveRead>,
    /// The reads waiting for the browser's `ReadStarted`, by the request's
    /// number: the read each is of.
    ipc_to_read: HashMap<u64, u64>,
    /// The `web_tests` fixture blobs waiting for `TestBlobAcquired`, by the
    /// request's number.
    test_blobs: HashSet<u64>,
}

/// What fails request `id` of a thread's, which the channel didn't take
/// (`error`): in a task of its own, after those posted before, as the
/// browser's failure would come.
pub(crate) type NotSent = Box<dyn Fn(u64, SendError)>;

impl BlobReaderManager {
    pub(crate) fn transport(&self) -> Arc<RendererBlobTransport> {
        Arc::clone(&self.transport)
    }

    pub(crate) fn new(
        transport: Arc<RendererBlobTransport>,
        worker: Option<WorkerToken>,
        wake: Arc<dyn Fn(u64) + Send + Sync>,
        not_sent: NotSent,
    ) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            transport,
            worker,
            wake,
            not_sent,
            active: HashMap::new(),
            ipc_to_read: HashMap::new(),
            test_blobs: HashSet::new(),
        }))
    }

    /// What the browser would have answered request `id` of this thread's,
    /// which failed, if it is a read's or a fixture blob's: as one that
    /// can't be read (`NotReadableError`), as no fixture.
    pub(crate) fn request_failure(&self, id: u64) -> Option<BlobClientEvent> {
        if self.ipc_to_read.contains_key(&id) {
            return Some(BlobClientEvent::ReadStarted {
                request_id: id,
                result: Err(BlobError::NotReadable),
                pipe: None,
            });
        }
        self.test_blobs
            .contains(&id)
            .then_some(BlobClientEvent::TestBlobAcquired {
                request_id: id,
                result: None,
            })
    }

    /// Handles an inbound [`BlobClientEvent`] directed at this thread.
    pub(crate) fn on_client_event(
        this: &Rc<RefCell<Self>>,
        event: BlobClientEvent,
    ) -> BlobDispatch {
        match event {
            BlobClientEvent::ReadStarted {
                request_id,
                result,
                pipe,
            } => {
                let mut mgr = this.borrow_mut();
                let Some(read_id) = mgr.ipc_to_read.remove(&request_id) else {
                    // Request was already cancelled; drop the pipe to abort the producer.
                    drop(pipe);
                    return BlobDispatch::None;
                };
                let (expected_len, stream_pending, wake) = match mgr.active.get(&read_id) {
                    Some(entry) => {
                        let stream_pending = match &entry.mode {
                            ActiveReadMode::Buffered { .. } => None,
                            ActiveReadMode::Streaming { pending_max, .. } => Some(*pending_max),
                        };
                        (entry.expected_len, stream_pending, Arc::clone(&mgr.wake))
                    }
                    None => {
                        drop(pipe);
                        return BlobDispatch::None;
                    }
                };
                if let Some(pending_max) = stream_pending {
                    let (Ok(actual_len), Some(mut consumer)) = (result, pipe) else {
                        return mgr.finish_early_stream(read_id, PendingStreamOutcome::Error);
                    };
                    if actual_len != expected_len {
                        drop(consumer);
                        return mgr.finish_early_stream(read_id, PendingStreamOutcome::Error);
                    }
                    if expected_len == 0 {
                        drop(consumer);
                        return mgr.finish_early_stream(read_id, PendingStreamOutcome::Eof);
                    }
                    consumer.watch(move || wake(read_id));
                    if let Some(entry) = mgr.active.get_mut(&read_id) {
                        entry.consumer = Some(consumer);
                    }
                    return pending_max
                        .and_then(|max| pull_result_to_event(mgr.poll_stream_locked(read_id, max)))
                        .map_or(BlobDispatch::None, |ev| BlobDispatch::Read(read_id, ev));
                }
                let (Ok(actual_len), Some(mut consumer)) = (result, pipe) else {
                    mgr.active.remove(&read_id);
                    return BlobDispatch::Read(read_id, BlobReadEvent::Error);
                };
                if actual_len != expected_len {
                    mgr.active.remove(&read_id);
                    drop(consumer);
                    return BlobDispatch::Read(read_id, BlobReadEvent::Error);
                }
                if expected_len == 0 {
                    mgr.active.remove(&read_id);
                    drop(consumer);
                    return BlobDispatch::Read(read_id, BlobReadEvent::Complete(Vec::new()));
                }
                if usize::try_from(expected_len).is_err() {
                    mgr.active.remove(&read_id);
                    drop(consumer);
                    return BlobDispatch::Read(read_id, BlobReadEvent::Error);
                }
                consumer.watch(move || wake(read_id));
                if let Some(entry) = mgr.active.get_mut(&read_id) {
                    entry.consumer = Some(consumer);
                }
                mgr.drain_locked(read_id)
                    .map_or(BlobDispatch::None, |ev| BlobDispatch::Read(read_id, ev))
            }
            BlobClientEvent::TestBlobAcquired { request_id, result } => {
                if !this.borrow_mut().test_blobs.remove(&request_id) {
                    return BlobDispatch::None;
                }
                let transport = Arc::clone(&this.borrow().transport);
                let blob = result
                    .map(|(id, size, mime_type)| transport.adopt_host_blob(id, size, mime_type));
                BlobDispatch::TestBlob { request_id, blob }
            }
        }
    }

    /// Reads currently buffered bytes for `read_id` when woken by `Consumer::watch`.
    pub(crate) fn drain(this: &Rc<RefCell<Self>>, read_id: u64) -> Option<BlobReadEvent> {
        this.borrow_mut().drain_locked(read_id)
    }

    fn finish_early_stream(&mut self, read_id: u64, outcome: PendingStreamOutcome) -> BlobDispatch {
        let dispatch_now = match self.active.get_mut(&read_id) {
            Some(ActiveRead {
                mode:
                    ActiveReadMode::Streaming {
                        pending_max,
                        early_outcome,
                        ..
                    },
                ..
            }) => {
                if pending_max.is_some() {
                    true
                } else {
                    *early_outcome = Some(outcome);
                    false
                }
            }
            _ => return BlobDispatch::None,
        };
        if dispatch_now {
            self.active.remove(&read_id);
            BlobDispatch::Read(read_id, outcome.into_event())
        } else {
            BlobDispatch::None
        }
    }

    fn poll_stream_locked(&mut self, read_id: u64, max_bytes: usize) -> BlobPullResult {
        let outcome = {
            let Some(entry) = self.active.get_mut(&read_id) else {
                return BlobPullResult::Error;
            };
            let ActiveReadMode::Streaming {
                read_so_far,
                pending_max,
                ..
            } = &mut entry.mode
            else {
                return BlobPullResult::Error;
            };
            let Some(consumer) = entry.consumer.as_mut() else {
                *pending_max = Some(max_bytes);
                return BlobPullResult::Pending;
            };
            match consumer.read(max_bytes) {
                Read::Data(chunk) => {
                    let next = u64::try_from(chunk.len())
                        .ok()
                        .and_then(|len| read_so_far.checked_add(len))
                        .filter(|&sum| sum <= entry.expected_len);
                    match next {
                        Some(sum) => {
                            *read_so_far = sum;
                            *pending_max = None;
                            BlobPullResult::Chunk(Vec::from(chunk))
                        }
                        None => BlobPullResult::Error,
                    }
                }
                Read::Done => {
                    if *read_so_far == entry.expected_len {
                        BlobPullResult::Eof
                    } else {
                        BlobPullResult::Error
                    }
                }
                Read::Empty => {
                    *pending_max = Some(max_bytes);
                    BlobPullResult::Pending
                }
            }
        };
        if matches!(outcome, BlobPullResult::Eof | BlobPullResult::Error) {
            self.active.remove(&read_id);
        }
        outcome
    }

    fn drain_locked(&mut self, read_id: u64) -> Option<BlobReadEvent> {
        if let ActiveReadMode::Streaming { pending_max, .. } = &self.active.get(&read_id)?.mode {
            // Leave unread bytes in the pipe until the downstream stream asks
            // for them so the pipe capacity exerts backpressure end to end.
            let max_bytes = (*pending_max)?;
            return pull_result_to_event(self.poll_stream_locked(read_id, max_bytes));
        }
        let mut progressed = false;
        let outcome = {
            let entry = self.active.get_mut(&read_id)?;
            let expected = match usize::try_from(entry.expected_len) {
                Ok(n) => n,
                Err(_) => {
                    self.active.remove(&read_id);
                    return Some(BlobReadEvent::Error);
                }
            };
            let ActiveReadMode::Buffered {
                report_progress,
                buf,
            } = &mut entry.mode
            else {
                return None;
            };
            let consumer = entry.consumer.as_mut()?;
            let mut result: Option<Result<(), ()>> = None;
            let mut hit_budget = true;
            for _ in 0..MAX_CHUNKS_PER_DRAIN {
                match consumer.read(BLOB_READ_CHUNK_BYTES) {
                    Read::Data(chunk) => {
                        let Some(next_len) = buf.len().checked_add(chunk.len()) else {
                            result = Some(Err(()));
                            hit_budget = false;
                            break;
                        };
                        if next_len > expected || buf.try_reserve(chunk.len()).is_err() {
                            result = Some(Err(()));
                            hit_budget = false;
                            break;
                        }
                        buf.extend_from_slice(&chunk);
                        progressed = true;
                    }
                    Read::Done => {
                        result = Some(if buf.len() == expected {
                            Ok(())
                        } else {
                            Err(())
                        });
                        hit_budget = false;
                        break;
                    }
                    Read::Empty => {
                        hit_budget = false;
                        break;
                    }
                }
            }
            (
                result,
                hit_budget,
                *report_progress,
                u64::try_from(buf.len()).unwrap_or(u64::MAX),
                entry.expected_len,
            )
        };
        match outcome {
            (Some(Ok(())), _, _, _, _) => {
                let entry = self.active.remove(&read_id)?;
                match entry.mode {
                    ActiveReadMode::Buffered { buf, .. } => Some(BlobReadEvent::Complete(buf)),
                    ActiveReadMode::Streaming { .. } => None,
                }
            }
            (Some(Err(())), _, _, _, _) => {
                self.active.remove(&read_id);
                Some(BlobReadEvent::Error)
            }
            (None, hit_budget, report_progress, loaded, total) => {
                if hit_budget {
                    (self.wake)(read_id);
                }
                (report_progress && progressed && loaded < total)
                    .then_some(BlobReadEvent::Progress { loaded, total })
            }
        }
    }

    pub(crate) fn start_read(
        &mut self,
        read_id: u64,
        handle: RemoteBlob,
        offset: u64,
        len: u64,
        report_progress: bool,
    ) {
        let (ipc_request_id, sent) =
            self.transport
                .request_read(self.worker, handle.id(), offset, len);
        self.record(
            read_id,
            ActiveRead {
                _handle: handle,
                ipc_request_id,
                expected_len: len,
                consumer: None,
                mode: ActiveReadMode::Buffered {
                    report_progress,
                    buf: Vec::new(),
                },
            },
            sent,
        );
    }

    pub(crate) fn start_stream_read(
        &mut self,
        read_id: u64,
        handle: RemoteBlob,
        offset: u64,
        len: u64,
    ) {
        let (ipc_request_id, sent) =
            self.transport
                .request_read(self.worker, handle.id(), offset, len);
        self.record(
            read_id,
            ActiveRead {
                _handle: handle,
                ipc_request_id,
                expected_len: len,
                consumer: None,
                mode: ActiveReadMode::Streaming {
                    read_so_far: 0,
                    pending_max: None,
                    early_outcome: None,
                },
            },
            sent,
        );
    }

    /// Keeps read `read_id` until it ends, its request waiting for the
    /// browser's answer; one that didn't go fails in a task of its own.
    fn record(&mut self, read_id: u64, read: ActiveRead, sent: Result<(), SendError>) {
        let request_id = read.ipc_request_id;
        let earlier = self.ipc_to_read.insert(request_id, read_id);
        debug_assert!(earlier.is_none(), "request {request_id} sent twice");
        self.active.insert(read_id, read);
        if let Err(error) = sent {
            (self.not_sent)(request_id, error);
        }
    }

    pub(crate) fn pull_read(&mut self, read_id: u64, max_bytes: usize) -> BlobPullResult {
        if max_bytes == 0 {
            self.cancel_read(read_id);
            return BlobPullResult::Error;
        }
        let early = match self.active.get_mut(&read_id) {
            Some(ActiveRead {
                consumer,
                mode:
                    ActiveReadMode::Streaming {
                        pending_max,
                        early_outcome,
                        ..
                    },
                ..
            }) => {
                if let Some(outcome) = *early_outcome {
                    Some(outcome)
                } else if consumer.is_none() {
                    *pending_max = Some(max_bytes);
                    return BlobPullResult::Pending;
                } else {
                    None
                }
            }
            _ => return BlobPullResult::Error,
        };
        if let Some(outcome) = early {
            self.active.remove(&read_id);
            return outcome.into_pull_result();
        }
        self.poll_stream_locked(read_id, max_bytes)
    }

    pub(crate) fn cancel_read(&mut self, read_id: u64) {
        if let Some(entry) = self.active.remove(&read_id) {
            self.ipc_to_read.remove(&entry.ipc_request_id);
            drop(entry);
        }
    }

    pub(crate) fn acquire_test_blob(&mut self, name: &str) -> Option<u64> {
        let (request_id, sent) = self
            .transport
            .acquire_test_blob(self.worker, name.to_owned());
        let fresh = self.test_blobs.insert(request_id);
        debug_assert!(fresh, "request {request_id} sent twice");
        if let Err(error) = sent {
            (self.not_sent)(request_id, error);
        }
        Some(request_id)
    }
}

/// Single-layer per-thread [`StreamSink`] forwarding remote blob reads to
/// [`BlobReaderManager`] and streaming `fetch()` response reads to
/// [`crate::fetch_stream::FetchStreamManager`].
pub(crate) struct RendererStreamSink {
    blob_readers: Rc<RefCell<BlobReaderManager>>,
    fetch_streams: Rc<RefCell<crate::fetch_stream::FetchStreamManager>>,
    /// The main thread's requests, which end in script's calls; none on a
    /// worker's.
    request_urls: Option<crate::loader::RequestUrls>,
}

impl RendererStreamSink {
    pub(crate) fn boxed(
        blob_readers: &Rc<RefCell<BlobReaderManager>>,
        fetch_streams: &Rc<RefCell<crate::fetch_stream::FetchStreamManager>>,
        request_urls: Option<&crate::loader::RequestUrls>,
    ) -> Box<dyn StreamSink> {
        Box::new(Self {
            blob_readers: Rc::clone(blob_readers),
            fetch_streams: Rc::clone(fetch_streams),
            request_urls: request_urls.cloned(),
        })
    }
}

impl StreamSink for RendererStreamSink {
    fn take_ended_loads(&self) -> Vec<dom::EndedLoad> {
        self.request_urls
            .as_ref()
            .map(crate::loader::RequestUrls::take_ended)
            .unwrap_or_default()
    }

    fn start_blob_read(
        &self,
        read_id: u64,
        handle: RemoteBlob,
        offset: u64,
        len: u64,
        report_progress: bool,
    ) {
        self.blob_readers
            .borrow_mut()
            .start_read(read_id, handle, offset, len, report_progress);
    }

    fn start_blob_stream_read(&self, read_id: u64, handle: RemoteBlob, offset: u64, len: u64) {
        self.blob_readers
            .borrow_mut()
            .start_stream_read(read_id, handle, offset, len);
    }

    fn pull_blob_read(&self, read_id: u64, max_bytes: usize) -> BlobPullResult {
        self.blob_readers.borrow_mut().pull_read(read_id, max_bytes)
    }

    fn cancel_blob_read(&self, read_id: u64) {
        self.blob_readers.borrow_mut().cancel_read(read_id);
    }

    fn acquire_test_blob(&self, name: &str) -> Option<u64> {
        self.blob_readers.borrow_mut().acquire_test_blob(name)
    }

    fn pull_fetch_stream(&self, stream_id: u64, max_bytes: usize) -> StreamPullResult {
        crate::fetch_stream::FetchStreamManager::pull_stream(
            &self.fetch_streams,
            stream_id,
            max_bytes,
        )
    }

    fn cancel_fetch_stream(&self, stream_id: u64) {
        crate::fetch_stream::FetchStreamManager::cancel_stream(&self.fetch_streams, stream_id);
    }
}

#[cfg(test)]
mod tests {
    use dom::BlobComposePart;
    use protocol::blob::{BlobError, WireBlobId};
    use protocol::indexed_db::{IdbHostRequest, IdbSource, IdbWireError, IdbWireOp};
    use protocol::renderer::RendererMsg;
    use protocol::{DedicatedWorkerToken, WorkerToken};

    use super::*;

    fn test_stream_sink(mgr: &Rc<RefCell<BlobReaderManager>>) -> Box<dyn StreamSink> {
        let fetch_streams =
            crate::fetch_stream::FetchStreamManager::new(Arc::new(|_| {}), |_| {}, |_| {});
        RendererStreamSink::boxed(mgr, &fetch_streams, None)
    }

    #[test]
    fn transport_registers_before_returning_and_drops_from_other_thread() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let host = transport.adopt_host_blob(WireBlobId::Host(5), 12, "text/plain".into());
        let sub = host.slice(2, 8, String::new());
        let composed = BlobData::compose_default(
            &[BlobComposePart::Bytes(b"hi:"), BlobComposePart::Blob(&sub)],
            String::new(),
        );
        let composed_id = match composed.backing() {
            BlobBacking::Remote { handle, .. } => handle.id(),
            other => panic!("expected remote backing, got {other:?}"),
        };
        let RemoteBlobId::Client(expected_client_id) = composed_id else {
            panic!("expected client alias");
        };

        let (req_id, sent) = transport.request_read(None, composed_id, 1, 4);
        assert_eq!(sent, Ok(()));
        std::thread::spawn(move || {
            drop(composed);
        })
        .join()
        .unwrap();
        drop(sub);
        drop(host);

        let msgs: Vec<BlobHostRequest> = rx
            .try_iter()
            .map(|routed| match routed.msg {
                RendererHostMsg::Blob(req) => req,
                other => panic!("expected blob request, got {other:?}"),
            })
            .collect();
        assert_eq!(msgs.len(), 4);
        assert_eq!(
            msgs[0],
            BlobHostRequest::Register {
                client_id: expected_client_id,
                parts: vec![
                    BlobPartWire::Data(BigBuffer::from(b"hi:".to_vec())),
                    BlobPartWire::Blob {
                        id: WireBlobId::Host(5),
                        offset: 2,
                        len: 6,
                    },
                ],
            }
        );
        assert_eq!(
            msgs[1],
            BlobHostRequest::Read {
                request_id: req_id,
                worker: None,
                id: WireBlobId::Client(expected_client_id),
                offset: 1,
                len: 4,
            }
        );
        assert_eq!(
            msgs[2],
            BlobHostRequest::Drop {
                id: WireBlobId::Client(expected_client_id),
            }
        );
        assert_eq!(
            msgs[3],
            BlobHostRequest::Drop {
                id: WireBlobId::Host(5),
            }
        );
    }

    #[test]
    fn blob_reader_manager_detects_truncation_cancel_and_unknown_reply() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let mgr = BlobReaderManager::new(
            Arc::clone(&transport),
            None,
            Arc::new(|_| {}),
            Box::new(|_, _| {}),
        );
        let sink = test_stream_sink(&mgr);

        // Unknown request IDs are silently ignored.
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: 99,
                    result: Err(BlobError::NotReadable),
                    pipe: None,
                },
            ),
            BlobDispatch::None
        ));

        let blob = transport.adopt_host_blob(WireBlobId::Host(2), 5, String::new());
        let handle = match blob.backing() {
            BlobBacking::Remote { handle, .. } => handle.clone(),
            other => panic!("expected remote, got {other:?}"),
        };

        // Short pipe triggers `BlobReadEvent::Error`.
        sink.start_blob_read(1, handle.clone(), 0, 5, true);
        let ipc_id = match rx.try_recv().unwrap().msg {
            RendererHostMsg::Blob(BlobHostRequest::Read { request_id, .. }) => request_id,
            other => panic!("{other:?}"),
        };
        let (mut producer, consumer) = ipc::data_pipe::create(16);
        producer
            .try_write(bytes::Bytes::from_static(b"ab"))
            .unwrap();
        drop(producer);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(5),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::Read(1, BlobReadEvent::Error)
        ));

        // Cancelling before `ReadStarted` drops the incoming pipe silently.
        sink.start_blob_read(2, handle, 0, 5, false);
        let ipc_id2 = match rx.try_recv().unwrap().msg {
            RendererHostMsg::Blob(BlobHostRequest::Read { request_id, .. }) => request_id,
            other => panic!("{other:?}"),
        };
        sink.cancel_blob_read(2);
        let (mut producer2, consumer2) = ipc::data_pipe::create(16);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id2,
                    result: Ok(5),
                    pipe: Some(consumer2),
                },
            ),
            BlobDispatch::None
        ));
        assert_eq!(
            producer2.try_write(bytes::Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
    }

    fn remote_handle(transport: &Arc<RendererBlobTransport>) -> RemoteBlob {
        let blob = transport.adopt_host_blob(WireBlobId::Host(2), 5, String::new());
        match blob.backing() {
            BlobBacking::Remote { handle, .. } => handle.clone(),
            other => panic!("expected remote, got {other:?}"),
        }
    }

    /// A socket's number and a read's are the renderer's one count of
    /// requests': no two of its requests have one number, whatever their
    /// kinds.
    #[test]
    fn sockets_and_reads_are_numbered_by_one_count() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let ids = Arc::new(RequestIds::default());
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::clone(&ids)));
        let socket = (transport.websocket_ids())();
        let blob = remote_handle(&transport);
        let (read, _) = transport.request_read(None, blob.id(), 0, 1);
        let (test_blob, _) = transport.acquire_test_blob(None, String::new());
        let next = ids.next();
        assert_eq!(
            [read, test_blob, next],
            [socket + 1, socket + 2, socket + 3]
        );
    }

    /// A read and a test blob whose request failed end as the browser's
    /// failure would: the read with an error (`NotReadableError`), the
    /// test blob with none. One answered, and a number neither has, isn't
    /// theirs.
    #[test]
    fn a_failed_request_ends_as_its_kind_does() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let mgr = BlobReaderManager::new(
            Arc::clone(&transport),
            None,
            Arc::new(|_| {}),
            Box::new(|_, _| {}),
        );
        let sink = test_stream_sink(&mgr);
        sink.start_blob_read(1, remote_handle(&transport), 0, 5, true);
        let read = decode_read_request(rx.try_recv().unwrap().msg).0;
        let test_blob = sink.acquire_test_blob("fixture").unwrap();
        assert_ne!(read, test_blob);

        let failure = mgr.borrow().request_failure(read).unwrap();
        assert!(
            matches!(
                failure,
                BlobClientEvent::ReadStarted {
                    request_id,
                    result: Err(BlobError::NotReadable),
                    pipe: None,
                } if request_id == read
            ),
            "{failure:?}"
        );
        assert!(matches!(
            BlobReaderManager::on_client_event(&mgr, failure),
            BlobDispatch::Read(1, BlobReadEvent::Error)
        ));
        assert!(mgr.borrow().request_failure(read).is_none());

        let failure = mgr.borrow().request_failure(test_blob).unwrap();
        assert!(
            matches!(
                failure,
                BlobClientEvent::TestBlobAcquired { request_id, result: None }
                    if request_id == test_blob
            ),
            "{failure:?}"
        );
        assert!(matches!(
            BlobReaderManager::on_client_event(&mgr, failure),
            BlobDispatch::TestBlob { request_id, blob: None } if request_id == test_blob
        ));
        assert!(mgr.borrow().request_failure(test_blob).is_none());
        // An answer again, or of a number never asked: nothing.
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::TestBlobAcquired {
                    request_id: test_blob,
                    result: None,
                },
            ),
            BlobDispatch::None
        ));
        assert!(mgr.borrow().request_failure(test_blob + read + 1).is_none());
    }

    /// What fails of an IndexedDB request that isn't sent: the request, or
    /// the transaction a step of its own is of, which the browser is told
    /// to abort if it waits on the step; nothing for what nothing waits on.
    #[test]
    fn an_indexed_db_request_not_sent_fails_itself_or_its_transaction() {
        let source = IdbSource::Document {
            loader: 7,
            scope_id: 1,
        };
        let op = |request_id| IdbHostRequest::SubmitOp {
            source,
            transaction_id: 9,
            request_id,
            op: protocol::indexed_db::BoundedIdbOp::try_encode(&IdbWireOp::Clear { store_id: 1 })
                .unwrap(),
        };
        let aborts_9 = Some(IdbHostRequest::AbortTransaction {
            source,
            transaction_id: 9,
            error: IdbWireError::unknown_empty(),
        });
        let cases = [
            (
                IdbHostRequest::Databases {
                    source,
                    request_id: 1,
                },
                Some((1, None)),
            ),
            (
                IdbHostRequest::Open {
                    source,
                    request_id: 2,
                    name: protocol::indexed_db::BoundedIdbName::try_new(
                        protocol::indexed_db::IdbString::from_utf8("db").0,
                    )
                    .unwrap(),
                    version: None,
                },
                Some((2, None)),
            ),
            (
                IdbHostRequest::DeleteDatabase {
                    source,
                    request_id: 3,
                    name: protocol::indexed_db::BoundedIdbName::try_new(
                        protocol::indexed_db::IdbString::from_utf8("db").0,
                    )
                    .unwrap(),
                },
                Some((3, None)),
            ),
            (op(4), Some((4, None))),
            // A backfill and the commit are the transaction's own steps,
            // which the browser waits on.
            (op(0), Some((9, aborts_9.clone()))),
            (
                IdbHostRequest::CommitTransaction {
                    source,
                    transaction_id: 9,
                },
                Some((9, aborts_9)),
            ),
            (
                IdbHostRequest::BeginTransaction {
                    source,
                    connection_id: 1,
                    transaction_id: 9,
                    mode: protocol::indexed_db::IdbTransactionMode::ReadOnly,
                    scope: protocol::indexed_db::BoundedIdbScope::try_new(vec![1]).unwrap(),
                },
                Some((9, None)),
            ),
            (
                IdbHostRequest::AbortTransaction {
                    source,
                    transaction_id: 9,
                    error: IdbWireError::Abort,
                },
                Some((9, None)),
            ),
            (
                IdbHostRequest::AckVersionChange {
                    source,
                    connection_id: 1,
                    request_id: 2,
                },
                None,
            ),
            (
                IdbHostRequest::CloseConnection {
                    source,
                    connection_id: 1,
                },
                None,
            ),
            (IdbHostRequest::ForgetScope { scope_id: 1 }, None),
        ];
        for (request, expected) in cases {
            let failed = idb_not_sent(&request).map(|failed| (failed.id, failed.abort_request()));
            assert_eq!(failed, expected, "{request:?}");
        }
    }

    /// A read or a test blob whose request isn't sent is told by its
    /// number, which the table still has: its failure comes as the
    /// browser's would.
    #[test]
    fn a_request_not_sent_is_told() {
        let (tx, rx) = crossbeam_channel::unbounded();
        drop(rx);
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let told = Rc::new(RefCell::new(Vec::new()));
        let mgr = BlobReaderManager::new(
            Arc::clone(&transport),
            None,
            Arc::new(|_| {}),
            Box::new({
                let told = Rc::clone(&told);
                move |id, error| told.borrow_mut().push((id, error))
            }),
        );
        let sink = test_stream_sink(&mgr);
        sink.start_blob_read(1, remote_handle(&transport), 0, 5, true);
        let test_blob = sink.acquire_test_blob("fixture").unwrap();
        let told = told.take();
        let [(read, SendError::Gone), (blob, SendError::Gone)] = told.as_slice() else {
            panic!("{told:?}");
        };
        assert_eq!(*blob, test_blob);
        assert!(matches!(
            mgr.borrow().request_failure(*read),
            Some(BlobClientEvent::ReadStarted { request_id, .. }) if request_id == *read
        ));
        assert!(mgr.borrow().request_failure(test_blob).is_some());
    }

    fn decode_read_request(msg: RendererHostMsg) -> (u64, Option<WorkerToken>, u64, u64) {
        match msg {
            RendererHostMsg::Blob(BlobHostRequest::Read {
                request_id,
                worker,
                offset,
                len,
                ..
            }) => (request_id, worker, offset, len),
            other => panic!("expected BlobHostRequest::Read, got {other:?}"),
        }
    }

    #[test]
    fn streaming_read_applies_backpressure_and_serves_sync_then_async() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let woken = Arc::new(std::sync::Mutex::new(Vec::new()));
        let woken_cb = Arc::clone(&woken);
        let worker = Some(WorkerToken::Dedicated(DedicatedWorkerToken([7; 16])));
        let mgr = BlobReaderManager::new(
            Arc::clone(&transport),
            worker,
            Arc::new(move |id| woken_cb.lock().unwrap().push(id)),
            Box::new(|_, _| {}),
        );
        let sink = test_stream_sink(&mgr);
        let blob = transport.adopt_host_blob(WireBlobId::Host(9), 10, String::new());
        let BlobBacking::Remote { handle, .. } = blob.backing() else {
            panic!("expected remote");
        };

        sink.start_blob_stream_read(10, handle.clone(), 3, 5);
        let (ipc_id, got_worker, offset, len) = decode_read_request(rx.try_recv().unwrap().msg);
        assert_eq!((got_worker, offset, len), (worker, 3, 5));

        let (mut producer, consumer) = ipc::data_pipe::create(5);
        producer
            .try_write(bytes::Bytes::from_static(b"hello"))
            .unwrap();
        // Without a pending pull, `ReadStarted` and `drain` leave the pipe full.
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(5),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::None
        ));
        assert_eq!(BlobReaderManager::drain(&mgr, 10), None);
        assert_eq!(
            producer.try_write(bytes::Bytes::from_static(b"!")),
            Err(ipc::data_pipe::TryWriteError::Full)
        );

        // Pulling drains synchronously up to `max_bytes`, keeping excess buffered.
        assert_eq!(
            sink.pull_blob_read(10, 2),
            BlobPullResult::Chunk(b"he".to_vec())
        );
        assert_eq!(BlobReaderManager::drain(&mgr, 10), None);
        assert_eq!(
            sink.pull_blob_read(10, 2),
            BlobPullResult::Chunk(b"ll".to_vec())
        );
        assert_eq!(
            sink.pull_blob_read(10, 2),
            BlobPullResult::Chunk(b"o".to_vec())
        );

        // Hitting an empty pipe returns `Pending` and re-arms `Consumer::watch`.
        woken.lock().unwrap().clear();
        assert_eq!(sink.pull_blob_read(10, 2), BlobPullResult::Pending);
        assert!(woken.lock().unwrap().is_empty());
        drop(producer);
        assert_eq!(woken.lock().unwrap().as_slice(), &[10]);
        assert_eq!(BlobReaderManager::drain(&mgr, 10), Some(BlobReadEvent::Eof));
        // Terminal read removes the entry cleanly.
        assert_eq!(sink.pull_blob_read(10, 2), BlobPullResult::Error);

        // Pulling before `ReadStarted` parks `pending_max` until the pipe arrives,
        // then yields asynchronously across subsequent `watch` wakeups.
        sink.start_blob_stream_read(11, handle.clone(), 0, 5);
        let (ipc_id2, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        assert_eq!(sink.pull_blob_read(11, 2), BlobPullResult::Pending);
        let (mut producer2, consumer2) = ipc::data_pipe::create(8);
        producer2
            .try_write(bytes::Bytes::from_static(b"abc"))
            .unwrap();
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id2,
                    result: Ok(5),
                    pipe: Some(consumer2),
                },
            ),
            BlobDispatch::Read(11, BlobReadEvent::Chunk(chunk)) if chunk == b"ab"
        ));
        // Redundant wakeup posted while already readable must not consume unread bytes.
        assert_eq!(BlobReaderManager::drain(&mgr, 11), None);
        assert_eq!(
            sink.pull_blob_read(11, 4),
            BlobPullResult::Chunk(b"c".to_vec())
        );

        woken.lock().unwrap().clear();
        assert_eq!(sink.pull_blob_read(11, 4), BlobPullResult::Pending);
        producer2
            .try_write(bytes::Bytes::from_static(b"de"))
            .unwrap();
        assert_eq!(woken.lock().unwrap().as_slice(), &[11]);
        assert_eq!(
            BlobReaderManager::drain(&mgr, 11),
            Some(BlobReadEvent::Chunk(b"de".to_vec()))
        );
        assert_eq!(sink.pull_blob_read(11, 4), BlobPullResult::Pending);
        drop(producer2);
        assert_eq!(BlobReaderManager::drain(&mgr, 11), Some(BlobReadEvent::Eof));
    }

    #[test]
    fn streaming_read_validates_lengths_early_outcomes_and_cancel() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let mgr = BlobReaderManager::new(
            Arc::clone(&transport),
            None,
            Arc::new(|_| {}),
            Box::new(|_, _| {}),
        );
        let sink = test_stream_sink(&mgr);
        let blob = transport.adopt_host_blob(WireBlobId::Host(12), 10, String::new());
        let BlobBacking::Remote { handle, .. } = blob.backing() else {
            panic!("expected remote");
        };

        // Zero-length stream: deferred until first pull when no pull is pending.
        sink.start_blob_stream_read(1, handle.clone(), 0, 0);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        let (_, consumer) = ipc::data_pipe::create(8);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(0),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::None
        ));
        assert_eq!(sink.pull_blob_read(1, 4), BlobPullResult::Eof);

        // Zero-length stream: dispatched immediately when pull is already pending.
        sink.start_blob_stream_read(2, handle.clone(), 0, 0);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        assert_eq!(sink.pull_blob_read(2, 4), BlobPullResult::Pending);
        let (_, consumer) = ipc::data_pipe::create(8);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(0),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::Read(2, BlobReadEvent::Eof)
        ));

        // Open failure before pull is deferred; with pending pull is dispatched immediately.
        sink.start_blob_stream_read(3, handle.clone(), 0, 4);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Err(BlobError::NotReadable),
                    pipe: None,
                },
            ),
            BlobDispatch::None
        ));
        assert_eq!(sink.pull_blob_read(3, 4), BlobPullResult::Error);

        sink.start_blob_stream_read(4, handle.clone(), 0, 4);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        assert_eq!(sink.pull_blob_read(4, 4), BlobPullResult::Pending);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Err(BlobError::NotReadable),
                    pipe: None,
                },
            ),
            BlobDispatch::Read(4, BlobReadEvent::Error)
        ));

        // Header length mismatch closes the incoming pipe and reports Error.
        sink.start_blob_stream_read(5, handle.clone(), 0, 4);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        assert_eq!(sink.pull_blob_read(5, 4), BlobPullResult::Pending);
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(5),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::Read(5, BlobReadEvent::Error)
        ));
        assert_eq!(
            producer.try_write(bytes::Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );

        // Truncated pipe fails with Error instead of Eof.
        sink.start_blob_stream_read(6, handle.clone(), 0, 4);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        producer
            .try_write(bytes::Bytes::from_static(b"abc"))
            .unwrap();
        drop(producer);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(4),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::None
        ));
        assert_eq!(
            sink.pull_blob_read(6, 4),
            BlobPullResult::Chunk(b"abc".to_vec())
        );
        assert_eq!(sink.pull_blob_read(6, 4), BlobPullResult::Error);

        // Trailing byte beyond `expected_len` fails with Error and drops consumer.
        sink.start_blob_stream_read(7, handle.clone(), 0, 3);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        producer
            .try_write(bytes::Bytes::from_static(b"abcd"))
            .unwrap();
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(3),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::None
        ));
        assert_eq!(sink.pull_blob_read(7, 4), BlobPullResult::Error);
        assert_eq!(
            producer.try_write(bytes::Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );

        // `max_bytes == 0` fails and closes an active stream cleanly.
        sink.start_blob_stream_read(8, handle.clone(), 0, 3);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(3),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::None
        ));
        assert_eq!(sink.pull_blob_read(8, 0), BlobPullResult::Error);
        assert_eq!(
            producer.try_write(bytes::Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );

        // Mid-stream `cancel_read` drops the consumer and silences late `drain`.
        sink.start_blob_stream_read(9, handle.clone(), 0, 3);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        assert_eq!(sink.pull_blob_read(9, 2), BlobPullResult::Pending);
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(3),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::None
        ));
        sink.cancel_blob_read(9);
        assert_eq!(
            producer.try_write(bytes::Bytes::from_static(b"x")),
            Err(ipc::data_pipe::TryWriteError::Closed)
        );
        assert_eq!(BlobReaderManager::drain(&mgr, 9), None);

        // `pull_read` on a buffered read returns Error without aborting it.
        sink.start_blob_read(10, handle.clone(), 0, 2, false);
        let (ipc_id, _, _, _) = decode_read_request(rx.try_recv().unwrap().msg);
        assert_eq!(sink.pull_blob_read(10, 2), BlobPullResult::Error);
        let (mut producer, consumer) = ipc::data_pipe::create(8);
        producer
            .try_write(bytes::Bytes::from_static(b"ok"))
            .unwrap();
        drop(producer);
        assert!(matches!(
            BlobReaderManager::on_client_event(
                &mgr,
                BlobClientEvent::ReadStarted {
                    request_id: ipc_id,
                    result: Ok(2),
                    pipe: Some(consumer),
                },
            ),
            BlobDispatch::Read(10, BlobReadEvent::Complete(buf)) if buf == b"ok"
        ));
    }

    #[test]
    fn renderer_msg_blob_targets_worker_directly_bypassing_main_thread() {
        let (sender, _compositor, receiver) = crate::channel();
        let worker_token = WorkerToken::Dedicated(DedicatedWorkerToken([42; 16]));
        let worker_tasks = Arc::new(crate::worker_thread::WorkerScheduler::default());
        receiver
            .scheduler
            .add_worker_route(worker_token, Arc::clone(&worker_tasks));

        sender
            .send(
                None,
                RendererMsg::Blob {
                    worker: Some(worker_token),
                    event: BlobClientEvent::ReadStarted {
                        request_id: 3,
                        result: Ok(10),
                        pipe: None,
                    },
                },
            )
            .unwrap();
        assert!(receiver.drain_browser_messages_for_testing().is_empty());
        let task = worker_tasks.try_next(|_| true);
        assert!(matches!(
            task,
            Some(crate::worker_thread::WorkerTask::Browser(msg))
                if matches!(
                    *msg,
                    RendererMsg::Blob {
                        worker: Some(w),
                        event: BlobClientEvent::ReadStarted {
                            request_id: 3,
                            result: Ok(10),
                            pipe: None,
                        },
                    } if w == worker_token
                )
        ));
    }

    /// A `versionchange`, the browser's request, comes with what answers
    /// it: answered (its ack sent), the browser hears nothing more; let go
    /// unanswered, that it failed, of IndexedDB's table. Another event
    /// has no answer, nor does one with nothing to send by.
    #[test]
    fn a_versionchange_comes_with_its_answer() {
        use protocol::indexed_db::IdbClientEvent;
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let version_change = |browser_request_id| IdbClientEvent::VersionChange {
            connection_id: 1,
            request_id: 2,
            old_version: 1,
            new_version: Some(2),
            browser_request_id,
        };
        let answered = adopt_idb_client_event(Some(&transport), version_change(7));
        answered.answer.expect("an answer").answered();
        drop(adopt_idb_client_event(Some(&transport), version_change(8)));
        let sent: Vec<RendererHostMsg> = rx.try_iter().map(|routed| routed.msg).collect();
        assert!(
            matches!(
                sent[..],
                [RendererHostMsg::RequestFailed {
                    id: 8,
                    owner: RequestOwner::IndexedDb,
                    reason: protocol::request::RequestFailure::Dropped,
                }]
            ),
            "{sent:?}"
        );
        assert!(
            adopt_idb_client_event(None, version_change(9))
                .answer
                .is_none()
        );
        let blocked = IdbClientEvent::Blocked {
            request_id: 2,
            old_version: 1,
            new_version: Some(2),
        };
        assert!(
            adopt_idb_client_event(Some(&transport), blocked)
                .answer
                .is_none()
        );
    }

    #[test]
    fn encode_and_adopt_idb_request_and_event_blobs() {
        use protocol::indexed_db::{
            BoundedIdbOpResult, IdbClientEvent, IdbHostRequest, IdbKey, IdbSource,
            IdbWireCursorEntry, IdbWireOp, IdbWireOpResult, IdbWireRecord, IdbWireValue,
        };

        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let shared: Arc<dyn RemoteBlobTransport> = Arc::clone(&transport) as _;
        let remote = RemoteBlob::new(RemoteBlobId::Host(11), shared);
        let inline_blob = BlobData::new(b"abc".to_vec(), "text/plain".to_owned());
        let remote_blob =
            BlobData::from_remote_range(remote.clone(), 1..4, "application/bin".to_owned());

        let make_put = |blobs: Vec<BlobData>| dom_api::OutboundIdbRequest::SubmitOp {
            source: IdbSource::Document {
                loader: 1,
                scope_id: 1,
            },
            transaction_id: 1,
            request_id: 1,
            op: IdbWireOp::Put {
                store_id: 1,
                key: None,
                value: BigBuffer::default(),
                blobs: Vec::new(),
                index_keys: Vec::new(),
                no_overwrite: false,
            },
            blobs,
        };
        let (packed, guards) = pack_idb_host_request(make_put(vec![inline_blob, remote_blob]));
        let req = packed.unwrap();
        assert_eq!(guards.len(), 1);
        drop(remote);
        // Guard still pins Host(11) until the caller drops it after send.
        assert!(rx.try_recv().is_err());
        if let IdbHostRequest::SubmitOp { op, .. } = &req
            && let IdbWireOp::Put { blobs, .. } = op.decode().unwrap()
        {
            assert_eq!(blobs.len(), 2);
            assert!(matches!(&blobs[0].data, BlobDataWire::Data(b) if b.as_ref() == b"abc"));
            assert_eq!(
                blobs[1].data,
                BlobDataWire::Blob {
                    id: WireBlobId::Host(11),
                    offset: 1,
                    len: 3,
                }
            );
        } else {
            panic!("expected Put request");
        }
        drop(guards);
        assert!(matches!(
            rx.try_recv().map(|r| r.msg),
            Ok(RendererHostMsg::Blob(BlobHostRequest::Drop {
                id: WireBlobId::Host(11),
            }))
        ));

        // Exceeding `MAX_BLOB_ITEMS` encodes a single `Broken` marker so the host
        // fails the request with `UnknownError` instead of stalling the tx.
        let too_many: Vec<BlobData> = (0..=MAX_BLOB_ITEMS)
            .map(|_| BlobData::new(Vec::new(), String::new()))
            .collect();
        let (overflow_packed, overflow_guards) = pack_idb_host_request(make_put(too_many));
        let overflow_req = overflow_packed.unwrap();
        assert!(overflow_guards.is_empty());
        if let IdbHostRequest::SubmitOp { op, .. } = &overflow_req
            && let IdbWireOp::Put { blobs, .. } = op.decode().unwrap()
        {
            assert_eq!(blobs.len(), 1);
            assert_eq!(blobs[0].data, BlobDataWire::Broken);
        }

        let host_entry = |id: u64| SerializedBlob {
            size: 4,
            content_type: "text/plain".to_owned(),
            file: None,
            data: BlobDataWire::Blob {
                id: WireBlobId::Host(id),
                offset: 0,
                len: 4,
            },
        };
        let key = IdbKey::Number(1.0).encode().unwrap();
        let events = vec![
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 1,
                result: Ok(
                    BoundedIdbOpResult::try_encode(&IdbWireOpResult::OptionalValue(Some(
                        IdbWireValue {
                            value: BigBuffer::default(),
                            blobs: vec![host_entry(21)],
                        },
                    )))
                    .unwrap(),
                ),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 2,
                result: Ok(
                    BoundedIdbOpResult::try_encode(&IdbWireOpResult::OptionalRecord(Some(
                        IdbWireRecord {
                            key: key.clone(),
                            value: BigBuffer::default(),
                            blobs: vec![host_entry(22)],
                        },
                    )))
                    .unwrap(),
                ),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 3,
                result: Ok(
                    BoundedIdbOpResult::try_encode(&IdbWireOpResult::Values(vec![IdbWireValue {
                        value: BigBuffer::default(),
                        blobs: vec![host_entry(23)],
                    }]))
                    .unwrap(),
                ),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 4,
                result: Ok(
                    BoundedIdbOpResult::try_encode(&IdbWireOpResult::Records(vec![
                        IdbWireRecord {
                            key: key.clone(),
                            value: BigBuffer::default(),
                            blobs: vec![host_entry(24)],
                        },
                    ]))
                    .unwrap(),
                ),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 5,
                result: Ok(
                    BoundedIdbOpResult::try_encode(&IdbWireOpResult::Cursor(Some(
                        IdbWireCursorEntry {
                            key: key.clone(),
                            primary_key: key,
                            value: Some(BigBuffer::default()),
                            blobs: vec![host_entry(25)],
                        },
                    )))
                    .unwrap(),
                ),
            },
        ];
        for event in events {
            let adopted = adopt_idb_client_event(Some(&transport), event);
            assert_eq!(adopted.record_blobs.len(), 1);
            assert_eq!(adopted.record_blobs[0].len(), 1);
            drop(adopted);
        }
        let dropped: Vec<WireBlobId> = rx
            .try_iter()
            .map(|r| match r.msg {
                RendererHostMsg::Blob(BlobHostRequest::Drop { id }) => id,
                other => panic!("unexpected msg: {other:?}"),
            })
            .collect();
        assert_eq!(
            dropped,
            vec![
                WireBlobId::Host(21),
                WireBlobId::Host(22),
                WireBlobId::Host(23),
                WireBlobId::Host(24),
                WireBlobId::Host(25),
            ]
        );
    }

    #[test]
    fn a_body_s_bytes_go_in_the_message_up_to_a_keepalive_s_and_past_that_are_pulled() {
        let (tx, _rx) = crossbeam_channel::unbounded();
        let transport: Arc<dyn RemoteBlobTransport> =
            Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let handle = RemoteBlob::new(RemoteBlobId::Host(7), transport);
        let kinds = |body: &RequestBody| {
            body.parts()
                .map(|part| match part {
                    protocol::network::BodyPart::Data(bytes) => format!("bytes {}", bytes.len()),
                    protocol::network::BodyPart::Getter(getter) => {
                        format!("getter {}", getter.len())
                    }
                    protocol::network::BodyPart::Blob { id, offset, len } => {
                        format!("blob {id:?} {offset} {len}")
                    }
                    protocol::network::BodyPart::Broken => "broken".to_owned(),
                })
                .collect::<Vec<_>>()
        };

        // A keepalive's whole budget is in the message.
        let keepalive = BodyData::Bytes(Arc::from(vec![1u8; dom::MAX_KEEPALIVE_BYTES]));
        let body = to_request_body(&keepalive).unwrap();
        assert_eq!(
            kinds(&body),
            [format!("bytes {}", dom::MAX_KEEPALIVE_BYTES)]
        );
        // A byte more is pulled.
        let past = BodyData::Bytes(Arc::from(vec![1u8; dom::MAX_KEEPALIVE_BYTES + 1]));
        let body = to_request_body(&past).unwrap();
        assert_eq!(
            kinds(&body),
            [format!("getter {}", dom::MAX_KEEPALIVE_BYTES + 1)]
        );

        // Bytes and a blob the browser has, in order; a broken blob says so.
        let parts = BodyData::Parts {
            parts: vec![
                BodyPart::Bytes(Arc::from(&b"head"[..])),
                BodyPart::Remote {
                    handle,
                    range: 2..6,
                },
            ],
            total_len: 8,
        };
        assert_eq!(
            kinds(&to_request_body(&parts).unwrap()),
            ["bytes 4".to_owned(), "blob Host(7) 2 4".to_owned()]
        );
        assert_eq!(
            kinds(&to_request_body(&BodyData::Broken).unwrap()),
            ["broken"]
        );
    }

    #[test]
    fn to_request_body_parts_and_to_post_data_enforce_limits_and_failed_register_returns_none() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into(), Arc::default()));
        let dyn_transport: Arc<dyn RemoteBlobTransport> = transport.clone();
        let handle = RemoteBlob::new(RemoteBlobId::Host(99), dyn_transport);

        let valid_body = BodyData::Parts {
            parts: vec![
                BodyPart::Bytes(Arc::from(&b"head"[..])),
                BodyPart::Remote {
                    handle: handle.clone(),
                    range: 0..4,
                },
            ],
            total_len: 8,
        };
        assert_eq!(
            to_request_body_parts(&valid_body).map(|parts| parts.len()),
            Some(2)
        );
        assert!(to_post_data("multipart/form-data".into(), &valid_body).is_some());

        // Exceeding MAX_BLOB_ITEMS is rejected before copying into IPC buffers.
        let over_items = BodyData::Parts {
            parts: (0..=MAX_BLOB_ITEMS)
                .map(|_| BodyPart::Remote {
                    handle: handle.clone(),
                    range: 0..1,
                })
                .collect(),
            total_len: (MAX_BLOB_ITEMS as u64) + 1,
        };
        assert!(to_request_body_parts(&over_items).is_none());
        assert!(to_post_data("multipart/form-data".into(), &over_items).is_none());

        // Exceeding MAX_INLINE_BLOB_UPLOAD_BYTES is rejected on the sender side.
        let over_inline = BodyData::Parts {
            parts: vec![
                BodyPart::Bytes(Arc::from(vec![0u8; MAX_INLINE_BLOB_UPLOAD_BYTES])),
                BodyPart::Bytes(Arc::from(&b"x"[..])),
            ],
            total_len: (MAX_INLINE_BLOB_UPLOAD_BYTES as u64) + 1,
        };
        assert!(to_request_body_parts(&over_inline).is_none());
        assert!(to_post_data("multipart/form-data".into(), &over_inline).is_none());

        // `register_composite` refuses >MAX_BLOB_ITEMS and closed channels.
        let too_many_wire: Vec<_> = (0..=MAX_BLOB_ITEMS)
            .map(|_| RemoteBlobPart::Blob {
                id: RemoteBlobId::Host(99),
                offset: 0,
                len: 1,
            })
            .collect();
        assert!(transport.register_composite(too_many_wire).is_none());
        drop(rx);
        assert!(
            transport
                .register_composite(vec![RemoteBlobPart::Data(b"x".to_vec())])
                .is_none(),
            "failed channel send must not mint a bogus Client blob id"
        );
    }

    #[test]
    fn idb_submit_throttle_caps_in_flight_bytes_and_preserves_tx_order() {
        use protocol::indexed_db::{
            BoundedIdbOpResult, IdbClientEvent, IdbHostRequest, IdbSource, IdbWireOp,
            IdbWireOpResult,
        };

        let (tx, rx) = crossbeam_channel::unbounded();
        let mut throttle = IdbSubmitThrottle::with_limits(
            BrowserSender::from(tx),
            Box::new(|_, _| {}),
            4 * 1024, // 4 KiB window
            16,
        );
        let source = IdbSource::Document {
            loader: 1,
            scope_id: 9,
        };
        let put = |req_id: u64, size: usize| dom_api::OutboundIdbRequest::SubmitOp {
            source,
            transaction_id: 42,
            request_id: req_id,
            op: IdbWireOp::Put {
                store_id: 1,
                key: None,
                value: BigBuffer::from(vec![b'x'; size]),
                blobs: Vec::new(),
                index_keys: Vec::new(),
                no_overwrite: false,
            },
            blobs: Vec::new(),
        };

        // 10 × 1 KiB puts + CommitTransaction: only first 4 KiB (4 ops) go out immediately.
        for req_id in 1..=10_u64 {
            throttle.send(put(req_id, 1024));
        }
        throttle.send(dom_api::OutboundIdbRequest::Ready(
            IdbHostRequest::CommitTransaction {
                source,
                transaction_id: 42,
            },
        ));
        let mut sent_ids = Vec::new();
        while let Ok(routed) = rx.try_recv() {
            match routed.msg {
                RendererHostMsg::IndexedDb(IdbHostRequest::SubmitOp { request_id, .. }) => {
                    sent_ids.push(request_id);
                }
                other => panic!("unexpected msg: {other:?}"),
            }
        }
        assert_eq!(sent_ids, vec![1, 2, 3, 4]);
        assert!(
            rx.try_recv().is_err(),
            "CommitTransaction must wait behind queued ops"
        );

        // Settle ops 1..=10 one by one; remaining ops and CommitTransaction drain in order.
        let mut saw_commit = false;
        let ok_unit = BoundedIdbOpResult::try_encode(&IdbWireOpResult::Unit).unwrap();
        for req_id in 1..=10_u64 {
            throttle.on_client_event(
                9,
                &IdbClientEvent::OpResult {
                    transaction_id: 42,
                    request_id: req_id,
                    result: Ok(ok_unit.clone()),
                },
            );
            while let Ok(routed) = rx.try_recv() {
                match routed.msg {
                    RendererHostMsg::IndexedDb(IdbHostRequest::SubmitOp { request_id, .. }) => {
                        sent_ids.push(request_id);
                    }
                    RendererHostMsg::IndexedDb(IdbHostRequest::CommitTransaction {
                        transaction_id: 42,
                        ..
                    }) => {
                        saw_commit = true;
                    }
                    other => panic!("unexpected msg: {other:?}"),
                }
            }
        }
        assert_eq!(sent_ids, (1..=10).collect::<Vec<_>>());
        assert!(saw_commit);

        // Single op larger than window (`8 KiB > 4 KiB`) sends immediately when in-flight is empty.
        throttle.send(put(99, 8 * 1024));
        assert!(matches!(
            rx.try_recv().map(|r| r.msg),
            Ok(RendererHostMsg::IndexedDb(IdbHostRequest::SubmitOp {
                request_id: 99,
                ..
            }))
        ));
        // A second op queues behind it until 99 settles; AbortTransaction drops the queued op.
        throttle.send(put(100, 1024));
        assert!(rx.try_recv().is_err());
        throttle.send(dom_api::OutboundIdbRequest::Ready(
            IdbHostRequest::AbortTransaction {
                source,
                transaction_id: 42,
                error: protocol::indexed_db::IdbWireError::Abort,
            },
        ));
        assert!(matches!(
            rx.try_recv().map(|r| r.msg),
            Ok(RendererHostMsg::IndexedDb(
                IdbHostRequest::AbortTransaction {
                    transaction_id: 42,
                    ..
                }
            ))
        ));
        assert!(rx.try_recv().is_err());
    }
}
