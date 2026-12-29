//! Thin browser-side glue attaching [`indexed_db::IndexedDbContext`] to a
//! [`crate::StoragePartition`] and routing outbound [`IdbEvent`]s straight back
//! to each execution context's [`RendererSender`] without hopping through the
//! browser UI thread.

use std::collections::{HashMap, VecDeque};
use std::future::poll_fn;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError, RwLock, Weak};
use std::task::Poll;
use std::time::Instant;

use ::blob_storage::{
    BlobChunkReader, BlobLease, BlobStorageContext, CapabilityError, RendererId as BlobRendererId,
    TaskAbort,
};
use ::indexed_db::{
    BlobInput, ClientId, ConnectionId, CursorId, DbInstanceId, IdbError, IdbEvent,
    IndexBackfillEntry, IndexKeys, QuerySource, RecordInput, Reply, RequestId, StoredBlobRef,
    TransactionId, TxOp, TxOpResult,
};
use bytes::Bytes;
use ipc::data_pipe::{Consumer, Read};
use protocol::BigBuffer;
use protocol::blob::{
    BLOB_READ_CHUNK_BYTES, BlobDataWire, BlobError, MAX_BLOB_BYTE_LENGTH, MAX_BLOB_ITEMS,
    MAX_INLINE_BLOB_UPLOAD_BYTES, SerializedBlob, WireBlobId, WireFileInfo, serialized_blobs_valid,
};
use protocol::control_channel::SendError;
use protocol::indexed_db::{
    BoundedIdbDatabases, BoundedIdbMetadata, BoundedIdbOpResult, EncodedIdbKey,
    IDB_RESULT_WINDOW_BYTES, IdbClientEvent, IdbHostRequest, IdbKeyPath, IdbKeyRange, IdbString,
    IdbWireCursorEntry, IdbWireError, IdbWireIndexBackfillEntry, IdbWireIndexKeys, IdbWireOp,
    IdbWireOpResult, IdbWireQuerySource, IdbWireRecord, IdbWireResolvedIndexKeys, IdbWireValue,
    MAX_IDB_NAME_UTF16_UNITS, MAX_IDB_SCOPE_STORES, MAX_IPC_PAYLOAD_BYTES,
};
use protocol::renderer::RendererMsg;
use protocol::request::{RequestIds, RequestRoute, Responder};
use protocol::{SharedWorkerToken, StorageEstimate, WorkerToken};
use renderer::RendererSender;
use site::StorageKey;

use crate::Profile;
use crate::storage_partition::{LiveRendererGate, ResolvedBlob, ResolvedBlobData, ResolvedBlobs};

const DIRNAME: &str = "IndexedDB";

/// Maximum combined staged payload bytes buffered per renderer in
/// [`StagingState`] while awaiting remote blob prefetches (64 MiB).
const MAX_STAGING_BYTES_PER_RENDERER: usize = 64 * 1024 * 1024;

/// Maximum number of queued transaction operations buffered per renderer in
/// [`StagingState`] while awaiting remote blob prefetches.
const MAX_STAGING_OPS_PER_RENDERER: usize = 4_096;

type TxKey = (ClientId, TransactionId);

/// The profile's IndexedDB thread, holding each request's [`IdbAnswer`].
type IndexedDbContext = ::indexed_db::IndexedDbContext<IdbAnswer>;

/// What answers one IndexedDB request (an `IDBFactory` request, an
/// operation, or a transaction, which its end answers) of one execution
/// context: made as the request arrives, kept with it, in the staging queue
/// and then the engine, till it is answered (Chromium's IndexedDB mojo reply
/// callbacks, which answer with an error when destroyed unrun).
pub(crate) struct IdbAnswer {
    way: AnswerWay,
    worker: Option<WorkerToken>,
    scope_id: u64,
}

/// How an [`IdbAnswer`]'s answer goes back.
enum AnswerWay {
    /// A request's: answered once, or failed.
    Request(Responder<RendererSender>),
    /// A backfill's (numbered 0), the renderer's own step of its
    /// `versionchange` transaction, which nothing waits on: an answer goes
    /// as it comes, and none says nothing.
    Backfill(RendererSender),
}

impl IdbAnswer {
    /// The answer to `request`, if it waits for one: closing a connection,
    /// acknowledging a `versionchange`, committing or aborting a transaction
    /// and forgetting a scope don't.
    pub(crate) fn of(
        request: &IdbHostRequest,
        worker: Option<WorkerToken>,
        scope_id: u64,
        to_renderer: &RendererSender,
    ) -> Option<Self> {
        let id = match request {
            IdbHostRequest::Databases { request_id, .. }
            | IdbHostRequest::Open { request_id, .. }
            | IdbHostRequest::DeleteDatabase { request_id, .. }
            | IdbHostRequest::SubmitOp { request_id, .. } => *request_id,
            IdbHostRequest::BeginTransaction { transaction_id, .. } => *transaction_id,
            IdbHostRequest::AckVersionChange { .. }
            | IdbHostRequest::CloseConnection { .. }
            | IdbHostRequest::CommitTransaction { .. }
            | IdbHostRequest::AbortTransaction { .. }
            | IdbHostRequest::ForgetScope { .. }
            | IdbHostRequest::AckResults { .. } => return None,
        };
        let way = match (request, id) {
            (IdbHostRequest::SubmitOp { .. }, 0) => AnswerWay::Backfill(to_renderer.clone()),
            _ => AnswerWay::Request(Responder::new(
                to_renderer.clone(),
                id,
                RequestRoute {
                    local_root: None,
                    worker,
                },
            )),
        };
        Some(Self {
            way,
            worker,
            scope_id,
        })
    }

    fn respond(self, event: IdbClientEvent) {
        // Refused, the request was told it failed; gone, no one waits.
        match self.try_respond(event) {
            Ok(()) | Err(SendError::Refused | SendError::Gone) => {}
        }
    }

    /// [`respond`](Self::respond), saying if the answer didn't get there.
    fn try_respond(self, event: IdbClientEvent) -> Result<(), SendError> {
        let msg = RendererMsg::IndexedDb {
            worker: self.worker,
            scope_id: self.scope_id,
            event,
        };
        match self.way {
            AnswerWay::Request(responder) => responder.try_respond(|_| msg),
            AnswerWay::Backfill(to_renderer) => to_renderer.send(None, msg),
        }
    }
}

impl Reply for IdbAnswer {
    fn id(&self) -> u64 {
        match &self.way {
            AnswerWay::Request(responder) => responder.id(),
            AnswerWay::Backfill(_) => 0,
        }
    }

    fn forget(self) {
        match self.way {
            AnswerWay::Request(responder) => responder.forget(),
            AnswerWay::Backfill(_) => {}
        }
    }
}

/// Pre-validated `Blob` / `File` payload extracted from an inbound IndexedDB
/// write request on `IoThreadHost` before leaving the renderer's IPC ordering
/// domain.
pub(crate) enum StagedBlobData {
    Inline(Vec<u8>),
    Remote {
        lease: BlobLease,
        offset: u64,
        len: u64,
    },
    Broken,
}

/// One staged `Blob` / `File` side-table entry paired with its metadata.
pub(crate) struct StagedBlobInput {
    pub(crate) size: u64,
    pub(crate) content_type: String,
    pub(crate) file: Option<WireFileInfo>,
    pub(crate) data: StagedBlobData,
}

/// Non-owning random-access adapter bridging [`BlobStorageContext`] reads onto
/// [`IndexedDbContext::read_blob_chunk`].
///
/// The matching active lease is held separately via [`IdbBlobLease`] so
/// `BlobStorageContext` shutdown observes every `release_blob` strictly even if
/// an unpolled read task is aborted.
struct IdbBlobReader {
    context: Arc<IndexedDbContext>,
    instance_id: DbInstanceId,
    blob_number: i64,
    expected_size: u64,
}

impl BlobChunkReader for IdbBlobReader {
    fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, BlobError> {
        let chunk = self.context.read_blob_chunk(
            self.instance_id,
            self.blob_number,
            self.expected_size,
            offset,
            dst.len(),
        )?;
        let Some(target) = dst.get_mut(..chunk.len()) else {
            return Err(BlobError::NotReadable);
        };
        target.copy_from_slice(&chunk);
        Ok(chunk.len())
    }
}

/// RAII release guard for one active IndexedDB blob refcount returned inside a
/// [`StoredBlobRef`].
struct IdbBlobLease {
    context: Arc<IndexedDbContext>,
    instance_id: DbInstanceId,
    blob_number: i64,
}

impl Drop for IdbBlobLease {
    fn drop(&mut self) {
        self.context
            .release_blob(self.instance_id, self.blob_number);
    }
}

enum WriteOpTemplate {
    Put {
        store_id: i64,
        key: Option<EncodedIdbKey>,
        value: Vec<u8>,
        index_keys: Vec<IdbWireIndexKeys>,
        no_overwrite: bool,
    },
    CursorUpdate {
        cursor_id: CursorId,
        value: Vec<u8>,
        index_keys: Vec<IndexKeys>,
    },
}

impl WriteOpTemplate {
    fn into_tx_op(self, blobs: Vec<BlobInput>) -> TxOp {
        match self {
            Self::Put {
                store_id,
                key,
                value,
                index_keys,
                no_overwrite,
            } => TxOp::Put {
                store_id,
                record: RecordInput {
                    key,
                    value,
                    blobs,
                    index_keys,
                    no_overwrite,
                },
            },
            Self::CursorUpdate {
                cursor_id,
                value,
                index_keys,
            } => TxOp::CursorUpdate {
                cursor_id,
                value,
                blobs,
                index_keys,
            },
        }
    }
}

enum StagedOpPlan {
    Immediate {
        result: Result<TxOp, IdbWireError>,
        staged_bytes: usize,
    },
    NeedsPrefetch {
        template: WriteOpTemplate,
        blobs: Vec<StagedBlobInput>,
        staged_bytes: usize,
    },
}

enum ReadyOutcome {
    Submit(TxOp),
    OpError(IdbWireError),
    AbortTx(IdbError),
}

enum StagedTxItem {
    Ready {
        answer: IdbAnswer,
        outcome: ReadyOutcome,
        staged_bytes: usize,
    },
    PendingRemote {
        seq: u64,
        answer: IdbAnswer,
        ready: Option<ReadyOutcome>,
        abort: Option<TaskAbort>,
        staged_bytes: usize,
    },
    Commit,
}

#[derive(Clone, Copy)]
struct StagingLimits {
    max_bytes: usize,
    max_ops: usize,
}

impl Default for StagingLimits {
    fn default() -> Self {
        Self {
            max_bytes: MAX_STAGING_BYTES_PER_RENDERER,
            max_ops: MAX_STAGING_OPS_PER_RENDERER,
        }
    }
}

#[derive(Clone, Copy, Default)]
struct RendererStagingUsage {
    bytes: usize,
    ops: usize,
}

struct TxStagingQueue {
    renderer_id: u64,
    generation: u64,
    queued_bytes: usize,
    queued_ops: usize,
    items: VecDeque<StagedTxItem>,
}

impl TxStagingQueue {
    /// Its transaction aborted, or its client has gone: the operations it
    /// holds are answered by the transaction's end, or by no one.
    fn forget(self) {
        for item in self.items {
            match item {
                StagedTxItem::Ready { answer, .. } | StagedTxItem::PendingRemote { answer, .. } => {
                    answer.forget();
                }
                StagedTxItem::Commit => {}
            }
        }
    }
}

struct StagingState {
    next_gen: u64,
    next_seq: u64,
    limits: StagingLimits,
    queues: HashMap<TxKey, TxStagingQueue>,
    renderer_usage: HashMap<u64, RendererStagingUsage>,
}

impl Default for StagingState {
    fn default() -> Self {
        Self {
            next_gen: 1,
            next_seq: 1,
            limits: StagingLimits::default(),
            queues: HashMap::new(),
            renderer_usage: HashMap::new(),
        }
    }
}

impl StagingState {
    fn can_enqueue(&self, renderer_id: u64, staged_bytes: usize) -> bool {
        let usage = self
            .renderer_usage
            .get(&renderer_id)
            .copied()
            .unwrap_or_default();
        let Some(next_ops) = usage.ops.checked_add(1) else {
            return false;
        };
        if next_ops > self.limits.max_ops {
            return false;
        }
        let Some(next_bytes) = usage.bytes.checked_add(staged_bytes) else {
            return false;
        };
        next_bytes <= self.limits.max_bytes
    }

    fn charge(&mut self, renderer_id: u64, staged_bytes: usize) {
        let usage = self.renderer_usage.entry(renderer_id).or_default();
        usage.ops = usage.ops.saturating_add(1);
        usage.bytes = usage.bytes.saturating_add(staged_bytes);
    }

    fn release(&mut self, renderer_id: u64, staged_bytes: usize, ops: usize) {
        let empty = if let Some(usage) = self.renderer_usage.get_mut(&renderer_id) {
            usage.bytes = usage.bytes.saturating_sub(staged_bytes);
            usage.ops = usage.ops.saturating_sub(ops);
            usage.bytes == 0 && usage.ops == 0
        } else {
            false
        };
        if empty {
            self.renderer_usage.remove(&renderer_id);
        }
    }

    fn remove_queue(&mut self, key: &TxKey) -> Option<TxStagingQueue> {
        let queue = self.queues.remove(key)?;
        self.release(queue.renderer_id, queue.queued_bytes, queue.queued_ops);
        Some(queue)
    }

    fn clear_all(&mut self) -> Vec<TxStagingQueue> {
        self.renderer_usage.clear();
        self.queues.drain().map(|(_, queue)| queue).collect()
    }
}

/// Decodes `IdbHostRequest::SubmitOp.op` once on `IoThreadHost`. Returns
/// `Err(BadMessage)` when the wire bytes inside `BoundedIdbOp` are malformed.
pub(crate) fn decode_submit_op(
    request: &IdbHostRequest,
) -> Result<Option<IdbWireOp>, ipc::core::frame::BadMessage> {
    match request {
        IdbHostRequest::SubmitOp { op, .. } => op.decode().map(Some),
        _ => Ok(None),
    }
}

/// Validates and resolves write-op `SerializedBlob` entries against
/// `renderer`'s capability table on `IoThreadHost` in FIFO order with
/// `BlobHostRequest::Drop`.
///
/// Inline `BlobDataWire::Data` payloads flow straight into `StagedBlobData::Inline`
/// without hopping through `BlobStorageContext`. Returns `Err(CapabilityError)`
/// only on protocol violations (caller emits `BadMessageReason::InvalidBlobRequest`).
pub(crate) fn resolve_write_blobs(
    blobs: &BlobStorageContext,
    renderer: BlobRendererId,
    decoded_op: Option<&mut IdbWireOp>,
) -> Result<Vec<StagedBlobInput>, CapabilityError> {
    let wire = match decoded_op {
        Some(IdbWireOp::Put { blobs, .. } | IdbWireOp::CursorUpdate { blobs, .. }) => {
            std::mem::take(blobs)
        }
        _ => return Ok(Vec::new()),
    };
    if wire.is_empty() {
        return Ok(Vec::new());
    }
    if !serialized_blobs_valid(&wire, MAX_INLINE_BLOB_UPLOAD_BYTES) {
        return Err(CapabilityError::InlinePayloadTooLarge);
    }
    let mut staged = Vec::with_capacity(wire.len());
    for entry in wire {
        if entry.size > MAX_BLOB_BYTE_LENGTH {
            return Err(CapabilityError::OutOfRange);
        }
        let data = match entry.data {
            BlobDataWire::Data(buf) => {
                if u64::try_from(buf.len()) != Ok(entry.size) {
                    return Err(CapabilityError::OutOfRange);
                }
                StagedBlobData::Inline(Vec::from(buf))
            }
            BlobDataWire::Blob { id, offset, len } => {
                if len != entry.size {
                    return Err(CapabilityError::OutOfRange);
                }
                let lease = blobs.acquire_from_renderer(renderer, id)?;
                let Some(end) = offset.checked_add(len) else {
                    return Err(CapabilityError::OutOfRange);
                };
                if lease.broken_error().is_some() {
                    // Keep the broken-entry check ahead of `end > lease.len()`:
                    // async composite registration stores a 0-byte broken stub
                    // on budget exhaustion while the renderer retains the
                    // precomputed logical byte length.
                    StagedBlobData::Broken
                } else if end > lease.len() {
                    return Err(CapabilityError::OutOfRange);
                } else if len == 0 {
                    StagedBlobData::Inline(Vec::new())
                } else {
                    StagedBlobData::Remote { lease, offset, len }
                }
            }
            BlobDataWire::Broken => StagedBlobData::Broken,
        };
        staged.push(StagedBlobInput {
            size: entry.size,
            content_type: entry.content_type,
            file: entry.file,
            data,
        });
    }
    Ok(staged)
}

#[derive(Clone)]
struct ClientRoute {
    renderer_id: u64,
    worker: Option<WorkerToken>,
    scope_id: u64,
    to_renderer: RendererSender,
    /// The numbers of the browser's requests of the renderer (its host's).
    request_ids: Arc<RequestIds>,
}

/// A `versionchange` the browser waits on the renderer to answer (its
/// connection's ack), by the client, the connection and the request it is
/// for.
#[derive(Clone, Copy, PartialEq, Eq)]
struct VersionChangeWait {
    client: ClientId,
    connection: ConnectionId,
    request: RequestId,
}

struct RouterState {
    next_client_id: u64,
    clients: HashMap<ClientId, ClientRoute>,
    shared_workers: HashMap<(u64, SharedWorkerToken), ClientId>,
    /// The `versionchange`s sent and not yet answered, by the renderer and
    /// the browser's number for the request: a failure names it so. One a
    /// connection's ack or close answers, or whose client goes, is taken
    /// out; there are as many as the connections the renderer holds open
    /// in its clients times the opens and deletes blocked on them.
    version_changes: HashMap<(u64, u64), VersionChangeWait>,
}

impl Default for RouterState {
    fn default() -> Self {
        Self {
            next_client_id: 1,
            clients: HashMap::new(),
            shared_workers: HashMap::new(),
            version_changes: HashMap::new(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct RendererWindow {
    in_flight_bytes: usize,
    paused: bool,
}

struct ResultWindowInner {
    window_bytes: usize,
    renderers: HashMap<u64, RendererWindow>,
}

/// Per-renderer in-flight IndexedDB result byte window.
///
/// Lock order: always acquired before `IndexedDbContext`'s internal queue lock
/// (`set_renderer_paused`) so pause/resume transitions are serialized without
/// reordering races.
struct ResultWindowState {
    inner: Mutex<ResultWindowInner>,
}

impl ResultWindowState {
    fn new(window_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(ResultWindowInner {
                window_bytes,
                renderers: HashMap::new(),
            }),
        }
    }

    fn charge(&self, renderer_id: u64, bytes: usize, context: Option<&IndexedDbContext>) {
        if bytes == 0 {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let limit = guard.window_bytes;
        let entry = guard.renderers.entry(renderer_id).or_default();
        entry.in_flight_bytes = entry.in_flight_bytes.saturating_add(bytes);
        if !entry.paused && entry.in_flight_bytes >= limit {
            entry.paused = true;
            if let Some(ctx) = context {
                ctx.set_renderer_paused(renderer_id, true);
            }
        }
    }

    fn release(&self, renderer_id: u64, bytes: usize, context: Option<&IndexedDbContext>) {
        if bytes == 0 {
            return;
        }
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let limit = guard.window_bytes;
        let mut remove = false;
        if let Some(entry) = guard.renderers.get_mut(&renderer_id) {
            if bytes > entry.in_flight_bytes {
                tracing::debug!(
                    renderer_id,
                    acked_bytes = bytes,
                    in_flight_bytes = entry.in_flight_bytes,
                    "IndexedDB result ack exceeded tracked in-flight bytes"
                );
            }
            entry.in_flight_bytes = entry.in_flight_bytes.saturating_sub(bytes);
            if entry.paused && entry.in_flight_bytes < limit {
                entry.paused = false;
                if let Some(ctx) = context {
                    ctx.set_renderer_paused(renderer_id, false);
                }
            }
            remove = entry.in_flight_bytes == 0 && !entry.paused;
        }
        if remove {
            guard.renderers.remove(&renderer_id);
        }
    }

    fn forget_renderer(&self, renderer_id: u64, context: &IndexedDbContext) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(entry) = guard.renderers.remove(&renderer_id)
            && entry.paused
        {
            context.set_renderer_paused(renderer_id, false);
        }
    }

    #[cfg(test)]
    fn snapshot(&self, renderer_id: u64) -> (usize, bool) {
        let guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .renderers
            .get(&renderer_id)
            .map_or((0, false), |entry| (entry.in_flight_bytes, entry.paused))
    }
}

/// Per-`StoragePartition` wrapper owning the background [`IndexedDbContext`]
/// thread, the `ClientId -> RendererSender` return table, per-renderer result
/// flow-control window, and per-transaction FIFO blob pre-fetch queues.
#[derive(Clone)]
pub struct IndexedDbHost {
    context: Arc<IndexedDbContext>,
    blobs: BlobStorageContext,
    router: Arc<RwLock<RouterState>>,
    staging: Arc<Mutex<StagingState>>,
    result_window: Arc<ResultWindowState>,
    ctx_slot: Arc<Mutex<Option<Weak<IndexedDbContext>>>>,
    /// The profile's folder, whose disk the databases are on; none in memory.
    profile_dir: Option<Arc<Path>>,
}

impl IndexedDbHost {
    /// Starts the profile's IndexedDB background thread (persisting under
    /// `<profile>/IndexedDB/` for disk profiles, or purely in memory).
    pub(crate) fn new(
        profile: &Profile,
        blobs: BlobStorageContext,
        live_renderers: LiveRendererGate,
    ) -> Self {
        Self::with_result_window(profile, blobs, live_renderers, IDB_RESULT_WINDOW_BYTES)
    }

    fn with_result_window(
        profile: &Profile,
        blobs: BlobStorageContext,
        live_renderers: LiveRendererGate,
        result_window_bytes: usize,
    ) -> Self {
        let dir = profile.dir().map(|path| path.join(DIRNAME));
        let router: Arc<RwLock<RouterState>> = Arc::new(RwLock::new(RouterState::default()));
        let staging: Arc<Mutex<StagingState>> = Arc::new(Mutex::new(StagingState::default()));
        let result_window = Arc::new(ResultWindowState::new(result_window_bytes));
        let ctx_slot: Arc<Mutex<Option<Weak<IndexedDbContext>>>> = Arc::new(Mutex::new(None));
        let event_router = Arc::clone(&router);
        let event_staging = Arc::clone(&staging);
        let event_window = Arc::clone(&result_window);
        let event_blobs = blobs.clone();
        let event_live_renderers = live_renderers;
        let event_ctx_slot = Arc::clone(&ctx_slot);
        let context = Arc::new(IndexedDbContext::new(
            dir,
            Arc::new(move |client, event, answer: Option<IdbAnswer>| {
                let ctx = event_ctx_slot
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .as_ref()
                    .and_then(Weak::upgrade);
                let mut collector = BlobCollector::new(ctx.clone());
                let Some(prepared) = to_wire_event(event, &mut collector, client, ctx.as_deref())
                else {
                    // Dropped unanswered, the answer tells the client the
                    // request failed (or an oversized upgrade was aborted).
                    if let Some(answer) = answer {
                        answer.forget();
                    }
                    return;
                };
                match &prepared {
                    PreparedEvent::Ready(IdbClientEvent::TransactionAbort {
                        transaction_id,
                        ..
                    }) => {
                        let removed = event_staging
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .remove_queue(&(client, TransactionId(*transaction_id)));
                        if let Some(queue) = removed {
                            queue.forget();
                        }
                    }
                    PreparedEvent::Ready(IdbClientEvent::ConnectionClosed { connection_id }) => {
                        event_router
                            .write()
                            .unwrap_or_else(|e| e.into_inner())
                            .version_changes
                            .retain(|_, wait| {
                                !(wait.client == client
                                    && wait.connection == ConnectionId(*connection_id))
                            });
                    }
                    _ => {}
                }
                let (counts, resolved) = collector.finish(&event_blobs);
                let route = {
                    let guard = event_router.read().unwrap_or_else(|e| e.into_inner());
                    guard.clients.get(&client).cloned()
                };
                let Some(route) = route else {
                    // Its client has gone: no one waits on the answer.
                    if let Some(answer) = answer {
                        answer.forget();
                    }
                    drop(resolved);
                    return;
                };
                let mut answer = answer;
                match prepared {
                    PreparedEvent::Ready(mut wire_event) => {
                        // A `versionchange` is the browser's request of the
                        // renderer: numbered from its count, and waited on, before
                        // it is sent (its failure may come before this thread is
                        // back).
                        if let IdbClientEvent::VersionChange {
                            connection_id,
                            request_id,
                            browser_request_id,
                            ..
                        } = &mut wire_event
                        {
                            *browser_request_id = route.request_ids.next();
                            event_router
                                .write()
                                .unwrap_or_else(|e| e.into_inner())
                                .version_changes
                                .insert(
                                    (route.renderer_id, *browser_request_id),
                                    VersionChangeWait {
                                        client,
                                        connection: ConnectionId(*connection_id),
                                        request: RequestId(*request_id),
                                    },
                                );
                        }
                        deliver_event(
                            client,
                            &route,
                            answer.take(),
                            ctx.as_deref(),
                            &event_window,
                            wire_event,
                        );
                    }
                    PreparedEvent::OpResult {
                        transaction_id,
                        request_id,
                        mut op_result,
                    } => {
                        if resolved.is_none() {
                            let wire_result = BoundedIdbOpResult::try_encode(&op_result)
                                .map_err(|_| IdbWireError::PayloadTooLarge);
                            deliver_event(
                                client,
                                &route,
                                answer.take(),
                                ctx.as_deref(),
                                &event_window,
                                IdbClientEvent::OpResult {
                                    transaction_id,
                                    request_id,
                                    result: wire_result,
                                },
                            );
                            return;
                        }
                        let export_blobs_ref = event_blobs.clone();
                        let export_window = Arc::clone(&event_window);
                        event_live_renderers.export_blobs_and_send(
                            route.renderer_id,
                            &event_blobs,
                            resolved.as_ref(),
                            |wire_blobs| {
                                let exported_ids: Vec<WireBlobId> = wire_blobs
                                    .iter()
                                    .filter_map(|blob| match blob.data {
                                        BlobDataWire::Blob { id, .. } => Some(id),
                                        _ => None,
                                    })
                                    .collect();
                                fill_op_result_blobs(&mut op_result, wire_blobs, &counts);
                                let wire_result = match BoundedIdbOpResult::try_encode(&op_result) {
                                    Ok(encoded) => Ok(encoded),
                                    Err(_) => {
                                        for id in exported_ids {
                                            if let Err(err) = export_blobs_ref.drop_renderer_blob(
                                                BlobRendererId(route.renderer_id),
                                                id,
                                            ) {
                                                tracing::debug!(
                                                    ?err,
                                                    "failed to release exported blob grant after oversized OpResult"
                                                );
                                            }
                                        }
                                        Err(IdbWireError::PayloadTooLarge)
                                    }
                                };
                                deliver_event(
                                    client,
                                    &route,
                                    answer.take(),
                                    ctx.as_deref(),
                                    &export_window,
                                    IdbClientEvent::OpResult {
                                        transaction_id,
                                        request_id,
                                        result: wire_result,
                                    },
                                );
                            },
                        );
                    }
                }
                // Still here, the renderer has gone, and nothing waits on it.
                if let Some(answer) = answer {
                    answer.forget();
                }
                drop(resolved);
            }),
        ));
        *ctx_slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::downgrade(&context));
        Self {
            context,
            blobs,
            router,
            staging,
            result_window,
            ctx_slot,
            profile_dir: profile.dir().map(Arc::from),
        }
    }

    /// Tells `done` what `storage_key`'s site stores and may, in turn with
    /// what renderer `renderer_id` asked of IndexedDB before; none if the
    /// renderer has too much queued. Dropped unrun once the context closed.
    pub(crate) fn estimate(
        &self,
        renderer_id: u64,
        storage_key: StorageKey,
        done: impl FnOnce(Option<StorageEstimate>) + Send + 'static,
    ) {
        let profile_dir = self.profile_dir.clone();
        let done = move |usage: Option<u64>| {
            // On the databases' thread: asking of the disk may wait for it.
            done(usage.map(|usage| crate::storage_quota::estimate(usage, profile_dir.as_deref())));
        };
        self.context.usage(renderer_id, storage_key, Box::new(done));
    }

    /// Allocates a browser-side [`ClientId`] bound to one document scope or
    /// worker inside `renderer_id`.
    pub(crate) fn register_client(
        &self,
        renderer_id: u64,
        worker: Option<WorkerToken>,
        scope_id: u64,
        to_renderer: RendererSender,
        request_ids: Arc<RequestIds>,
    ) -> Option<ClientId> {
        let client = {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            let raw = guard.next_client_id;
            guard.next_client_id = raw.checked_add(1)?;
            let client = ClientId(raw);
            guard.clients.insert(
                client,
                ClientRoute {
                    renderer_id,
                    worker,
                    scope_id,
                    to_renderer,
                    request_ids,
                },
            );
            if let Some(WorkerToken::Shared(token)) = worker {
                guard.shared_workers.insert((renderer_id, token), client);
            }
            client
        };
        self.context.register_client(client, renderer_id);
        Some(client)
    }

    /// Forwards an already-authorized request for `client` using the trusted
    /// `storage_key` resolved on `IoThreadHost`, the pre-decoded `SubmitOp`
    /// payload (from [`decode_submit_op`]), and any pre-resolved write blobs
    /// extracted via [`resolve_write_blobs`], with what answers it
    /// ([`IdbAnswer::of`]).
    #[expect(
        clippy::too_many_arguments,
        reason = "forwards IO-thread-decoded request, blobs, and reply handle cleanly without double-decoding"
    )]
    pub(crate) fn dispatch(
        &self,
        client: ClientId,
        renderer_id: u64,
        storage_key: StorageKey,
        request: IdbHostRequest,
        decoded_op: Option<IdbWireOp>,
        staged_blobs: Vec<StagedBlobInput>,
        answer: Option<IdbAnswer>,
    ) {
        let max_name_units = MAX_IDB_NAME_UTF16_UNITS;
        match (request, answer) {
            (IdbHostRequest::Databases { .. }, Some(answer)) => {
                self.context.databases(client, answer, storage_key);
            }
            (IdbHostRequest::Open { name, version, .. }, Some(answer)) => {
                if name.len() > max_name_units {
                    let request_id = answer.id();
                    answer.respond(IdbClientEvent::OpenError {
                        request_id,
                        error: IdbWireError::PayloadTooLarge,
                    });
                    return;
                }
                self.context.open_database(
                    client,
                    answer,
                    storage_key,
                    IdbString(name.into_inner()),
                    version,
                );
            }
            (IdbHostRequest::DeleteDatabase { name, .. }, Some(answer)) => {
                if name.len() > max_name_units {
                    let request_id = answer.id();
                    answer.respond(IdbClientEvent::DeleteError {
                        request_id,
                        error: IdbWireError::PayloadTooLarge,
                    });
                    return;
                }
                self.context.delete_database(
                    client,
                    answer,
                    storage_key,
                    IdbString(name.into_inner()),
                );
            }
            (
                IdbHostRequest::AckVersionChange {
                    connection_id,
                    request_id,
                    ..
                },
                _,
            ) => {
                let answered = VersionChangeWait {
                    client,
                    connection: ConnectionId(connection_id),
                    request: RequestId(request_id),
                };
                self.stop_waiting(|wait| *wait == answered);
                self.context.ack_version_change(
                    client,
                    ConnectionId(connection_id),
                    RequestId(request_id),
                );
            }
            (IdbHostRequest::CloseConnection { connection_id, .. }, _) => {
                self.stop_waiting(|wait| {
                    wait.client == client && wait.connection == ConnectionId(connection_id)
                });
                // Keep per-transaction blob staging queues intact: closing a
                // connection only marks `close_pending` so transactions that
                // already started finish pre-fetching and commit cleanly.
                self.context
                    .close_connection(client, ConnectionId(connection_id));
            }
            (
                IdbHostRequest::BeginTransaction {
                    connection_id,
                    transaction_id,
                    mode,
                    scope,
                    ..
                },
                Some(answer),
            ) => {
                if scope.len() > MAX_IDB_SCOPE_STORES {
                    answer.respond(IdbClientEvent::TransactionAbort {
                        transaction_id,
                        error: IdbWireError::PayloadTooLarge,
                    });
                    return;
                }
                self.context.begin_transaction(
                    client,
                    ConnectionId(connection_id),
                    answer,
                    mode,
                    scope.into_inner(),
                );
            }
            (IdbHostRequest::SubmitOp { transaction_id, .. }, Some(answer)) => {
                let tx_id = TransactionId(transaction_id);
                let Some(op) = decoded_op else {
                    let request_id = answer.id();
                    answer.respond(IdbClientEvent::OpResult {
                        transaction_id,
                        request_id,
                        result: Err(IdbWireError::InvalidState),
                    });
                    return;
                };
                let is_populate = matches!(op, IdbWireOp::PopulateIndex { .. });
                match validate_and_stage_op(op, staged_blobs, max_name_units) {
                    StagedOpPlan::Immediate {
                        result,
                        staged_bytes,
                    } => {
                        let outcome = match result {
                            Ok(tx_op) => ReadyOutcome::Submit(tx_op),
                            Err(error) if is_populate => {
                                // Abort the upgrade transaction so an invalid or
                                // oversized backfill reply never wedges the barrier.
                                ReadyOutcome::AbortTx(from_wire_error(error))
                            }
                            Err(error) => ReadyOutcome::OpError(error),
                        };
                        let overflowed = {
                            let mut guard =
                                self.staging.lock().unwrap_or_else(PoisonError::into_inner);
                            if guard.queues.contains_key(&(client, tx_id)) {
                                if guard.can_enqueue(renderer_id, staged_bytes) {
                                    guard.charge(renderer_id, staged_bytes);
                                    if let Some(queue) = guard.queues.get_mut(&(client, tx_id)) {
                                        queue.queued_bytes =
                                            queue.queued_bytes.saturating_add(staged_bytes);
                                        queue.queued_ops = queue.queued_ops.saturating_add(1);
                                        queue.items.push_back(StagedTxItem::Ready {
                                            answer,
                                            outcome,
                                            staged_bytes,
                                        });
                                    }
                                    None
                                } else {
                                    let removed = guard.remove_queue(&(client, tx_id));
                                    self.context.abort_transaction(
                                        client,
                                        tx_id,
                                        IdbError::PayloadTooLarge,
                                    );
                                    Some((answer, removed))
                                }
                            } else {
                                dispatch_ready_outcome(
                                    &self.context,
                                    client,
                                    tx_id,
                                    answer,
                                    outcome,
                                );
                                None
                            }
                        };
                        if let Some((answer, removed)) = overflowed {
                            answer.forget();
                            if let Some(queue) = removed {
                                queue.forget();
                            }
                        }
                    }
                    StagedOpPlan::NeedsPrefetch {
                        template,
                        blobs,
                        staged_bytes,
                    } => {
                        self.enqueue_remote_write(
                            client,
                            renderer_id,
                            tx_id,
                            answer,
                            template,
                            blobs,
                            staged_bytes,
                        );
                    }
                }
            }
            (IdbHostRequest::CommitTransaction { transaction_id, .. }, _) => {
                let tx_id = TransactionId(transaction_id);
                let mut guard = self.staging.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some(queue) = guard.queues.get_mut(&(client, tx_id)) {
                    queue.items.push_back(StagedTxItem::Commit);
                } else {
                    self.context.commit_transaction(client, tx_id);
                }
            }
            (
                IdbHostRequest::AbortTransaction {
                    transaction_id,
                    error,
                    ..
                },
                _,
            ) => {
                let tx_id = TransactionId(transaction_id);
                let removed = {
                    let mut guard = self.staging.lock().unwrap_or_else(PoisonError::into_inner);
                    let removed = guard.remove_queue(&(client, tx_id));
                    self.context
                        .abort_transaction(client, tx_id, from_wire_error(error));
                    removed
                };
                // The abort answers what it held.
                if let Some(queue) = removed {
                    queue.forget();
                }
            }
            // Never: `IdbAnswer::of` gives one to every request that waits.
            (
                IdbHostRequest::Databases { .. }
                | IdbHostRequest::Open { .. }
                | IdbHostRequest::DeleteDatabase { .. }
                | IdbHostRequest::BeginTransaction { .. }
                | IdbHostRequest::SubmitOp { .. },
                None,
            )
            | (IdbHostRequest::ForgetScope { .. } | IdbHostRequest::AckResults { .. }, _) => {}
        }
    }

    /// Answers with `Abort` a request that raced ahead of its loader's or
    /// worker's teardown.
    pub(crate) fn abort_stale_request(request: &IdbHostRequest, answer: Option<IdbAnswer>) {
        let Some(answer) = answer else {
            return;
        };
        let event = match request {
            IdbHostRequest::Databases { request_id, .. } => IdbClientEvent::DatabasesResult {
                request_id: *request_id,
                result: Err(IdbWireError::Abort),
            },
            IdbHostRequest::Open { request_id, .. } => IdbClientEvent::OpenError {
                request_id: *request_id,
                error: IdbWireError::Abort,
            },
            IdbHostRequest::DeleteDatabase { request_id, .. } => IdbClientEvent::DeleteError {
                request_id: *request_id,
                error: IdbWireError::Abort,
            },
            IdbHostRequest::BeginTransaction { transaction_id, .. } => {
                IdbClientEvent::TransactionAbort {
                    transaction_id: *transaction_id,
                    error: IdbWireError::Abort,
                }
            }
            IdbHostRequest::SubmitOp {
                transaction_id,
                request_id,
                ..
            } => IdbClientEvent::OpResult {
                transaction_id: *transaction_id,
                request_id: *request_id,
                result: Err(IdbWireError::Abort),
            },
            IdbHostRequest::AckVersionChange { .. }
            | IdbHostRequest::CloseConnection { .. }
            | IdbHostRequest::CommitTransaction { .. }
            | IdbHostRequest::AbortTransaction { .. }
            | IdbHostRequest::ForgetScope { .. }
            | IdbHostRequest::AckResults { .. } => {
                // `IdbAnswer::of` makes none for these.
                answer.forget();
                return;
            }
        };
        answer.respond(event);
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "remote write prefetch binds client, renderer accounting, transaction, reply, template, blobs, and byte charge"
    )]
    fn enqueue_remote_write(
        &self,
        client: ClientId,
        renderer_id: u64,
        tx_id: TransactionId,
        answer: IdbAnswer,
        template: WriteOpTemplate,
        staged_blobs: Vec<StagedBlobInput>,
        staged_bytes: usize,
    ) {
        let tx_key = (client, tx_id);
        let ids = {
            let mut guard = self.staging.lock().unwrap_or_else(PoisonError::into_inner);
            if !guard.can_enqueue(renderer_id, staged_bytes) {
                let removed = guard.remove_queue(&tx_key);
                self.context
                    .abort_transaction(client, tx_id, IdbError::PayloadTooLarge);
                drop(guard);
                answer.forget();
                if let Some(queue) = removed {
                    queue.forget();
                }
                return;
            }
            let next_seq = guard.next_seq;
            let Some(updated_seq) = next_seq.checked_add(1) else {
                let outcome = ReadyOutcome::OpError(unknown_blob_error());
                if guard.queues.contains_key(&tx_key) {
                    guard.charge(renderer_id, 0);
                    if let Some(queue) = guard.queues.get_mut(&tx_key) {
                        queue.queued_ops = queue.queued_ops.saturating_add(1);
                        queue.items.push_back(StagedTxItem::Ready {
                            answer,
                            outcome,
                            staged_bytes: 0,
                        });
                    }
                } else {
                    dispatch_ready_outcome(&self.context, client, tx_id, answer, outcome);
                }
                return;
            };
            let existing_gen = guard.queues.get(&tx_key).map(|q| q.generation);
            let generation = if let Some(current) = existing_gen {
                current
            } else {
                let next_gen = guard.next_gen;
                let Some(updated_gen) = next_gen.checked_add(1) else {
                    dispatch_ready_outcome(
                        &self.context,
                        client,
                        tx_id,
                        answer,
                        ReadyOutcome::OpError(unknown_blob_error()),
                    );
                    return;
                };
                guard.next_gen = updated_gen;
                guard.queues.insert(
                    tx_key,
                    TxStagingQueue {
                        renderer_id,
                        generation: next_gen,
                        queued_bytes: 0,
                        queued_ops: 0,
                        items: VecDeque::new(),
                    },
                );
                next_gen
            };
            guard.next_seq = updated_seq;
            guard.charge(renderer_id, staged_bytes);
            if let Some(queue) = guard.queues.get_mut(&tx_key) {
                queue.queued_bytes = queue.queued_bytes.saturating_add(staged_bytes);
                queue.queued_ops = queue.queued_ops.saturating_add(1);
                queue.items.push_back(StagedTxItem::PendingRemote {
                    seq: next_seq,
                    answer,
                    ready: None,
                    abort: None,
                    staged_bytes,
                });
            }
            (generation, next_seq)
        };
        let (generation, seq) = ids;
        let blobs_ctx = self.blobs.clone();
        let staging = Arc::clone(&self.staging);
        let context = Arc::clone(&self.context);
        let abort = self.blobs.spawn_abortable(async move {
            let fetched = prefetch_staged_blobs(&blobs_ctx, staged_blobs).await;
            drop(blobs_ctx);
            let outcome = match fetched {
                Ok(inputs) => ReadyOutcome::Submit(template.into_tx_op(inputs)),
                Err(error) => ReadyOutcome::OpError(error),
            };
            let mut aborts_to_drop = Vec::new();
            {
                let mut guard = staging.lock().unwrap_or_else(PoisonError::into_inner);
                let mut released = None;
                let mut should_remove = false;
                if let Some(queue) = guard.queues.get_mut(&tx_key)
                    && queue.generation == generation
                {
                    for item in &mut queue.items {
                        if let StagedTxItem::PendingRemote {
                            seq: item_seq,
                            ready,
                            abort,
                            ..
                        } = item
                            && *item_seq == seq
                        {
                            *ready = Some(outcome);
                            if let Some(handle) = abort.take() {
                                aborts_to_drop.push(handle);
                            }
                            break;
                        }
                    }
                    let (freed_bytes, freed_ops) =
                        drain_ready_front(&context, client, tx_id, queue);
                    released = Some((queue.renderer_id, freed_bytes, freed_ops));
                    should_remove = queue.items.is_empty();
                }
                if let Some((rid, freed_bytes, freed_ops)) = released {
                    guard.release(rid, freed_bytes, freed_ops);
                }
                if should_remove {
                    let _ = guard.remove_queue(&tx_key);
                }
            }
            drop(aborts_to_drop);
        });
        let mut stale_abort = Some(abort);
        {
            let mut guard = self.staging.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(queue) = guard.queues.get_mut(&tx_key)
                && queue.generation == generation
            {
                for item in &mut queue.items {
                    if let StagedTxItem::PendingRemote {
                        seq: item_seq,
                        ready,
                        abort: slot,
                        ..
                    } = item
                        && *item_seq == seq
                    {
                        if ready.is_none() {
                            *slot = stale_abort.take();
                        }
                        break;
                    }
                }
            }
        }
        drop(stale_abort);
    }

    fn drop_client_staging_and_forget(&self, client: ClientId) {
        let mut removed = Vec::new();
        {
            let mut guard = self.staging.lock().unwrap_or_else(PoisonError::into_inner);
            let keys: Vec<TxKey> = guard
                .queues
                .keys()
                .copied()
                .filter(|(cid, _)| *cid == client)
                .collect();
            for key in keys {
                if let Some(queue) = guard.remove_queue(&key) {
                    removed.push(queue);
                }
            }
            self.context.forget_client(client);
        }
        removed.into_iter().for_each(TxStagingQueue::forget);
    }

    /// Aborts all queued remote blob pre-fetches and drops their held
    /// [`BlobLease`]s, and their operations, failed. Called during partition
    /// teardown before `BlobStorageContext::close`.
    pub(crate) fn clear_staging(&self) {
        let drained = self
            .staging
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear_all();
        drop(drained);
    }

    /// Unregisters a single document or worker client and releases its locks.
    pub(crate) fn forget_client(&self, client: ClientId) {
        {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            if let Some(route) = guard.clients.remove(&client)
                && let Some(WorkerToken::Shared(token)) = route.worker
            {
                guard.shared_workers.remove(&(route.renderer_id, token));
            }
            guard
                .version_changes
                .retain(|_, wait| wait.client != client);
        }
        self.drop_client_staging_and_forget(client);
    }

    /// The `versionchange`s `answered` says no longer wait.
    fn stop_waiting(&self, answered: impl Fn(&VersionChangeWait) -> bool) {
        self.router
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .version_changes
            .retain(|_, wait| !answered(wait));
    }

    /// The renderer `renderer_id` won't answer the browser's request `id`:
    /// a `versionchange`, whose connection counts as closed (the renderer
    /// let the event go unheard, as when its context had gone), so what
    /// waits on it goes on. One answered or forgotten since is nothing.
    pub(crate) fn request_failed(&self, renderer_id: u64, id: u64) {
        let wait = self
            .router
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .version_changes
            .remove(&(renderer_id, id));
        if let Some(wait) = wait {
            self.context.close_connection(wait.client, wait.connection);
        }
    }

    /// Unregisters a shared worker from either the UI or IO thread.
    pub(crate) fn forget_shared_worker(&self, renderer_id: u64, token: SharedWorkerToken) {
        let client = {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            let client = guard.shared_workers.remove(&(renderer_id, token));
            if let Some(id) = client {
                guard.clients.remove(&id);
                guard.version_changes.retain(|_, wait| wait.client != id);
            }
            client
        };
        if let Some(client) = client {
            self.drop_client_staging_and_forget(client);
        }
    }

    /// Returns `bytes` of result-window credit acknowledged by `renderer_id`'s
    /// IO thread and resumes its IndexedDB scheduling once `in_flight_bytes`
    /// drops below the per-renderer window limit.
    pub(crate) fn ack_results(&self, renderer_id: u64, bytes: u32) {
        let acked = usize::try_from(bytes).unwrap_or(usize::MAX);
        self.result_window
            .release(renderer_id, acked, Some(self.context.as_ref()));
    }

    /// Unregisters every execution context owned by `renderer_id`.
    pub(crate) fn forget_renderer(&self, renderer_id: u64) {
        let doomed: Vec<ClientId> = {
            let mut guard = self.router.write().unwrap_or_else(|e| e.into_inner());
            guard
                .shared_workers
                .retain(|(rid, _), _| *rid != renderer_id);
            guard
                .version_changes
                .retain(|(rid, _), _| *rid != renderer_id);
            let mut ids = Vec::new();
            guard.clients.retain(|id, route| {
                if route.renderer_id == renderer_id {
                    ids.push(*id);
                    false
                } else {
                    true
                }
            });
            ids
        };
        for client in doomed {
            self.drop_client_staging_and_forget(client);
        }
        self.result_window
            .forget_renderer(renderer_id, self.context.as_ref());
    }

    /// Force-deletes every IndexedDB database, open connection, pending
    /// request, live/retired blob store, and disk file for `storage_key`,
    /// invoking `done` once all abort/close notifications have been dispatched
    /// onto live renderer control channels.
    pub fn clear_for_storage_key(&self, storage_key: StorageKey, done: Box<dyn FnOnce() + Send>) {
        self.context.delete_for_storage_key(storage_key, done);
    }

    pub(crate) fn close(&self) {
        self.clear_staging();
        self.context.close();
    }

    pub(crate) fn closed_by(&self, deadline: Instant) -> bool {
        let closed = self.context.closed_by(deadline);
        if closed {
            self.ctx_slot
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take();
        }
        closed
    }
}

fn unknown_blob_error() -> IdbWireError {
    IdbWireError::unknown("failed to read blob payload")
}

fn dispatch_ready_outcome(
    context: &IndexedDbContext,
    client: ClientId,
    tx_id: TransactionId,
    answer: IdbAnswer,
    outcome: ReadyOutcome,
) {
    match outcome {
        ReadyOutcome::Submit(tx_op) => {
            context.submit_op(client, tx_id, answer, tx_op);
        }
        ReadyOutcome::OpError(error) => {
            let request_id = answer.id();
            answer.respond(IdbClientEvent::OpResult {
                transaction_id: tx_id.0,
                request_id,
                result: Err(error),
            });
        }
        ReadyOutcome::AbortTx(error) => {
            // A backfill, which no one waits on: the transaction's abort
            // answers its `open`.
            answer.forget();
            context.abort_transaction(client, tx_id, error);
        }
    }
}

fn drain_ready_front(
    context: &IndexedDbContext,
    client: ClientId,
    tx_id: TransactionId,
    queue: &mut TxStagingQueue,
) -> (usize, usize) {
    let mut freed_bytes: usize = 0;
    let mut freed_ops: usize = 0;
    loop {
        let front_ready = match queue.items.front() {
            Some(StagedTxItem::Ready { .. } | StagedTxItem::Commit) => true,
            Some(StagedTxItem::PendingRemote { ready, .. }) => ready.is_some(),
            None => false,
        };
        if !front_ready {
            break;
        }
        let Some(item) = queue.items.pop_front() else {
            break;
        };
        match item {
            StagedTxItem::Ready {
                answer,
                outcome,
                staged_bytes,
            }
            | StagedTxItem::PendingRemote {
                answer,
                ready: Some(outcome),
                staged_bytes,
                ..
            } => {
                queue.queued_bytes = queue.queued_bytes.saturating_sub(staged_bytes);
                queue.queued_ops = queue.queued_ops.saturating_sub(1);
                freed_bytes = freed_bytes.saturating_add(staged_bytes);
                freed_ops = freed_ops.saturating_add(1);
                dispatch_ready_outcome(context, client, tx_id, answer, outcome);
            }
            // `front_ready` stops at it; dropped, its answer would fail it.
            StagedTxItem::PendingRemote { ready: None, .. } => {}
            StagedTxItem::Commit => {
                context.commit_transaction(client, tx_id);
            }
        }
    }
    (freed_bytes, freed_ops)
}

async fn read_consumer_exact(
    mut consumer: Consumer,
    expected_len: u64,
) -> Result<Vec<u8>, IdbWireError> {
    let expected_usize = usize::try_from(expected_len).map_err(|_| unknown_blob_error())?;
    let mut out = Vec::with_capacity(expected_usize.min(BLOB_READ_CHUNK_BYTES));
    poll_fn(|cx| {
        loop {
            match consumer.read(BLOB_READ_CHUNK_BYTES) {
                Read::Data(chunk) => {
                    let Some(next_len) = out.len().checked_add(chunk.len()) else {
                        return Poll::Ready(Err(unknown_blob_error()));
                    };
                    if next_len > expected_usize {
                        return Poll::Ready(Err(unknown_blob_error()));
                    }
                    out.extend_from_slice(&chunk);
                }
                Read::Done => {
                    if out.len() == expected_usize {
                        return Poll::Ready(Ok(()));
                    }
                    return Poll::Ready(Err(unknown_blob_error()));
                }
                Read::Empty => {
                    let waker = cx.waker().clone();
                    consumer.watch(move || waker.wake_by_ref());
                    return Poll::Pending;
                }
            }
        }
    })
    .await?;
    Ok(out)
}

async fn prefetch_staged_blobs(
    blobs: &BlobStorageContext,
    staged: Vec<StagedBlobInput>,
) -> Result<Vec<BlobInput>, IdbWireError> {
    let mut out = Vec::with_capacity(staged.len());
    for entry in staged {
        let data = match entry.data {
            StagedBlobData::Inline(bytes) => bytes,
            StagedBlobData::Remote { lease, offset, len } => {
                let stream = blobs
                    .read_range(&lease, offset, len)
                    .map_err(|_| unknown_blob_error())?;
                drop(lease);
                if stream.expected_len != len {
                    return Err(unknown_blob_error());
                }
                read_consumer_exact(stream.consumer, len).await?
            }
            StagedBlobData::Broken => return Err(unknown_blob_error()),
        };
        out.push(BlobInput {
            content_type: entry.content_type,
            file: entry.file,
            data,
        });
    }
    Ok(out)
}

struct LeasedStoredBlob {
    instance_id: DbInstanceId,
    blob_number: Option<i64>,
    size: u64,
    content_type: String,
    file: Option<WireFileInfo>,
    lease: Option<IdbBlobLease>,
}

struct BlobCollector {
    context: Option<Arc<IndexedDbContext>>,
    counts: Vec<usize>,
    items: Vec<LeasedStoredBlob>,
}

impl BlobCollector {
    fn new(context: Option<Arc<IndexedDbContext>>) -> Self {
        Self {
            context,
            counts: Vec::new(),
            items: Vec::new(),
        }
    }

    fn push(&mut self, refs: Vec<StoredBlobRef>) {
        self.counts.push(refs.len());
        // Wrap every non-empty `StoredBlobRef` in its RAII `IdbBlobLease`
        // immediately so any early return releases the active refcount.
        for item in refs {
            let lease = item.blob_number.and_then(|blob_number| {
                self.context.as_ref().map(|ctx| IdbBlobLease {
                    context: Arc::clone(ctx),
                    instance_id: item.instance_id,
                    blob_number,
                })
            });
            self.items.push(LeasedStoredBlob {
                instance_id: item.instance_id,
                blob_number: item.blob_number,
                size: item.size,
                content_type: item.content_type,
                file: item.file,
                lease,
            });
        }
    }

    fn finish(self, blobs: &BlobStorageContext) -> (Vec<usize>, Option<ResolvedBlobs>) {
        if self.items.is_empty() {
            return (self.counts, None);
        }
        let mut resolved = Vec::with_capacity(self.items.len());
        for item in self.items {
            let data = match (item.blob_number, item.lease, &self.context) {
                (None, _, _) => ResolvedBlobData::Inline(Bytes::new()),
                (Some(_), lease, _) if item.size == 0 => {
                    drop(lease);
                    ResolvedBlobData::Inline(Bytes::new())
                }
                (Some(blob_number), Some(lease), Some(context)) => {
                    let reader = Arc::new(IdbBlobReader {
                        context: Arc::clone(context),
                        instance_id: item.instance_id,
                        blob_number,
                        expected_size: item.size,
                    });
                    match blobs.register_reader(reader, 0, item.size, Some(Arc::new(lease))) {
                        Ok(blob_lease) => ResolvedBlobData::Lease {
                            lease: blob_lease,
                            offset: 0,
                            len: item.size,
                        },
                        Err(_) => ResolvedBlobData::Broken,
                    }
                }
                (Some(_), lease, _) => {
                    drop(lease);
                    ResolvedBlobData::Broken
                }
            };
            resolved.push(ResolvedBlob {
                size: item.size,
                content_type: item.content_type,
                file: item.file,
                data,
            });
        }
        (self.counts, ResolvedBlobs::from_vec(resolved))
    }
}

enum PreparedEvent {
    Ready(IdbClientEvent),
    OpResult {
        transaction_id: u64,
        request_id: u64,
        op_result: IdbWireOpResult,
    },
}

fn fill_op_result_blobs(
    op_result: &mut IdbWireOpResult,
    wire_blobs: Vec<SerializedBlob>,
    counts: &[usize],
) {
    let mut blobs = wire_blobs.into_iter();
    let mut count_iter = counts.iter().copied();
    let mut take_into = |slot: &mut Vec<SerializedBlob>| {
        let count = count_iter.next().unwrap_or(0);
        slot.extend(blobs.by_ref().take(count));
    };
    match op_result {
        IdbWireOpResult::OptionalValue(Some(entry)) => take_into(&mut entry.blobs),
        IdbWireOpResult::OptionalRecord(Some(record)) => take_into(&mut record.blobs),
        IdbWireOpResult::Values(entries) => {
            for entry in entries {
                take_into(&mut entry.blobs);
            }
        }
        IdbWireOpResult::Records(records) => {
            for record in records {
                take_into(&mut record.blobs);
            }
        }
        IdbWireOpResult::Cursor(Some(cursor)) => take_into(&mut cursor.blobs),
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

/// Sends `event` to `client`: as the answer to the request `answer` is, or,
/// without one, as a notification or a part of an `open`'s answer.
///
/// Charges `result_window` strictly before sending (and refunds on send error)
/// so an immediate `AckResults` from the renderer IO thread never underflows
/// ahead of accounting.
fn deliver_event(
    client: ClientId,
    route: &ClientRoute,
    answer: Option<IdbAnswer>,
    context: Option<&IndexedDbContext>,
    result_window: &ResultWindowState,
    event: IdbClientEvent,
) {
    let charge = event.window_charge_bytes();
    if charge > 0 {
        result_window.charge(route.renderer_id, charge, context);
    }
    let Some(answer) = answer else {
        let upgrade = match &event {
            IdbClientEvent::UpgradeNeeded { transaction_id, .. } => Some(*transaction_id),
            _ => None,
        };
        let sent = route.to_renderer.send(
            None,
            RendererMsg::IndexedDb {
                worker: route.worker,
                scope_id: route.scope_id,
                event,
            },
        );
        if sent.is_err() && charge > 0 {
            result_window.release(route.renderer_id, charge, context);
        }
        match (sent, upgrade, context) {
            // A renderer that never hears of the upgrade would wait on its
            // `open` for good: the upgrade's abort answers it.
            (Err(SendError::Refused), Some(transaction_id), Some(context)) => {
                context.abort_transaction(
                    client,
                    TransactionId(transaction_id),
                    IdbError::Unknown("the upgrade's metadata was too long to send".to_owned()),
                );
            }
            // Every other part and notification is of a fixed size, which
            // the channel takes; a renderer that has gone waits for nothing.
            (Err(error), _, _) => {
                tracing::debug!(?error, "an IndexedDB notification was not sent");
            }
            (Ok(()), _, _) => {}
        }
        return;
    };
    let opened = match &event {
        IdbClientEvent::OpenSuccess { connection_id, .. } => Some(*connection_id),
        _ => None,
    };
    let sent = answer.try_respond(event);
    if sent.is_err() && charge > 0 {
        result_window.release(route.renderer_id, charge, context);
    }
    if sent == Err(SendError::Refused)
        && let (Some(connection_id), Some(context)) = (opened, context)
    {
        // The renderer was told the `open` failed: no one holds the
        // connection to close it.
        context.close_connection(client, ConnectionId(connection_id));
    }
}

fn to_wire_error(err: IdbError) -> IdbWireError {
    match err {
        IdbError::Security => IdbWireError::Security,
        IdbError::Version => IdbWireError::Version,
        IdbError::Abort => IdbWireError::Abort,
        IdbError::Constraint => IdbWireError::Constraint,
        IdbError::Data => IdbWireError::Data,
        IdbError::InvalidAccess => IdbWireError::InvalidAccess,
        IdbError::InvalidState => IdbWireError::InvalidState,
        IdbError::NotFound => IdbWireError::NotFound,
        IdbError::ReadOnly => IdbWireError::ReadOnly,
        IdbError::Syntax => IdbWireError::Syntax,
        IdbError::TransactionInactive => IdbWireError::TransactionInactive,
        IdbError::PayloadTooLarge => IdbWireError::PayloadTooLarge,
        IdbError::DiskFull => IdbWireError::DiskFull,
        IdbError::Unknown(msg) => IdbWireError::unknown(msg),
    }
}

fn from_wire_error(err: IdbWireError) -> IdbError {
    match err {
        IdbWireError::Security => IdbError::Security,
        IdbWireError::Version => IdbError::Version,
        IdbWireError::Abort => IdbError::Abort,
        IdbWireError::Constraint => IdbError::Constraint,
        IdbWireError::Data => IdbError::Data,
        IdbWireError::InvalidAccess => IdbError::InvalidAccess,
        IdbWireError::InvalidState => IdbError::InvalidState,
        IdbWireError::NotFound => IdbError::NotFound,
        IdbWireError::ReadOnly => IdbError::ReadOnly,
        IdbWireError::Syntax => IdbError::Syntax,
        IdbWireError::TransactionInactive => IdbError::TransactionInactive,
        IdbWireError::PayloadTooLarge => IdbError::PayloadTooLarge,
        IdbWireError::DiskFull => IdbError::DiskFull,
        IdbWireError::Unknown(msg) => IdbError::Unknown(msg.into_inner()),
    }
}

fn to_wire_event(
    event: IdbEvent,
    collector: &mut BlobCollector,
    client: ClientId,
    context: Option<&IndexedDbContext>,
) -> Option<PreparedEvent> {
    Some(match event {
        IdbEvent::DatabasesResult { request_id, result } => {
            let wire_result = match result {
                Ok(list) => BoundedIdbDatabases::try_encode(&list)
                    .map_err(|_| IdbWireError::PayloadTooLarge),
                Err(err) => Err(to_wire_error(err)),
            };
            PreparedEvent::Ready(IdbClientEvent::DatabasesResult {
                request_id: request_id.0,
                result: wire_result,
            })
        }
        IdbEvent::VersionChange {
            connection_id,
            request_id,
            old_version,
            new_version,
        } => PreparedEvent::Ready(IdbClientEvent::VersionChange {
            connection_id: connection_id.0,
            request_id: request_id.0,
            old_version,
            new_version,
            // Numbered from its client's renderer's count as it is sent.
            browser_request_id: 0,
        }),
        IdbEvent::Blocked {
            request_id,
            old_version,
            new_version,
        } => PreparedEvent::Ready(IdbClientEvent::Blocked {
            request_id: request_id.0,
            old_version,
            new_version,
        }),
        IdbEvent::UpgradeNeeded {
            request_id,
            connection_id,
            transaction_id,
            old_version,
            new_version,
            metadata,
        } => match BoundedIdbMetadata::try_encode(&metadata) {
            Ok(encoded) => PreparedEvent::Ready(IdbClientEvent::UpgradeNeeded {
                request_id: request_id.0,
                connection_id: connection_id.0,
                transaction_id: transaction_id.0,
                old_version,
                new_version,
                metadata: encoded,
            }),
            Err(_) => {
                if let Some(ctx) = context {
                    ctx.abort_transaction(client, transaction_id, IdbError::PayloadTooLarge);
                }
                return None;
            }
        },
        IdbEvent::OpenSuccess {
            request_id,
            connection_id,
            metadata,
        } => match BoundedIdbMetadata::try_encode(&metadata) {
            Ok(encoded) => PreparedEvent::Ready(IdbClientEvent::OpenSuccess {
                request_id: request_id.0,
                connection_id: connection_id.0,
                metadata: encoded,
            }),
            Err(_) => {
                if let Some(ctx) = context {
                    ctx.close_connection(client, connection_id);
                }
                PreparedEvent::Ready(IdbClientEvent::OpenError {
                    request_id: request_id.0,
                    error: IdbWireError::PayloadTooLarge,
                })
            }
        },
        IdbEvent::OpenError { request_id, error } => {
            PreparedEvent::Ready(IdbClientEvent::OpenError {
                request_id: request_id.0,
                error: to_wire_error(error),
            })
        }
        IdbEvent::DeleteSuccess {
            request_id,
            old_version,
        } => PreparedEvent::Ready(IdbClientEvent::DeleteSuccess {
            request_id: request_id.0,
            old_version,
        }),
        IdbEvent::DeleteError { request_id, error } => {
            PreparedEvent::Ready(IdbClientEvent::DeleteError {
                request_id: request_id.0,
                error: to_wire_error(error),
            })
        }
        IdbEvent::OpResult {
            transaction_id,
            request_id,
            result,
        } => match result {
            Ok(op_result) => PreparedEvent::OpResult {
                transaction_id: transaction_id.0,
                request_id: request_id.0,
                op_result: to_wire_op_result(op_result, collector)?,
            },
            Err(err) => PreparedEvent::Ready(IdbClientEvent::OpResult {
                transaction_id: transaction_id.0,
                request_id: request_id.0,
                result: Err(to_wire_error(err)),
            }),
        },
        IdbEvent::TransactionComplete { transaction_id } => {
            PreparedEvent::Ready(IdbClientEvent::TransactionComplete {
                transaction_id: transaction_id.0,
            })
        }
        IdbEvent::TransactionAbort {
            transaction_id,
            error,
        } => PreparedEvent::Ready(IdbClientEvent::TransactionAbort {
            transaction_id: transaction_id.0,
            error: to_wire_error(error),
        }),
        IdbEvent::ConnectionClosed { connection_id } => {
            PreparedEvent::Ready(IdbClientEvent::ConnectionClosed {
                connection_id: connection_id.0,
            })
        }
    })
}

fn validate_key_path_bounds(key_path: &IdbKeyPath) -> Result<(), IdbWireError> {
    if !key_path.is_within_bounds() {
        return Err(IdbWireError::PayloadTooLarge);
    }
    Ok(())
}

fn validate_range(range: &IdbKeyRange) -> Result<(), IdbWireError> {
    if !range.is_within_ipc_limit() {
        return Err(IdbWireError::PayloadTooLarge);
    }
    range.validate().map_err(|_| IdbWireError::Data)
}

fn convert_query_source(source: IdbWireQuerySource) -> QuerySource {
    match source {
        IdbWireQuerySource::ObjectStore { store_id } => QuerySource::ObjectStore { store_id },
        IdbWireQuerySource::Index { store_id, index_id } => {
            QuerySource::Index { store_id, index_id }
        }
    }
}

fn validate_wire_index_keys(
    groups: &[IdbWireIndexKeys],
    total_bytes: &mut usize,
) -> Result<(), IdbWireError> {
    if groups.len() > MAX_IDB_SCOPE_STORES {
        return Err(IdbWireError::PayloadTooLarge);
    }
    for group in groups {
        *total_bytes = total_bytes
            .checked_add(1)
            .ok_or(IdbWireError::PayloadTooLarge)?;
        if *total_bytes > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbWireError::PayloadTooLarge);
        }
        for key in &group.keys {
            key.validate_within_budget(total_bytes, MAX_IPC_PAYLOAD_BYTES)?;
        }
    }
    Ok(())
}

fn validate_resolved_index_keys(
    groups: Vec<IdbWireResolvedIndexKeys>,
    total_bytes: &mut usize,
) -> Result<Vec<IndexKeys>, IdbWireError> {
    if groups.len() > MAX_IDB_SCOPE_STORES {
        return Err(IdbWireError::PayloadTooLarge);
    }
    let mut out = Vec::with_capacity(groups.len());
    for group in groups {
        *total_bytes = total_bytes
            .checked_add(1)
            .ok_or(IdbWireError::PayloadTooLarge)?;
        if *total_bytes > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbWireError::PayloadTooLarge);
        }
        for key in &group.keys {
            let cost = key.as_bytes().len().max(1);
            *total_bytes = total_bytes
                .checked_add(cost)
                .ok_or(IdbWireError::PayloadTooLarge)?;
            if *total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return Err(IdbWireError::PayloadTooLarge);
            }
            key.validate().map_err(|_| IdbWireError::Data)?;
        }
        out.push(IndexKeys {
            index_id: group.index_id,
            keys: group.keys,
        });
    }
    Ok(out)
}

fn validate_backfill(
    entries: Vec<IdbWireIndexBackfillEntry>,
) -> Result<Vec<IndexBackfillEntry>, IdbWireError> {
    let mut total_bytes = 0_usize;
    let mut out = Vec::with_capacity(entries.len());
    for entry in entries {
        let pk_cost = entry.primary_key.as_bytes().len().max(1);
        total_bytes = total_bytes
            .checked_add(pk_cost)
            .ok_or(IdbWireError::PayloadTooLarge)?;
        if total_bytes > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbWireError::PayloadTooLarge);
        }
        entry
            .primary_key
            .validate()
            .map_err(|_| IdbWireError::Data)?;
        for key in &entry.keys {
            let cost = key.as_bytes().len().max(1);
            total_bytes = total_bytes
                .checked_add(cost)
                .ok_or(IdbWireError::PayloadTooLarge)?;
            if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return Err(IdbWireError::PayloadTooLarge);
            }
            key.validate().map_err(|_| IdbWireError::Data)?;
        }
        out.push(IndexBackfillEntry {
            primary_key: entry.primary_key,
            keys: entry.keys,
        });
    }
    Ok(out)
}

enum ClassifiedBlobs {
    Inline(Vec<BlobInput>),
    NeedsPrefetch(Vec<StagedBlobInput>),
}

fn classify_staged_blobs(
    base_bytes: usize,
    staged_blobs: Vec<StagedBlobInput>,
) -> Result<(ClassifiedBlobs, usize), IdbWireError> {
    if staged_blobs.len() > MAX_BLOB_ITEMS {
        return Err(IdbWireError::PayloadTooLarge);
    }
    let has_non_inline = staged_blobs
        .iter()
        .any(|blob| !matches!(blob.data, StagedBlobData::Inline(_)));
    let limit = u64::try_from(MAX_IPC_PAYLOAD_BYTES).unwrap_or(u64::MAX);
    let mut total = u64::try_from(base_bytes).unwrap_or(u64::MAX);
    for blob in &staged_blobs {
        if matches!(blob.data, StagedBlobData::Broken) {
            return Err(unknown_blob_error());
        }
        total = total.saturating_add(blob.size);
        if total > limit {
            return Err(if has_non_inline {
                IdbWireError::unknown("blob payload exceeds maximum size")
            } else {
                IdbWireError::PayloadTooLarge
            });
        }
    }
    let staged_bytes = usize::try_from(total).unwrap_or(MAX_IPC_PAYLOAD_BYTES);
    if has_non_inline {
        return Ok((ClassifiedBlobs::NeedsPrefetch(staged_blobs), staged_bytes));
    }
    let mut inline = Vec::with_capacity(staged_blobs.len());
    for blob in staged_blobs {
        if let StagedBlobData::Inline(data) = blob.data {
            inline.push(BlobInput {
                content_type: blob.content_type,
                file: blob.file,
                data,
            });
        }
    }
    Ok((ClassifiedBlobs::Inline(inline), staged_bytes))
}

fn finish_write_plan(
    template: WriteOpTemplate,
    total_bytes: usize,
    staged_blobs: Vec<StagedBlobInput>,
) -> StagedOpPlan {
    match classify_staged_blobs(total_bytes, staged_blobs) {
        Ok((ClassifiedBlobs::Inline(inline), staged_bytes)) => StagedOpPlan::Immediate {
            result: Ok(template.into_tx_op(inline)),
            staged_bytes,
        },
        Ok((ClassifiedBlobs::NeedsPrefetch(blobs), staged_bytes)) => StagedOpPlan::NeedsPrefetch {
            template,
            blobs,
            staged_bytes,
        },
        Err(error) => StagedOpPlan::Immediate {
            result: Err(error),
            staged_bytes: 0,
        },
    }
}

fn validate_and_stage_op(
    op: IdbWireOp,
    staged_blobs: Vec<StagedBlobInput>,
    max_name_units: usize,
) -> StagedOpPlan {
    match op {
        IdbWireOp::Put {
            store_id,
            key,
            value,
            blobs: _,
            index_keys,
            no_overwrite,
        } => {
            let mut total_bytes = value.len();
            if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return StagedOpPlan::Immediate {
                    result: Err(IdbWireError::PayloadTooLarge),
                    staged_bytes: 0,
                };
            }
            if let Some(ref encoded) = key {
                let Some(next) = total_bytes.checked_add(encoded.as_bytes().len()) else {
                    return StagedOpPlan::Immediate {
                        result: Err(IdbWireError::PayloadTooLarge),
                        staged_bytes: 0,
                    };
                };
                total_bytes = next;
                if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                    return StagedOpPlan::Immediate {
                        result: Err(IdbWireError::PayloadTooLarge),
                        staged_bytes: 0,
                    };
                }
                if encoded.validate().is_err() {
                    return StagedOpPlan::Immediate {
                        result: Err(IdbWireError::Data),
                        staged_bytes: 0,
                    };
                }
            }
            if let Err(error) = validate_wire_index_keys(&index_keys, &mut total_bytes) {
                return StagedOpPlan::Immediate {
                    result: Err(error),
                    staged_bytes: 0,
                };
            }
            let template = WriteOpTemplate::Put {
                store_id,
                key,
                value: Vec::from(value),
                index_keys,
                no_overwrite,
            };
            finish_write_plan(template, total_bytes, staged_blobs)
        }
        IdbWireOp::CursorUpdate {
            cursor_id,
            value,
            blobs: _,
            index_keys,
        } => {
            let mut total_bytes = value.len();
            if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                return StagedOpPlan::Immediate {
                    result: Err(IdbWireError::PayloadTooLarge),
                    staged_bytes: 0,
                };
            }
            let converted = match validate_resolved_index_keys(index_keys, &mut total_bytes) {
                Ok(converted) => converted,
                Err(error) => {
                    return StagedOpPlan::Immediate {
                        result: Err(error),
                        staged_bytes: 0,
                    };
                }
            };
            let template = WriteOpTemplate::CursorUpdate {
                cursor_id: CursorId(cursor_id),
                value: Vec::from(value),
                index_keys: converted,
            };
            finish_write_plan(template, total_bytes, staged_blobs)
        }
        other => match validate_and_convert_non_write_op(other, max_name_units) {
            Ok((tx_op, staged_bytes)) => StagedOpPlan::Immediate {
                result: Ok(tx_op),
                staged_bytes,
            },
            Err(error) => StagedOpPlan::Immediate {
                result: Err(error),
                staged_bytes: 0,
            },
        },
    }
}

fn validate_and_convert_non_write_op(
    op: IdbWireOp,
    max_name_units: usize,
) -> Result<(TxOp, usize), IdbWireError> {
    Ok(match op {
        IdbWireOp::CreateObjectStore {
            store_id,
            name,
            key_path,
            auto_increment,
        } => {
            if name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            if let Some(ref kp) = key_path {
                validate_key_path_bounds(kp)?;
            }
            let bytes = name.len().saturating_mul(2);
            (
                TxOp::CreateObjectStore {
                    store_id,
                    name,
                    key_path,
                    auto_increment,
                },
                bytes,
            )
        }
        IdbWireOp::DeleteObjectStore { store_id } => (TxOp::DeleteObjectStore { store_id }, 0),
        IdbWireOp::RenameObjectStore { store_id, new_name } => {
            if new_name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            let bytes = new_name.len().saturating_mul(2);
            (TxOp::RenameObjectStore { store_id, new_name }, bytes)
        }
        IdbWireOp::CreateIndex {
            store_id,
            index_id,
            name,
            key_path,
            unique,
            multi_entry,
        } => {
            if name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            validate_key_path_bounds(&key_path)?;
            let bytes = name.len().saturating_mul(2);
            (
                TxOp::CreateIndex {
                    store_id,
                    index_id,
                    name,
                    key_path,
                    unique,
                    multi_entry,
                    backfill: Vec::new(),
                },
                bytes,
            )
        }
        IdbWireOp::PopulateIndex {
            store_id,
            index_id,
            entries,
        } => {
            let entries = validate_backfill(entries)?;
            let bytes: usize = entries
                .iter()
                .map(|e| {
                    e.primary_key.as_bytes().len().saturating_add(
                        e.keys
                            .iter()
                            .map(|k| k.as_bytes().len())
                            .fold(0_usize, usize::saturating_add),
                    )
                })
                .fold(0_usize, usize::saturating_add);
            (
                TxOp::PopulateIndex {
                    store_id,
                    index_id,
                    entries,
                },
                bytes,
            )
        }
        IdbWireOp::DeleteIndex { store_id, index_id } => {
            (TxOp::DeleteIndex { store_id, index_id }, 0)
        }
        IdbWireOp::RenameIndex {
            store_id,
            index_id,
            new_name,
        } => {
            if new_name.len() > max_name_units {
                return Err(IdbWireError::PayloadTooLarge);
            }
            let bytes = new_name.len().saturating_mul(2);
            (
                TxOp::RenameIndex {
                    store_id,
                    index_id,
                    new_name,
                },
                bytes,
            )
        }
        IdbWireOp::Put { .. } | IdbWireOp::CursorUpdate { .. } => {
            return Err(IdbWireError::InvalidState);
        }
        IdbWireOp::Delete { store_id, range } => {
            validate_range(&range)?;
            let bytes = range.encoded_len().unwrap_or(0);
            (TxOp::Delete { store_id, range }, bytes)
        }
        IdbWireOp::Clear { store_id } => (TxOp::Clear { store_id }, 0),
        IdbWireOp::Get { source, range } => {
            validate_range(&range)?;
            let bytes = range.encoded_len().unwrap_or(0);
            (
                TxOp::Get {
                    source: convert_query_source(source),
                    range,
                },
                bytes,
            )
        }
        IdbWireOp::GetKey { source, range } => {
            validate_range(&range)?;
            let bytes = range.encoded_len().unwrap_or(0);
            (
                TxOp::GetKey {
                    source: convert_query_source(source),
                    range,
                },
                bytes,
            )
        }
        IdbWireOp::GetAll {
            source,
            range,
            count,
        } => {
            validate_range(&range)?;
            let bytes = range.encoded_len().unwrap_or(0);
            (
                TxOp::GetAll {
                    source: convert_query_source(source),
                    range,
                    count,
                },
                bytes,
            )
        }
        IdbWireOp::GetAllKeys {
            source,
            range,
            count,
        } => {
            validate_range(&range)?;
            let bytes = range.encoded_len().unwrap_or(0);
            (
                TxOp::GetAllKeys {
                    source: convert_query_source(source),
                    range,
                    count,
                },
                bytes,
            )
        }
        IdbWireOp::Count { source, range } => {
            validate_range(&range)?;
            let bytes = range.encoded_len().unwrap_or(0);
            (
                TxOp::Count {
                    source: convert_query_source(source),
                    range,
                },
                bytes,
            )
        }
        IdbWireOp::ScanStoreRecords { store_id } => (TxOp::ScanStoreRecords { store_id }, 0),
        IdbWireOp::OpenCursor {
            cursor_id,
            source,
            range,
            direction,
            key_only,
        } => {
            validate_range(&range)?;
            let bytes = range.encoded_len().unwrap_or(0);
            (
                TxOp::OpenCursor {
                    cursor_id: CursorId(cursor_id),
                    source: convert_query_source(source),
                    range,
                    direction,
                    key_only,
                },
                bytes,
            )
        }
        IdbWireOp::CursorAdvance { cursor_id, count } => (
            TxOp::CursorAdvance {
                cursor_id: CursorId(cursor_id),
                count,
            },
            0,
        ),
        IdbWireOp::CursorContinue {
            cursor_id,
            key,
            primary_key,
        } => {
            let mut total_bytes = 0_usize;
            if let Some(ref k) = key {
                total_bytes = total_bytes
                    .checked_add(k.as_bytes().len())
                    .ok_or(IdbWireError::PayloadTooLarge)?;
                if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                    return Err(IdbWireError::PayloadTooLarge);
                }
                k.validate().map_err(|_| IdbWireError::Data)?;
            }
            if let Some(ref pk) = primary_key {
                total_bytes = total_bytes
                    .checked_add(pk.as_bytes().len())
                    .ok_or(IdbWireError::PayloadTooLarge)?;
                if total_bytes > MAX_IPC_PAYLOAD_BYTES {
                    return Err(IdbWireError::PayloadTooLarge);
                }
                pk.validate().map_err(|_| IdbWireError::Data)?;
            }
            (
                TxOp::CursorContinue {
                    cursor_id: CursorId(cursor_id),
                    key,
                    primary_key,
                },
                total_bytes,
            )
        }
        IdbWireOp::CursorDelete { cursor_id } => (
            TxOp::CursorDelete {
                cursor_id: CursorId(cursor_id),
            },
            0,
        ),
    })
}

fn to_wire_op_result(result: TxOpResult, collector: &mut BlobCollector) -> Option<IdbWireOpResult> {
    Some(match result {
        TxOpResult::Unit | TxOpResult::ObjectStoreCreated(_) | TxOpResult::IndexCreated(_) => {
            IdbWireOpResult::Unit
        }
        TxOpResult::Key(key) => IdbWireOpResult::Key(key),
        TxOpResult::OptionalValue(value) => IdbWireOpResult::OptionalValue(value.map(|entry| {
            collector.push(entry.blobs);
            IdbWireValue {
                value: BigBuffer::from(entry.value),
                blobs: Vec::new(),
            }
        })),
        TxOpResult::OptionalRecord(record) => IdbWireOpResult::OptionalRecord(record.map(|r| {
            collector.push(r.blobs);
            IdbWireRecord {
                key: r.key,
                value: BigBuffer::from(r.value),
                blobs: Vec::new(),
            }
        })),
        TxOpResult::OptionalKey(key) => IdbWireOpResult::OptionalKey(key),
        TxOpResult::Values(values) => IdbWireOpResult::Values(
            values
                .into_iter()
                .map(|entry| {
                    collector.push(entry.blobs);
                    IdbWireValue {
                        value: BigBuffer::from(entry.value),
                        blobs: Vec::new(),
                    }
                })
                .collect(),
        ),
        TxOpResult::Records(records) => IdbWireOpResult::Records(
            records
                .into_iter()
                .map(|r| {
                    collector.push(r.blobs);
                    IdbWireRecord {
                        key: r.key,
                        value: BigBuffer::from(r.value),
                        blobs: Vec::new(),
                    }
                })
                .collect(),
        ),
        TxOpResult::Keys(keys) => IdbWireOpResult::Keys(keys),
        TxOpResult::Count(count) => IdbWireOpResult::Count(count),
        TxOpResult::Cursor(entry) => IdbWireOpResult::Cursor(entry.map(|c| {
            collector.push(c.blobs);
            IdbWireCursorEntry {
                key: c.key,
                primary_key: c.primary_key,
                value: c.value.map(BigBuffer::from),
                blobs: Vec::new(),
            }
        })),
    })
}

#[cfg(test)]
mod tests {
    use std::sync::Condvar;
    use std::time::Duration;

    use ::blob_storage::BlobStorageConfig;
    use net::{NetworkContext, NetworkContextParams};
    use protocol::blob::{BlobPartWire, WireBlobId};
    use protocol::indexed_db::{
        BoundedIdbName, BoundedIdbOp, BoundedIdbScope, IdbKey, IdbKeyRange, IdbSource, IdbString,
        IdbTransactionMode,
    };
    use protocol::request::RequestFailure;

    fn bounded_name(s: &str) -> BoundedIdbName {
        BoundedIdbName::try_new(IdbString::from_utf8(s).0).unwrap()
    }

    fn bounded_op(op: IdbWireOp) -> BoundedIdbOp {
        BoundedIdbOp::try_encode(&op).unwrap()
    }

    use super::*;

    /// The page is told of a full disk as such, and the engine what a
    /// renderer aborts with.
    #[test]
    fn a_full_disk_is_told_as_one() {
        assert_eq!(to_wire_error(IdbError::DiskFull), IdbWireError::DiskFull);
        assert_eq!(from_wire_error(IdbWireError::DiskFull), IdbError::DiskFull);
    }

    type GateState = (Mutex<(bool, bool)>, Condvar);

    struct GatedChunkReader {
        data: Vec<u8>,
        state: Arc<GateState>,
    }

    impl GatedChunkReader {
        fn new(data: Vec<u8>) -> (Self, Arc<GateState>) {
            let state = Arc::new((Mutex::new((false, false)), Condvar::new()));
            (
                Self {
                    data,
                    state: Arc::clone(&state),
                },
                state,
            )
        }

        fn wait_started(state: &GateState) {
            let (lock, cv) = state;
            let mut guard = lock.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !guard.0 {
                let rem = deadline.saturating_duration_since(Instant::now());
                assert!(!rem.is_zero(), "timed out waiting for blob reader start");
                let (g, _) = cv.wait_timeout(guard, rem).unwrap();
                guard = g;
            }
        }

        fn release(state: &(Mutex<(bool, bool)>, Condvar)) {
            let (lock, cv) = state;
            let mut guard = lock.lock().unwrap();
            guard.1 = true;
            cv.notify_all();
        }
    }

    impl BlobChunkReader for GatedChunkReader {
        fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, BlobError> {
            let (lock, cv) = &*self.state;
            let mut guard = lock.lock().unwrap();
            guard.0 = true;
            cv.notify_all();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !guard.1 {
                let rem = deadline.saturating_duration_since(Instant::now());
                if rem.is_zero() {
                    return Err(BlobError::NotReadable);
                }
                let (g, _) = cv.wait_timeout(guard, rem).unwrap();
                guard = g;
            }
            drop(guard);
            let start = usize::try_from(offset).map_err(|_| BlobError::NotReadable)?;
            let slice = self.data.get(start..).unwrap_or(&[]);
            let count = slice.len().min(dst.len());
            dst[..count].copy_from_slice(&slice[..count]);
            Ok(count)
        }
    }

    struct TruncatingChunkReader {
        prefix: Vec<u8>,
    }

    impl BlobChunkReader for TruncatingChunkReader {
        fn read_at(&self, offset: u64, dst: &mut [u8]) -> Result<usize, BlobError> {
            let start = usize::try_from(offset).unwrap_or(self.prefix.len());
            let slice = self.prefix.get(start..).unwrap_or(&[]);
            let count = slice.len().min(dst.len());
            dst[..count].copy_from_slice(&slice[..count]);
            Ok(count)
        }
    }

    struct Harness {
        network: NetworkContext,
        blobs: BlobStorageContext,
        live_renderers: LiveRendererGate,
        host: IndexedDbHost,
        client: ClientId,
        renderer_id: u64,
        to_renderer: RendererSender,
        from_browser: renderer::RendererReceiver,
        storage_key: StorageKey,
        pending: VecDeque<IdbClientEvent>,
        /// The requests the renderer was told failed, in order.
        failed: Vec<(u64, RequestFailure)>,
        /// The profile's, last: it goes after what writes in it.
        _temp: Option<base::ScopedTempDir>,
    }

    impl Harness {
        fn new(temp: Option<base::ScopedTempDir>) -> Self {
            let profile = match &temp {
                Some(dir) => Profile::open(dir.path()).unwrap(),
                None => Profile::in_memory(),
            };
            let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
            let blobs = BlobStorageContext::new(network.runtime_handle());
            let live_renderers = LiveRendererGate::default();
            let renderer_id = 7;
            let host = IndexedDbHost::new(&profile, blobs.clone(), live_renderers.clone());
            let (to_renderer, _to_compositor, from_browser) = renderer::channel();
            live_renderers.register(renderer_id, to_renderer.clone());
            let client = host
                .register_client(renderer_id, None, 1, to_renderer.clone(), Arc::default())
                .unwrap();
            let origin = url::Url::parse("https://idb.example/").unwrap().origin();
            Self {
                network,
                blobs,
                live_renderers,
                host,
                client,
                renderer_id,
                to_renderer,
                from_browser,
                storage_key: StorageKey::first_party(&origin),
                pending: VecDeque::new(),
                failed: Vec::new(),
                _temp: temp,
            }
        }

        fn take_messages(&mut self) {
            for (_, msg) in self.from_browser.drain_browser_messages_for_testing() {
                match msg {
                    RendererMsg::IndexedDb { event, .. } => self.pending.push_back(event),
                    RendererMsg::RequestFailed { id, reason, .. } => self.failed.push((id, reason)),
                    _ => {}
                }
            }
        }

        /// The requests the renderer was told failed since the last call.
        fn failed_now(&mut self) -> Vec<(u64, RequestFailure)> {
            assert!(self.host.context.flush());
            self.take_messages();
            std::mem::take(&mut self.failed)
        }

        fn source() -> IdbSource {
            IdbSource::Document {
                loader: 1,
                scope_id: 1,
            }
        }

        fn dispatch(&self, request: IdbHostRequest, staged: Vec<StagedBlobInput>) {
            self.dispatch_as(self.client, request, staged);
        }

        fn dispatch_as(
            &self,
            client: ClientId,
            request: IdbHostRequest,
            staged: Vec<StagedBlobInput>,
        ) {
            let decoded_op = decode_submit_op(&request).unwrap();
            let answer = IdbAnswer::of(&request, None, 1, &self.to_renderer);
            self.host.dispatch(
                client,
                self.renderer_id,
                self.storage_key.clone(),
                request,
                decoded_op,
                staged,
                answer,
            );
        }

        fn next_event(&mut self) -> IdbClientEvent {
            if let Some(ev) = self.pending.pop_front() {
                return ev;
            }
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                self.take_messages();
                if let Some(ev) = self.pending.pop_front() {
                    return ev;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for IdbClientEvent"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }

        fn drain_now(&mut self) -> Vec<IdbClientEvent> {
            self.take_messages();
            self.pending.drain(..).collect()
        }

        fn open_with_store(&mut self, req_id: u64, name: &str) -> u64 {
            self.dispatch(
                IdbHostRequest::Open {
                    source: Self::source(),
                    request_id: req_id,
                    name: bounded_name(name),
                    version: Some(1),
                },
                Vec::new(),
            );
            let (conn_id, upgrade_tx) = match self.next_event() {
                IdbClientEvent::UpgradeNeeded {
                    connection_id,
                    transaction_id,
                    ..
                } => (connection_id, transaction_id),
                IdbClientEvent::OpenSuccess { connection_id, .. } => return connection_id,
                other => panic!("unexpected open event: {other:?}"),
            };
            self.dispatch(
                IdbHostRequest::SubmitOp {
                    source: Self::source(),
                    transaction_id: upgrade_tx,
                    request_id: req_id + 1,
                    op: bounded_op(IdbWireOp::CreateObjectStore {
                        store_id: 1,
                        name: IdbString::from_utf8("s"),
                        key_path: None,
                        auto_increment: false,
                    }),
                },
                Vec::new(),
            );
            assert!(matches!(
                self.next_event(),
                IdbClientEvent::OpResult { result: Ok(_), .. }
            ));
            self.dispatch(
                IdbHostRequest::CommitTransaction {
                    source: Self::source(),
                    transaction_id: upgrade_tx,
                },
                Vec::new(),
            );
            assert!(matches!(
                self.next_event(),
                IdbClientEvent::TransactionComplete { .. }
            ));
            assert!(matches!(
                self.next_event(),
                IdbClientEvent::OpenSuccess { .. }
            ));
            conn_id
        }

        fn begin_rw(&self, conn_id: u64, tx_id: u64) {
            self.dispatch(
                IdbHostRequest::BeginTransaction {
                    source: Self::source(),
                    connection_id: conn_id,
                    transaction_id: tx_id,
                    mode: IdbTransactionMode::ReadWrite,
                    scope: BoundedIdbScope::try_new(vec![1]).unwrap(),
                },
                Vec::new(),
            );
        }

        fn read_host_blob(&self, id: WireBlobId, offset: u64, len: u64) -> Vec<u8> {
            let mut stream = self
                .blobs
                .read_range_for_renderer(BlobRendererId(self.renderer_id), id, offset, len)
                .unwrap();
            let mut out = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                match stream.consumer.read(BLOB_READ_CHUNK_BYTES) {
                    Read::Data(chunk) => out.extend_from_slice(&chunk),
                    Read::Done => break,
                    Read::Empty => {
                        assert!(Instant::now() < deadline, "timed out reading host blob");
                        std::thread::sleep(Duration::from_millis(2));
                    }
                }
            }
            out
        }

        fn shutdown(self) {
            let deadline = Instant::now() + Duration::from_secs(5);
            self.host.clear_staging();
            self.blobs.close();
            self.host.close();
            self.network.close();
            assert!(self.blobs.closed_by(deadline));
            assert!(self.host.closed_by(deadline));
        }
    }

    fn put_op(key: f64, value: &[u8], blobs: Vec<SerializedBlob>) -> IdbWireOp {
        IdbWireOp::Put {
            store_id: 1,
            key: Some(IdbKey::Number(key).encode().unwrap()),
            value: BigBuffer::copy_from_slice(value),
            blobs,
            index_keys: Vec::new(),
            no_overwrite: false,
        }
    }

    fn put_request(
        tx_id: u64,
        req_id: u64,
        key: f64,
        value: &[u8],
        blobs: Vec<SerializedBlob>,
    ) -> IdbHostRequest {
        IdbHostRequest::SubmitOp {
            source: Harness::source(),
            transaction_id: tx_id,
            request_id: req_id,
            op: bounded_op(put_op(key, value, blobs)),
        }
    }

    #[test]
    fn resolve_write_blobs_handles_inline_broken_before_bounds_unknown_and_range() {
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let blobs = BlobStorageContext::with_config(
            network.runtime_handle(),
            BlobStorageConfig {
                partition_memory_budget_bytes: 16,
                ..BlobStorageConfig::default()
            },
        );
        let rid = BlobRendererId(3);
        let lease = blobs.register_bytes(Bytes::from_static(b"abcdef")).unwrap();
        let wire_id = blobs.export_to_renderer(rid, &lease).unwrap();
        // Exceeding the 16-byte memory budget yields a 0-byte broken client entry.
        blobs
            .register_from_renderer(
                rid,
                &Arc::new(base::budget::Budget::new(u64::MAX)),
                42,
                vec![BlobPartWire::Data(BigBuffer::from(vec![b'x'; 32]))],
            )
            .unwrap();

        let mut req = put_op(
            1.0,
            b"v",
            vec![
                SerializedBlob {
                    size: 3,
                    content_type: "text/plain".to_owned(),
                    file: None,
                    data: BlobDataWire::Data(BigBuffer::from(b"xyz".to_vec())),
                },
                SerializedBlob {
                    size: 4,
                    content_type: "application/octet-stream".to_owned(),
                    file: None,
                    data: BlobDataWire::Blob {
                        id: wire_id,
                        offset: 1,
                        len: 4,
                    },
                },
                SerializedBlob {
                    size: 0,
                    content_type: String::new(),
                    file: None,
                    data: BlobDataWire::Blob {
                        id: wire_id,
                        offset: 2,
                        len: 0,
                    },
                },
                SerializedBlob {
                    size: 64,
                    content_type: "text/plain".to_owned(),
                    file: None,
                    data: BlobDataWire::Blob {
                        id: WireBlobId::Client(42),
                        offset: 0,
                        len: 64,
                    },
                },
            ],
        );
        let staged = resolve_write_blobs(&blobs, rid, Some(&mut req)).unwrap();
        assert_eq!(staged.len(), 4);
        assert!(matches!(&staged[0].data, StagedBlobData::Inline(b) if b == b"xyz"));
        assert!(matches!(
            &staged[1].data,
            StagedBlobData::Remote {
                offset: 1,
                len: 4,
                ..
            }
        ));
        assert!(matches!(&staged[2].data, StagedBlobData::Inline(b) if b.is_empty()));
        assert!(matches!(&staged[3].data, StagedBlobData::Broken));

        let mut unknown = put_op(
            1.0,
            b"v",
            vec![SerializedBlob {
                size: 1,
                content_type: String::new(),
                file: None,
                data: BlobDataWire::Blob {
                    id: WireBlobId::Host(999),
                    offset: 0,
                    len: 1,
                },
            }],
        );
        assert_eq!(
            resolve_write_blobs(&blobs, rid, Some(&mut unknown)).err(),
            Some(CapabilityError::UnknownBlob)
        );

        let mut oob = put_op(
            1.0,
            b"v",
            vec![SerializedBlob {
                size: 5,
                content_type: String::new(),
                file: None,
                data: BlobDataWire::Blob {
                    id: wire_id,
                    offset: 3,
                    len: 5,
                },
            }],
        );
        assert_eq!(
            resolve_write_blobs(&blobs, rid, Some(&mut oob)).err(),
            Some(CapabilityError::OutOfRange)
        );

        let mut size_mismatch = put_op(
            1.0,
            b"v",
            vec![SerializedBlob {
                size: 9,
                content_type: String::new(),
                file: None,
                data: BlobDataWire::Data(BigBuffer::from(b"hi".to_vec())),
            }],
        );
        assert_eq!(
            resolve_write_blobs(&blobs, rid, Some(&mut size_mismatch)).err(),
            Some(CapabilityError::InlinePayloadTooLarge)
        );

        let deadline = Instant::now() + Duration::from_secs(5);
        drop(staged);
        drop(lease);
        blobs.close();
        network.close();
        assert!(blobs.closed_by(deadline));
    }

    #[test]
    fn remote_write_prefetch_preserves_fifo_order_and_commit_across_close_connection() {
        let mut h = Harness::new(None);
        let conn1 = h.open_with_store(1, "fifo");
        h.begin_rw(conn1, 10);

        let (reader, gate) = GatedChunkReader::new(b"remote-first".to_vec());
        let lease = h
            .blobs
            .register_reader(Arc::new(reader), 0, 12, None)
            .unwrap();
        h.dispatch(
            put_request(10, 100, 1.0, b"first", Vec::new()),
            vec![StagedBlobInput {
                size: 12,
                content_type: "text/plain".to_owned(),
                file: None,
                data: StagedBlobData::Remote {
                    lease,
                    offset: 0,
                    len: 12,
                },
            }],
        );
        GatedChunkReader::wait_started(&gate);

        // Queue a fast inline overwrite, commit, and closeConnection while op 100 is blocked.
        h.dispatch(
            put_request(10, 101, 1.0, b"second", Vec::new()),
            vec![StagedBlobInput {
                size: 13,
                content_type: "text/plain".to_owned(),
                file: None,
                data: StagedBlobData::Inline(b"inline-second".to_vec()),
            }],
        );
        h.dispatch(
            IdbHostRequest::CommitTransaction {
                source: Harness::source(),
                transaction_id: 10,
            },
            Vec::new(),
        );
        h.dispatch(
            IdbHostRequest::CloseConnection {
                source: Harness::source(),
                connection_id: conn1,
            },
            Vec::new(),
        );
        assert!(h.host.context.flush());
        assert!(h.drain_now().is_empty(), "op 101 must wait behind op 100");

        GatedChunkReader::release(&gate);
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult {
                request_id: 100,
                result: Ok(_),
                ..
            }
        ));
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult {
                request_id: 101,
                result: Ok(_),
                ..
            }
        ));
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::TransactionComplete { transaction_id: 10 }
        ));

        let conn2 = h.open_with_store(200, "fifo");
        h.begin_rw(conn2, 11);
        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 11,
                request_id: 202,
                op: bounded_op(IdbWireOp::Get {
                    source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                    range: IdbKeyRange::only(IdbKey::Number(1.0).encode().unwrap()),
                }),
            },
            Vec::new(),
        );
        match h.next_event() {
            IdbClientEvent::OpResult {
                result: Ok(wire_res),
                ..
            } => {
                let IdbWireOpResult::OptionalValue(Some(val)) = wire_res.decode().unwrap() else {
                    panic!("expected OptionalValue");
                };
                assert_eq!(val.value.as_ref(), b"second");
                assert_eq!(val.blobs.len(), 1);
                let BlobDataWire::Blob { id, offset, len } = val.blobs[0].data else {
                    panic!("expected exported host blob");
                };
                assert_eq!(h.read_host_blob(id, offset, len), b"inline-second");
            }
            other => panic!("unexpected get result: {other:?}"),
        }
        h.shutdown();
    }

    #[test]
    fn self_copy_of_indexed_db_blob_succeeds_without_deadlock() {
        let mut h = Harness::new(None);
        let conn = h.open_with_store(1, "self-copy");
        let payload: Vec<u8> = (0..(80 * 1024)).map(|i| (i % 251) as u8).collect();
        h.begin_rw(conn, 10);
        h.dispatch(
            put_request(10, 10, 1.0, b"k1", Vec::new()),
            vec![StagedBlobInput {
                size: u64::try_from(payload.len()).unwrap(),
                content_type: "application/octet-stream".to_owned(),
                file: None,
                data: StagedBlobData::Inline(payload.clone()),
            }],
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult { result: Ok(_), .. }
        ));

        // Read back the uncommitted 80 KiB blob and write it to key 2 in the same tx.
        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 10,
                request_id: 11,
                op: bounded_op(IdbWireOp::Get {
                    source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                    range: IdbKeyRange::only(IdbKey::Number(1.0).encode().unwrap()),
                }),
            },
            Vec::new(),
        );
        let exported = match h.next_event() {
            IdbClientEvent::OpResult {
                result: Ok(wire_res),
                ..
            } => {
                let IdbWireOpResult::OptionalValue(Some(val)) = wire_res.decode().unwrap() else {
                    panic!("expected OptionalValue");
                };
                val.blobs
            }
            other => panic!("unexpected get: {other:?}"),
        };
        let mut copy_op = put_op(2.0, b"k2", exported);
        let staged =
            resolve_write_blobs(&h.blobs, BlobRendererId(h.renderer_id), Some(&mut copy_op))
                .unwrap();
        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 10,
                request_id: 12,
                op: bounded_op(copy_op),
            },
            staged,
        );
        h.dispatch(
            IdbHostRequest::CommitTransaction {
                source: Harness::source(),
                transaction_id: 10,
            },
            Vec::new(),
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult {
                request_id: 12,
                result: Ok(_),
                ..
            }
        ));
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::TransactionComplete { transaction_id: 10 }
        ));

        // Delete key 1 and verify key 2 keeps its independent copy intact.
        h.begin_rw(conn, 11);
        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 11,
                request_id: 13,
                op: bounded_op(IdbWireOp::Delete {
                    store_id: 1,
                    range: IdbKeyRange::only(IdbKey::Number(1.0).encode().unwrap()),
                }),
            },
            Vec::new(),
        );
        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 11,
                request_id: 14,
                op: bounded_op(IdbWireOp::Get {
                    source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                    range: IdbKeyRange::only(IdbKey::Number(2.0).encode().unwrap()),
                }),
            },
            Vec::new(),
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult {
                request_id: 13,
                result: Ok(_),
                ..
            }
        ));
        match h.next_event() {
            IdbClientEvent::OpResult {
                request_id: 14,
                result: Ok(wire_res),
                ..
            } => {
                let IdbWireOpResult::OptionalValue(Some(val)) = wire_res.decode().unwrap() else {
                    panic!("expected OptionalValue");
                };
                let BlobDataWire::Blob { id, offset, len } = val.blobs[0].data else {
                    panic!("expected exported host blob");
                };
                assert_eq!(h.read_host_blob(id, offset, len), payload);
            }
            other => panic!("unexpected get key 2: {other:?}"),
        }
        h.shutdown();
    }

    /// Each request the context holds when it closes is told it failed, by
    /// its own number (a transaction by its own); a gone client's are not,
    /// nor a step numbered 0, which is the renderer's own.
    #[test]
    fn a_closing_context_fails_what_it_holds_but_not_a_gone_clients() {
        let mut h = Harness::new(None);
        let conn = h.open_with_store(1, "held");
        h.begin_rw(conn, 10);
        h.begin_rw(conn, 11);
        h.dispatch(put_request(11, 12, 1.0, b"v", Vec::new()), Vec::new());
        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 11,
                request_id: 0,
                op: bounded_op(IdbWireOp::Clear { store_id: 1 }),
            },
            Vec::new(),
        );
        // An `open` at a new version waits on the connection's close.
        let open = |request_id, version| IdbHostRequest::Open {
            source: Harness::source(),
            request_id,
            name: bounded_name("held"),
            version: Some(version),
        };
        h.dispatch(open(13, 2), Vec::new());
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::VersionChange { .. }
        ));
        // Another client's waits behind it, and that client goes.
        let other = h
            .host
            .register_client(
                h.renderer_id,
                None,
                2,
                h.to_renderer.clone(),
                Arc::default(),
            )
            .unwrap();
        h.dispatch_as(other, open(20, 1), Vec::new());
        h.host.forget_client(other);
        assert_eq!(h.failed_now(), []);
        // One it sent as it went is answered to no one.
        h.dispatch_as(
            other,
            IdbHostRequest::Databases {
                source: Harness::source(),
                request_id: 21,
            },
            Vec::new(),
        );
        assert_eq!(h.failed_now(), []);
        assert_eq!(h.drain_now(), []);

        h.host.close();
        assert!(h.host.closed_by(Instant::now() + Duration::from_secs(5)));
        h.take_messages();
        let mut failed = std::mem::take(&mut h.failed);
        failed.sort_unstable_by_key(|(id, _)| *id);
        assert_eq!(
            failed,
            [10, 11, 12, 13].map(|id| (id, RequestFailure::Dropped))
        );
        h.shutdown();
    }

    /// A `versionchange` the renderer lets go unheard (the context it was
    /// for gone as it came) counts as its connection closed: the `open`
    /// that waited on it goes on to its upgrade. A failure of another
    /// number, or another renderer's, is nothing; so is one of a
    /// `versionchange` answered.
    #[test]
    fn a_versionchange_the_renderer_fails_closes_its_connection() {
        let mut h = Harness::new(None);
        let _conn = h.open_with_store(1, "held");
        let open = |request_id, version| IdbHostRequest::Open {
            source: Harness::source(),
            request_id,
            name: bounded_name("held"),
            version: Some(version),
        };
        h.dispatch(open(13, 2), Vec::new());
        let IdbClientEvent::VersionChange {
            browser_request_id, ..
        } = h.next_event()
        else {
            panic!("the connection is told first");
        };
        h.host.request_failed(h.renderer_id + 1, browser_request_id);
        h.host.request_failed(h.renderer_id, browser_request_id + 1);
        assert!(h.host.context.flush());
        assert_eq!(h.drain_now(), []);

        h.host.request_failed(h.renderer_id, browser_request_id);
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::UpgradeNeeded { .. }
        ));
        h.host.request_failed(h.renderer_id, browser_request_id);
        assert_eq!(h.failed_now(), []);
        assert_eq!(h.drain_now(), []);
        h.shutdown();

        // Answered, the connection left open: the `open` is blocked, and
        // stays so.
        let mut h = Harness::new(None);
        let conn = h.open_with_store(1, "held");
        h.dispatch(open(13, 2), Vec::new());
        let IdbClientEvent::VersionChange {
            browser_request_id, ..
        } = h.next_event()
        else {
            panic!("the connection is told first");
        };
        h.dispatch(
            IdbHostRequest::AckVersionChange {
                source: Harness::source(),
                connection_id: conn,
                request_id: 13,
            },
            Vec::new(),
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::Blocked { request_id: 13, .. }
        ));
        h.host.request_failed(h.renderer_id, browser_request_id);
        assert_eq!(h.failed_now(), []);
        assert_eq!(h.drain_now(), []);
        h.shutdown();
    }

    #[test]
    fn abort_forget_client_and_clear_staging_drop_queued_prefetches() {
        let mut h = Harness::new(None);
        let conn = h.open_with_store(1, "cancel");
        h.begin_rw(conn, 20);
        let (reader1, gate1) = GatedChunkReader::new(b"aborted".to_vec());
        let lease1 = h
            .blobs
            .register_reader(Arc::new(reader1), 0, 7, None)
            .unwrap();
        h.dispatch(
            put_request(20, 1, 1.0, b"v1", Vec::new()),
            vec![StagedBlobInput {
                size: 7,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Remote {
                    lease: lease1,
                    offset: 0,
                    len: 7,
                },
            }],
        );
        GatedChunkReader::wait_started(&gate1);
        h.dispatch(put_request(20, 2, 2.0, b"v2", Vec::new()), Vec::new());
        h.dispatch(
            IdbHostRequest::AbortTransaction {
                source: Harness::source(),
                transaction_id: 20,
                error: IdbWireError::Abort,
            },
            Vec::new(),
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::TransactionAbort {
                transaction_id: 20,
                ..
            }
        ));
        assert!(h.host.staging.lock().unwrap().queues.is_empty());
        // The abort answers the writes it held.
        assert_eq!(h.failed_now(), []);

        // Reusing TransactionId(20) gets a fresh generation immune to gate1's completion.
        h.begin_rw(conn, 20);
        let (reader2, gate2) = GatedChunkReader::new(b"second".to_vec());
        let lease2 = h
            .blobs
            .register_reader(Arc::new(reader2), 0, 6, None)
            .unwrap();
        h.dispatch(
            put_request(20, 3, 3.0, b"v3", Vec::new()),
            vec![StagedBlobInput {
                size: 6,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Remote {
                    lease: lease2,
                    offset: 0,
                    len: 6,
                },
            }],
        );
        GatedChunkReader::wait_started(&gate2);
        GatedChunkReader::release(&gate1);
        h.host.clear_staging();
        assert!(h.host.staging.lock().unwrap().queues.is_empty());
        // A write the partition's teardown drops fails.
        assert_eq!(h.failed_now(), [(3, RequestFailure::Dropped)]);
        GatedChunkReader::release(&gate2);
        // A gone client's transaction and the writes it staged tell no one.
        let (reader3, gate3) = GatedChunkReader::new(b"gone".to_vec());
        let lease3 = h
            .blobs
            .register_reader(Arc::new(reader3), 0, 4, None)
            .unwrap();
        h.dispatch(
            put_request(20, 4, 4.0, b"v4", Vec::new()),
            vec![StagedBlobInput {
                size: 4,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Remote {
                    lease: lease3,
                    offset: 0,
                    len: 4,
                },
            }],
        );
        GatedChunkReader::wait_started(&gate3);
        h.host.forget_client(h.client);
        assert_eq!(h.failed_now(), []);
        GatedChunkReader::release(&gate3);
        h.shutdown();
    }

    #[test]
    fn oversized_remote_broken_and_truncated_reads_return_unknown_without_writing_sqlite() {
        let mut h = Harness::new(None);
        let conn = h.open_with_store(1, "errors");
        h.begin_rw(conn, 30);

        let over_limit = u64::try_from(MAX_IPC_PAYLOAD_BYTES).unwrap() + 1;
        let oversized_lease = h
            .blobs
            .register_reader(
                Arc::new(TruncatingChunkReader { prefix: Vec::new() }),
                0,
                over_limit,
                None,
            )
            .unwrap();
        h.dispatch(
            put_request(30, 1, 1.0, b"v", Vec::new()),
            vec![StagedBlobInput {
                size: over_limit,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Remote {
                    lease: oversized_lease,
                    offset: 0,
                    len: over_limit,
                },
            }],
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult {
                request_id: 1,
                result: Err(IdbWireError::Unknown(_)),
                ..
            }
        ));

        h.dispatch(
            put_request(30, 2, 2.0, b"v", Vec::new()),
            vec![StagedBlobInput {
                size: 5,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Broken,
            }],
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult {
                request_id: 2,
                result: Err(IdbWireError::Unknown(_)),
                ..
            }
        ));

        let trunc_lease = h
            .blobs
            .register_reader(
                Arc::new(TruncatingChunkReader {
                    prefix: b"short".to_vec(),
                }),
                0,
                64,
                None,
            )
            .unwrap();
        h.dispatch(
            put_request(30, 3, 3.0, b"v", Vec::new()),
            vec![StagedBlobInput {
                size: 64,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Remote {
                    lease: trunc_lease,
                    offset: 0,
                    len: 64,
                },
            }],
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult {
                request_id: 3,
                result: Err(IdbWireError::Unknown(_)),
                ..
            }
        ));

        // `Broken` short-circuits immediately without scheduling async pre-fetch.
        assert!(matches!(
            classify_staged_blobs(
                0,
                vec![StagedBlobInput {
                    size: 5,
                    content_type: String::new(),
                    file: None,
                    data: StagedBlobData::Broken,
                }],
            ),
            Err(IdbWireError::Unknown(_))
        ));

        // Pure inline overflow reports `PayloadTooLarge` without allocating 64 MiB.
        assert_eq!(
            classify_staged_blobs(
                MAX_IPC_PAYLOAD_BYTES,
                vec![StagedBlobInput {
                    size: 1,
                    content_type: String::new(),
                    file: None,
                    data: StagedBlobData::Inline(vec![1]),
                }],
            )
            .err(),
            Some(IdbWireError::PayloadTooLarge)
        );

        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 30,
                request_id: 4,
                op: bounded_op(IdbWireOp::Count {
                    source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                    range: IdbKeyRange::unbounded(),
                }),
            },
            Vec::new(),
        );
        match h.next_event() {
            IdbClientEvent::OpResult {
                request_id: 4,
                result: Ok(wire_res),
                ..
            } => assert_eq!(wire_res.decode().unwrap(), IdbWireOpResult::Count(0)),
            other => panic!("unexpected count event: {other:?}"),
        }
        h.shutdown();
    }

    #[test]
    fn export_after_renderer_unregistered_mints_no_grant_and_releases_idb_lease() {
        let temp = base::ScopedTempDir::new("idb-host-lease-release").unwrap();
        let idb_dir = temp.path().join(DIRNAME);
        let mut h = Harness::new(Some(temp));
        let conn = h.open_with_store(1, "retire");
        h.begin_rw(conn, 40);
        h.dispatch(
            put_request(40, 1, 1.0, b"v", Vec::new()),
            vec![StagedBlobInput {
                size: 11,
                content_type: "text/plain".to_owned(),
                file: None,
                data: StagedBlobData::Inline(b"lease-check".to_vec()),
            }],
        );
        h.dispatch(
            IdbHostRequest::CommitTransaction {
                source: Harness::source(),
                transaction_id: 40,
            },
            Vec::new(),
        );
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::OpResult { result: Ok(_), .. }
        ));
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::TransactionComplete { .. }
        ));

        // Mark renderer dead in `LiveRendererGate` while router still holds its entry.
        h.live_renderers
            .unregister_and_forget(h.renderer_id, &h.blobs);
        h.begin_rw(conn, 41);
        h.dispatch(
            IdbHostRequest::SubmitOp {
                source: Harness::source(),
                transaction_id: 41,
                request_id: 2,
                op: bounded_op(IdbWireOp::Get {
                    source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                    range: IdbKeyRange::only(IdbKey::Number(1.0).encode().unwrap()),
                }),
            },
            Vec::new(),
        );
        h.dispatch(
            IdbHostRequest::CommitTransaction {
                source: Harness::source(),
                transaction_id: 41,
            },
            Vec::new(),
        );
        h.dispatch(
            IdbHostRequest::CloseConnection {
                source: Harness::source(),
                connection_id: conn,
            },
            Vec::new(),
        );
        h.dispatch(
            IdbHostRequest::DeleteDatabase {
                source: Harness::source(),
                request_id: 3,
                name: bounded_name("retire"),
            },
            Vec::new(),
        );
        // Flush `on_event` -> `IdbBlobLease::drop` -> `release_blob` before inspecting disk.
        assert!(h.host.context.flush());
        assert!(h.host.context.flush());

        let events = h.drain_now();
        assert!(
            events
                .iter()
                .any(|ev| matches!(ev, IdbClientEvent::DeleteSuccess { request_id: 3, .. })),
            "DeleteDatabase must complete once transaction 41 commits: {events:?}"
        );
        assert!(
            !events
                .iter()
                .any(|ev| matches!(ev, IdbClientEvent::OpResult { request_id: 2, .. })),
            "unregistered renderer must not receive exported blob event"
        );
        assert!(
            h.blobs
                .acquire_from_renderer(BlobRendererId(h.renderer_id), WireBlobId::Host(1))
                .is_err()
        );
        let remaining_db_files: Vec<_> = std::fs::read_dir(&idb_dir)
            .unwrap()
            .filter_map(Result::ok)
            .filter(|entry| {
                let name = entry.file_name();
                let s = name.to_string_lossy();
                s.starts_with("db-")
            })
            .collect();
        assert!(
            remaining_db_files.is_empty(),
            "database or retired file remained pinned by unreleased IdbBlobLease: {remaining_db_files:?}"
        );
        h.shutdown();
    }

    #[test]
    fn browser_validation_enforces_combined_write_range_continue_and_name_caps() {
        // 1. Put: key (30 MiB) + value (20 MiB) + inline blob (20 MiB) > 64 MiB -> PayloadTooLarge.
        let big_key = IdbKey::Binary(vec![b'k'; 30 * 1024 * 1024])
            .encode()
            .unwrap();
        let put = IdbWireOp::Put {
            store_id: 1,
            key: Some(big_key),
            value: BigBuffer::from(vec![b'v'; 20 * 1024 * 1024]),
            blobs: Vec::new(),
            index_keys: Vec::new(),
            no_overwrite: false,
        };
        let blob = StagedBlobInput {
            size: 20 * 1024 * 1024,
            content_type: String::new(),
            file: None,
            data: StagedBlobData::Inline(vec![b'b'; 20 * 1024 * 1024]),
        };
        assert!(matches!(
            validate_and_stage_op(put, vec![blob], MAX_IDB_NAME_UTF16_UNITS),
            StagedOpPlan::Immediate {
                result: Err(IdbWireError::PayloadTooLarge),
                ..
            }
        ));

        // 2. Key range: lower (33 MiB) + upper (33 MiB) > 64 MiB -> PayloadTooLarge.
        let k1 = IdbKey::Binary(vec![0x01; 33 * 1024 * 1024])
            .encode()
            .unwrap();
        let k2 = IdbKey::Binary(vec![0x02; 33 * 1024 * 1024])
            .encode()
            .unwrap();
        let huge_range = IdbKeyRange::bound(k1.clone(), k2.clone(), false, false).unwrap();
        assert_eq!(
            validate_and_convert_non_write_op(
                IdbWireOp::Get {
                    source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                    range: huge_range,
                },
                MAX_IDB_NAME_UTF16_UNITS,
            )
            .err(),
            Some(IdbWireError::PayloadTooLarge)
        );

        // 3. CursorContinue: combined key + primary_key > 64 MiB -> PayloadTooLarge.
        assert_eq!(
            validate_and_convert_non_write_op(
                IdbWireOp::CursorContinue {
                    cursor_id: 1,
                    key: Some(k1),
                    primary_key: Some(k2),
                },
                MAX_IDB_NAME_UTF16_UNITS,
            )
            .err(),
            Some(IdbWireError::PayloadTooLarge)
        );

        // 4. Oversized objectStore name (> 65_536 UTF-16) and keyPath (> 1_024 items).
        assert_eq!(
            validate_and_convert_non_write_op(
                IdbWireOp::CreateObjectStore {
                    store_id: 1,
                    name: IdbString(vec![b'a' as u16; MAX_IDB_NAME_UTF16_UNITS + 1]),
                    key_path: None,
                    auto_increment: false,
                },
                MAX_IDB_NAME_UTF16_UNITS,
            )
            .err(),
            Some(IdbWireError::PayloadTooLarge)
        );
        let too_many_kp: Vec<IdbString> = (0..=protocol::indexed_db::MAX_IDB_KEY_PATH_ITEMS)
            .map(|_| IdbString::from_utf8("a"))
            .collect();
        assert_eq!(
            validate_and_convert_non_write_op(
                IdbWireOp::CreateIndex {
                    store_id: 1,
                    index_id: 1,
                    name: IdbString::from_utf8("i"),
                    key_path: IdbKeyPath::Sequence(too_many_kp),
                    unique: false,
                    multi_entry: false,
                },
                MAX_IDB_NAME_UTF16_UNITS,
            )
            .err(),
            Some(IdbWireError::PayloadTooLarge)
        );
    }

    #[test]
    fn staging_per_renderer_byte_and_op_caps_abort_tx_and_release_accounting() {
        let mut h = Harness::new(None);
        {
            let mut guard = h.host.staging.lock().unwrap();
            guard.limits = StagingLimits {
                max_bytes: 100,
                max_ops: 2,
            };
        }
        let conn = h.open_with_store(1, "stage-cap");

        // Case 1: byte cap exceeded while a remote prefetch is in flight -> abort tx & zero usage.
        h.begin_rw(conn, 50);
        let (reader1, gate1) = GatedChunkReader::new(vec![b'x'; 60]);
        let lease1 = h
            .blobs
            .register_reader(Arc::new(reader1), 0, 60, None)
            .unwrap();
        h.dispatch(
            put_request(50, 1, 1.0, b"12345", Vec::new()),
            vec![StagedBlobInput {
                size: 60,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Remote {
                    lease: lease1,
                    offset: 0,
                    len: 60,
                },
            }],
        );
        GatedChunkReader::wait_started(&gate1);
        // Second op needs 50 more bytes (65 + 50 > 100) -> aborts tx 50 with PayloadTooLarge.
        h.dispatch(put_request(50, 2, 2.0, &[b'y'; 50], Vec::new()), Vec::new());
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::TransactionAbort {
                transaction_id: 50,
                error: IdbWireError::PayloadTooLarge,
            }
        ));
        GatedChunkReader::release(&gate1);
        {
            let guard = h.host.staging.lock().unwrap();
            assert!(guard.queues.is_empty());
            assert!(guard.renderer_usage.is_empty());
        }

        // Case 2: op count cap (max_ops = 2) exceeded -> third staged op aborts tx & frees usage.
        h.begin_rw(conn, 51);
        let (reader2, gate2) = GatedChunkReader::new(b"a".to_vec());
        let lease2 = h
            .blobs
            .register_reader(Arc::new(reader2), 0, 1, None)
            .unwrap();
        h.dispatch(
            put_request(51, 3, 1.0, b"a", Vec::new()),
            vec![StagedBlobInput {
                size: 1,
                content_type: String::new(),
                file: None,
                data: StagedBlobData::Remote {
                    lease: lease2,
                    offset: 0,
                    len: 1,
                },
            }],
        );
        GatedChunkReader::wait_started(&gate2);
        h.dispatch(put_request(51, 4, 2.0, b"b", Vec::new()), Vec::new());
        h.dispatch(put_request(51, 5, 3.0, b"c", Vec::new()), Vec::new());
        assert!(matches!(
            h.next_event(),
            IdbClientEvent::TransactionAbort {
                transaction_id: 51,
                error: IdbWireError::PayloadTooLarge,
            }
        ));
        GatedChunkReader::release(&gate2);
        {
            let guard = h.host.staging.lock().unwrap();
            assert!(guard.queues.is_empty());
            assert!(guard.renderer_usage.is_empty());
        }

        h.shutdown();
    }

    #[test]
    fn result_window_pauses_at_limit_resumes_on_ack_and_allows_single_oversized_result() {
        let profile = Profile::in_memory();
        let network = NetworkContext::start(NetworkContextParams::default()).unwrap();
        let blobs = BlobStorageContext::new(network.runtime_handle());
        let live_renderers = LiveRendererGate::default();
        let window_limit = 4_096_usize;
        let host = IndexedDbHost::with_result_window(
            &profile,
            blobs.clone(),
            live_renderers.clone(),
            window_limit,
        );

        let r1 = 10_u64;
        let r2 = 20_u64;
        let (to_r1, _comp1, from_r1) = renderer::channel();
        let (to_r2, _comp2, from_r2) = renderer::channel();
        live_renderers.register(r1, to_r1.clone());
        live_renderers.register(r2, to_r2.clone());
        let c1 = host
            .register_client(r1, None, 1, to_r1.clone(), Arc::default())
            .unwrap();
        let c2 = host
            .register_client(r2, None, 1, to_r2.clone(), Arc::default())
            .unwrap();
        let sk =
            StorageKey::first_party(&url::Url::parse("https://window.example/").unwrap().origin());

        let mut q1 = VecDeque::new();
        let mut q2 = VecDeque::new();
        let drain_into = |from: &renderer::RendererReceiver, q: &mut VecDeque<IdbClientEvent>| {
            for (_, msg) in from.drain_browser_messages_for_testing() {
                if let RendererMsg::IndexedDb { event, .. } = msg {
                    q.push_back(event);
                }
            }
        };
        let recv_event = |from: &renderer::RendererReceiver,
                          q: &mut VecDeque<IdbClientEvent>|
         -> IdbClientEvent {
            let deadline = Instant::now() + Duration::from_secs(5);
            loop {
                drain_into(from, q);
                if let Some(event) = q.pop_front() {
                    return event;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for IndexedDB event"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        let dispatch_for =
            |client: ClientId, renderer_id: u64, to: &RendererSender, req: IdbHostRequest| {
                let answer = IdbAnswer::of(&req, None, 1, to);
                let decoded_op = decode_submit_op(&req).unwrap();
                host.dispatch(
                    client,
                    renderer_id,
                    sk.clone(),
                    req,
                    decoded_op,
                    Vec::new(),
                    answer,
                );
            };

        // Create database with one store and seed 2 KiB + 6 KiB records.
        let src = IdbSource::Document {
            loader: 1,
            scope_id: 1,
        };
        dispatch_for(
            c1,
            r1,
            &to_r1,
            IdbHostRequest::Open {
                source: src,
                request_id: 1,
                name: protocol::indexed_db::BoundedIdbName::try_new(IdbString::from_utf8("win").0)
                    .unwrap(),
                version: Some(1),
            },
        );
        let upg = recv_event(&from_r1, &mut q1);
        let upg_charge = upg.window_charge_bytes();
        let IdbClientEvent::UpgradeNeeded {
            connection_id: conn,
            transaction_id: upg_tx,
            ..
        } = upg
        else {
            panic!("expected UpgradeNeeded, got {upg:?}");
        };
        host.ack_results(r1, u32::try_from(upg_charge).unwrap());

        dispatch_for(
            c1,
            r1,
            &to_r1,
            IdbHostRequest::SubmitOp {
                source: src,
                transaction_id: upg_tx,
                request_id: 2,
                op: protocol::indexed_db::BoundedIdbOp::try_encode(&IdbWireOp::CreateObjectStore {
                    store_id: 1,
                    name: IdbString::from_utf8("s"),
                    key_path: None,
                    auto_increment: false,
                })
                .unwrap(),
            },
        );
        let ev = recv_event(&from_r1, &mut q1);
        host.ack_results(r1, u32::try_from(ev.window_charge_bytes()).unwrap());

        dispatch_for(
            c1,
            r1,
            &to_r1,
            put_request(upg_tx, 3, 1.0, &[b'a'; 2_048], Vec::new()),
        );
        let ev = recv_event(&from_r1, &mut q1);
        host.ack_results(r1, u32::try_from(ev.window_charge_bytes()).unwrap());

        dispatch_for(
            c1,
            r1,
            &to_r1,
            put_request(upg_tx, 4, 2.0, &[b'b'; 6_144], Vec::new()),
        );
        let ev = recv_event(&from_r1, &mut q1);
        host.ack_results(r1, u32::try_from(ev.window_charge_bytes()).unwrap());

        dispatch_for(
            c1,
            r1,
            &to_r1,
            IdbHostRequest::CommitTransaction {
                source: src,
                transaction_id: upg_tx,
            },
        );
        let _tx_done = recv_event(&from_r1, &mut q1);
        let open_ok = recv_event(&from_r1, &mut q1);
        host.ack_results(r1, u32::try_from(open_ok.window_charge_bytes()).unwrap());
        assert_eq!(host.result_window.snapshot(r1), (0, false));

        // Issue 3 sequential `Get`s of the 2 KiB value: the first two fill and cross
        // the 4 KiB window, pausing `r1` before the 3rd executes.
        dispatch_for(
            c1,
            r1,
            &to_r1,
            IdbHostRequest::BeginTransaction {
                source: src,
                connection_id: conn,
                transaction_id: 10,
                mode: protocol::indexed_db::IdbTransactionMode::ReadOnly,
                scope: protocol::indexed_db::BoundedIdbScope::try_new(vec![1]).unwrap(),
            },
        );
        let get_op = |req_id: u64, key: f64| IdbHostRequest::SubmitOp {
            source: src,
            transaction_id: 10,
            request_id: req_id,
            op: protocol::indexed_db::BoundedIdbOp::try_encode(&IdbWireOp::Get {
                source: IdbWireQuerySource::ObjectStore { store_id: 1 },
                range: IdbKeyRange::only(
                    protocol::indexed_db::IdbKey::Number(key).encode().unwrap(),
                ),
            })
            .unwrap(),
        };
        dispatch_for(c1, r1, &to_r1, get_op(11, 1.0));
        let ev1 = recv_event(&from_r1, &mut q1);
        let c1_bytes = ev1.window_charge_bytes();
        assert!(c1_bytes >= 2_048);

        dispatch_for(c1, r1, &to_r1, get_op(12, 1.0));
        let ev2 = recv_event(&from_r1, &mut q1);
        let c2_bytes = ev2.window_charge_bytes();
        assert!(c1_bytes + c2_bytes >= window_limit);
        assert_eq!(host.result_window.snapshot(r1), (c1_bytes + c2_bytes, true));

        // 3rd Get arrives while `r1` is paused; `r2` continues unblocked and `flush()`
        // completes without running `r1`'s 3rd Get.
        dispatch_for(c1, r1, &to_r1, get_op(13, 1.0));
        dispatch_for(
            c2,
            r2,
            &to_r2,
            IdbHostRequest::Databases {
                source: src,
                request_id: 99,
            },
        );
        let r2_ev = recv_event(&from_r2, &mut q2);
        assert!(matches!(
            r2_ev,
            IdbClientEvent::DatabasesResult {
                request_id: 99,
                result: Ok(_),
            }
        ));
        assert!(host.context.flush());
        drain_into(&from_r1, &mut q1);
        assert!(
            q1.is_empty(),
            "paused renderer must not receive 3rd Get before AckResults: {q1:?}"
        );

        // Acknowledging the first two results drops in-flight below limit and resumes `r1`.
        host.ack_results(r1, u32::try_from(c1_bytes + c2_bytes).unwrap());
        let ev3 = recv_event(&from_r1, &mut q1);
        assert!(matches!(
            ev3,
            IdbClientEvent::OpResult {
                request_id: 13,
                result: Ok(_),
                ..
            }
        ));
        host.ack_results(r1, u32::try_from(ev3.window_charge_bytes()).unwrap());
        assert_eq!(host.result_window.snapshot(r1), (0, false));

        // Single result larger than the 4 KiB window (6 KiB) still executes when
        // `in_flight == 0` (no deadlock), pauses `r1`, and over-ack saturates cleanly.
        dispatch_for(c1, r1, &to_r1, get_op(14, 2.0));
        let big = recv_event(&from_r1, &mut q1);
        assert!(big.window_charge_bytes() > window_limit);
        assert_eq!(
            host.result_window.snapshot(r1),
            (big.window_charge_bytes(), true)
        );
        host.ack_results(r1, u32::MAX);
        assert_eq!(host.result_window.snapshot(r1), (0, false));

        // Re-filling and forgetting `r1` clears its paused window entry cleanly.
        dispatch_for(c1, r1, &to_r1, get_op(15, 2.0));
        let _big2 = recv_event(&from_r1, &mut q1);
        assert!(host.result_window.snapshot(r1).1);
        host.forget_renderer(r1);
        assert_eq!(host.result_window.snapshot(r1), (0, false));

        host.close();
        assert!(host.closed_by(Instant::now() + Duration::from_secs(5)));
        blobs.close();
        drop(network);
    }
}
