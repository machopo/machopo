//! Single-threaded background service hosting [`IndexedDbEngine`] (mirrors
//! `StoragePartition`'s `dom_storage` thread lifecycle and `closed_by`
//! deadline shutdown), driven by per-renderer bounded work queues and a
//! high-priority control queue woken by a [`Condvar`].

use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread;
use std::time::Instant;

use base::memory::{self, Part};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use protocol::blob::BlobError;
use protocol::indexed_db::{
    IDB_ACK_BATCH_BYTES, IdbKeyPath, IdbString, IdbTransactionMode, IdbWireIndexKey,
};
use site::StorageKey;

use crate::{
    ClientId, ConnectionId, DbInstanceId, IdbError, IdbEvent, IndexBackfillEntry, IndexedDbEngine,
    IndexedDbLimits, Reply, RequestId, TransactionId, TxOp,
};

/// Callback receiving outbound IndexedDB replies and lifecycle events from the
/// background thread, addressed by [`ClientId`], with the [`Reply`] of the
/// request an event answers ([`crate::TargetedEvent::reply`]).
pub type OnEvent<R = u64> = Arc<dyn Fn(ClientId, IdbEvent, Option<R>) + Send + Sync>;

enum ControlCommand<R> {
    RegisterClient {
        client: ClientId,
        renderer_id: u64,
    },
    AckVersionChange {
        client: ClientId,
        connection_id: ConnectionId,
        request_id: RequestId,
    },
    CloseConnection {
        client: ClientId,
        connection_id: ConnectionId,
    },
    AbortTransaction {
        client: ClientId,
        transaction_id: TransactionId,
        error: IdbError,
        canceled_begin: Option<R>,
        canceled_ops: Vec<R>,
    },
    ForgetClient {
        client: ClientId,
    },
    ReadBlobChunk {
        instance_id: DbInstanceId,
        blob_number: i64,
        expected_size: u64,
        offset: u64,
        max_len: usize,
        reply: Sender<Result<Vec<u8>, BlobError>>,
    },
    ReleaseBlob {
        instance_id: DbInstanceId,
        blob_number: i64,
    },
    /// The job of [`IndexedDbEngine::start_shrink`] has ended.
    FinishShrink,
}

/// A request's [`Reply`] rides its command: a command the thread never runs
/// (sent after `close`, or still queued when the thread ends) drops it.
enum RendererCommand<R> {
    Databases {
        client: ClientId,
        request: R,
        storage_key: StorageKey,
    },
    Open {
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
        version: Option<u64>,
    },
    DeleteDatabase {
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
    },
    BeginTransaction {
        client: ClientId,
        connection_id: ConnectionId,
        transaction: R,
        mode: IdbTransactionMode,
        scope: Vec<i64>,
    },
    SubmitOp {
        client: ClientId,
        transaction_id: TransactionId,
        request: R,
        op: TxOp,
    },
    CommitTransaction {
        client: ClientId,
        transaction_id: TransactionId,
    },
    CloseConnection {
        client: ClientId,
        connection_id: ConnectionId,
    },
    /// Behind what the renderer asked for before it: a page that has written
    /// something is told a size with that in it.
    Usage {
        storage_key: StorageKey,
        done: UsageDone,
    },
}

/// Told the bytes a site's databases take; `None` if the renderer has too
/// much queued to be answered.
pub type UsageDone = Box<dyn FnOnce(Option<u64>) + Send>;

impl<R: Reply> RendererCommand<R> {
    /// The execution context it is for; none for what is the whole
    /// renderer's.
    fn client(&self) -> Option<ClientId> {
        match self {
            Self::Databases { client, .. }
            | Self::Open { client, .. }
            | Self::DeleteDatabase { client, .. }
            | Self::BeginTransaction { client, .. }
            | Self::SubmitOp { client, .. }
            | Self::CommitTransaction { client, .. }
            | Self::CloseConnection { client, .. } => Some(*client),
            Self::Usage { .. } => None,
        }
    }

    fn forget_reply(self) {
        match self {
            Self::Databases { request, .. }
            | Self::Open { request, .. }
            | Self::DeleteDatabase { request, .. }
            | Self::SubmitOp { request, .. } => request.forget(),
            Self::BeginTransaction { transaction, .. } => transaction.forget(),
            Self::CommitTransaction { .. } | Self::CloseConnection { .. } | Self::Usage { .. } => {}
        }
    }

    fn into_overflow_event(self) -> Option<(ClientId, IdbEvent, Option<R>)> {
        match self {
            Self::Databases {
                client, request, ..
            } => {
                let request_id = RequestId(request.id());
                Some((
                    client,
                    IdbEvent::DatabasesResult {
                        request_id,
                        result: Err(IdbError::PayloadTooLarge),
                    },
                    Some(request),
                ))
            }
            Self::Open {
                client, request, ..
            } => {
                let request_id = RequestId(request.id());
                Some((
                    client,
                    IdbEvent::OpenError {
                        request_id,
                        error: IdbError::PayloadTooLarge,
                    },
                    Some(request),
                ))
            }
            Self::DeleteDatabase {
                client, request, ..
            } => {
                let request_id = RequestId(request.id());
                Some((
                    client,
                    IdbEvent::DeleteError {
                        request_id,
                        error: IdbError::PayloadTooLarge,
                    },
                    Some(request),
                ))
            }
            Self::BeginTransaction {
                client,
                transaction,
                ..
            } => {
                let transaction_id = TransactionId(transaction.id());
                Some((
                    client,
                    IdbEvent::TransactionAbort {
                        transaction_id,
                        error: IdbError::PayloadTooLarge,
                    },
                    Some(transaction),
                ))
            }
            Self::SubmitOp {
                client,
                transaction_id,
                request,
                ..
            } => {
                let request_id = RequestId(request.id());
                Some((
                    client,
                    IdbEvent::OpResult {
                        transaction_id,
                        request_id,
                        result: Err(IdbError::PayloadTooLarge),
                    },
                    Some(request),
                ))
            }
            Self::CommitTransaction { .. } | Self::CloseConnection { .. } | Self::Usage { .. } => {
                None
            }
        }
    }
}

struct QueuedRendererCommand<R> {
    seq: u64,
    bytes: usize,
    counts_toward_limit: bool,
    cmd: RendererCommand<R>,
}

struct RendererQueue<R> {
    items: VecDeque<QueuedRendererCommand<R>>,
    queued_bytes: usize,
    queued_ops: usize,
}

impl<R> Default for RendererQueue<R> {
    fn default() -> Self {
        Self {
            items: VecDeque::new(),
            queued_bytes: 0,
            queued_ops: 0,
        }
    }
}

impl<R> RendererQueue<R> {
    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn front_seq(&self) -> Option<u64> {
        self.items.front().map(|item| item.seq)
    }

    fn can_accept(
        queued_ops: usize,
        queued_bytes: usize,
        bytes: usize,
        counts_toward_limit: bool,
        limits: IndexedDbLimits,
    ) -> bool {
        if !counts_toward_limit {
            return true;
        }
        let Some(next_ops) = queued_ops.checked_add(1) else {
            return false;
        };
        if next_ops > limits.max_queue_ops_per_renderer {
            return false;
        }
        let Some(next_bytes) = queued_bytes.checked_add(bytes) else {
            return false;
        };
        next_bytes <= limits.max_queue_bytes_per_renderer
    }

    fn push(&mut self, item: QueuedRendererCommand<R>) {
        if item.counts_toward_limit {
            self.queued_ops = self.queued_ops.saturating_add(1);
            self.queued_bytes = self.queued_bytes.saturating_add(item.bytes);
        }
        self.items.push_back(item);
    }

    fn pop_front(&mut self) -> Option<QueuedRendererCommand<R>> {
        let item = self.items.pop_front()?;
        if item.counts_toward_limit {
            self.queued_ops = self.queued_ops.saturating_sub(1);
            self.queued_bytes = self.queued_bytes.saturating_sub(item.bytes);
        }
        Some(item)
    }

    fn has_queued_begin_for(&self, client: ClientId, connection_id: ConnectionId) -> bool {
        self.items.iter().any(|item| {
            matches!(
                item.cmd,
                RendererCommand::BeginTransaction {
                    client: c,
                    connection_id: cid,
                    ..
                } if c == client && cid == connection_id
            )
        })
    }
}

enum BarrierKind {
    DeleteForStorageKey {
        storage_key: StorageKey,
        done: Box<dyn FnOnce() + Send>,
    },
    Flush(Sender<()>),
    Close,
}

struct BarrierCommand {
    seq: u64,
    kind: BarrierKind,
}

enum NextWork<R> {
    Control(ControlCommand<R>),
    Renderer(RendererCommand<R>),
    PumpEngine,
    Barrier(BarrierKind),
    StartShrink,
}

struct WorkState<R> {
    limits: IndexedDbLimits,
    next_seq: u64,
    control: VecDeque<ControlCommand<R>>,
    barriers: VecDeque<BarrierCommand>,
    renderers: HashMap<u64, RendererQueue<R>>,
    active_renderers: VecDeque<u64>,
    paused_renderers: HashSet<u64>,
    paused_generation: u64,
    client_renderers: HashMap<ClientId, u64>,
    closed: bool,
    handles_dropped: bool,
}

impl<R> WorkState<R> {
    fn new(limits: IndexedDbLimits) -> Self {
        Self {
            limits,
            next_seq: 1,
            control: VecDeque::new(),
            barriers: VecDeque::new(),
            renderers: HashMap::new(),
            active_renderers: VecDeque::new(),
            paused_renderers: HashSet::new(),
            paused_generation: 0,
            client_renderers: HashMap::new(),
            closed: false,
            handles_dropped: false,
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        seq
    }

    fn renderer_for(&self, client: ClientId) -> u64 {
        self.client_renderers.get(&client).copied().unwrap_or(0)
    }

    fn pop_renderer_work(&mut self, before_seq: Option<u64>) -> Option<RendererCommand<R>> {
        let len = self.active_renderers.len();
        for _ in 0..len {
            let Some(rid) = self.active_renderers.pop_front() else {
                break;
            };
            let is_empty = self.renderers.get(&rid).is_none_or(RendererQueue::is_empty);
            if is_empty {
                self.renderers.remove(&rid);
                continue;
            }
            if self.paused_renderers.contains(&rid) {
                self.active_renderers.push_back(rid);
                continue;
            }
            let matches = self
                .renderers
                .get(&rid)
                .and_then(RendererQueue::front_seq)
                .is_some_and(|seq| before_seq.is_none_or(|limit| seq < limit));
            if !matches {
                self.active_renderers.push_back(rid);
                continue;
            }
            let mut remove_queue = false;
            let popped = if let Some(queue) = self.renderers.get_mut(&rid) {
                let item = queue.pop_front();
                remove_queue = queue.is_empty();
                item
            } else {
                None
            };
            if remove_queue {
                self.renderers.remove(&rid);
            } else {
                self.active_renderers.push_back(rid);
            }
            if let Some(item) = popped {
                return Some(item.cmd);
            }
        }
        None
    }

    fn pop_next(
        &mut self,
        engine_runnable: bool,
        prefer_engine_pump: &mut bool,
    ) -> Option<NextWork<R>> {
        if let Some(ctrl) = self.control.pop_front() {
            return Some(NextWork::Control(ctrl));
        }
        if let Some(barrier_seq) = self.barriers.front().map(|b| b.seq) {
            if *prefer_engine_pump && engine_runnable {
                *prefer_engine_pump = false;
                return Some(NextWork::PumpEngine);
            }
            if let Some(cmd) = self.pop_renderer_work(Some(barrier_seq)) {
                *prefer_engine_pump = true;
                return Some(NextWork::Renderer(cmd));
            }
            if engine_runnable {
                *prefer_engine_pump = false;
                return Some(NextWork::PumpEngine);
            }
            if let Some(barrier) = self.barriers.pop_front() {
                return Some(NextWork::Barrier(barrier.kind));
            }
        }
        if *prefer_engine_pump && engine_runnable {
            *prefer_engine_pump = false;
            return Some(NextWork::PumpEngine);
        }
        if let Some(cmd) = self.pop_renderer_work(None) {
            *prefer_engine_pump = true;
            return Some(NextWork::Renderer(cmd));
        }
        if engine_runnable {
            *prefer_engine_pump = false;
            return Some(NextWork::PumpEngine);
        }
        None
    }

    fn drain_remaining_delete_barriers(&mut self) -> Vec<Box<dyn FnOnce() + Send>> {
        let mut callbacks = Vec::new();
        while let Some(barrier) = self.barriers.pop_front() {
            if let BarrierKind::DeleteForStorageKey { done, .. } = barrier.kind {
                callbacks.push(done);
            }
        }
        callbacks
    }
}

struct WorkQueue<R> {
    state: Mutex<WorkState<R>>,
    cvar: Condvar,
}

impl<R> WorkQueue<R> {
    fn new(limits: IndexedDbLimits) -> Self {
        Self {
            state: Mutex::new(WorkState::new(limits)),
            cvar: Condvar::new(),
        }
    }

    fn recv_next(
        &self,
        engine: &mut IndexedDbEngine<R>,
        synced_paused_gen: &mut u64,
        prefer_engine_pump: &mut bool,
    ) -> Option<NextWork<R>>
    where
        R: Reply,
    {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if guard.paused_generation != *synced_paused_gen {
                engine.sync_paused_renderers(&guard.paused_renderers);
                *synced_paused_gen = guard.paused_generation;
            }
            let engine_runnable = engine.has_runnable_deferred_work();
            if let Some(work) = guard.pop_next(engine_runnable, prefer_engine_pump) {
                return Some(work);
            }
            if guard.handles_dropped {
                return None;
            }
            // Only with nothing else to do.
            guard = match engine.next_shrink_at() {
                Some(at) => {
                    let left = at.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return Some(NextWork::StartShrink);
                    }
                    self.cvar
                        .wait_timeout(guard, left)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
                None => self
                    .cvar
                    .wait(guard)
                    .unwrap_or_else(PoisonError::into_inner),
            };
        }
    }
}

struct Shared<R> {
    queue: Arc<WorkQueue<R>>,
    on_event: OnEvent<R>,
    closed: AtomicBool,
    // Disconnected when the worker thread returns after draining queued work.
    ended: Receiver<()>,
}

impl<R> Drop for Shared<R> {
    fn drop(&mut self) {
        let mut guard = self
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        guard.handles_dropped = true;
        self.queue.cvar.notify_all();
    }
}

/// Cloneable handle to one profile's background IndexedDB thread (Chromium's
/// `content::IndexedDBContextImpl`).
pub struct IndexedDbContext<R = u64> {
    shared: Arc<Shared<R>>,
}

impl<R> Clone for IndexedDbContext<R> {
    fn clone(&self) -> Self {
        Self {
            shared: Arc::clone(&self.shared),
        }
    }
}

impl<R: Reply + Send + 'static> IndexedDbContext<R> {
    /// Starts a background IndexedDB service storing files under `dir` (or in
    /// dedicated per-database in-memory SQLite instances when `dir` is `None`).
    #[must_use]
    pub fn new(dir: Option<PathBuf>, on_event: OnEvent<R>) -> Self {
        Self::with_limits(dir, IndexedDbLimits::default(), on_event)
    }

    /// Like [`Self::new`], overriding the LRU cap on idle file-backed SQLite
    /// connections.
    #[must_use]
    pub fn with_max_idle_dbs(
        dir: Option<PathBuf>,
        max_idle_dbs: usize,
        on_event: OnEvent<R>,
    ) -> Self {
        Self::with_limits(
            dir,
            IndexedDbLimits {
                max_idle_dbs,
                ..IndexedDbLimits::default()
            },
            on_event,
        )
    }

    /// Like [`Self::new`], overriding all [`IndexedDbLimits`].
    #[must_use]
    pub fn with_limits(
        dir: Option<PathBuf>,
        limits: IndexedDbLimits,
        on_event: OnEvent<R>,
    ) -> Self {
        let queue = Arc::new(WorkQueue::new(limits));
        let worker_queue = Arc::clone(&queue);
        let worker_on_event = Arc::clone(&on_event);
        let (end_tx, ended) = crossbeam_channel::bounded::<()>(0);
        let spawn = thread::Builder::new()
            .name("indexed-db".to_owned())
            .spawn(move || {
                let _end_guard = end_tx;
                let _part = memory::part(Part::Storage);
                run_loop(
                    IndexedDbEngine::with_limits(dir, limits),
                    &worker_queue,
                    worker_on_event,
                );
            });
        if let Err(err) = spawn {
            tracing::error!(%err, "failed to spawn indexed-db thread");
        }
        Self {
            shared: Arc::new(Shared {
                queue,
                on_event,
                closed: AtomicBool::new(false),
                ended,
            }),
        }
    }

    /// Associates `client` with `renderer_id` for per-renderer queue isolation,
    /// round-robin scheduling, pause hooks, and active connection limits.
    /// Unregistered clients default to renderer `0`.
    pub fn register_client(&self, client: ClientId, renderer_id: u64) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return;
        }
        guard.client_renderers.insert(client, renderer_id);
        guard.control.push_back(ControlCommand::RegisterClient {
            client,
            renderer_id,
        });
        self.shared.queue.cvar.notify_one();
    }

    /// Pauses or resumes dequeuing and in-engine op execution for
    /// `renderer_id` without affecting high-priority control commands or other
    /// renderers.
    pub fn set_renderer_paused(&self, renderer_id: u64, paused: bool) {
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if paused {
            if guard.paused_renderers.insert(renderer_id) {
                guard.paused_generation = guard.paused_generation.wrapping_add(1);
            }
        } else if guard.paused_renderers.remove(&renderer_id) {
            guard.paused_generation = guard.paused_generation.wrapping_add(1);
            self.shared.queue.cvar.notify_one();
        }
    }

    pub fn databases(&self, client: ClientId, request: R, storage_key: StorageKey) {
        self.enqueue_renderer_command(
            client,
            0,
            true,
            RendererCommand::Databases {
                client,
                request,
                storage_key,
            },
        );
    }

    /// Tells `done` the bytes `storage_key`'s databases take
    /// ([`IndexedDbEngine::usage`]), in turn with what `renderer_id` asked
    /// for before. Closed, the context drops `done` unrun.
    pub fn usage(&self, renderer_id: u64, storage_key: StorageKey, done: UsageDone) {
        let cmd = RendererCommand::Usage { storage_key, done };
        if let Some(RendererCommand::Usage { done, .. }) =
            self.try_enqueue_for_renderer(|_| renderer_id, 0, true, cmd)
        {
            done(None);
        }
    }

    pub fn open_database(
        &self,
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
        version: Option<u64>,
    ) {
        let bytes = name.0.len().saturating_mul(2);
        self.enqueue_renderer_command(
            client,
            bytes,
            true,
            RendererCommand::Open {
                client,
                request,
                storage_key,
                name,
                version,
            },
        );
    }

    pub fn delete_database(
        &self,
        client: ClientId,
        request: R,
        storage_key: StorageKey,
        name: IdbString,
    ) {
        let bytes = name.0.len().saturating_mul(2);
        self.enqueue_renderer_command(
            client,
            bytes,
            true,
            RendererCommand::DeleteDatabase {
                client,
                request,
                storage_key,
                name,
            },
        );
    }

    pub fn ack_version_change(
        &self,
        client: ClientId,
        connection_id: ConnectionId,
        request_id: RequestId,
    ) {
        self.push_control(ControlCommand::AckVersionChange {
            client,
            connection_id,
            request_id,
        });
    }

    pub fn close_connection(&self, client: ClientId, connection_id: ConnectionId) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return;
        }
        let renderer_id = guard.renderer_for(client);
        let has_queued_begin = guard
            .renderers
            .get(&renderer_id)
            .is_some_and(|q| q.has_queued_begin_for(client, connection_id));
        if has_queued_begin {
            let seq = guard.alloc_seq();
            let was_empty = guard
                .renderers
                .get(&renderer_id)
                .is_none_or(RendererQueue::is_empty);
            guard
                .renderers
                .entry(renderer_id)
                .or_default()
                .push(QueuedRendererCommand {
                    seq,
                    bytes: 0,
                    counts_toward_limit: false,
                    cmd: RendererCommand::CloseConnection {
                        client,
                        connection_id,
                    },
                });
            if was_empty {
                guard.active_renderers.push_back(renderer_id);
            }
        } else {
            guard.control.push_back(ControlCommand::CloseConnection {
                client,
                connection_id,
            });
        }
        self.shared.queue.cvar.notify_one();
    }

    pub fn begin_transaction(
        &self,
        client: ClientId,
        connection_id: ConnectionId,
        transaction: R,
        mode: IdbTransactionMode,
        scope: Vec<i64>,
    ) {
        let bytes = scope.len().saturating_mul(std::mem::size_of::<i64>());
        self.enqueue_renderer_command(
            client,
            bytes,
            true,
            RendererCommand::BeginTransaction {
                client,
                connection_id,
                transaction,
                mode,
                scope,
            },
        );
    }

    pub fn submit_op(&self, client: ClientId, transaction_id: TransactionId, request: R, op: TxOp) {
        let bytes = tx_op_queue_bytes(&op);
        let is_backfill = request.id() == 0;
        let overflowed = self.try_enqueue_renderer_command(
            client,
            bytes,
            true,
            RendererCommand::SubmitOp {
                client,
                transaction_id,
                request,
                op,
            },
        );
        if let Some(cmd) = overflowed {
            if is_backfill {
                cmd.forget_reply();
                self.abort_transaction(client, transaction_id, IdbError::PayloadTooLarge);
            } else if let Some((c, event, reply)) = cmd.into_overflow_event() {
                (self.shared.on_event)(c, event, reply);
            }
        }
    }

    pub fn commit_transaction(&self, client: ClientId, transaction_id: TransactionId) {
        self.enqueue_renderer_command(
            client,
            0,
            false,
            RendererCommand::CommitTransaction {
                client,
                transaction_id,
            },
        );
    }

    pub fn abort_transaction(
        &self,
        client: ClientId,
        transaction_id: TransactionId,
        error: IdbError,
    ) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return;
        }
        let renderer_id = guard.renderer_for(client);
        let mut canceled_begin: Option<R> = None;
        let mut canceled_ops: Vec<R> = Vec::new();
        let mut remove_queue = false;
        if let Some(queue) = guard.renderers.get_mut(&renderer_id) {
            let mut kept = VecDeque::with_capacity(queue.items.len());
            while let Some(item) = queue.items.pop_front() {
                match item.cmd {
                    RendererCommand::BeginTransaction {
                        client: c,
                        transaction,
                        ..
                    } if c == client && TransactionId(transaction.id()) == transaction_id => {
                        if item.counts_toward_limit {
                            queue.queued_ops = queue.queued_ops.saturating_sub(1);
                            queue.queued_bytes = queue.queued_bytes.saturating_sub(item.bytes);
                        }
                        canceled_begin = Some(transaction);
                    }
                    RendererCommand::SubmitOp {
                        client: c,
                        transaction_id: tid,
                        request,
                        ..
                    } if c == client && tid == transaction_id => {
                        if item.counts_toward_limit {
                            queue.queued_ops = queue.queued_ops.saturating_sub(1);
                            queue.queued_bytes = queue.queued_bytes.saturating_sub(item.bytes);
                        }
                        canceled_ops.push(request);
                    }
                    RendererCommand::CommitTransaction {
                        client: c,
                        transaction_id: tid,
                    } if c == client && tid == transaction_id => {}
                    other => {
                        kept.push_back(QueuedRendererCommand {
                            seq: item.seq,
                            bytes: item.bytes,
                            counts_toward_limit: item.counts_toward_limit,
                            cmd: other,
                        });
                    }
                }
            }
            queue.items = kept;
            remove_queue = queue.is_empty();
        }
        if remove_queue {
            guard.renderers.remove(&renderer_id);
        }
        guard.control.push_back(ControlCommand::AbortTransaction {
            client,
            transaction_id,
            error,
            canceled_begin,
            canceled_ops,
        });
        self.shared.queue.cvar.notify_one();
    }

    pub fn forget_client(&self, client: ClientId) {
        let mut forgotten = Vec::new();
        {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let renderer_id = guard.client_renderers.remove(&client).unwrap_or(0);
            let mut remove_queue = false;
            if let Some(queue) = guard.renderers.get_mut(&renderer_id) {
                let mut kept = VecDeque::with_capacity(queue.items.len());
                while let Some(item) = queue.items.pop_front() {
                    if item.cmd.client() == Some(client) {
                        if item.counts_toward_limit {
                            queue.queued_ops = queue.queued_ops.saturating_sub(1);
                            queue.queued_bytes = queue.queued_bytes.saturating_sub(item.bytes);
                        }
                        forgotten.push(item.cmd);
                    } else {
                        kept.push_back(item);
                    }
                }
                queue.items = kept;
                remove_queue = queue.is_empty();
            }
            if remove_queue {
                guard.renderers.remove(&renderer_id);
            }
            if !guard.closed {
                guard
                    .control
                    .push_back(ControlCommand::ForgetClient { client });
                self.shared.queue.cvar.notify_one();
            }
        }
        for cmd in forgotten {
            cmd.forget_reply();
        }
    }

    /// Force-deletes every IndexedDB database, live/retired blob store, and
    /// disk artifact for `storage_key`, invoking `done` after all resulting
    /// abort/close events have been delivered to `on_event` (or immediately if
    /// the background thread is closed).
    pub fn delete_for_storage_key(&self, storage_key: StorageKey, done: Box<dyn FnOnce() + Send>) {
        if self.shared.closed.load(Ordering::Relaxed) {
            done();
            return;
        }
        let mut immediate_done = None;
        {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard.closed {
                immediate_done = Some(done);
            } else {
                let seq = guard.alloc_seq();
                guard.barriers.push_back(BarrierCommand {
                    seq,
                    kind: BarrierKind::DeleteForStorageKey { storage_key, done },
                });
                self.shared.queue.cvar.notify_one();
            }
        }
        if let Some(done) = immediate_done {
            done();
        }
    }

    /// Reads up to `max_len` bytes starting at `offset` from an active blob
    /// lease on the background thread (intended to run from a blocking worker).
    pub fn read_blob_chunk(
        &self,
        instance_id: DbInstanceId,
        blob_number: i64,
        expected_size: u64,
        offset: u64,
        max_len: usize,
    ) -> Result<Vec<u8>, BlobError> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return Err(BlobError::ShuttingDown);
        }
        let (reply, rx) = crossbeam_channel::bounded(1);
        {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard.closed {
                return Err(BlobError::ShuttingDown);
            }
            guard.control.push_back(ControlCommand::ReadBlobChunk {
                instance_id,
                blob_number,
                expected_size,
                offset,
                max_len,
                reply,
            });
            self.shared.queue.cvar.notify_one();
        }
        rx.recv().unwrap_or(Err(BlobError::ShuttingDown))
    }

    /// Releases one active reference for `(instance_id, blob_number)` on the
    /// background thread.
    pub fn release_blob(&self, instance_id: DbInstanceId, blob_number: i64) {
        self.push_control(ControlCommand::ReleaseBlob {
            instance_id,
            blob_number,
        });
    }

    /// Blocks until every previously queued unpaused command has finished
    /// running or the background thread exits.
    pub fn flush(&self) -> bool {
        let (tx, rx) = crossbeam_channel::bounded(0);
        {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard.closed {
                return false;
            }
            let seq = guard.alloc_seq();
            guard.barriers.push_back(BarrierCommand {
                seq,
                kind: BarrierKind::Flush(tx),
            });
            self.shared.queue.cvar.notify_one();
        }
        matches!(rx.recv(), Err(crossbeam_channel::RecvError))
    }

    /// Signals the background thread to stop once queued commands complete.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !guard.closed {
            guard.closed = true;
            let seq = guard.alloc_seq();
            guard.barriers.push_back(BarrierCommand {
                seq,
                kind: BarrierKind::Close,
            });
            self.shared.queue.cvar.notify_all();
        }
    }

    /// Returns `true` if the background thread has exited by `deadline`.
    #[must_use]
    pub fn closed_by(&self, deadline: Instant) -> bool {
        matches!(
            self.shared.ended.recv_deadline(deadline),
            Err(RecvTimeoutError::Disconnected)
        )
    }

    fn push_control(&self, cmd: ControlCommand<R>) {
        if self.shared.closed.load(Ordering::Relaxed) {
            return;
        }
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return;
        }
        guard.control.push_back(cmd);
        self.shared.queue.cvar.notify_one();
    }

    fn try_enqueue_renderer_command(
        &self,
        client: ClientId,
        bytes: usize,
        counts_toward_limit: bool,
        cmd: RendererCommand<R>,
    ) -> Option<RendererCommand<R>> {
        self.try_enqueue_for_renderer(
            |state| state.renderer_for(client),
            bytes,
            counts_toward_limit,
            cmd,
        )
    }

    fn try_enqueue_for_renderer(
        &self,
        renderer: impl FnOnce(&WorkState<R>) -> u64,
        bytes: usize,
        counts_toward_limit: bool,
        cmd: RendererCommand<R>,
    ) -> Option<RendererCommand<R>> {
        if self.shared.closed.load(Ordering::Relaxed) {
            return None;
        }
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return None;
        }
        let renderer_id = renderer(&guard);
        let limits = guard.limits;
        let (queued_ops, queued_bytes) = guard
            .renderers
            .get(&renderer_id)
            .map_or((0, 0), |q| (q.queued_ops, q.queued_bytes));
        if !RendererQueue::<R>::can_accept(
            queued_ops,
            queued_bytes,
            bytes,
            counts_toward_limit,
            limits,
        ) {
            return Some(cmd);
        }
        let seq = guard.alloc_seq();
        let was_empty = guard
            .renderers
            .get(&renderer_id)
            .is_none_or(RendererQueue::is_empty);
        guard
            .renderers
            .entry(renderer_id)
            .or_default()
            .push(QueuedRendererCommand {
                seq,
                bytes,
                counts_toward_limit,
                cmd,
            });
        if was_empty {
            guard.active_renderers.push_back(renderer_id);
        }
        self.shared.queue.cvar.notify_one();
        None
    }

    fn enqueue_renderer_command(
        &self,
        client: ClientId,
        bytes: usize,
        counts_toward_limit: bool,
        cmd: RendererCommand<R>,
    ) {
        if let Some(overflowed) =
            self.try_enqueue_renderer_command(client, bytes, counts_toward_limit, cmd)
            && let Some((c, event, reply)) = overflowed.into_overflow_event()
        {
            (self.shared.on_event)(c, event, reply);
        }
    }
}

fn key_path_queue_bytes(kp: &IdbKeyPath) -> usize {
    match kp {
        IdbKeyPath::Single(s) => s.0.len().saturating_mul(2),
        IdbKeyPath::Sequence(items) => items
            .iter()
            .map(|s| s.0.len().saturating_mul(2))
            .fold(0_usize, usize::saturating_add),
    }
}

fn backfill_queue_bytes(entries: &[IndexBackfillEntry]) -> usize {
    entries
        .iter()
        .map(|entry| {
            let keys_bytes = entry
                .keys
                .iter()
                .map(|k| k.as_bytes().len())
                .fold(0_usize, usize::saturating_add);
            entry
                .primary_key
                .as_bytes()
                .len()
                .saturating_add(keys_bytes)
        })
        .fold(0_usize, usize::saturating_add)
}

fn tx_op_queue_bytes(op: &TxOp) -> usize {
    match op {
        TxOp::CreateObjectStore { name, key_path, .. } => name
            .0
            .len()
            .saturating_mul(2)
            .saturating_add(key_path.as_ref().map_or(0, key_path_queue_bytes)),
        TxOp::RenameObjectStore { new_name, .. } | TxOp::RenameIndex { new_name, .. } => {
            new_name.0.len().saturating_mul(2)
        }
        TxOp::CreateIndex {
            name,
            key_path,
            backfill,
            ..
        } => name
            .0
            .len()
            .saturating_mul(2)
            .saturating_add(key_path_queue_bytes(key_path))
            .saturating_add(backfill_queue_bytes(backfill)),
        TxOp::PopulateIndex { entries, .. } => backfill_queue_bytes(entries),
        TxOp::Put { record, .. } => {
            let key_len = record.key.as_ref().map_or(0, |k| k.as_bytes().len());
            let blob_len = record
                .blobs
                .iter()
                .map(|b| b.data.len())
                .fold(0_usize, usize::saturating_add);
            let idx_len = record
                .index_keys
                .iter()
                .flat_map(|e| e.keys.iter())
                .map(wire_index_key_bytes)
                .fold(0_usize, usize::saturating_add);
            key_len
                .saturating_add(record.value.len())
                .saturating_add(blob_len)
                .saturating_add(idx_len)
        }
        TxOp::CursorUpdate {
            value,
            blobs,
            index_keys,
            ..
        } => {
            let blob_len = blobs
                .iter()
                .map(|b| b.data.len())
                .fold(0_usize, usize::saturating_add);
            let idx_len = index_keys
                .iter()
                .flat_map(|e| e.keys.iter())
                .map(|k| k.as_bytes().len())
                .fold(0_usize, usize::saturating_add);
            value.len().saturating_add(blob_len).saturating_add(idx_len)
        }
        TxOp::Delete { range, .. }
        | TxOp::Get { range, .. }
        | TxOp::GetKey { range, .. }
        | TxOp::GetAll { range, .. }
        | TxOp::GetAllKeys { range, .. }
        | TxOp::Count { range, .. }
        | TxOp::OpenCursor { range, .. } => range.encoded_len().unwrap_or(usize::MAX),
        TxOp::CursorContinue {
            key, primary_key, ..
        } => key
            .as_ref()
            .map_or(0, |k| k.as_bytes().len())
            .saturating_add(primary_key.as_ref().map_or(0, |k| k.as_bytes().len())),
        TxOp::DeleteObjectStore { .. }
        | TxOp::DeleteIndex { .. }
        | TxOp::Clear { .. }
        | TxOp::ScanStoreRecords { .. }
        | TxOp::CursorAdvance { .. }
        | TxOp::CursorDelete { .. } => 0,
    }
}

fn wire_index_key_bytes(key: &IdbWireIndexKey) -> usize {
    match key {
        IdbWireIndexKey::Exact(encoded) => encoded.as_bytes().len(),
        IdbWireIndexKey::GeneratedPrimaryKey => 8,
        IdbWireIndexKey::Array(items) => items
            .iter()
            .map(wire_index_key_bytes)
            .fold(0_usize, usize::saturating_add),
    }
}

/// Runs what [`IndexedDbEngine::start_shrink`] starts on a thread of its
/// own, which copies for as long as the disk takes: the other databases go on
/// meanwhile.
fn start_shrink<R: Reply + Send + 'static>(
    engine: &mut IndexedDbEngine<R>,
    queue: &Arc<WorkQueue<R>>,
) {
    let Some(job) = engine.start_shrink(Instant::now()) else {
        return;
    };
    let told = Arc::clone(queue);
    let finished = move || {
        told.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .control
            .push_back(ControlCommand::FinishShrink);
        told.cvar.notify_one();
    };
    let failed = finished.clone();
    let spawned = thread::Builder::new()
        .name("indexed-db-shrink".to_owned())
        .spawn(move || {
            let _part = memory::part(Part::Storage);
            job.run();
            finished();
        });
    if let Err(err) = spawned {
        tracing::warn!(%err, "failed to spawn the thread that shrinks an IndexedDB database");
        failed();
    }
}

fn run_loop<R: Reply + Send + 'static>(
    mut engine: IndexedDbEngine<R>,
    queue: &Arc<WorkQueue<R>>,
    on_event: OnEvent<R>,
) {
    engine.set_result_yield_bytes(Some(IDB_ACK_BATCH_BYTES));
    let mut events = Vec::new();
    let mut synced_paused_gen = 0_u64;
    let mut prefer_engine_pump = false;
    while let Some(work) =
        queue.recv_next(&mut engine, &mut synced_paused_gen, &mut prefer_engine_pump)
    {
        events.clear();
        match work {
            NextWork::Control(ctrl) => match ctrl {
                ControlCommand::RegisterClient {
                    client,
                    renderer_id,
                } => engine.set_client_renderer(client, renderer_id),
                ControlCommand::AckVersionChange {
                    client,
                    connection_id,
                    request_id,
                } => engine.ack_version_change(client, connection_id, request_id, &mut events),
                ControlCommand::CloseConnection {
                    client,
                    connection_id,
                } => engine.close_connection(client, connection_id, &mut events),
                ControlCommand::AbortTransaction {
                    client,
                    transaction_id,
                    error,
                    canceled_begin,
                    canceled_ops,
                } => {
                    for reply in canceled_ops {
                        let req_id = RequestId(reply.id());
                        if req_id.0 != 0 {
                            on_event(
                                client,
                                IdbEvent::OpResult {
                                    transaction_id,
                                    request_id: req_id,
                                    result: Err(IdbError::Abort),
                                },
                                Some(reply),
                            );
                        } else {
                            reply.forget();
                        }
                    }
                    if let Some(tx_reply) = canceled_begin {
                        on_event(
                            client,
                            IdbEvent::TransactionAbort {
                                transaction_id,
                                error,
                            },
                            Some(tx_reply),
                        );
                    } else {
                        engine.abort_transaction(client, transaction_id, error, &mut events);
                    }
                }
                ControlCommand::ForgetClient { client } => {
                    engine.forget_client(client, &mut events);
                }
                ControlCommand::ReadBlobChunk {
                    instance_id,
                    blob_number,
                    expected_size,
                    offset,
                    max_len,
                    reply,
                } => {
                    let _ = reply.send(engine.read_blob_chunk(
                        instance_id,
                        blob_number,
                        expected_size,
                        offset,
                        max_len,
                    ));
                }
                ControlCommand::ReleaseBlob {
                    instance_id,
                    blob_number,
                } => engine.release_blob(instance_id, blob_number),
                ControlCommand::FinishShrink => engine.finish_shrink(&mut events),
            },
            NextWork::Renderer(cmd) => match cmd {
                RendererCommand::Databases {
                    client,
                    request,
                    storage_key,
                } => engine.databases(client, request, &storage_key, &mut events),
                RendererCommand::Open {
                    client,
                    request,
                    storage_key,
                    name,
                    version,
                } => {
                    engine.open_database(client, request, &storage_key, name, version, &mut events)
                }
                RendererCommand::DeleteDatabase {
                    client,
                    request,
                    storage_key,
                    name,
                } => engine.delete_database(client, request, &storage_key, name, &mut events),
                RendererCommand::BeginTransaction {
                    client,
                    connection_id,
                    transaction,
                    mode,
                    scope,
                } => engine.begin_transaction(
                    client,
                    connection_id,
                    transaction,
                    mode,
                    scope,
                    &mut events,
                ),
                RendererCommand::SubmitOp {
                    client,
                    transaction_id,
                    request,
                    op,
                } => engine.submit_op(client, transaction_id, request, op, &mut events),
                RendererCommand::CommitTransaction {
                    client,
                    transaction_id,
                } => engine.commit_transaction(client, transaction_id, &mut events),
                RendererCommand::CloseConnection {
                    client,
                    connection_id,
                } => engine.close_connection(client, connection_id, &mut events),
                RendererCommand::Usage { storage_key, done } => {
                    done(Some(engine.usage(&storage_key)));
                }
            },
            NextWork::StartShrink => start_shrink(&mut engine, queue),
            NextWork::PumpEngine => {
                let _ = engine.pump_deferred_work(&mut events);
            }
            NextWork::Barrier(barrier) => match barrier {
                BarrierKind::DeleteForStorageKey { storage_key, done } => {
                    engine.delete_for_storage_key(&storage_key, &mut events);
                    for targeted in events.drain(..) {
                        on_event(targeted.client, targeted.event, targeted.reply);
                    }
                    done();
                }
                BarrierKind::Flush(done) => drop(done),
                BarrierKind::Close => {
                    let callbacks = queue
                        .state
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .drain_remaining_delete_barriers();
                    for done in callbacks {
                        done();
                    }
                    break;
                }
            },
        }
        for targeted in events.drain(..) {
            on_event(targeted.client, targeted.event, targeted.reply);
        }
    }
}
