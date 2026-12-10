//! Per-renderer outbound transport for browser-managed `Blob` capability
//! grants and per-thread incremental `ipc::data_pipe` stream draining.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;

use base::AtomicSequenceNumber;
use dom::{
    BlobBacking, BlobData, BodyData, BodyPart, FileInfo, MAX_REMOTE_BLOB_BYTE_LENGTH,
    MAX_REMOTE_INLINE_UPLOAD_BYTES, RemoteBlob, RemoteBlobId, RemoteBlobPart, RemoteBlobTransport,
};
use dom_api::{BlobReadEvent, BlobReadSink};
use ipc::data_pipe::{Consumer, Read};
use protocol::blob::{
    BLOB_READ_CHUNK_BYTES, BlobClientEvent, BlobDataWire, BlobHostRequest, BlobPartWire,
    BlobUrlData, MAX_BLOB_BYTE_LENGTH, MAX_BLOB_ITEMS, MAX_INLINE_BLOB_UPLOAD_BYTES,
    SerializedBlob, WireBlobId, WireFileInfo,
};
use protocol::control_channel::BrowserSender;
use protocol::network::{PostData, RequestBodyPart};
use protocol::renderer::RendererHostMsg;
use protocol::{BigBuffer, WorkerToken};

const _: () = assert!(MAX_REMOTE_BLOB_BYTE_LENGTH == MAX_BLOB_BYTE_LENGTH);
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
    let blobs = from_serialized_blobs(Some(transport), std::mem::take(&mut history.blobs));
    history
        .state
        .take()
        .map(|bytes| dom::StoredSerializedValue {
            bytes: bytes.into_bytes().to_vec(),
            blobs,
        })
}

/// Encodes `blobs` onto an outbound IndexedDB `Put` or `CursorUpdate` request,
/// returning keep-alive [`RemoteBlob`] guards that the caller must drop only
/// after enqueueing the message on the ordered browser channel.
///
/// When limits are exceeded (`to_serialized_blobs` returns `None`), attaches a
/// single [`BlobDataWire::Broken`] entry so `IndexedDbHost` fails the operation
/// cleanly with `UnknownError` instead of dropping the message and stalling the
/// transaction.
pub(crate) fn encode_idb_request_blobs(
    request: &mut protocol::indexed_db::IdbHostRequest,
    blobs: &[BlobData],
) -> Vec<RemoteBlob> {
    if blobs.is_empty() {
        return Vec::new();
    }
    let wire_slot = match request {
        protocol::indexed_db::IdbHostRequest::SubmitOp {
            op:
                protocol::indexed_db::IdbWireOp::Put { blobs, .. }
                | protocol::indexed_db::IdbWireOp::CursorUpdate { blobs, .. },
            ..
        } => blobs,
        _ => return Vec::new(),
    };
    match to_serialized_blobs(blobs) {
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
}

/// Immediately extracts and adopts every `SerializedBlob` attached to an
/// inbound [`protocol::indexed_db::IdbClientEvent`] in record order so dropping
/// the event on a torn-down or inactive context deterministically releases all
/// browser-exported host grants.
pub(crate) fn adopt_idb_client_event(
    transport: Option<&Arc<RendererBlobTransport>>,
    mut event: protocol::indexed_db::IdbClientEvent,
) -> dom_api::AdoptedIdbEvent {
    let mut record_blobs = Vec::new();
    if let protocol::indexed_db::IdbClientEvent::OpResult {
        result: Ok(op_result),
        ..
    } = &mut event
    {
        use protocol::indexed_db::IdbWireOpResult;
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
        event,
        record_blobs,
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
/// remote blob bytes back into the renderer.
pub(crate) fn to_blob_url_data(data: &BlobData) -> BlobUrlData {
    match data.backing() {
        BlobBacking::InMemory { .. } => BlobUrlData::Data(data.shared_bytes().into()),
        BlobBacking::Remote { handle, range } => BlobUrlData::Blob {
            id: to_wire_id(handle.id()),
            offset: range.start,
            len: data.size(),
        },
        BlobBacking::Broken => BlobUrlData::Broken,
    }
}

/// Converts a structured [`BodyData`] into IPC upload body parts for requests
/// carrying browser-managed or broken blobs.
pub(crate) fn to_request_body_parts(body: &BodyData) -> Vec<RequestBodyPart> {
    match body {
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
    }
}

/// Encodes an HTML `<form method="post">` body into [`PostData`].
pub(crate) fn to_post_data(content_type: String, body: &BodyData) -> PostData {
    match body {
        BodyData::Bytes(bytes) => PostData::inline(content_type, BigBuffer::copy_from_slice(bytes)),
        BodyData::Parts { .. } | BodyData::Broken => PostData {
            content_type,
            body: BigBuffer::default(),
            parts: to_request_body_parts(body),
            resolved_token: None,
        },
    }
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
    next_read_id: AtomicSequenceNumber<u64>,
}

impl RendererBlobTransport {
    /// Creates a per-renderer transport sending Blob registry IPC messages on
    /// `to_browser`.
    pub(crate) fn new(to_browser: BrowserSender) -> Self {
        Self {
            to_browser,
            next_client_id: AtomicSequenceNumber::<u64>::starting_at(1),
            next_read_id: AtomicSequenceNumber::<u64>::starting_at(1),
        }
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

    /// Sends a streaming range-read request and returns its unique request ID.
    pub(crate) fn request_read(
        &self,
        worker: Option<WorkerToken>,
        id: RemoteBlobId,
        offset: u64,
        len: u64,
    ) -> u64 {
        let request_id = self.next_read_id.get_next();
        let _ = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Read {
                request_id,
                worker,
                id: to_wire_id(id),
                offset,
                len,
            }));
        request_id
    }

    /// Sends a `web_tests`-only request to export a named fixture blob.
    pub(crate) fn acquire_test_blob(
        &self,
        worker: Option<WorkerToken>,
        request_id: u64,
        name: String,
    ) {
        let _ = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::AcquireTestBlob {
                request_id,
                worker,
                name,
            }));
    }
}

impl RemoteBlobTransport for RendererBlobTransport {
    fn register_composite(&self, parts: Vec<RemoteBlobPart>) -> RemoteBlobId {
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
        let _ = self
            .to_browser
            .send(RendererHostMsg::Blob(BlobHostRequest::Register {
                client_id,
                parts: wire_parts,
            }));
        RemoteBlobId::Client(client_id)
    }

    fn drop_blob(&self, id: RemoteBlobId) {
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

struct ActiveRead {
    /// Pins the capability grant until the stream terminates or is cancelled.
    _handle: RemoteBlob,
    ipc_request_id: u64,
    expected_len: u64,
    report_progress: bool,
    consumer: Option<Consumer>,
    buf: Vec<u8>,
}

/// Single-threaded owner of in-flight remote blob reads on `CrRendererMain` or
/// a dedicated/shared worker thread. Wrapped in `Rc<RefCell<_>>` solely so the
/// thread-local [`BlobReadSink`] implementation can enqueue and cancel streams
/// synchronously; borrows are never held across callbacks into script.
pub(crate) struct BlobReaderManager {
    transport: Arc<RendererBlobTransport>,
    worker: Option<WorkerToken>,
    wake: Arc<dyn Fn(u64) + Send + Sync>,
    active: HashMap<u64, ActiveRead>,
    ipc_to_read: HashMap<u64, u64>,
}

impl BlobReaderManager {
    pub(crate) fn transport(&self) -> Arc<RendererBlobTransport> {
        Arc::clone(&self.transport)
    }

    pub(crate) fn new(
        transport: Arc<RendererBlobTransport>,
        worker: Option<WorkerToken>,
        wake: Arc<dyn Fn(u64) + Send + Sync>,
    ) -> Rc<RefCell<Self>> {
        Rc::new(RefCell::new(Self {
            transport,
            worker,
            wake,
            active: HashMap::new(),
            ipc_to_read: HashMap::new(),
        }))
    }

    /// Creates the [`BlobReadSink`] bridge handed to the thread's script engine.
    pub(crate) fn sink(this: &Rc<RefCell<Self>>) -> Box<dyn BlobReadSink> {
        Box::new(RendererBlobReadSink(Rc::clone(this)))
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
                let (expected_len, wake) = match mgr.active.get(&read_id) {
                    Some(entry) => (entry.expected_len, Arc::clone(&mgr.wake)),
                    None => {
                        drop(pipe);
                        return BlobDispatch::None;
                    }
                };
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

    fn drain_locked(&mut self, read_id: u64) -> Option<BlobReadEvent> {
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
            let consumer = entry.consumer.as_mut()?;
            let mut result: Option<Result<(), ()>> = None;
            let mut hit_budget = true;
            for _ in 0..MAX_CHUNKS_PER_DRAIN {
                match consumer.read(BLOB_READ_CHUNK_BYTES) {
                    Read::Data(chunk) => {
                        let Some(next_len) = entry.buf.len().checked_add(chunk.len()) else {
                            result = Some(Err(()));
                            hit_budget = false;
                            break;
                        };
                        if next_len > expected || entry.buf.try_reserve(chunk.len()).is_err() {
                            result = Some(Err(()));
                            hit_budget = false;
                            break;
                        }
                        entry.buf.extend_from_slice(&chunk);
                        progressed = true;
                    }
                    Read::Done => {
                        result = Some(if entry.buf.len() == expected {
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
                entry.report_progress,
                u64::try_from(entry.buf.len()).unwrap_or(u64::MAX),
                entry.expected_len,
            )
        };
        match outcome {
            (Some(Ok(())), _, _, _, _) => {
                let entry = self.active.remove(&read_id)?;
                Some(BlobReadEvent::Complete(entry.buf))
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

    fn start_read(
        &mut self,
        read_id: u64,
        handle: RemoteBlob,
        offset: u64,
        len: u64,
        report_progress: bool,
    ) {
        let ipc_request_id = self
            .transport
            .request_read(self.worker, handle.id(), offset, len);
        self.ipc_to_read.insert(ipc_request_id, read_id);
        self.active.insert(
            read_id,
            ActiveRead {
                _handle: handle,
                ipc_request_id,
                expected_len: len,
                report_progress,
                consumer: None,
                buf: Vec::new(),
            },
        );
    }

    fn cancel_read(&mut self, read_id: u64) {
        if let Some(entry) = self.active.remove(&read_id) {
            self.ipc_to_read.remove(&entry.ipc_request_id);
            drop(entry);
        }
    }
}

struct RendererBlobReadSink(Rc<RefCell<BlobReaderManager>>);

impl BlobReadSink for RendererBlobReadSink {
    fn start_read(
        &self,
        read_id: u64,
        handle: RemoteBlob,
        offset: u64,
        len: u64,
        report_progress: bool,
    ) {
        self.0
            .borrow_mut()
            .start_read(read_id, handle, offset, len, report_progress);
    }

    fn cancel_read(&self, read_id: u64) {
        self.0.borrow_mut().cancel_read(read_id);
    }

    fn acquire_test_blob(&self, request_id: u64, name: &str) {
        let mgr = self.0.borrow();
        mgr.transport
            .acquire_test_blob(mgr.worker, request_id, name.to_owned());
    }
}

#[cfg(test)]
mod tests {
    use dom::BlobComposePart;
    use protocol::blob::{BlobError, WireBlobId};
    use protocol::renderer::RendererMsg;
    use protocol::{DedicatedWorkerToken, WorkerToken};

    use super::*;

    #[test]
    fn transport_registers_before_returning_and_drops_from_other_thread() {
        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into()));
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

        let req_id = transport.request_read(None, composed_id, 1, 4);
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
        let transport = Arc::new(RendererBlobTransport::new(tx.into()));
        let mgr = BlobReaderManager::new(Arc::clone(&transport), None, Arc::new(|_| {}));
        let sink = BlobReaderManager::sink(&mgr);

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
        sink.start_read(1, handle.clone(), 0, 5, true);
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
        sink.start_read(2, handle, 0, 5, false);
        let ipc_id2 = match rx.try_recv().unwrap().msg {
            RendererHostMsg::Blob(BlobHostRequest::Read { request_id, .. }) => request_id,
            other => panic!("{other:?}"),
        };
        sink.cancel_read(2);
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

    #[test]
    fn encode_and_adopt_idb_request_and_event_blobs() {
        use protocol::indexed_db::{
            IdbClientEvent, IdbHostRequest, IdbKey, IdbSource, IdbWireCursorEntry, IdbWireOp,
            IdbWireOpResult, IdbWireRecord, IdbWireValue,
        };

        let (tx, rx) = crossbeam_channel::unbounded();
        let transport = Arc::new(RendererBlobTransport::new(tx.into()));
        let shared: Arc<dyn RemoteBlobTransport> = Arc::clone(&transport) as _;
        let remote = RemoteBlob::new(RemoteBlobId::Host(11), shared);
        let inline_blob = BlobData::new(b"abc".to_vec(), "text/plain".to_owned());
        let remote_blob =
            BlobData::from_remote_range(remote.clone(), 1..4, "application/bin".to_owned());

        let mut req = IdbHostRequest::SubmitOp {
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
        };
        let guards = encode_idb_request_blobs(&mut req, &[inline_blob, remote_blob]);
        assert_eq!(guards.len(), 1);
        drop(remote);
        // Guard still pins Host(11) until the caller drops it after send.
        assert!(rx.try_recv().is_err());
        if let IdbHostRequest::SubmitOp {
            op: IdbWireOp::Put { blobs, .. },
            ..
        } = &req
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
        let overflow_guards = encode_idb_request_blobs(&mut req, &too_many);
        assert!(overflow_guards.is_empty());
        if let IdbHostRequest::SubmitOp {
            op: IdbWireOp::Put { blobs, .. },
            ..
        } = &req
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
                result: Ok(IdbWireOpResult::OptionalValue(Some(IdbWireValue {
                    value: BigBuffer::default(),
                    blobs: vec![host_entry(21)],
                }))),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 2,
                result: Ok(IdbWireOpResult::OptionalRecord(Some(IdbWireRecord {
                    key: key.clone(),
                    value: BigBuffer::default(),
                    blobs: vec![host_entry(22)],
                }))),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 3,
                result: Ok(IdbWireOpResult::Values(vec![IdbWireValue {
                    value: BigBuffer::default(),
                    blobs: vec![host_entry(23)],
                }])),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 4,
                result: Ok(IdbWireOpResult::Records(vec![IdbWireRecord {
                    key: key.clone(),
                    value: BigBuffer::default(),
                    blobs: vec![host_entry(24)],
                }])),
            },
            IdbClientEvent::OpResult {
                transaction_id: 1,
                request_id: 5,
                result: Ok(IdbWireOpResult::Cursor(Some(IdbWireCursorEntry {
                    key: key.clone(),
                    primary_key: key,
                    value: Some(BigBuffer::default()),
                    blobs: vec![host_entry(25)],
                }))),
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
}
