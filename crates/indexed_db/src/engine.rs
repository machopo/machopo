//! Deterministic IndexedDB coordinator owning per-database SQLite stores, the
//! optional on-disk [`Catalog`], FIFO `open` / `deleteDatabase` queues,
//! creation-ordered transaction scheduling with shared `readonly` snapshots,
//! client disconnect cleanup, and idle file-backed LRU eviction.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::time::Instant;

use protocol::blob::BlobError;
use protocol::indexed_db::{
    BoundedIdbDatabases, IdbDatabaseInfo, IdbString, IdbTransactionMode, MAX_DB_VERSION,
    MAX_IDB_NAME_UTF16_UNITS,
};
use site::StorageKey;

use crate::catalog::{
    Catalog, filename_for, remove_db_files, remove_journal_file, retired_filename_for,
    sweep_leftover_files,
};
use crate::pages::PageCounts;
use crate::shrink::{SHRINK_DELAY, Shrink, ShrinkJob, shrink};
use crate::store::{
    CursorState, DatabaseStore, OpenStoreError, SchemaLimits, StoreError, open_retired_readonly,
    read_sqlite_blob_chunk,
};
use crate::{
    ClientId, ConnectionId, CursorId, DbInstanceId, IdbError, IdbEvent, IndexedDbLimits,
    QuerySource, Reply, RequestId, TargetedEvent, TransactionId, TxOp, TxOpResult,
};

// High bit separates engine-allocated `versionchange` transaction ids from
// sequential client-allocated ids (`1, 2, 3, ...`).
const UPGRADE_TX_ID_BASE: u64 = 1_u64 << 63;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DbKey {
    storage_key: String,
    encoded_name: Vec<u8>,
}

struct ConnectionState {
    client: ClientId,
    close_pending: bool,
    tx_count: usize,
}

enum ConnRequestKind {
    Open { version: Option<u64> },
    Delete,
}

enum ConnRequestPhase {
    Queued,
    WaitingForClose {
        old_version: u64,
        new_version: Option<u64>,
        pending_acks: BTreeSet<ConnectionIdKey>,
        blocked_sent: bool,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct ConnectionIdKey(u64);

struct ConnRequest<R> {
    client: ClientId,
    reply: R,
    name: IdbString,
    kind: ConnRequestKind,
    phase: ConnRequestPhase,
}

impl<R: Reply> ConnRequest<R> {
    fn request_id(&self) -> RequestId {
        RequestId(self.reply.id())
    }
}

/// The `versionchange` transaction an `open` runs: the `open` is answered as
/// it ends.
struct ActiveUpgrade<R> {
    client: ClientId,
    /// The `open`'s.
    reply: R,
    connection_id: ConnectionId,
    transaction_id: TransactionId,
    old_version: u64,
}

struct QueuedOp<R> {
    reply: R,
    op: TxOp,
}

struct TxState<R> {
    client: ClientId,
    connection_id: ConnectionId,
    transaction_id: TransactionId,
    /// The transaction's own request, answered by its end; none for a
    /// `versionchange` one, whose end is part of its `open`'s.
    reply: Option<R>,
    mode: IdbTransactionMode,
    scope: BTreeSet<i64>,
    queued_ops: VecDeque<QueuedOp<R>>,
    cursors: HashMap<CursorId, CursorState>,
    /// Set to `Some(store_id)` after `ScanStoreRecords` returns records inside
    /// a `versionchange` transaction so queued operations and commit wait for
    /// the renderer's matching `PopulateIndex` reply.
    awaiting_backfill: Option<i64>,
    commit_requested: bool,
    abort_requested: Option<IdbError>,
}

/// A transaction's key: its client's own number, so two clients' numbers
/// never meet.
type TxKey = (ClientId, TransactionId);

enum ActiveTx<R> {
    None,
    ReadOnly(BTreeMap<TxKey, TxState<R>>),
    Write(Box<TxState<R>>),
}

impl<R: Reply> TxState<R> {
    fn key(&self) -> TxKey {
        (self.client, self.transaction_id)
    }

    /// Its client is gone: nothing it holds says anything.
    fn forget(self) {
        if let Some(reply) = self.reply {
            reply.forget();
        }
        for queued in self.queued_ops {
            queued.reply.forget();
        }
    }
}

impl<R: Reply> ActiveTx<R> {
    fn forget(self) {
        match self {
            Self::None => {}
            Self::ReadOnly(map) => map.into_values().for_each(TxState::forget),
            Self::Write(tx) => tx.forget(),
        }
    }
}

/// Aggregate memory cap across uncommitted blobs detached on transaction abort
/// so a loop of `put` + `get` + `abort` cannot grow browser RAM without bound.
const MAX_DETACHED_BLOB_BYTES: usize = 256 * 1024 * 1024;

#[derive(Default)]
struct InstanceBlobState {
    active: HashMap<i64, usize>,
    pending_gc: BTreeSet<i64>,
    high_water_blob_number: i64,
    /// Snapshots of uncommitted blob rows copied right before `ROLLBACK` when
    /// script already holds a live lease (W3C IndexedDB snapshot semantics).
    detached: HashMap<i64, Vec<u8>>,
}

fn read_detached_chunk(
    data: &[u8],
    expected_size: u64,
    offset: u64,
    max_len: usize,
) -> Result<Vec<u8>, BlobError> {
    if offset > expected_size {
        return Err(BlobError::OutOfRange);
    }
    let actual_size = u64::try_from(data.len()).map_err(|_| BlobError::NotReadable)?;
    if actual_size != expected_size {
        return Err(BlobError::NotReadable);
    }
    let remaining = expected_size.saturating_sub(offset);
    let max_u64 = u64::try_from(max_len).unwrap_or(u64::MAX);
    let to_read = usize::try_from(remaining.min(max_u64)).unwrap_or(max_len);
    if to_read == 0 {
        return Ok(Vec::new());
    }
    let start = usize::try_from(offset).map_err(|_| BlobError::OutOfRange)?;
    let end = start.checked_add(to_read).ok_or(BlobError::OutOfRange)?;
    let slice = data.get(start..end).ok_or(BlobError::NotReadable)?;
    Ok(slice.to_vec())
}

fn detach_active_uncommitted_blobs(
    blob_instances: &mut HashMap<DbInstanceId, BlobInstance>,
    instance_id: DbInstanceId,
    store: &mut DatabaseStore,
) {
    let cutoff = store.committed_next_blob_number();
    let candidates: Vec<i64> = match blob_instances.get(&instance_id) {
        Some(inst) => inst
            .state
            .active
            .iter()
            .filter_map(|(&num, &refs)| {
                (refs > 0 && num >= cutoff && !inst.state.detached.contains_key(&num))
                    .then_some(num)
            })
            .collect(),
        None => return,
    };
    if candidates.is_empty() {
        return;
    }
    let mut used = blob_instances
        .values()
        .flat_map(|inst| inst.state.detached.values())
        .fold(0_usize, |acc, buf| acc.saturating_add(buf.len()));
    let Some(inst) = blob_instances.get_mut(&instance_id) else {
        return;
    };
    for blob_number in candidates {
        let remaining = MAX_DETACHED_BLOB_BYTES.saturating_sub(used);
        if let Some(bytes) = store.read_blob_all(blob_number, remaining) {
            used = used.saturating_add(bytes.len());
            inst.state.detached.insert(blob_number, bytes);
        }
    }
}

enum RetiredStore {
    InMemory(Box<DatabaseStore>),
    File(sql::rusqlite::Connection),
}

enum InstanceLocation {
    Live {
        db_key: DbKey,
        name: IdbString,
        filename: String,
    },
    Retired {
        storage_key: String,
        filename: Option<String>,
        store: Option<RetiredStore>,
    },
}

struct BlobInstance {
    state: InstanceBlobState,
    location: InstanceLocation,
}

impl BlobInstance {
    /// Whether a page holds one of its blobs, or one let go of still has its
    /// row.
    fn is_held(&self) -> bool {
        !self.state.active.is_empty() || !self.state.pending_gc.is_empty()
    }
}

fn record_op_blobs(
    blob_instances: &mut HashMap<DbInstanceId, BlobInstance>,
    instance_id: DbInstanceId,
    db_info: (&DbKey, &IdbString, &str),
    next_blob_number: i64,
    deferred_gc: Vec<i64>,
    result: &TxOpResult,
) {
    let (db_key, name, filename) = db_info;
    let mut emitted_blobs = Vec::new();
    result.for_each_blob(|entry| {
        if let Some(num) = entry.blob_number {
            emitted_blobs.push(num);
        }
    });
    if deferred_gc.is_empty() && emitted_blobs.is_empty() && next_blob_number <= 1 {
        return;
    }
    let instance = blob_instances
        .entry(instance_id)
        .or_insert_with(|| BlobInstance {
            state: InstanceBlobState::default(),
            location: InstanceLocation::Live {
                db_key: db_key.clone(),
                name: name.clone(),
                filename: filename.to_owned(),
            },
        });
    instance.state.high_water_blob_number =
        instance.state.high_water_blob_number.max(next_blob_number);
    instance.state.pending_gc.extend(deferred_gc);
    for num in emitted_blobs {
        let count = instance.state.active.entry(num).or_insert(0);
        *count = count.saturating_add(1);
    }
}

struct DbSlot<R> {
    instance_id: DbInstanceId,
    name: IdbString,
    filename: String,
    store: Option<DatabaseStore>,
    open_connections: BTreeMap<u64, ConnectionState>,
    connection_queue: VecDeque<ConnRequest<R>>,
    active_upgrade: Option<ActiveUpgrade<R>>,
    active_tx: ActiveTx<R>,
    pending_txs: VecDeque<TxState<R>>,
    last_used: u64,
    /// When to shrink its file: idle since, and enough of it free.
    shrink_at: Option<Instant>,
    /// Its file being shrunk: no store till that ends.
    shrink: Option<Shrink>,
}

impl<R> DbSlot<R> {
    fn new(instance_id: DbInstanceId, name: IdbString, filename: String, last_used: u64) -> Self {
        Self {
            instance_id,
            name,
            filename,
            store: None,
            open_connections: BTreeMap::new(),
            connection_queue: VecDeque::new(),
            active_upgrade: None,
            active_tx: ActiveTx::None,
            pending_txs: VecDeque::new(),
            last_used,
            shrink_at: None,
            shrink: None,
        }
    }

    fn is_idle(&self) -> bool {
        self.open_connections.is_empty()
            && self.connection_queue.is_empty()
            && self.active_upgrade.is_none()
            && matches!(self.active_tx, ActiveTx::None)
            && self.pending_txs.is_empty()
            && self.shrink.is_none()
    }
}

/// Synchronous state machine behind [`crate::IndexedDbContext`]. Exposed
/// directly so pure Rust tests can drive interleavings deterministically.
/// Each request's [`Reply`] stays with the request until it is answered.
pub struct IndexedDbEngine<R = u64> {
    dir: Option<PathBuf>,
    limits: IndexedDbLimits,
    catalog: Option<Catalog>,
    dbs: HashMap<DbKey, DbSlot<R>>,
    conn_index: HashMap<ConnectionId, (ClientId, u64, DbKey)>,
    client_renderers: HashMap<ClientId, u64>,
    renderer_conn_counts: HashMap<u64, usize>,
    paused_renderers: HashSet<u64>,
    result_yield_bytes: Option<usize>,
    tx_index: HashMap<TxKey, DbKey>,
    next_conn_id: u64,
    next_upgrade_tx_id: u64,
    next_instance_id: u64,
    next_retired_gen: u64,
    blob_instances: HashMap<DbInstanceId, BlobInstance>,
    evicted_live_instances: HashMap<DbKey, DbInstanceId>,
    lru_tick: u64,
}

impl<R: Reply> IndexedDbEngine<R> {
    /// Creates an engine backed by SQLite files under `dir`, or dedicated
    /// in-memory databases when `dir` is `None`. Removes leftover retired
    /// `db-*.deleted-*.sqlite*` files left behind in `dir` at startup.
    #[must_use]
    pub fn new(dir: Option<PathBuf>, max_idle_dbs: usize) -> Self {
        Self::with_limits(
            dir,
            IndexedDbLimits {
                max_idle_dbs,
                ..IndexedDbLimits::default()
            },
        )
    }

    /// Creates an engine using custom [`IndexedDbLimits`].
    #[must_use]
    pub fn with_limits(dir: Option<PathBuf>, limits: IndexedDbLimits) -> Self {
        if let Some(dir) = dir.as_deref() {
            sweep_leftover_files(dir);
        }
        Self {
            dir,
            limits,
            catalog: None,
            dbs: HashMap::new(),
            conn_index: HashMap::new(),
            client_renderers: HashMap::new(),
            renderer_conn_counts: HashMap::new(),
            paused_renderers: HashSet::new(),
            result_yield_bytes: None,
            tx_index: HashMap::new(),
            next_conn_id: 1,
            next_upgrade_tx_id: UPGRADE_TX_ID_BASE.saturating_add(1),
            next_instance_id: 1,
            next_retired_gen: 1,
            blob_instances: HashMap::new(),
            evicted_live_instances: HashMap::new(),
            lru_tick: 0,
        }
    }

    /// Associates `client` with its owning `renderer_id` so per-renderer
    /// connection limits and result-window pauses account across all frames and
    /// workers hosted in the same renderer process. Unregistered clients
    /// default to renderer `0`.
    pub fn set_client_renderer(&mut self, client: ClientId, renderer_id: u64) {
        self.client_renderers.insert(client, renderer_id);
    }

    /// Pauses or resumes in-engine transaction op execution for `renderer_id`.
    /// Aborts and commits with no remaining queued ops still complete while
    /// paused so locks and resources release cleanly.
    pub fn set_renderer_paused(&mut self, renderer_id: u64, paused: bool) {
        if paused {
            self.paused_renderers.insert(renderer_id);
        } else {
            self.paused_renderers.remove(&renderer_id);
        }
    }

    pub(crate) fn sync_paused_renderers(&mut self, paused: &HashSet<u64>) {
        self.paused_renderers.clone_from(paused);
    }

    /// Configures a per-turn emitted-result byte threshold after which
    /// `pump_db` yields control back to the caller so outbound events can be
    /// delivered and flow-control pause state updated before reading further
    /// queued ops.
    pub fn set_result_yield_bytes(&mut self, bytes: Option<usize>) {
        self.result_yield_bytes = bytes;
    }

    /// Returns `true` when at least one database has deferred transaction work
    /// (from a prior yield or a newly unpaused renderer) that can make progress
    /// now.
    #[must_use]
    pub fn has_runnable_deferred_work(&self) -> bool {
        self.dbs.values().any(|slot| {
            slot_has_runnable_work(slot, &self.client_renderers, &self.paused_renderers)
        })
    }

    /// Advances one database that has runnable deferred transaction work,
    /// returning `true` if a database was pumped.
    pub fn pump_deferred_work(&mut self, out: &mut Vec<TargetedEvent<R>>) -> bool {
        let target = self.dbs.iter().find_map(|(key, slot)| {
            slot_has_runnable_work(slot, &self.client_renderers, &self.paused_renderers)
                .then(|| key.clone())
        });
        let Some(db_key) = target else {
            return false;
        };
        self.pump_db(&db_key, out);
        true
    }

    /// Returns the number of currently open IndexedDB connections owned by
    /// `renderer_id`.
    #[must_use]
    pub fn active_connection_count_for_renderer(&self, renderer_id: u64) -> usize {
        self.renderer_conn_counts
            .get(&renderer_id)
            .copied()
            .unwrap_or(0)
    }

    fn renderer_for_client(&self, client: ClientId) -> u64 {
        self.client_renderers.get(&client).copied().unwrap_or(0)
    }

    fn schema_limits(&self) -> SchemaLimits {
        SchemaLimits {
            max_object_stores: self.limits.max_object_stores,
            max_indexes_per_store: self.limits.max_indexes_per_store,
            max_metadata_wire_bytes: self.limits.max_metadata_wire_bytes,
            max_pages: self.limits.max_database_pages,
        }
    }

    fn insert_conn_index(&mut self, conn_id: ConnectionId, client: ClientId, db_key: DbKey) {
        let renderer_id = self.renderer_for_client(client);
        self.conn_index
            .insert(conn_id, (client, renderer_id, db_key));
        let count = self.renderer_conn_counts.entry(renderer_id).or_insert(0);
        *count = count.saturating_add(1);
    }

    fn remove_conn_index(&mut self, conn_id: ConnectionId) {
        remove_conn_index_entry(
            &mut self.conn_index,
            &mut self.renderer_conn_counts,
            conn_id,
        );
    }

    /// Returns the number of per-database SQLite instances currently held open.
    #[must_use]
    pub fn open_store_count(&self) -> usize {
        self.dbs
            .values()
            .filter(|slot| slot.store.is_some())
            .count()
    }

    /// Returns the total active blob lease reference count held across all live
    /// and retired database instances.
    #[must_use]
    pub fn active_blob_lease_count(&self) -> usize {
        self.blob_instances
            .values()
            .flat_map(|inst| inst.state.active.values().copied())
            .fold(0_usize, usize::saturating_add)
    }

    /// Returns the number of deleted databases retained solely to serve still
    /// active blob leases.
    #[must_use]
    pub fn retired_db_count(&self) -> usize {
        self.blob_instances
            .values()
            .filter(|inst| matches!(inst.location, InstanceLocation::Retired { .. }))
            .count()
    }

    /// Reads up to `max_len` bytes at `offset` from an active blob lease belonging
    /// to `instance_id`, lazily reopening evicted or retired disk-backed SQLite
    /// databases without creating empty placeholder files.
    pub fn read_blob_chunk(
        &mut self,
        instance_id: DbInstanceId,
        blob_number: i64,
        expected_size: u64,
        offset: u64,
        max_len: usize,
    ) -> Result<Vec<u8>, BlobError> {
        let is_live_ref = self
            .blob_instances
            .get(&instance_id)
            .is_some_and(|inst| inst.state.active.get(&blob_number).copied().unwrap_or(0) > 0);
        if !is_live_ref {
            return Err(BlobError::NotReadable);
        }
        if let Some(data) = self
            .blob_instances
            .get(&instance_id)
            .and_then(|inst| inst.state.detached.get(&blob_number))
        {
            return read_detached_chunk(data, expected_size, offset, max_len);
        }
        let live_coords = match self.blob_instances.get_mut(&instance_id) {
            Some(BlobInstance {
                location:
                    InstanceLocation::Retired {
                        filename, store, ..
                    },
                ..
            }) => {
                if store.is_none() {
                    let (Some(dir), Some(fname)) = (self.dir.as_deref(), filename.as_deref())
                    else {
                        return Err(BlobError::NotReadable);
                    };
                    let conn = open_retired_readonly(&dir.join(fname))?;
                    *store = Some(RetiredStore::File(conn));
                }
                return match store.as_mut() {
                    Some(RetiredStore::InMemory(db_store)) => {
                        db_store.read_blob_chunk(blob_number, expected_size, offset, max_len)
                    }
                    Some(RetiredStore::File(conn)) => {
                        read_sqlite_blob_chunk(conn, blob_number, expected_size, offset, max_len)
                    }
                    None => Err(BlobError::NotReadable),
                };
            }
            Some(BlobInstance {
                state,
                location:
                    InstanceLocation::Live {
                        db_key,
                        name,
                        filename,
                    },
            }) => (
                db_key.clone(),
                name.clone(),
                filename.clone(),
                state.high_water_blob_number,
            ),
            None => return Err(BlobError::NotReadable),
        };
        let (db_key, name, filename, high_water) = live_coords;
        if let Some(slot) = self.dbs.get_mut(&db_key)
            && slot.instance_id == instance_id
            && let Some(store) = slot.store.as_mut()
        {
            return store.read_blob_chunk(blob_number, expected_size, offset, max_len);
        }
        let Some(dir) = self.dir.clone() else {
            return Err(BlobError::NotReadable);
        };
        if !dir.join(&filename).is_file() {
            return Err(BlobError::NotReadable);
        }
        let mut store = DatabaseStore::open(
            Some(&dir),
            &filename,
            &db_key.storage_key,
            &name,
            self.schema_limits(),
        )
        .map_err(|_| BlobError::NotReadable)?;
        if store.committed_version() == 0 {
            // Backing file was replaced as `.corrupt` after eviction; drop the
            // retired instance entry so stale handles stay unreadable.
            drop(store);
            self.blob_instances.remove(&instance_id);
            self.evicted_live_instances.remove(&db_key);
            return Err(BlobError::NotReadable);
        }
        store.raise_next_blob_number(high_water);
        if let Some(inst) = self.blob_instances.get_mut(&instance_id) {
            inst.state.high_water_blob_number = inst
                .state
                .high_water_blob_number
                .max(store.next_blob_number());
        }
        let result = store.read_blob_chunk(blob_number, expected_size, offset, max_len);
        if self.limits.max_idle_dbs > 0 && self.limits.max_open_disk_dbs > 0 {
            if self.open_store_count() >= self.limits.max_open_disk_dbs {
                self.evict_idle_file_dbs_to(self.limits.max_open_disk_dbs.saturating_sub(1));
            }
            if self.open_store_count() < self.limits.max_open_disk_dbs {
                let tick = self.bump_tick();
                if let Some(slot) = self.dbs.get_mut(&db_key) {
                    if slot.instance_id == instance_id && slot.store.is_none() {
                        slot.store = Some(store);
                        slot.last_used = tick;
                    }
                } else {
                    self.evicted_live_instances.remove(&db_key);
                    let mut slot = DbSlot::new(instance_id, name, filename, tick);
                    slot.store = Some(store);
                    self.dbs.insert(db_key, slot);
                }
                self.evict_idle_file_dbs();
            }
        }
        result
    }

    /// Releases one active reference for `(instance_id, blob_number)`. When the
    /// final reference drops, deletes any unlinked row once no transaction is
    /// active on that database (or unlinks the retired database file once its
    /// last active blob lease ends).
    pub fn release_blob(&mut self, instance_id: DbInstanceId, blob_number: i64) {
        let Some(inst) = self.blob_instances.get_mut(&instance_id) else {
            return;
        };
        let Some(count) = inst.state.active.get_mut(&blob_number) else {
            return;
        };
        if *count > 1 {
            *count = count.saturating_sub(1);
            return;
        }
        inst.state.active.remove(&blob_number);
        inst.state.detached.remove(&blob_number);
        let all_released = inst.state.active.is_empty();
        let has_pending = !inst.state.pending_gc.is_empty();
        let high_water = inst.state.high_water_blob_number;
        match &mut inst.location {
            InstanceLocation::Retired {
                filename, store, ..
            } => {
                if all_released {
                    let fname = filename.take();
                    let opened = store.take();
                    // Close the SQLite handle strictly before removing the file on Windows.
                    drop(opened);
                    self.blob_instances.remove(&instance_id);
                    if let (Some(dir), Some(fname)) = (self.dir.as_deref(), fname.as_deref()) {
                        let _ = remove_db_files(dir, fname);
                    }
                }
            }
            InstanceLocation::Live {
                db_key,
                name,
                filename,
            } => {
                let db_key = db_key.clone();
                let name = name.clone();
                let filename = filename.clone();
                if self.dbs.contains_key(&db_key) {
                    let _ = self.try_flush_pending_gc(&db_key);
                    // What it held may have been all that kept its file from
                    // being shrunk.
                    self.finalize_if_idle(&db_key);
                    return;
                }
                if has_pending
                    && let Some(dir) = self.dir.as_deref()
                    && dir.join(&filename).is_file()
                    && let Ok(mut store) = DatabaseStore::open(
                        Some(dir),
                        &filename,
                        &db_key.storage_key,
                        &name,
                        self.schema_limits(),
                    )
                {
                    if store.committed_version() == 0 {
                        drop(store);
                        self.blob_instances.remove(&instance_id);
                        self.evicted_live_instances.remove(&db_key);
                        return;
                    }
                    store.raise_next_blob_number(high_water);
                    let ready = self.collect_ready_gc(instance_id);
                    if store.delete_unreferenced_blobs(&ready).is_ok()
                        && let Some(inst) = self.blob_instances.get_mut(&instance_id)
                    {
                        for num in ready {
                            inst.state.pending_gc.remove(&num);
                        }
                    }
                }
                if all_released
                    && self
                        .blob_instances
                        .get(&instance_id)
                        .is_none_or(|inst| inst.state.pending_gc.is_empty())
                {
                    self.blob_instances.remove(&instance_id);
                    self.evicted_live_instances.remove(&db_key);
                }
            }
        }
    }

    pub fn databases(
        &mut self,
        client: ClientId,
        request: R,
        storage_key: &StorageKey,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let request_id = RequestId(request.id());
        let Some(sk) = storage_key.serialize() else {
            answer(
                out,
                client,
                request,
                IdbEvent::DatabasesResult {
                    request_id,
                    result: Err(IdbError::Security),
                },
            );
            return;
        };
        let result = if let Some(dir) = &self.dir {
            if !dir.exists() {
                Ok(Vec::new())
            } else {
                match self.ensure_catalog() {
                    Ok(Some(catalog)) => catalog.list(&sk).map_err(IdbError::from),
                    Ok(None) => Ok(Vec::new()),
                    Err(err) => Err(err),
                }
            }
        } else {
            let mut list: Vec<IdbDatabaseInfo> = self
                .dbs
                .iter()
                .filter_map(|(key, slot)| {
                    if key.storage_key != sk {
                        return None;
                    }
                    let version = slot.store.as_ref()?.committed_version();
                    (version > 0).then(|| IdbDatabaseInfo {
                        name: slot.name.clone(),
                        version,
                    })
                })
                .collect();
            list.sort_by(|a, b| a.name.cmp(&b.name));
            Ok(list)
        };
        let result = result.and_then(|list| {
            self.check_databases_wire_limit(&list)?;
            Ok(list)
        });
        answer(
            out,
            client,
            request,
            IdbEvent::DatabasesResult { request_id, result },
        );
    }

    /// The bytes `storage_key`'s databases take (Chromium's
    /// `DatabaseConnection::GetSize`): the pages in use, so that what a page
    /// deletes is off it at once. The ones not open aren't opened for it.
    pub fn usage(&mut self, storage_key: &StorageKey) -> u64 {
        let Some(sk) = storage_key.serialize() else {
            return 0;
        };
        let mut bytes = 0_u64;
        let mut open = HashSet::new();
        for (db_key, slot) in &mut self.dbs {
            if db_key.storage_key == sk
                && let Some(store) = slot.store.as_mut()
            {
                bytes = bytes.saturating_add(store.page_counts().map_or(0, PageCounts::used_bytes));
                open.insert(slot.filename.clone());
            }
        }
        let Some(dir) = self.dir.clone().filter(|dir| dir.exists()) else {
            return bytes;
        };
        let filenames = match self.ensure_catalog() {
            Ok(Some(catalog)) => catalog.filenames(&sk).unwrap_or_else(|err| {
                tracing::warn!(?err, "failed to list a site's IndexedDB files");
                Vec::new()
            }),
            Ok(None) | Err(_) => Vec::new(),
        };
        for filename in filenames {
            if open.contains(&filename) {
                continue;
            }
            match PageCounts::of_closed(&dir.join(&filename)) {
                Ok(counts) => {
                    bytes = bytes.saturating_add(counts.map_or(0, PageCounts::used_bytes));
                }
                Err(err) => {
                    tracing::debug!(%filename, %err, "an IndexedDB file whose size can't be read");
                }
            }
        }
        bytes
    }

    /// When [`Self::start_shrink`] next has something to do; `None` while a
    /// database is being shrunk, and while none is to be.
    #[must_use]
    pub fn next_shrink_at(&self) -> Option<Instant> {
        if self.dbs.values().any(|slot| slot.shrink.is_some()) {
            return None;
        }
        self.dbs.values().filter_map(|slot| slot.shrink_at).min()
    }

    /// Starts writing anew the file of a database closed for a while, if a
    /// third of it is free, and none is being written already: the job is to
    /// be run on another thread, and [`Self::finish_shrink`] called after.
    /// Until then its database waits, and the others don't. A job must be run
    /// or dropped before the engine is, which waits for it.
    pub fn start_shrink(&mut self, now: Instant) -> Option<ShrinkJob> {
        if self.next_shrink_at()? > now {
            return None;
        }
        let dir = self.dir.as_deref()?;
        let slot = self
            .dbs
            .values_mut()
            .filter(|slot| slot.shrink_at.is_some())
            .min_by_key(|slot| slot.shrink_at)?;
        slot.shrink_at = None;
        // Closed first: a connection locks its file.
        let used = slot.store.take()?.page_counts()?.used_bytes();
        let (shrink, job) = shrink(dir, &slot.filename, used);
        slot.shrink = Some(shrink);
        Some(job)
    }

    /// Puts what a job of [`Self::start_shrink`] wrote in its database's
    /// place, if it wrote it, and does what waited for that database.
    pub fn finish_shrink(&mut self, out: &mut Vec<TargetedEvent<R>>) {
        let ended = self.dbs.iter_mut().find_map(|(db_key, slot)| {
            let copied = slot.shrink.as_ref()?.ended()?;
            Some((db_key.clone(), slot.shrink.take()?, copied))
        });
        let Some((db_key, shrink, copied)) = ended else {
            return;
        };
        if copied && let Err(err) = shrink.replace() {
            tracing::warn!(%err, "failed to replace an IndexedDB file with its shrunk copy");
        }
        drop(shrink);
        self.pump_db(&db_key, out);
    }

    pub fn open_database(
        &mut self,
        client: ClientId,
        request: R,
        storage_key: &StorageKey,
        name: IdbString,
        version: Option<u64>,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let request_id = RequestId(request.id());
        if name.0.len() > MAX_IDB_NAME_UTF16_UNITS {
            answer(
                out,
                client,
                request,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::PayloadTooLarge,
                },
            );
            return;
        }
        let Some(sk) = storage_key.serialize() else {
            answer(
                out,
                client,
                request,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::Security,
                },
            );
            return;
        };
        if let Some(requested) = version
            && (requested == 0 || requested > MAX_DB_VERSION)
        {
            answer(
                out,
                client,
                request,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::Data,
                },
            );
            return;
        }
        let db_key = make_db_key(sk, &name);
        let tick = self.bump_tick();
        let slot = self.ensure_slot(&db_key, &name, tick);
        slot.connection_queue.push_back(ConnRequest {
            client,
            reply: request,
            name,
            kind: ConnRequestKind::Open { version },
            phase: ConnRequestPhase::Queued,
        });
        self.pump_db(&db_key, out);
    }

    pub fn delete_database(
        &mut self,
        client: ClientId,
        request: R,
        storage_key: &StorageKey,
        name: IdbString,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let request_id = RequestId(request.id());
        if name.0.len() > MAX_IDB_NAME_UTF16_UNITS {
            answer(
                out,
                client,
                request,
                IdbEvent::DeleteError {
                    request_id,
                    error: IdbError::PayloadTooLarge,
                },
            );
            return;
        }
        let Some(sk) = storage_key.serialize() else {
            answer(
                out,
                client,
                request,
                IdbEvent::DeleteError {
                    request_id,
                    error: IdbError::Security,
                },
            );
            return;
        };
        let db_key = make_db_key(sk, &name);
        if !self.dbs.contains_key(&db_key) {
            let Some(dir) = self.dir.clone() else {
                answer(
                    out,
                    client,
                    request,
                    IdbEvent::DeleteSuccess {
                        request_id,
                        old_version: 0,
                    },
                );
                return;
            };
            let filename = filename_for(&db_key.storage_key, &db_key.encoded_name);
            if !dir.join(&filename).exists() {
                if dir.exists()
                    && let Ok(Some(catalog)) = self.ensure_catalog()
                {
                    let _ = catalog.remove(&db_key.storage_key, &db_key.encoded_name);
                }
                answer(
                    out,
                    client,
                    request,
                    IdbEvent::DeleteSuccess {
                        request_id,
                        old_version: 0,
                    },
                );
                return;
            }
        }
        let tick = self.bump_tick();
        let slot = self.ensure_slot(&db_key, &name, tick);
        slot.connection_queue.push_back(ConnRequest {
            client,
            reply: request,
            name,
            kind: ConnRequestKind::Delete,
            phase: ConnRequestPhase::Queued,
        });
        self.pump_db(&db_key, out);
    }

    pub fn ack_version_change(
        &mut self,
        client: ClientId,
        connection_id: ConnectionId,
        request_id: RequestId,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let Some((owner, _, db_key)) = self.conn_index.get(&connection_id).cloned() else {
            return;
        };
        if owner != client {
            return;
        }
        if let Some(slot) = self.dbs.get_mut(&db_key)
            && let Some(front) = slot.connection_queue.front_mut()
            && front.request_id() == request_id
            && let ConnRequestPhase::WaitingForClose { pending_acks, .. } = &mut front.phase
        {
            pending_acks.remove(&ConnectionIdKey(connection_id.0));
        }
        self.pump_db(&db_key, out);
    }

    pub fn close_connection(
        &mut self,
        client: ClientId,
        connection_id: ConnectionId,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let Some((owner, _, db_key)) = self.conn_index.get(&connection_id).cloned() else {
            return;
        };
        if owner != client {
            return;
        }
        if let Some(slot) = self.dbs.get_mut(&db_key) {
            if let Some(conn) = slot.open_connections.get_mut(&connection_id.0) {
                conn.close_pending = true;
            }
            if let Some(front) = slot.connection_queue.front_mut()
                && let ConnRequestPhase::WaitingForClose { pending_acks, .. } = &mut front.phase
            {
                pending_acks.remove(&ConnectionIdKey(connection_id.0));
            }
        }
        self.pump_db(&db_key, out);
    }

    pub fn begin_transaction(
        &mut self,
        client: ClientId,
        connection_id: ConnectionId,
        transaction: R,
        mode: IdbTransactionMode,
        scope: Vec<i64>,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let transaction_id = TransactionId(transaction.id());
        if self.tx_index.contains_key(&(client, transaction_id)) {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidState,
                },
            );
            return;
        }
        let Some((owner, _, db_key)) = self.conn_index.get(&connection_id).cloned() else {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidState,
                },
            );
            return;
        };
        if owner != client {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidState,
                },
            );
            return;
        }
        if matches!(mode, IdbTransactionMode::VersionChange) {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidAccess,
                },
            );
            return;
        }
        if scope.is_empty() {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidAccess,
                },
            );
            return;
        }
        let Some(slot) = self.dbs.get_mut(&db_key) else {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidState,
                },
            );
            return;
        };
        let upgrade_on_same_conn = slot
            .active_upgrade
            .as_ref()
            .is_some_and(|upgrade| upgrade.connection_id == connection_id);
        let conn_closing = slot
            .open_connections
            .get(&connection_id.0)
            .is_none_or(|conn| conn.close_pending);
        if upgrade_on_same_conn || conn_closing {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidState,
                },
            );
            return;
        }
        let Some(store) = slot.store.as_ref() else {
            answer(
                out,
                client,
                transaction,
                IdbEvent::TransactionAbort {
                    transaction_id,
                    error: IdbError::InvalidState,
                },
            );
            return;
        };
        let mut scope_set = BTreeSet::new();
        for store_id in scope {
            if !store.has_store(store_id) {
                answer(
                    out,
                    client,
                    transaction,
                    IdbEvent::TransactionAbort {
                        transaction_id,
                        error: IdbError::NotFound,
                    },
                );
                return;
            }
            scope_set.insert(store_id);
        }
        if let Some(conn) = slot.open_connections.get_mut(&connection_id.0) {
            conn.tx_count = conn.tx_count.saturating_add(1);
        }
        slot.pending_txs.push_back(TxState {
            client,
            connection_id,
            transaction_id,
            reply: Some(transaction),
            mode,
            scope: scope_set,
            queued_ops: VecDeque::new(),
            cursors: HashMap::new(),
            awaiting_backfill: None,
            commit_requested: false,
            abort_requested: None,
        });
        self.tx_index
            .insert((client, transaction_id), db_key.clone());
        self.pump_db(&db_key, out);
    }

    pub fn submit_op(
        &mut self,
        client: ClientId,
        transaction_id: TransactionId,
        request: R,
        op: TxOp,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let request_id = RequestId(request.id());
        let Some(db_key) = self.tx_index.get(&(client, transaction_id)).cloned() else {
            answer(
                out,
                client,
                request,
                IdbEvent::OpResult {
                    transaction_id,
                    request_id,
                    result: Err(IdbError::TransactionInactive),
                },
            );
            return;
        };
        if !self.dbs.contains_key(&db_key) {
            answer(
                out,
                client,
                request,
                IdbEvent::OpResult {
                    transaction_id,
                    request_id,
                    result: Err(IdbError::TransactionInactive),
                },
            );
            return;
        }
        enum BackfillReply {
            NotApplicable(TxOp),
            Populated,
            Abort(IdbError),
            Corrupt(String),
        }

        let backfill_reply = if let Some(slot) = self.dbs.get_mut(&db_key)
            && let DbSlot {
                instance_id,
                store: Some(store),
                active_tx: ActiveTx::Write(tx),
                ..
            } = slot
            && tx.key() == (client, transaction_id)
            && tx.abort_requested.is_none()
            && let TxOp::PopulateIndex { store_id, .. } = &op
            && tx.awaiting_backfill == Some(*store_id)
        {
            tx.awaiting_backfill = None;
            let mut deferred = Vec::new();
            let active_map = self
                .blob_instances
                .get(instance_id)
                .map(|inst| &inst.state.active);
            let is_active = |num: i64| active_map.is_some_and(|map| map.contains_key(&num));
            match store.execute_op(*instance_id, op, &mut tx.cursors, &is_active, &mut deferred) {
                Ok(_) => BackfillReply::Populated,
                Err(StoreError::Idb(err)) => BackfillReply::Abort(err),
                Err(StoreError::Corrupt(msg)) => BackfillReply::Corrupt(msg),
            }
        } else {
            BackfillReply::NotApplicable(op)
        };

        match backfill_reply {
            // A backfill numbered 0 is the renderer's own step, which it
            // doesn't wait on; one that fails ends the `versionchange`
            // transaction, which answers it.
            BackfillReply::Populated => {
                if request_id.0 != 0 {
                    answer(
                        out,
                        client,
                        request,
                        IdbEvent::OpResult {
                            transaction_id,
                            request_id,
                            result: Ok(crate::TxOpResult::Unit),
                        },
                    );
                } else {
                    request.forget();
                }
                self.pump_db(&db_key, out);
                return;
            }
            BackfillReply::Abort(err) => {
                request.forget();
                self.finish_write_abort(&db_key, err, out);
                self.pump_db(&db_key, out);
                return;
            }
            BackfillReply::Corrupt(msg) => {
                request.forget();
                self.handle_runtime_corruption(&db_key, msg, out);
                self.pump_db(&db_key, out);
                return;
            }
            BackfillReply::NotApplicable(op) => {
                if let Some(slot) = self.dbs.get_mut(&db_key)
                    && let Some(tx) = find_tx_mut(slot, (client, transaction_id))
                {
                    if tx.commit_requested || tx.abort_requested.is_some() {
                        answer(
                            out,
                            client,
                            request,
                            IdbEvent::OpResult {
                                transaction_id,
                                request_id,
                                result: Err(IdbError::TransactionInactive),
                            },
                        );
                        return;
                    }
                    tx.queued_ops.push_back(QueuedOp { reply: request, op });
                }
            }
        }
        self.pump_db(&db_key, out);
    }

    pub fn commit_transaction(
        &mut self,
        client: ClientId,
        transaction_id: TransactionId,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let Some(db_key) = self.tx_index.get(&(client, transaction_id)).cloned() else {
            return;
        };
        if let Some(slot) = self.dbs.get_mut(&db_key)
            && let Some(tx) = find_tx_mut(slot, (client, transaction_id))
            && tx.abort_requested.is_none()
        {
            tx.commit_requested = true;
        }
        self.pump_db(&db_key, out);
    }

    pub fn abort_transaction(
        &mut self,
        client: ClientId,
        transaction_id: TransactionId,
        error: IdbError,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let Some(db_key) = self.tx_index.get(&(client, transaction_id)).cloned() else {
            return;
        };
        if let Some(slot) = self.dbs.get_mut(&db_key)
            && let Some(tx) = find_tx_mut(slot, (client, transaction_id))
            && tx.abort_requested.is_none()
        {
            tx.abort_requested = Some(error);
        }
        self.pump_db(&db_key, out);
    }

    /// Drops all connections, pending open/delete requests, and active/queued
    /// transactions belonging to `client`, suppressing outbound events aimed at
    /// that disconnected client while advancing waiters from other clients.
    /// Force-deletes every IndexedDB database, open connection, pending
    /// request, active/queued transaction, retired blob store, catalog row,
    /// and SQLite file belonging to `storage_key` (invoked on
    /// `Clear-Site-Data: "storage"` / `"*"`).
    ///
    /// Live and retired blob leases for `storage_key` are revoked immediately
    /// so subsequent `read_blob_chunk` calls return `BlobError::NotReadable`
    /// and all SQLite handles are closed before unlinking database files.
    pub fn delete_for_storage_key(
        &mut self,
        storage_key: &StorageKey,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let Some(sk) = storage_key.serialize() else {
            return;
        };
        let err = IdbError::Abort;
        let mut filenames = BTreeSet::new();

        // 1. Force-close and remove every loaded database slot for `sk`.
        let matching_keys: Vec<DbKey> = self
            .dbs
            .keys()
            .filter(|db_key| db_key.storage_key == sk)
            .cloned()
            .collect();
        for db_key in matching_keys {
            let Some(mut slot) = self.dbs.remove(&db_key) else {
                continue;
            };
            filenames.insert(slot.filename.clone());
            self.blob_instances.remove(&slot.instance_id);
            match std::mem::replace(&mut slot.active_tx, ActiveTx::None) {
                ActiveTx::None => {}
                ActiveTx::ReadOnly(map) => {
                    if let Some(store) = slot.store.as_mut() {
                        let _ = store.end_read();
                    }
                    for (key, mut tx) in map {
                        abort_razed(&mut tx, &err, out);
                        self.tx_index.remove(&key);
                    }
                }
                ActiveTx::Write(mut tx) => {
                    if let Some(store) = slot.store.as_mut() {
                        let _ = store.rollback_write();
                    }
                    abort_razed(&mut tx, &err, out);
                    self.tx_index.remove(&tx.key());
                }
            }
            while let Some(mut tx) = slot.pending_txs.pop_front() {
                abort_razed(&mut tx, &err, out);
                self.tx_index.remove(&tx.key());
            }
            if let Some(upgrade) = slot.active_upgrade.take() {
                let request_id = RequestId(upgrade.reply.id());
                answer(
                    out,
                    upgrade.client,
                    upgrade.reply,
                    IdbEvent::OpenError {
                        request_id,
                        error: err.clone(),
                    },
                );
            }
            for (conn_id_raw, conn) in slot.open_connections {
                let connection_id = ConnectionId(conn_id_raw);
                self.remove_conn_index(connection_id);
                emit(
                    out,
                    conn.client,
                    IdbEvent::ConnectionClosed { connection_id },
                );
            }
            while let Some(req) = slot.connection_queue.pop_front() {
                let request_id = req.request_id();
                let event = match req.kind {
                    ConnRequestKind::Open { .. } => IdbEvent::OpenError {
                        request_id,
                        error: err.clone(),
                    },
                    ConnRequestKind::Delete => IdbEvent::DeleteError {
                        request_id,
                        error: err.clone(),
                    },
                };
                answer(out, req.client, req.reply, event);
            }
            // Drop the SQLite handle strictly before unlinking the file, one
            // shrinking it included.
            drop(slot.store.take());
            drop(slot.shrink.take());
        }

        // 2. Evicted-but-live blob instances whose database slot was LRU-evicted.
        let evicted_keys: Vec<DbKey> = self
            .evicted_live_instances
            .keys()
            .filter(|db_key| db_key.storage_key == sk)
            .cloned()
            .collect();
        for db_key in evicted_keys {
            filenames.insert(filename_for(&db_key.storage_key, &db_key.encoded_name));
            if let Some(evicted_id) = self.evicted_live_instances.remove(&db_key) {
                self.blob_instances.remove(&evicted_id);
            }
        }

        // 3. Revoke all remaining live and retired blob instances for `sk`,
        // dropping any open read-only SQLite handles before unlinking files.
        let doomed_instances: Vec<DbInstanceId> = self
            .blob_instances
            .iter()
            .filter_map(|(&id, inst)| match &inst.location {
                InstanceLocation::Live { db_key, .. } if db_key.storage_key == sk => Some(id),
                InstanceLocation::Retired { storage_key, .. } if storage_key == &sk => Some(id),
                _ => None,
            })
            .collect();
        for id in doomed_instances {
            if let Some(inst) = self.blob_instances.remove(&id) {
                match inst.location {
                    InstanceLocation::Live { filename, .. } => {
                        filenames.insert(filename);
                    }
                    InstanceLocation::Retired {
                        filename, store, ..
                    } => {
                        drop(store);
                        if let Some(retired_name) = filename {
                            filenames.insert(retired_name);
                        }
                    }
                }
            }
        }

        // 4. Remove catalog entries (only if the IndexedDB dir/catalog already
        // exists, avoiding creating an empty directory for unused origins) and
        // delete every backing and retired `.deleted-*.sqlite` file on disk.
        if let Some(dir) = self.dir.clone() {
            if (self.catalog.is_some() || dir.exists())
                && let Ok(Some(catalog)) = self.ensure_catalog()
                && let Ok(catalog_files) = catalog.remove_for_storage_key(&sk)
            {
                filenames.extend(catalog_files);
            }
            for filename in filenames {
                if let Err(err) = remove_db_files(&dir, &filename) {
                    tracing::warn!(
                        dir = %dir.display(),
                        %filename,
                        %err,
                        "failed to remove IndexedDB file during Clear-Site-Data"
                    );
                }
            }
        }
    }

    pub fn forget_client(&mut self, client: ClientId, out: &mut Vec<TargetedEvent<R>>) {
        let mut affected = Vec::new();
        for (db_key, slot) in &self.dbs {
            let touches = slot.open_connections.values().any(|c| c.client == client)
                || slot.connection_queue.iter().any(|r| r.client == client)
                || slot
                    .active_upgrade
                    .as_ref()
                    .is_some_and(|u| u.client == client);
            if touches {
                affected.push(db_key.clone());
            }
        }
        // The client waits on none of its requests any more: each is
        // forgotten, not failed.
        let mut scratch = Vec::new();
        for db_key in affected {
            let mut drop_new_db_file = false;
            if let Some(slot) = self.dbs.get_mut(&db_key) {
                let (gone, kept) = std::mem::take(&mut slot.connection_queue)
                    .into_iter()
                    .partition::<VecDeque<_>, _>(|req| req.client == client);
                slot.connection_queue = kept;
                gone.into_iter().for_each(|req| req.reply.forget());
                if let Some(upgrade) = slot.active_upgrade.take_if(|u| u.client == client) {
                    if upgrade.old_version == 0 {
                        drop_new_db_file = true;
                    }
                    let tx_id = upgrade.transaction_id;
                    let conn_id = upgrade.connection_id;
                    if let Some(store) = slot.store.as_mut() {
                        detach_active_uncommitted_blobs(
                            &mut self.blob_instances,
                            slot.instance_id,
                            store,
                        );
                        let _ = store.rollback_write();
                    }
                    std::mem::replace(&mut slot.active_tx, ActiveTx::None).forget();
                    upgrade.reply.forget();
                    slot.open_connections.remove(&conn_id.0);
                    self.tx_index.remove(&(client, tx_id));
                    remove_conn_index_entry(
                        &mut self.conn_index,
                        &mut self.renderer_conn_counts,
                        conn_id,
                    );
                }

                // Abort client's active non-upgrade transactions.
                match &mut slot.active_tx {
                    ActiveTx::None => {}
                    ActiveTx::ReadOnly(map) => {
                        let doomed: Vec<TxKey> = map
                            .keys()
                            .filter(|(owner, _)| *owner == client)
                            .copied()
                            .collect();
                        for key in doomed {
                            if let Some(tx) = map.remove(&key) {
                                self.tx_index.remove(&key);
                                tx.forget();
                            }
                        }
                        if map.is_empty() {
                            if let Some(store) = slot.store.as_mut() {
                                let _ = store.end_read();
                            }
                            slot.active_tx = ActiveTx::None;
                        }
                    }
                    ActiveTx::Write(tx) if tx.client == client => {
                        let key = tx.key();
                        if let Some(store) = slot.store.as_mut() {
                            detach_active_uncommitted_blobs(
                                &mut self.blob_instances,
                                slot.instance_id,
                                store,
                            );
                            let _ = store.rollback_write();
                        }
                        std::mem::replace(&mut slot.active_tx, ActiveTx::None).forget();
                        self.tx_index.remove(&key);
                    }
                    ActiveTx::Write(_) => {}
                }

                // Drop client's queued transactions.
                let (gone, kept) = std::mem::take(&mut slot.pending_txs)
                    .into_iter()
                    .partition::<VecDeque<_>, _>(|tx| tx.client == client);
                slot.pending_txs = kept;
                for tx in gone {
                    self.tx_index.remove(&tx.key());
                    tx.forget();
                }

                // Remove client's open connections and clear any pending acks.
                let doomed_conns: Vec<u64> = slot
                    .open_connections
                    .iter()
                    .filter(|(_, conn)| conn.client == client)
                    .map(|(&id, _)| id)
                    .collect();
                for conn_id_raw in doomed_conns {
                    slot.open_connections.remove(&conn_id_raw);
                    remove_conn_index_entry(
                        &mut self.conn_index,
                        &mut self.renderer_conn_counts,
                        ConnectionId(conn_id_raw),
                    );
                    if let Some(front) = slot.connection_queue.front_mut()
                        && let ConnRequestPhase::WaitingForClose { pending_acks, .. } =
                            &mut front.phase
                    {
                        pending_acks.remove(&ConnectionIdKey(conn_id_raw));
                    }
                }
            }
            scratch.clear();
            if drop_new_db_file {
                let _ = self.destroy_db_backing(&db_key);
            } else if let Err(msg) = self.try_flush_pending_gc(&db_key) {
                self.handle_runtime_corruption(&db_key, msg, &mut scratch);
            }
            self.pump_db(&db_key, &mut scratch);
            for event in scratch.drain(..) {
                if event.client != client {
                    out.push(event);
                } else if let Some(reply) = event.reply {
                    reply.forget();
                }
            }
        }
        self.client_renderers.remove(&client);
    }

    fn pump_db(&mut self, db_key: &DbKey, out: &mut Vec<TargetedEvent<R>>) {
        loop {
            let mut progressed = false;
            let mut yielded = false;

            if self.advance_transactions(db_key, out, &mut yielded) {
                progressed = true;
            }
            if yielded {
                break;
            }
            if self.reap_closing_connections(db_key) {
                progressed = true;
            }
            if self.advance_connection_queue(db_key, out) {
                progressed = true;
            }

            if !progressed {
                break;
            }
        }
        self.finalize_if_idle(db_key);
    }

    fn advance_transactions(
        &mut self,
        db_key: &DbKey,
        out: &mut Vec<TargetedEvent<R>>,
        yielded: &mut bool,
    ) -> bool {
        let mut progressed = false;

        // Abort queued transactions before starting them so they never hold a
        // SQLite transaction unnecessarily.
        if let Some(slot) = self.dbs.get_mut(db_key) {
            let mut retained = VecDeque::with_capacity(slot.pending_txs.len());
            while let Some(mut tx) = slot.pending_txs.pop_front() {
                if let Some(err) = tx.abort_requested.take() {
                    fail_queued_ops(&mut tx, IdbError::Abort, out);
                    let event = IdbEvent::TransactionAbort {
                        transaction_id: tx.transaction_id,
                        error: err,
                    };
                    end_tx(&mut tx, out, event);
                    if let Some(conn) = slot.open_connections.get_mut(&tx.connection_id.0) {
                        conn.tx_count = conn.tx_count.saturating_sub(1);
                    }
                    self.tx_index.remove(&tx.key());
                    progressed = true;
                } else {
                    retained.push_back(tx);
                }
            }
            slot.pending_txs = retained;
        }

        // Start waiting transactions in FIFO creation order, grouping contiguous
        // `readonly` transactions behind one shared SQLite read snapshot.
        // Skip starting a transaction whose renderer is currently paused on
        // queued reads so it does not acquire a SQLite lock while stalled.
        loop {
            let next_mode = self
                .dbs
                .get(db_key)
                .and_then(|slot| {
                    let front = slot.pending_txs.front()?;
                    let can_start = match (&slot.active_tx, front.mode) {
                        (ActiveTx::None, IdbTransactionMode::ReadWrite) => !tx_blocked_by_pause(
                            front,
                            &self.client_renderers,
                            &self.paused_renderers,
                        ),
                        (ActiveTx::None, IdbTransactionMode::ReadOnly) => slot
                            .pending_txs
                            .iter()
                            .take_while(|tx| tx.mode == IdbTransactionMode::ReadOnly)
                            .any(|tx| {
                                !tx_blocked_by_pause(
                                    tx,
                                    &self.client_renderers,
                                    &self.paused_renderers,
                                )
                            }),
                        (ActiveTx::ReadOnly(_), IdbTransactionMode::ReadOnly) => true,
                        _ => false,
                    };
                    can_start.then_some((front.mode, &slot.active_tx))
                })
                .map(|(mode, active)| {
                    (
                        mode,
                        match active {
                            ActiveTx::None => 0_u8,
                            ActiveTx::ReadOnly(_) => 1_u8,
                            ActiveTx::Write(_) => 2_u8,
                        },
                    )
                });
            match next_mode {
                Some((IdbTransactionMode::ReadOnly, 0)) => {
                    let begin_res = self
                        .dbs
                        .get_mut(db_key)
                        .and_then(|slot| slot.store.as_mut())
                        .map(DatabaseStore::begin_read);
                    match begin_res {
                        Some(Ok(())) => {
                            if let Some(slot) = self.dbs.get_mut(db_key)
                                && let Some(tx) = slot.pending_txs.pop_front()
                            {
                                let mut map = BTreeMap::new();
                                map.insert(tx.key(), tx);
                                slot.active_tx = ActiveTx::ReadOnly(map);
                                progressed = true;
                            }
                        }
                        Some(Err(err)) => {
                            self.handle_tx_begin_error(db_key, err, out);
                            return true;
                        }
                        None => break,
                    }
                }
                Some((IdbTransactionMode::ReadOnly, 1)) => {
                    if let Some(slot) = self.dbs.get_mut(db_key)
                        && let Some(tx) = slot.pending_txs.pop_front()
                        && let ActiveTx::ReadOnly(map) = &mut slot.active_tx
                    {
                        map.insert(tx.key(), tx);
                        progressed = true;
                    }
                }
                Some((IdbTransactionMode::ReadWrite, 0)) => {
                    let begin_res = self
                        .dbs
                        .get_mut(db_key)
                        .and_then(|slot| slot.store.as_mut())
                        .map(DatabaseStore::begin_write);
                    match begin_res {
                        Some(Ok(())) => {
                            if let Some(slot) = self.dbs.get_mut(db_key)
                                && let Some(tx) = slot.pending_txs.pop_front()
                            {
                                slot.active_tx = ActiveTx::Write(Box::new(tx));
                                progressed = true;
                            }
                        }
                        Some(Err(err)) => {
                            self.handle_tx_begin_error(db_key, err, out);
                            return true;
                        }
                        None => break,
                    }
                }
                _ => break,
            }
        }

        // Execute queued operations and finish any active `readonly` or `write`
        // transactions whose commit or abort was requested.
        let active_kind = self.dbs.get(db_key).map(|slot| match slot.active_tx {
            ActiveTx::None => 0_u8,
            ActiveTx::ReadOnly(_) => 1_u8,
            ActiveTx::Write(_) => 2_u8,
        });
        match active_kind {
            Some(1) if self.drive_active_readonly(db_key, out, yielded) => {
                progressed = true;
            }
            Some(2) if self.drive_active_write(db_key, out, yielded) => {
                progressed = true;
            }
            _ => {}
        }

        progressed
    }

    fn drive_active_readonly(
        &mut self,
        db_key: &DbKey,
        out: &mut Vec<TargetedEvent<R>>,
        yielded: &mut bool,
    ) -> bool {
        let mut progressed = false;
        let mut corrupt_msg: Option<String> = None;
        let mut finished: Vec<(ConnectionId, TxKey)> = Vec::new();
        let mut end_snapshot = false;
        let mut emitted_bytes = 0_usize;

        if let Some(slot) = self.dbs.get_mut(db_key) {
            let DbSlot {
                instance_id,
                name,
                filename,
                store: Some(store),
                active_tx: ActiveTx::ReadOnly(map),
                ..
            } = slot
            else {
                return false;
            };
            let instance_id = *instance_id;
            let keys: Vec<TxKey> = map.keys().copied().collect();
            for key in keys {
                let Some(tx) = map.get_mut(&key) else {
                    continue;
                };
                if let Some(err) = tx.abort_requested.take() {
                    fail_queued_ops(tx, IdbError::Abort, out);
                    let event = IdbEvent::TransactionAbort {
                        transaction_id: tx.transaction_id,
                        error: err,
                    };
                    end_tx(tx, out, event);
                    finished.push((tx.connection_id, key));
                    map.remove(&key);
                    progressed = true;
                    continue;
                }
                let paused =
                    is_client_paused(tx.client, &self.client_renderers, &self.paused_renderers);
                if !paused {
                    while let Some(QueuedOp { reply, op }) = tx.queued_ops.pop_front() {
                        progressed = true;
                        let request_id = RequestId(reply.id());
                        let mut deferred_gc = Vec::new();
                        let exec_res = authorize_op(tx.mode, &tx.scope, &op)
                            .map_err(StoreError::Idb)
                            .and_then(|()| {
                                let active_map = self
                                    .blob_instances
                                    .get(&instance_id)
                                    .map(|inst| &inst.state.active);
                                let is_active =
                                    |num: i64| active_map.is_some_and(|m| m.contains_key(&num));
                                store.execute_op(
                                    instance_id,
                                    op,
                                    &mut tx.cursors,
                                    &is_active,
                                    &mut deferred_gc,
                                )
                            });
                        match exec_res {
                            Ok(result) => {
                                emitted_bytes = emitted_bytes
                                    .saturating_add(tx_op_result_payload_bytes(&result));
                                record_op_blobs(
                                    &mut self.blob_instances,
                                    instance_id,
                                    (db_key, name, filename),
                                    store.next_blob_number(),
                                    deferred_gc,
                                    &result,
                                );
                                answer(
                                    out,
                                    tx.client,
                                    reply,
                                    IdbEvent::OpResult {
                                        transaction_id: tx.transaction_id,
                                        request_id,
                                        result: Ok(result),
                                    },
                                );
                                if self
                                    .result_yield_bytes
                                    .is_some_and(|limit| emitted_bytes >= limit)
                                {
                                    *yielded = true;
                                    break;
                                }
                            }
                            Err(StoreError::Idb(err)) => answer(
                                out,
                                tx.client,
                                reply,
                                IdbEvent::OpResult {
                                    transaction_id: tx.transaction_id,
                                    request_id,
                                    result: Err(err),
                                },
                            ),
                            // The transaction's abort, as the database is
                            // razed, answers it with the rest.
                            Err(StoreError::Corrupt(msg)) => {
                                reply.forget();
                                corrupt_msg = Some(msg);
                                break;
                            }
                        }
                    }
                }
                if corrupt_msg.is_some() {
                    break;
                }
                if tx.queued_ops.is_empty() && tx.commit_requested {
                    let event = IdbEvent::TransactionComplete {
                        transaction_id: tx.transaction_id,
                    };
                    end_tx(tx, out, event);
                    finished.push((tx.connection_id, key));
                    map.remove(&key);
                    progressed = true;
                }
                if *yielded {
                    break;
                }
            }
            if corrupt_msg.is_none() && map.is_empty() {
                end_snapshot = true;
                if let Err(StoreError::Corrupt(msg)) = store.end_read() {
                    corrupt_msg = Some(msg);
                }
            }
            // Those that ended are out of the index even when the database
            // turned out corrupt: razing it ends only those still in `map`.
            for (conn_id, key) in finished {
                if let Some(conn) = slot.open_connections.get_mut(&conn_id.0) {
                    conn.tx_count = conn.tx_count.saturating_sub(1);
                }
                self.tx_index.remove(&key);
            }
            if corrupt_msg.is_none() && end_snapshot {
                slot.active_tx = ActiveTx::None;
            }
        }

        if let Some(msg) = corrupt_msg {
            self.handle_runtime_corruption(db_key, msg, out);
            return true;
        }
        if end_snapshot && let Err(msg) = self.try_flush_pending_gc(db_key) {
            self.handle_runtime_corruption(db_key, msg, out);
            return true;
        }
        progressed
    }

    fn drive_active_write(
        &mut self,
        db_key: &DbKey,
        out: &mut Vec<TargetedEvent<R>>,
        yielded: &mut bool,
    ) -> bool {
        enum Finish {
            Continue,
            Commit,
            Abort(IdbError),
            Corrupt(String),
        }

        let mut progressed = false;
        let mut emitted_bytes = 0_usize;
        let finish = {
            let Some(slot) = self.dbs.get_mut(db_key) else {
                return false;
            };
            let DbSlot {
                instance_id,
                name,
                filename,
                store: Some(store),
                active_tx: ActiveTx::Write(tx),
                ..
            } = slot
            else {
                return false;
            };
            let instance_id = *instance_id;
            if let Some(err) = tx.abort_requested.take() {
                Finish::Abort(err)
            } else {
                let mut outcome = Finish::Continue;
                let paused =
                    is_client_paused(tx.client, &self.client_renderers, &self.paused_renderers);
                if !paused {
                    while tx.awaiting_backfill.is_none()
                        && let Some(QueuedOp { reply, op }) = tx.queued_ops.pop_front()
                    {
                        progressed = true;
                        let request_id = RequestId(reply.id());
                        let scan_store_id = matches!(tx.mode, IdbTransactionMode::VersionChange)
                            .then_some(&op)
                            .and_then(|op| match op {
                                TxOp::ScanStoreRecords { store_id } => Some(*store_id),
                                _ => None,
                            });
                        let mut deferred_gc = Vec::new();
                        let exec_res = authorize_op(tx.mode, &tx.scope, &op)
                            .map_err(StoreError::Idb)
                            .and_then(|()| {
                                let active_map = self
                                    .blob_instances
                                    .get(&instance_id)
                                    .map(|inst| &inst.state.active);
                                let is_active =
                                    |num: i64| active_map.is_some_and(|m| m.contains_key(&num));
                                store.execute_op(
                                    instance_id,
                                    op,
                                    &mut tx.cursors,
                                    &is_active,
                                    &mut deferred_gc,
                                )
                            });
                        match exec_res {
                            Ok(result) => {
                                emitted_bytes = emitted_bytes
                                    .saturating_add(tx_op_result_payload_bytes(&result));
                                record_op_blobs(
                                    &mut self.blob_instances,
                                    instance_id,
                                    (db_key, name, filename),
                                    store.next_blob_number(),
                                    deferred_gc,
                                    &result,
                                );
                                if let Some(store_id) = scan_store_id {
                                    tx.awaiting_backfill = Some(store_id);
                                }
                                answer(
                                    out,
                                    tx.client,
                                    reply,
                                    IdbEvent::OpResult {
                                        transaction_id: tx.transaction_id,
                                        request_id,
                                        result: Ok(result),
                                    },
                                );
                                if self
                                    .result_yield_bytes
                                    .is_some_and(|limit| emitted_bytes >= limit)
                                {
                                    *yielded = true;
                                    break;
                                }
                            }
                            Err(StoreError::Idb(err)) => {
                                // A transaction is kept whole or not at all:
                                // after a write there was no room for, nothing
                                // of it may be, whatever the page makes of the
                                // request's error.
                                let undone = err == IdbError::DiskFull || store.write_was_undone();
                                answer(
                                    out,
                                    tx.client,
                                    reply,
                                    IdbEvent::OpResult {
                                        transaction_id: tx.transaction_id,
                                        request_id,
                                        result: Err(err.clone()),
                                    },
                                );
                                if undone {
                                    outcome = Finish::Abort(err);
                                    break;
                                }
                            }
                            // The transaction's abort, as the database is
                            // razed, answers it with the rest.
                            Err(StoreError::Corrupt(msg)) => {
                                reply.forget();
                                outcome = Finish::Corrupt(msg);
                                break;
                            }
                        }
                    }
                }
                if matches!(outcome, Finish::Continue)
                    && tx.queued_ops.is_empty()
                    && tx.awaiting_backfill.is_none()
                    && tx.commit_requested
                {
                    outcome = Finish::Commit;
                }
                outcome
            }
        };

        match finish {
            Finish::Continue => progressed,
            Finish::Corrupt(msg) => {
                self.handle_runtime_corruption(db_key, msg, out);
                true
            }
            Finish::Commit => {
                self.finish_write_commit(db_key, out);
                true
            }
            Finish::Abort(err) => {
                self.finish_write_abort(db_key, err, out);
                true
            }
        }
    }

    fn finish_write_commit(&mut self, db_key: &DbKey, out: &mut Vec<TargetedEvent<R>>) {
        let Some(slot) = self.dbs.get_mut(db_key) else {
            return;
        };
        let ActiveTx::Write(mut tx) = std::mem::replace(&mut slot.active_tx, ActiveTx::None) else {
            return;
        };
        let commit_res = slot.store.as_mut().map(DatabaseStore::commit_write);
        match commit_res {
            Some(Ok(())) => {}
            Some(Err(StoreError::Corrupt(msg))) => {
                slot.active_tx = ActiveTx::Write(tx);
                self.handle_runtime_corruption(db_key, msg, out);
                return;
            }
            Some(Err(StoreError::Idb(err))) => {
                slot.active_tx = ActiveTx::Write(tx);
                self.finish_write_abort(db_key, err, out);
                return;
            }
            None => return,
        }

        let upgrade = slot
            .active_upgrade
            .take_if(|u| u.transaction_id == tx.transaction_id);
        let final_meta = slot.store.as_ref().map(DatabaseStore::metadata);
        let filename = slot.filename.clone();
        self.tx_index.remove(&tx.key());
        let mut close_pending = false;
        if let Some(conn) = slot.open_connections.get_mut(&tx.connection_id.0) {
            conn.tx_count = conn.tx_count.saturating_sub(1);
            close_pending = conn.close_pending;
        }

        if let Some(upgrade) = upgrade {
            let new_version = final_meta.as_ref().map_or(0, |meta| meta.version);
            if self.dir.is_some()
                && new_version > 0
                && let Ok(Some(catalog)) = self.ensure_catalog()
                && let Err(err) = catalog.upsert(
                    &db_key.storage_key,
                    &db_key.encoded_name,
                    new_version,
                    &filename,
                )
            {
                tracing::warn!(error = ?err, "failed to update IndexedDB catalog after upgrade commit");
            }
            let event = IdbEvent::TransactionComplete {
                transaction_id: tx.transaction_id,
            };
            end_tx(&mut tx, out, event);
            let request_id = RequestId(upgrade.reply.id());
            if close_pending {
                if let Some(slot) = self.dbs.get_mut(db_key) {
                    slot.open_connections.remove(&upgrade.connection_id.0);
                }
                self.remove_conn_index(upgrade.connection_id);
                answer(
                    out,
                    upgrade.client,
                    upgrade.reply,
                    IdbEvent::OpenError {
                        request_id,
                        error: IdbError::Abort,
                    },
                );
            } else if let Some(metadata) = final_meta {
                answer(
                    out,
                    upgrade.client,
                    upgrade.reply,
                    IdbEvent::OpenSuccess {
                        request_id,
                        connection_id: upgrade.connection_id,
                        metadata,
                    },
                );
            }
        } else {
            let event = IdbEvent::TransactionComplete {
                transaction_id: tx.transaction_id,
            };
            end_tx(&mut tx, out, event);
        }
        if let Err(msg) = self.try_flush_pending_gc(db_key) {
            self.handle_runtime_corruption(db_key, msg, out);
        }
    }

    fn finish_write_abort(
        &mut self,
        db_key: &DbKey,
        error: IdbError,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let Some(slot) = self.dbs.get_mut(db_key) else {
            return;
        };
        let ActiveTx::Write(mut tx) = std::mem::replace(&mut slot.active_tx, ActiveTx::None) else {
            return;
        };
        if let Some(store) = slot.store.as_mut() {
            detach_active_uncommitted_blobs(&mut self.blob_instances, slot.instance_id, store);
            if let Err(StoreError::Corrupt(msg)) = store.rollback_write() {
                slot.active_tx = ActiveTx::Write(tx);
                self.handle_runtime_corruption(db_key, msg, out);
                return;
            }
        }
        fail_queued_ops(&mut tx, IdbError::Abort, out);
        let upgrade = slot
            .active_upgrade
            .take_if(|u| u.transaction_id == tx.transaction_id);
        self.tx_index.remove(&tx.key());
        if let Some(conn) = slot.open_connections.get_mut(&tx.connection_id.0) {
            conn.tx_count = conn.tx_count.saturating_sub(1);
        }
        let event = IdbEvent::TransactionAbort {
            transaction_id: tx.transaction_id,
            error,
        };
        end_tx(&mut tx, out, event);
        if let Some(upgrade) = upgrade {
            slot.open_connections.remove(&upgrade.connection_id.0);
            self.remove_conn_index(upgrade.connection_id);
            if upgrade.old_version == 0 {
                let _ = self.destroy_db_backing(db_key);
            }
            let request_id = RequestId(upgrade.reply.id());
            answer(
                out,
                upgrade.client,
                upgrade.reply,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::Abort,
                },
            );
        } else if let Err(msg) = self.try_flush_pending_gc(db_key) {
            self.handle_runtime_corruption(db_key, msg, out);
        }
    }

    fn handle_tx_begin_error(
        &mut self,
        db_key: &DbKey,
        err: StoreError,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        match err {
            StoreError::Corrupt(msg) => self.handle_runtime_corruption(db_key, msg, out),
            StoreError::Idb(idb_err) => {
                if let Some(slot) = self.dbs.get_mut(db_key)
                    && let Some(mut tx) = slot.pending_txs.pop_front()
                {
                    fail_queued_ops(&mut tx, IdbError::Abort, out);
                    let event = IdbEvent::TransactionAbort {
                        transaction_id: tx.transaction_id,
                        error: idb_err,
                    };
                    end_tx(&mut tx, out, event);
                    if let Some(conn) = slot.open_connections.get_mut(&tx.connection_id.0) {
                        conn.tx_count = conn.tx_count.saturating_sub(1);
                    }
                    self.tx_index.remove(&tx.key());
                }
            }
        }
    }

    fn reap_closing_connections(&mut self, db_key: &DbKey) -> bool {
        let Some(slot) = self.dbs.get_mut(db_key) else {
            return false;
        };
        let done: Vec<u64> = slot
            .open_connections
            .iter()
            .filter(|(_, conn)| conn.close_pending && conn.tx_count == 0)
            .map(|(&id, _)| id)
            .collect();
        if done.is_empty() {
            return false;
        }
        for id_raw in done {
            slot.open_connections.remove(&id_raw);
            remove_conn_index_entry(
                &mut self.conn_index,
                &mut self.renderer_conn_counts,
                ConnectionId(id_raw),
            );
            if let Some(front) = slot.connection_queue.front_mut()
                && let ConnRequestPhase::WaitingForClose { pending_acks, .. } = &mut front.phase
            {
                pending_acks.remove(&ConnectionIdKey(id_raw));
            }
        }
        true
    }

    fn advance_connection_queue(
        &mut self,
        db_key: &DbKey,
        out: &mut Vec<TargetedEvent<R>>,
    ) -> bool {
        let must_wait = self.dbs.get(db_key).is_none_or(|slot| {
            slot.active_upgrade.is_some()
                || slot.shrink.is_some()
                || slot.connection_queue.is_empty()
        });
        if must_wait {
            return false;
        }

        let is_queued = self.dbs.get(db_key).is_some_and(|slot| {
            matches!(
                slot.connection_queue.front().map(|r| &r.phase),
                Some(ConnRequestPhase::Queued)
            )
        });
        if is_queued {
            let queued_info = self.dbs.get(db_key).and_then(|slot| {
                let front = slot.connection_queue.front()?;
                let open_target = match front.kind {
                    ConnRequestKind::Open { version } => Some(version.unwrap_or(1)),
                    ConnRequestKind::Delete => None,
                };
                Some((
                    front.client,
                    front.name.clone(),
                    open_target,
                    slot.store.is_none(),
                ))
            });
            let Some((client, name, open_target, store_unloaded)) = queued_info else {
                return false;
            };
            let is_delete = open_target.is_none();
            if !is_delete && store_unloaded {
                let renderer_id = self.renderer_for_client(client);
                if self.active_connection_count_for_renderer(renderer_id)
                    >= self.limits.max_connections_per_renderer
                {
                    if let Some(slot) = self.dbs.get_mut(db_key)
                        && let Some(req) = slot.connection_queue.pop_front()
                    {
                        let request_id = req.request_id();
                        answer(
                            out,
                            req.client,
                            req.reply,
                            IdbEvent::OpenError {
                                request_id,
                                error: IdbError::PayloadTooLarge,
                            },
                        );
                    }
                    return true;
                }
            }
            if let Err(err) = self.ensure_store_loaded(db_key, &name, open_target) {
                if let Some(slot) = self.dbs.get_mut(db_key)
                    && let Some(req) = slot.connection_queue.pop_front()
                {
                    let request_id = req.request_id();
                    let event = if is_delete {
                        IdbEvent::DeleteError {
                            request_id,
                            error: err,
                        }
                    } else {
                        IdbEvent::OpenError {
                            request_id,
                            error: err,
                        }
                    };
                    answer(out, req.client, req.reply, event);
                }
                return true;
            }
        }

        enum QueueAction<R> {
            Idle,
            Progressed,
            DirectOpen(ConnRequest<R>),
            StartUpgrade {
                req: ConnRequest<R>,
                old_version: u64,
                target_version: u64,
            },
            DeleteNow {
                req: ConnRequest<R>,
                old_version: u64,
            },
        }

        let action = {
            let Some(slot) = self.dbs.get_mut(db_key) else {
                return false;
            };
            let current = slot
                .store
                .as_ref()
                .map_or(0, DatabaseStore::committed_version);
            let open_empty = slot.open_connections.is_empty();
            let Some(front) = slot.connection_queue.front() else {
                return false;
            };
            match (&front.kind, &front.phase) {
                (ConnRequestKind::Open { version }, ConnRequestPhase::Queued) => {
                    let requested = *version;
                    if current > 0 {
                        match requested {
                            Some(v) if v < current => {
                                if let Some(req) = slot.connection_queue.pop_front() {
                                    let request_id = req.request_id();
                                    answer(
                                        out,
                                        req.client,
                                        req.reply,
                                        IdbEvent::OpenError {
                                            request_id,
                                            error: IdbError::Version,
                                        },
                                    );
                                }
                                QueueAction::Progressed
                            }
                            None => slot
                                .connection_queue
                                .pop_front()
                                .map_or(QueueAction::Idle, QueueAction::DirectOpen),
                            Some(v) if v == current => slot
                                .connection_queue
                                .pop_front()
                                .map_or(QueueAction::Idle, QueueAction::DirectOpen),
                            Some(target) => {
                                let req_id = front.request_id();
                                let pending_acks = dispatch_version_change(
                                    &slot.open_connections,
                                    req_id,
                                    current,
                                    Some(target),
                                    out,
                                );
                                if let Some(front_mut) = slot.connection_queue.front_mut() {
                                    front_mut.phase = ConnRequestPhase::WaitingForClose {
                                        old_version: current,
                                        new_version: Some(target),
                                        pending_acks,
                                        blocked_sent: false,
                                    };
                                }
                                QueueAction::Progressed
                            }
                        }
                    } else {
                        let target = requested.unwrap_or(1);
                        let req_id = front.request_id();
                        let pending_acks = dispatch_version_change(
                            &slot.open_connections,
                            req_id,
                            0,
                            Some(target),
                            out,
                        );
                        if let Some(front_mut) = slot.connection_queue.front_mut() {
                            front_mut.phase = ConnRequestPhase::WaitingForClose {
                                old_version: 0,
                                new_version: Some(target),
                                pending_acks,
                                blocked_sent: false,
                            };
                        }
                        QueueAction::Progressed
                    }
                }
                (ConnRequestKind::Delete, ConnRequestPhase::Queued) => {
                    if current == 0 && open_empty {
                        slot.connection_queue
                            .pop_front()
                            .map_or(QueueAction::Idle, |req| QueueAction::DeleteNow {
                                req,
                                old_version: 0,
                            })
                    } else {
                        let req_id = front.request_id();
                        let pending_acks = dispatch_version_change(
                            &slot.open_connections,
                            req_id,
                            current,
                            None,
                            out,
                        );
                        if let Some(front_mut) = slot.connection_queue.front_mut() {
                            front_mut.phase = ConnRequestPhase::WaitingForClose {
                                old_version: current,
                                new_version: None,
                                pending_acks,
                                blocked_sent: false,
                            };
                        }
                        QueueAction::Progressed
                    }
                }
                (
                    ConnRequestKind::Open { .. },
                    ConnRequestPhase::WaitingForClose {
                        old_version,
                        new_version,
                        pending_acks,
                        blocked_sent,
                    },
                ) => {
                    let old_v = *old_version;
                    let target_v = new_version.unwrap_or(1);
                    if open_empty {
                        slot.connection_queue
                            .pop_front()
                            .map_or(QueueAction::Idle, |req| QueueAction::StartUpgrade {
                                req,
                                old_version: old_v,
                                target_version: target_v,
                            })
                    } else if pending_acks.is_empty() && !*blocked_sent {
                        let client = front.client;
                        let request_id = front.request_id();
                        if let Some(front_mut) = slot.connection_queue.front_mut()
                            && let ConnRequestPhase::WaitingForClose { blocked_sent, .. } =
                                &mut front_mut.phase
                        {
                            *blocked_sent = true;
                        }
                        emit(
                            out,
                            client,
                            IdbEvent::Blocked {
                                request_id,
                                old_version: old_v,
                                new_version: Some(target_v),
                            },
                        );
                        QueueAction::Progressed
                    } else {
                        QueueAction::Idle
                    }
                }
                (
                    ConnRequestKind::Delete,
                    ConnRequestPhase::WaitingForClose {
                        old_version,
                        pending_acks,
                        blocked_sent,
                        ..
                    },
                ) => {
                    let old_v = *old_version;
                    if open_empty {
                        slot.connection_queue
                            .pop_front()
                            .map_or(QueueAction::Idle, |req| QueueAction::DeleteNow {
                                req,
                                old_version: old_v,
                            })
                    } else if pending_acks.is_empty() && !*blocked_sent {
                        let client = front.client;
                        let request_id = front.request_id();
                        if let Some(front_mut) = slot.connection_queue.front_mut()
                            && let ConnRequestPhase::WaitingForClose { blocked_sent, .. } =
                                &mut front_mut.phase
                        {
                            *blocked_sent = true;
                        }
                        emit(
                            out,
                            client,
                            IdbEvent::Blocked {
                                request_id,
                                old_version: old_v,
                                new_version: None,
                            },
                        );
                        QueueAction::Progressed
                    } else {
                        QueueAction::Idle
                    }
                }
            }
        };

        match action {
            QueueAction::Idle => false,
            QueueAction::Progressed => true,
            QueueAction::DirectOpen(req) => {
                self.complete_direct_open(db_key, req, out);
                true
            }
            QueueAction::StartUpgrade {
                req,
                old_version,
                target_version,
            } => {
                self.start_upgrade(db_key, req, old_version, target_version, out);
                true
            }
            QueueAction::DeleteNow { req, old_version } => {
                let request_id = req.request_id();
                let event = match self.destroy_db_backing(db_key) {
                    Ok(()) => IdbEvent::DeleteSuccess {
                        request_id,
                        old_version,
                    },
                    Err(error) => IdbEvent::DeleteError { request_id, error },
                };
                answer(out, req.client, req.reply, event);
                true
            }
        }
    }

    fn complete_direct_open(
        &mut self,
        db_key: &DbKey,
        req: ConnRequest<R>,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let request_id = req.request_id();
        let renderer_id = self.renderer_for_client(req.client);
        if self.active_connection_count_for_renderer(renderer_id)
            >= self.limits.max_connections_per_renderer
        {
            answer(
                out,
                req.client,
                req.reply,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::PayloadTooLarge,
                },
            );
            return;
        }
        let Some(conn_id) = self.alloc_conn_id() else {
            answer(
                out,
                req.client,
                req.reply,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::Unknown("connection id overflow".to_owned()),
                },
            );
            return;
        };
        let Some(slot) = self.dbs.get_mut(db_key) else {
            return;
        };
        let Some(metadata) = slot.store.as_ref().map(DatabaseStore::metadata) else {
            return;
        };
        slot.open_connections.insert(
            conn_id.0,
            ConnectionState {
                client: req.client,
                close_pending: false,
                tx_count: 0,
            },
        );
        self.insert_conn_index(conn_id, req.client, db_key.clone());
        answer(
            out,
            req.client,
            req.reply,
            IdbEvent::OpenSuccess {
                request_id,
                connection_id: conn_id,
                metadata,
            },
        );
    }

    fn start_upgrade(
        &mut self,
        db_key: &DbKey,
        req: ConnRequest<R>,
        old_version: u64,
        target_version: u64,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        let request_id = req.request_id();
        let renderer_id = self.renderer_for_client(req.client);
        if self.active_connection_count_for_renderer(renderer_id)
            >= self.limits.max_connections_per_renderer
        {
            if old_version == 0 {
                let _ = self.destroy_db_backing(db_key);
            }
            answer(
                out,
                req.client,
                req.reply,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::PayloadTooLarge,
                },
            );
            return;
        }
        let (Some(conn_id), Some(tx_id)) = (self.alloc_conn_id(), self.alloc_upgrade_tx_id())
        else {
            answer(
                out,
                req.client,
                req.reply,
                IdbEvent::OpenError {
                    request_id,
                    error: IdbError::Unknown("id counter overflow".to_owned()),
                },
            );
            return;
        };
        let Some(slot) = self.dbs.get_mut(db_key) else {
            return;
        };
        let Some(store) = slot.store.as_mut() else {
            return;
        };
        if let Err(err) = store.begin_write().and_then(|()| {
            if let Err(set_err) = store.set_version(target_version) {
                let _ = store.rollback_write();
                return Err(set_err);
            }
            Ok(())
        }) {
            match err {
                StoreError::Corrupt(msg) => {
                    answer(
                        out,
                        req.client,
                        req.reply,
                        IdbEvent::OpenError {
                            request_id,
                            error: IdbError::Unknown(msg.clone()),
                        },
                    );
                    self.handle_runtime_corruption(db_key, msg, out);
                }
                StoreError::Idb(error) => {
                    if old_version == 0 {
                        let _ = self.destroy_db_backing(db_key);
                    }
                    answer(
                        out,
                        req.client,
                        req.reply,
                        IdbEvent::OpenError { request_id, error },
                    );
                }
            }
            return;
        }
        let metadata = store.metadata();
        slot.open_connections.insert(
            conn_id.0,
            ConnectionState {
                client: req.client,
                close_pending: false,
                tx_count: 1,
            },
        );
        slot.active_upgrade = Some(ActiveUpgrade {
            client: req.client,
            reply: req.reply,
            connection_id: conn_id,
            transaction_id: tx_id,
            old_version,
        });
        slot.active_tx = ActiveTx::Write(Box::new(TxState {
            client: req.client,
            connection_id: conn_id,
            transaction_id: tx_id,
            reply: None,
            mode: IdbTransactionMode::VersionChange,
            scope: BTreeSet::new(),
            queued_ops: VecDeque::new(),
            cursors: HashMap::new(),
            awaiting_backfill: None,
            commit_requested: false,
            abort_requested: None,
        }));
        self.insert_conn_index(conn_id, req.client, db_key.clone());
        self.tx_index.insert((req.client, tx_id), db_key.clone());
        emit(
            out,
            req.client,
            IdbEvent::UpgradeNeeded {
                request_id,
                connection_id: conn_id,
                transaction_id: tx_id,
                old_version,
                new_version: target_version,
                metadata,
            },
        );
    }

    fn ensure_catalog(&mut self) -> Result<Option<&mut Catalog>, IdbError> {
        let Some(dir) = &self.dir else {
            return Ok(None);
        };
        if self.catalog.is_none() {
            let catalog = Catalog::open(dir).map_err(|err| {
                tracing::warn!(?err, "failed to open IndexedDB catalog");
                IdbError::from(err)
            })?;
            self.catalog = Some(catalog);
        }
        Ok(self.catalog.as_mut())
    }

    fn check_databases_wire_limit(&self, list: &[IdbDatabaseInfo]) -> Result<(), IdbError> {
        let vec = list.to_vec();
        let encoded =
            BoundedIdbDatabases::try_encode(&vec).map_err(|_| IdbError::PayloadTooLarge)?;
        if encoded.wire_len() > self.limits.max_databases_wire_bytes {
            return Err(IdbError::PayloadTooLarge);
        }
        Ok(())
    }

    fn check_new_database_limit(
        &mut self,
        db_key: &DbKey,
        name: &IdbString,
        target_version: u64,
    ) -> Result<(), IdbError> {
        let filename = filename_for(&db_key.storage_key, &db_key.encoded_name);
        let mut existing: Vec<IdbDatabaseInfo> = if let Some(dir) = self.dir.clone() {
            if dir.join(&filename).exists() {
                return Ok(());
            }
            if dir.exists() {
                match self.ensure_catalog()? {
                    Some(catalog) => catalog.list(&db_key.storage_key).map_err(IdbError::from)?,
                    None => Vec::new(),
                }
            } else {
                Vec::new()
            }
        } else {
            Vec::new()
        };
        if existing.iter().any(|info| info.name == *name) {
            return Ok(());
        }
        let mut seen: BTreeSet<IdbString> = existing.iter().map(|info| info.name.clone()).collect();
        for (key, slot) in &self.dbs {
            if key.storage_key != db_key.storage_key {
                continue;
            }
            if slot.store.is_none() {
                continue;
            }
            let version = slot
                .store
                .as_ref()
                .map_or(0, DatabaseStore::committed_version);
            if version == 0 && slot.active_upgrade.is_none() {
                continue;
            }
            if seen.insert(slot.name.clone()) {
                existing.push(IdbDatabaseInfo {
                    name: slot.name.clone(),
                    version: version.max(1),
                });
            }
        }
        if existing.len() >= self.limits.max_databases_per_storage_key {
            return Err(IdbError::PayloadTooLarge);
        }
        existing.push(IdbDatabaseInfo {
            name: name.clone(),
            version: target_version,
        });
        self.check_databases_wire_limit(&existing)
    }

    fn ensure_store_loaded(
        &mut self,
        db_key: &DbKey,
        name: &IdbString,
        create_target_version: Option<u64>,
    ) -> Result<(), IdbError> {
        if self
            .dbs
            .get(db_key)
            .is_some_and(|slot| slot.store.is_some())
        {
            let tick = self.bump_tick();
            if let Some(slot) = self.dbs.get_mut(db_key) {
                slot.last_used = tick;
            }
            return Ok(());
        }
        if let Some(target_version) = create_target_version {
            self.check_new_database_limit(db_key, name, target_version)?;
        }
        if self.dir.is_some() {
            if self.open_store_count() >= self.limits.max_open_disk_dbs {
                self.evict_idle_file_dbs_to(self.limits.max_open_disk_dbs.saturating_sub(1));
            }
            if self.open_store_count() >= self.limits.max_open_disk_dbs {
                return Err(IdbError::PayloadTooLarge);
            }
        }
        let filename = filename_for(&db_key.storage_key, &db_key.encoded_name);
        if self.dir.is_some() {
            let _ = self.ensure_catalog()?;
        }
        let dir_ref = self.dir.as_deref();
        let schema_limits = self.schema_limits();
        let mut store =
            DatabaseStore::open(dir_ref, &filename, &db_key.storage_key, name, schema_limits)
                .map_err(|err| match err {
                    OpenStoreError::NewerSchema(msg) | OpenStoreError::Failed(msg) => {
                        tracing::warn!(%filename, %msg, "failed to open IndexedDB database");
                        IdbError::Unknown(msg)
                    }
                    OpenStoreError::DiskFull => IdbError::DiskFull,
                })?;
        let committed = store.committed_version();
        let existing_instance_id = self.dbs.get(db_key).map(|slot| slot.instance_id);
        let mut rotated_instance: Option<DbInstanceId> = None;
        if committed == 0 {
            if let Some(id) = existing_instance_id
                && self.blob_instances.remove(&id).is_some()
            {
                rotated_instance = Some(self.alloc_instance_id());
            }
        } else {
            let has_active = existing_instance_id.is_some_and(|id| {
                self.blob_instances
                    .get(&id)
                    .is_some_and(|inst| !inst.state.active.is_empty())
            });
            if has_active {
                if let Some(id) = existing_instance_id
                    && let Some(inst) = self.blob_instances.get_mut(&id)
                {
                    store.raise_next_blob_number(inst.state.high_water_blob_number);
                    inst.state.high_water_blob_number = inst
                        .state
                        .high_water_blob_number
                        .max(store.next_blob_number());
                }
            } else {
                store.sweep_orphan_blobs().map_err(|err| match err {
                    StoreError::Corrupt(msg) | StoreError::Idb(IdbError::Unknown(msg)) => {
                        IdbError::Unknown(msg)
                    }
                    StoreError::Idb(other) => other,
                })?;
                if let Some(id) = existing_instance_id
                    && let Some(inst) = self.blob_instances.get_mut(&id)
                {
                    inst.state.pending_gc.clear();
                    store.raise_next_blob_number(inst.state.high_water_blob_number);
                    inst.state.high_water_blob_number = inst
                        .state
                        .high_water_blob_number
                        .max(store.next_blob_number());
                }
            }
        }
        if self.dir.is_some()
            && let Some(catalog) = self.catalog.as_mut()
        {
            if committed == 0 {
                // Clear any stale catalog row left behind when `sql::Database::open`
                // moved a corrupt backing file aside to `*.corrupt`.
                let _ = catalog.remove(&db_key.storage_key, &db_key.encoded_name);
            } else {
                // Each database file's `db_meta` is the source of truth; reconcile
                // if a prior crash landed between upgrade commit and catalog upsert.
                let _ = catalog.upsert(
                    &db_key.storage_key,
                    &db_key.encoded_name,
                    committed,
                    &filename,
                );
            }
        }
        let tick = self.bump_tick();
        if let Some(slot) = self.dbs.get_mut(db_key) {
            if let Some(fresh_id) = rotated_instance {
                slot.instance_id = fresh_id;
            }
            slot.store = Some(store);
            slot.last_used = tick;
        }
        self.evict_idle_file_dbs();
        Ok(())
    }

    fn destroy_db_backing(&mut self, db_key: &DbKey) -> Result<(), IdbError> {
        let fresh_id = self.alloc_instance_id();
        let (instance_id, old_store, filename) = if let Some(slot) = self.dbs.get_mut(db_key) {
            let old_id = std::mem::replace(&mut slot.instance_id, fresh_id);
            (old_id, slot.store.take(), slot.filename.clone())
        } else {
            let old_id = self
                .evicted_live_instances
                .remove(db_key)
                .unwrap_or(fresh_id);
            (
                old_id,
                None,
                filename_for(&db_key.storage_key, &db_key.encoded_name),
            )
        };
        let has_committed_active = old_store
            .as_ref()
            .is_none_or(|store| store.committed_version() > 0)
            && self
                .blob_instances
                .get(&instance_id)
                .is_some_and(|inst| !inst.state.active.is_empty());
        if has_committed_active {
            if let Some(dir) = self.dir.clone() {
                // Release SQLite's exclusive lock and Windows handle before renaming.
                drop(old_store);
                remove_journal_file(&dir, &filename);
                let src = dir.join(&filename);
                let retired_name = retired_filename_for(&filename, self.alloc_retired_gen());
                let dst = dir.join(&retired_name);
                match std::fs::rename(&src, &dst) {
                    Ok(()) => {
                        if let Some(inst) = self.blob_instances.get_mut(&instance_id) {
                            inst.location = InstanceLocation::Retired {
                                storage_key: db_key.storage_key.clone(),
                                filename: Some(retired_name),
                                store: None,
                            };
                        }
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                        if let Some(inst) = self.blob_instances.get_mut(&instance_id)
                            && !inst.state.detached.is_empty()
                        {
                            inst.location = InstanceLocation::Retired {
                                storage_key: db_key.storage_key.clone(),
                                filename: None,
                                store: None,
                            };
                        } else {
                            self.blob_instances.remove(&instance_id);
                        }
                    }
                    Err(err) => {
                        return Err(IdbError::Unknown(format!("{filename}: {err}")));
                    }
                }
                if let Ok(Some(catalog)) = self.ensure_catalog() {
                    catalog
                        .remove(&db_key.storage_key, &db_key.encoded_name)
                        .map_err(IdbError::from)?;
                }
            } else if let Some(inst) = self.blob_instances.get_mut(&instance_id) {
                inst.location = InstanceLocation::Retired {
                    storage_key: db_key.storage_key.clone(),
                    filename: None,
                    store: old_store.map(|s| RetiredStore::InMemory(Box::new(s))),
                };
            }
            return Ok(());
        }
        // Drop the SQLite connection first so Windows releases the handle.
        drop(old_store);
        if let Some(inst) = self.blob_instances.get_mut(&instance_id)
            && !inst.state.detached.is_empty()
        {
            inst.location = InstanceLocation::Retired {
                storage_key: db_key.storage_key.clone(),
                filename: None,
                store: None,
            };
        } else {
            self.blob_instances.remove(&instance_id);
        }
        if let Some(dir) = self.dir.clone() {
            remove_db_files(&dir, &filename)
                .map_err(|err| IdbError::Unknown(format!("{filename}: {err}")))?;
            if let Ok(Some(catalog)) = self.ensure_catalog() {
                catalog
                    .remove(&db_key.storage_key, &db_key.encoded_name)
                    .map_err(IdbError::from)?;
            }
        }
        Ok(())
    }

    fn handle_runtime_corruption(
        &mut self,
        db_key: &DbKey,
        reason: String,
        out: &mut Vec<TargetedEvent<R>>,
    ) {
        tracing::warn!(storage_key = %db_key.storage_key, %reason, "IndexedDB database corrupt at runtime: aborting and razing");
        let err = IdbError::Unknown(reason);
        if let Some(mut slot) = self.dbs.remove(db_key) {
            self.blob_instances.remove(&slot.instance_id);
            match std::mem::replace(&mut slot.active_tx, ActiveTx::None) {
                ActiveTx::None => {}
                ActiveTx::ReadOnly(map) => {
                    for (key, mut tx) in map {
                        abort_razed(&mut tx, &err, out);
                        self.tx_index.remove(&key);
                    }
                }
                ActiveTx::Write(mut tx) => {
                    abort_razed(&mut tx, &err, out);
                    self.tx_index.remove(&tx.key());
                }
            }
            while let Some(mut tx) = slot.pending_txs.pop_front() {
                abort_razed(&mut tx, &err, out);
                self.tx_index.remove(&tx.key());
            }
            if let Some(upgrade) = slot.active_upgrade.take() {
                let request_id = RequestId(upgrade.reply.id());
                answer(
                    out,
                    upgrade.client,
                    upgrade.reply,
                    IdbEvent::OpenError {
                        request_id,
                        error: err.clone(),
                    },
                );
            }
            for (conn_id_raw, conn) in slot.open_connections {
                let connection_id = ConnectionId(conn_id_raw);
                self.remove_conn_index(connection_id);
                emit(
                    out,
                    conn.client,
                    IdbEvent::ConnectionClosed { connection_id },
                );
            }
            while let Some(req) = slot.connection_queue.pop_front() {
                let request_id = req.request_id();
                let event = match req.kind {
                    ConnRequestKind::Open { .. } => IdbEvent::OpenError {
                        request_id,
                        error: err.clone(),
                    },
                    ConnRequestKind::Delete => IdbEvent::DeleteError {
                        request_id,
                        error: err.clone(),
                    },
                };
                answer(out, req.client, req.reply, event);
            }
            if let Some(mut store) = slot.store.take() {
                store.raze();
                drop(store);
            }
            if let Some(dir) = &self.dir {
                let _ = remove_db_files(dir, &slot.filename);
            }
        }
        if let Some(evicted_id) = self.evicted_live_instances.remove(db_key) {
            self.blob_instances.remove(&evicted_id);
        }
        if let Some(catalog) = self.catalog.as_mut() {
            let _ = catalog.remove(&db_key.storage_key, &db_key.encoded_name);
        }
    }

    fn finalize_if_idle(&mut self, db_key: &DbKey) {
        let tick = self.bump_tick();
        let remove = match self.dbs.get_mut(db_key) {
            None => return,
            Some(slot) if !slot.is_idle() => return,
            Some(slot) => {
                slot.last_used = tick;
                let store = slot
                    .store
                    .as_mut()
                    .filter(|store| store.committed_version() > 0);
                let remove = store.is_none();
                // Not while a page holds one of its blobs: that reads the
                // file, and a deleted one's row goes with its last holder.
                let blobs_held = self
                    .blob_instances
                    .get(&slot.instance_id)
                    .is_some_and(BlobInstance::is_held);
                slot.shrink_at = store
                    .filter(|_| self.dir.is_some() && !blobs_held)
                    .and_then(DatabaseStore::page_counts)
                    .filter(|counts| counts.worth_shrinking())
                    .and_then(|_| Instant::now().checked_add(SHRINK_DELAY));
                remove
            }
        };
        if remove {
            self.remove_live_slot(db_key);
        } else if self.dir.is_some() {
            self.evict_idle_file_dbs();
        }
    }

    fn evict_idle_file_dbs(&mut self) {
        if self.dir.is_none() {
            return;
        }
        loop {
            let mut idle_count = 0_usize;
            let mut oldest: Option<(u64, DbKey)> = None;
            for (key, slot) in &self.dbs {
                if slot.store.is_some() && slot.is_idle() {
                    idle_count = idle_count.saturating_add(1);
                    if oldest
                        .as_ref()
                        .is_none_or(|(tick, _)| slot.last_used < *tick)
                    {
                        oldest = Some((slot.last_used, key.clone()));
                    }
                }
            }
            if idle_count <= self.limits.max_idle_dbs {
                break;
            }
            let Some((_, victim)) = oldest else {
                break;
            };
            self.remove_live_slot(&victim);
        }
        self.evict_idle_file_dbs_to(self.limits.max_open_disk_dbs);
    }

    fn evict_idle_file_dbs_to(&mut self, max_open: usize) {
        if self.dir.is_none() {
            return;
        }
        while self.open_store_count() > max_open {
            let mut oldest: Option<(u64, DbKey)> = None;
            for (key, slot) in &self.dbs {
                if slot.store.is_some()
                    && slot.is_idle()
                    && oldest
                        .as_ref()
                        .is_none_or(|(tick, _)| slot.last_used < *tick)
                {
                    oldest = Some((slot.last_used, key.clone()));
                }
            }
            let Some((_, victim)) = oldest else {
                break;
            };
            self.remove_live_slot(&victim);
        }
    }

    fn ensure_slot(&mut self, db_key: &DbKey, name: &IdbString, tick: u64) -> &mut DbSlot<R> {
        if !self.dbs.contains_key(db_key) {
            let instance_id = self
                .evicted_live_instances
                .remove(db_key)
                .unwrap_or_else(|| self.alloc_instance_id());
            let filename = filename_for(&db_key.storage_key, &db_key.encoded_name);
            self.dbs.insert(
                db_key.clone(),
                DbSlot::new(instance_id, name.clone(), filename, tick),
            );
        }
        #[expect(clippy::expect_used, reason = "inserted directly above when absent")]
        let slot = self.dbs.get_mut(db_key).expect("slot present");
        slot.last_used = tick;
        // It is wanted: not to be shrunk now, or no further.
        slot.shrink_at = None;
        if let Some(shrink) = &slot.shrink {
            shrink.cancel();
        }
        slot
    }

    fn remove_live_slot(&mut self, db_key: &DbKey) {
        let Some(slot) = self.dbs.remove(db_key) else {
            return;
        };
        let keep_instance = self.dir.is_some()
            && self
                .blob_instances
                .get(&slot.instance_id)
                .is_some_and(BlobInstance::is_held);
        if keep_instance {
            self.evicted_live_instances
                .insert(db_key.clone(), slot.instance_id);
        } else {
            self.blob_instances.remove(&slot.instance_id);
        }
    }

    fn collect_ready_gc(&self, instance_id: DbInstanceId) -> Vec<i64> {
        let Some(inst) = self.blob_instances.get(&instance_id) else {
            return Vec::new();
        };
        inst.state
            .pending_gc
            .iter()
            .copied()
            .filter(|num| !inst.state.active.contains_key(num))
            .collect()
    }

    fn try_flush_pending_gc(&mut self, db_key: &DbKey) -> Result<(), String> {
        let instance_id = match self.dbs.get(db_key) {
            Some(slot) if matches!(slot.active_tx, ActiveTx::None) && slot.store.is_some() => {
                slot.instance_id
            }
            _ => return Ok(()),
        };
        let ready = self.collect_ready_gc(instance_id);
        if ready.is_empty() {
            return Ok(());
        }
        let Some(store) = self
            .dbs
            .get_mut(db_key)
            .and_then(|slot| slot.store.as_mut())
        else {
            return Ok(());
        };
        match store.delete_unreferenced_blobs(&ready) {
            Ok(()) => {
                if let Some(inst) = self.blob_instances.get_mut(&instance_id) {
                    for num in ready {
                        inst.state.pending_gc.remove(&num);
                    }
                }
                Ok(())
            }
            Err(StoreError::Corrupt(msg)) => Err(msg),
            Err(StoreError::Idb(err)) => {
                tracing::warn!(
                    ?err,
                    "deferred IndexedDB blob GC failed; will retry on reopen"
                );
                Ok(())
            }
        }
    }

    #[expect(
        clippy::expect_used,
        reason = "monotonic u64 incremented once per database instance cannot wrap in practice"
    )]
    fn alloc_instance_id(&mut self) -> DbInstanceId {
        let id = self.next_instance_id;
        self.next_instance_id = id.checked_add(1).expect("DbInstanceId counter exhausted");
        DbInstanceId(id)
    }

    #[expect(
        clippy::expect_used,
        reason = "monotonic u64 incremented once per retired delete cannot wrap in practice"
    )]
    fn alloc_retired_gen(&mut self) -> u64 {
        let gen_id = self.next_retired_gen;
        self.next_retired_gen = gen_id.checked_add(1).expect("retired DB counter exhausted");
        gen_id
    }

    fn alloc_conn_id(&mut self) -> Option<ConnectionId> {
        let id = self.next_conn_id;
        self.next_conn_id = id.checked_add(1)?;
        Some(ConnectionId(id))
    }

    fn alloc_upgrade_tx_id(&mut self) -> Option<TransactionId> {
        let id = self.next_upgrade_tx_id;
        self.next_upgrade_tx_id = id.checked_add(1)?;
        Some(TransactionId(id))
    }

    fn bump_tick(&mut self) -> u64 {
        self.lru_tick = self.lru_tick.saturating_add(1);
        self.lru_tick
    }
}

fn remove_conn_index_entry(
    conn_index: &mut HashMap<ConnectionId, (ClientId, u64, DbKey)>,
    renderer_conn_counts: &mut HashMap<u64, usize>,
    conn_id: ConnectionId,
) {
    if let Some((_, renderer_id, _)) = conn_index.remove(&conn_id) {
        let empty = if let Some(count) = renderer_conn_counts.get_mut(&renderer_id) {
            *count = count.saturating_sub(1);
            *count == 0
        } else {
            false
        };
        if empty {
            renderer_conn_counts.remove(&renderer_id);
        }
    }
}

fn dispatch_version_change<R>(
    open_connections: &BTreeMap<u64, ConnectionState>,
    request_id: RequestId,
    old_version: u64,
    new_version: Option<u64>,
    out: &mut Vec<TargetedEvent<R>>,
) -> BTreeSet<ConnectionIdKey> {
    let mut pending_acks = BTreeSet::new();
    for (&conn_id_raw, conn) in open_connections {
        if !conn.close_pending {
            pending_acks.insert(ConnectionIdKey(conn_id_raw));
            emit(
                out,
                conn.client,
                IdbEvent::VersionChange {
                    connection_id: ConnectionId(conn_id_raw),
                    request_id,
                    old_version,
                    new_version,
                },
            );
        }
    }
    pending_acks
}

fn find_tx_mut<R: Reply>(slot: &mut DbSlot<R>, key: TxKey) -> Option<&mut TxState<R>> {
    match &mut slot.active_tx {
        ActiveTx::None => {}
        ActiveTx::ReadOnly(map) => {
            if let Some(tx) = map.get_mut(&key) {
                return Some(tx);
            }
        }
        ActiveTx::Write(tx) => {
            if tx.key() == key {
                return Some(tx);
            }
        }
    }
    slot.pending_txs.iter_mut().find(|tx| tx.key() == key)
}

fn fail_queued_ops<R: Reply>(
    tx: &mut TxState<R>,
    error: IdbError,
    out: &mut Vec<TargetedEvent<R>>,
) {
    while let Some(QueuedOp { reply, .. }) = tx.queued_ops.pop_front() {
        let request_id = RequestId(reply.id());
        answer(
            out,
            tx.client,
            reply,
            IdbEvent::OpResult {
                transaction_id: tx.transaction_id,
                request_id,
                result: Err(error.clone()),
            },
        );
    }
}

/// Ends `tx` as its database is razed: its queued operations fail, then it
/// aborts.
fn abort_razed<R: Reply>(tx: &mut TxState<R>, error: &IdbError, out: &mut Vec<TargetedEvent<R>>) {
    fail_queued_ops(tx, error.clone(), out);
    let event = IdbEvent::TransactionAbort {
        transaction_id: tx.transaction_id,
        error: error.clone(),
    };
    end_tx(tx, out, event);
}

fn authorize_op(
    mode: IdbTransactionMode,
    scope: &BTreeSet<i64>,
    op: &TxOp,
) -> Result<(), IdbError> {
    let is_schema = matches!(
        op,
        TxOp::CreateObjectStore { .. }
            | TxOp::DeleteObjectStore { .. }
            | TxOp::RenameObjectStore { .. }
            | TxOp::CreateIndex { .. }
            | TxOp::PopulateIndex { .. }
            | TxOp::DeleteIndex { .. }
            | TxOp::RenameIndex { .. }
    );
    if is_schema && !matches!(mode, IdbTransactionMode::VersionChange) {
        return Err(IdbError::InvalidState);
    }
    let is_write = is_schema
        || matches!(
            op,
            TxOp::Put { .. }
                | TxOp::Delete { .. }
                | TxOp::Clear { .. }
                | TxOp::CursorUpdate { .. }
                | TxOp::CursorDelete { .. }
        );
    if is_write && matches!(mode, IdbTransactionMode::ReadOnly) {
        return Err(IdbError::ReadOnly);
    }
    if !matches!(mode, IdbTransactionMode::VersionChange)
        && let Some(store_id) = op_store_id(op)
        && !scope.contains(&store_id)
    {
        return Err(IdbError::NotFound);
    }
    Ok(())
}

fn op_store_id(op: &TxOp) -> Option<i64> {
    match op {
        TxOp::CreateObjectStore { .. }
        | TxOp::CursorAdvance { .. }
        | TxOp::CursorContinue { .. }
        | TxOp::CursorUpdate { .. }
        | TxOp::CursorDelete { .. } => None,
        TxOp::DeleteObjectStore { store_id }
        | TxOp::RenameObjectStore { store_id, .. }
        | TxOp::CreateIndex { store_id, .. }
        | TxOp::PopulateIndex { store_id, .. }
        | TxOp::DeleteIndex { store_id, .. }
        | TxOp::RenameIndex { store_id, .. }
        | TxOp::Put { store_id, .. }
        | TxOp::Delete { store_id, .. }
        | TxOp::Clear { store_id }
        | TxOp::ScanStoreRecords { store_id } => Some(*store_id),
        TxOp::Get { source, .. }
        | TxOp::GetKey { source, .. }
        | TxOp::GetAll { source, .. }
        | TxOp::GetAllKeys { source, .. }
        | TxOp::Count { source, .. }
        | TxOp::OpenCursor { source, .. } => Some(match source {
            QuerySource::ObjectStore { store_id } | QuerySource::Index { store_id, .. } => {
                *store_id
            }
        }),
    }
}

fn make_db_key(storage_key: String, name: &IdbString) -> DbKey {
    DbKey {
        storage_key,
        encoded_name: name.encode_sortable(),
    }
}

/// A notification, or what comes before an `open`'s answer.
fn emit<R>(out: &mut Vec<TargetedEvent<R>>, client: ClientId, event: IdbEvent) {
    out.push(TargetedEvent {
        client,
        event,
        reply: None,
    });
}

/// `event` answers the request `reply` is.
fn answer<R>(out: &mut Vec<TargetedEvent<R>>, client: ClientId, reply: R, event: IdbEvent) {
    out.push(TargetedEvent {
        client,
        event,
        reply: Some(reply),
    });
}

/// Ends `tx` with `event`: its own request's answer, or, for a
/// `versionchange` transaction, a part of its `open`'s.
fn end_tx<R>(tx: &mut TxState<R>, out: &mut Vec<TargetedEvent<R>>, event: IdbEvent) {
    match tx.reply.take() {
        Some(reply) => answer(out, tx.client, reply, event),
        None => emit(out, tx.client, event),
    }
}

fn is_client_paused(
    client: ClientId,
    client_renderers: &HashMap<ClientId, u64>,
    paused_renderers: &HashSet<u64>,
) -> bool {
    let renderer_id = client_renderers.get(&client).copied().unwrap_or(0);
    paused_renderers.contains(&renderer_id)
}

fn tx_blocked_by_pause<R>(
    tx: &TxState<R>,
    client_renderers: &HashMap<ClientId, u64>,
    paused_renderers: &HashSet<u64>,
) -> bool {
    tx.abort_requested.is_none()
        && !tx.queued_ops.is_empty()
        && is_client_paused(tx.client, client_renderers, paused_renderers)
}

fn slot_has_runnable_work<R>(
    slot: &DbSlot<R>,
    client_renderers: &HashMap<ClientId, u64>,
    paused_renderers: &HashSet<u64>,
) -> bool {
    if slot
        .open_connections
        .values()
        .any(|conn| conn.close_pending && conn.tx_count == 0)
    {
        return true;
    }
    if slot
        .pending_txs
        .iter()
        .any(|tx| tx.abort_requested.is_some())
    {
        return true;
    }
    match &slot.active_tx {
        ActiveTx::ReadOnly(map) => map.values().any(|tx| {
            tx.abort_requested.is_some()
                || (!tx.queued_ops.is_empty()
                    && !is_client_paused(tx.client, client_renderers, paused_renderers))
                || (tx.queued_ops.is_empty() && tx.commit_requested)
        }),
        ActiveTx::Write(tx) => {
            tx.abort_requested.is_some()
                || (tx.awaiting_backfill.is_none()
                    && !tx.queued_ops.is_empty()
                    && !is_client_paused(tx.client, client_renderers, paused_renderers))
                || (tx.queued_ops.is_empty()
                    && tx.awaiting_backfill.is_none()
                    && tx.commit_requested)
        }
        ActiveTx::None => {
            if slot.store.is_none() {
                return false;
            }
            let Some(front) = slot.pending_txs.front() else {
                return false;
            };
            match front.mode {
                IdbTransactionMode::ReadWrite => {
                    !tx_blocked_by_pause(front, client_renderers, paused_renderers)
                }
                IdbTransactionMode::ReadOnly => slot
                    .pending_txs
                    .iter()
                    .take_while(|tx| tx.mode == IdbTransactionMode::ReadOnly)
                    .any(|tx| !tx_blocked_by_pause(tx, client_renderers, paused_renderers)),
                IdbTransactionMode::VersionChange => false,
            }
        }
    }
}

fn tx_op_result_payload_bytes(result: &TxOpResult) -> usize {
    match result {
        TxOpResult::Unit
        | TxOpResult::Count(_)
        | TxOpResult::ObjectStoreCreated(_)
        | TxOpResult::IndexCreated(_)
        | TxOpResult::OptionalValue(None)
        | TxOpResult::OptionalRecord(None)
        | TxOpResult::OptionalKey(None)
        | TxOpResult::Cursor(None) => 0,
        TxOpResult::Key(key) | TxOpResult::OptionalKey(Some(key)) => key.as_bytes().len(),
        TxOpResult::OptionalValue(Some(val)) => val.value.len(),
        TxOpResult::OptionalRecord(Some(rec)) => {
            rec.key.as_bytes().len().saturating_add(rec.value.len())
        }
        TxOpResult::Values(vals) => vals
            .iter()
            .map(|val| val.value.len())
            .fold(0_usize, usize::saturating_add),
        TxOpResult::Records(recs) => recs
            .iter()
            .map(|rec| rec.key.as_bytes().len().saturating_add(rec.value.len()))
            .fold(0_usize, usize::saturating_add),
        TxOpResult::Keys(keys) => keys
            .iter()
            .map(|key| key.as_bytes().len())
            .fold(0_usize, usize::saturating_add),
        TxOpResult::Cursor(Some(cur)) => cur
            .key
            .as_bytes()
            .len()
            .saturating_add(cur.primary_key.as_bytes().len())
            .saturating_add(cur.value.as_ref().map_or(0, Vec::len)),
    }
}
