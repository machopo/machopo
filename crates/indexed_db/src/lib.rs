//! Browser-side IndexedDB storage engine, connection queue, transaction lock
//! scheduler, and background service thread (Chromium's
//! `content/browser/indexed_db/`).
//!
//! Each `(site::StorageKey, db_name)` maps to its own SQLite database file
//! under `<profile>/IndexedDB/db-<sha256>.sqlite` (or its own in-memory SQLite
//! connection when constructed without a directory). Values are stored as
//! opaque serialized byte blobs; this crate never touches V8 or deserializes JS
//! objects.

// Renderer IPC feeds directly into this crate inside the browser process, where
// a panic tears down every tab: every fallible indexing/unwrap site is avoided
// or justified with `#[expect(..., reason)]`.
#![warn(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::indexing_slicing,
    clippy::panic,
    clippy::unreachable
)]
#![cfg_attr(
    test,
    allow(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        clippy::cast_possible_wrap,
        clippy::unwrap_used,
        clippy::expect_used,
        clippy::indexing_slicing,
        clippy::panic,
        clippy::unreachable,
        reason = "tests"
    )
)]

mod catalog;
mod context;
mod engine;
mod pages;
mod shrink;
mod store;

pub use context::{IndexedDbContext, OnEvent, UsageDone};
pub use engine::IndexedDbEngine;
use protocol::blob::WireFileInfo;
use protocol::indexed_db::{
    EncodedIdbKey, IdbCursorDirection, IdbDatabaseInfo, IdbDatabaseMetadata, IdbIndexMetadata,
    IdbKeyPath, IdbKeyRange, IdbObjectStoreMetadata, IdbString, IdbWireIndexKeys,
    MAX_IDB_CONNECTIONS_PER_RENDERER, MAX_IDB_DATABASES_PER_STORAGE_KEY,
    MAX_IDB_DATABASES_WIRE_BYTES, MAX_IDB_INDEXES_PER_STORE, MAX_IDB_METADATA_WIRE_BYTES,
    MAX_IDB_OBJECT_STORES, MAX_IDB_OPEN_DISK_DBS,
};
pub use shrink::ShrinkJob;

/// Default LRU cap on idle file-backed SQLite database connections kept open in
/// memory. Active databases and in-memory databases are never evicted.
pub const DEFAULT_MAX_IDLE_DBS: usize = 64;

/// Default maximum queued payload bytes per renderer inside
/// [`IndexedDbContext`] before rejecting further queued work with
/// [`IdbError::PayloadTooLarge`].
pub const DEFAULT_MAX_QUEUE_BYTES_PER_RENDERER: usize = 64 * 1024 * 1024;

/// Default maximum queued operations per renderer inside [`IndexedDbContext`]
/// before rejecting further queued work with [`IdbError::PayloadTooLarge`].
pub const DEFAULT_MAX_QUEUE_OPS_PER_RENDERER: usize = 4_096;

/// Resource limits enforced by [`IndexedDbEngine`] and [`IndexedDbContext`].
///
/// Production callers use [`Self::default`], which matches the shared wire
/// constants in `protocol::indexed_db`; tests can construct smaller limits to
/// exercise exhaustion and eviction deterministically.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexedDbLimits {
    pub max_idle_dbs: usize,
    pub max_open_disk_dbs: usize,
    pub max_connections_per_renderer: usize,
    pub max_databases_per_storage_key: usize,
    pub max_databases_wire_bytes: usize,
    pub max_object_stores: usize,
    pub max_indexes_per_store: usize,
    pub max_metadata_wire_bytes: usize,
    pub max_queue_bytes_per_renderer: usize,
    pub max_queue_ops_per_renderer: usize,
    /// The most pages one database's file may have, past which SQLite says
    /// what it does of a full disk; `None` leaves it to the disk.
    pub max_database_pages: Option<u32>,
}

impl Default for IndexedDbLimits {
    fn default() -> Self {
        Self {
            max_idle_dbs: DEFAULT_MAX_IDLE_DBS,
            max_open_disk_dbs: MAX_IDB_OPEN_DISK_DBS,
            max_connections_per_renderer: MAX_IDB_CONNECTIONS_PER_RENDERER,
            max_databases_per_storage_key: MAX_IDB_DATABASES_PER_STORAGE_KEY,
            max_databases_wire_bytes: MAX_IDB_DATABASES_WIRE_BYTES,
            max_object_stores: MAX_IDB_OBJECT_STORES,
            max_indexes_per_store: MAX_IDB_INDEXES_PER_STORE,
            max_metadata_wire_bytes: MAX_IDB_METADATA_WIRE_BYTES,
            max_queue_bytes_per_renderer: DEFAULT_MAX_QUEUE_BYTES_PER_RENDERER,
            max_queue_ops_per_renderer: DEFAULT_MAX_QUEUE_OPS_PER_RENDERER,
            max_database_pages: None,
        }
    }
}

/// Maximum number of live server-side cursors permitted concurrently within a
/// single transaction.
pub const MAX_CURSORS_PER_TRANSACTION: usize = 1_024;

/// Identifies one client host (renderer process) so disconnect cleans up its
/// open connections, pending open/delete requests, and active transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ClientId(pub u64);

/// Caller-supplied identifier correlating an asynchronous factory request or
/// transaction operation with its [`IdbEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);

/// Identifier for an opened IndexedDB database connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnectionId(pub u64);

/// Identifier for a transaction scheduled on a connection: the client's
/// own number (the engine keys transactions by client and number), or one
/// the engine gives a `versionchange` transaction.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TransactionId(pub u64);

/// What answers one request: a factory request (`databases`, `open`,
/// `deleteDatabase`), an operation, or a transaction (answered by its end).
/// The engine keeps it with the request until it answers and gives it up
/// with the answer ([`TargetedEvent::reply`]); a request a client no longer
/// waits on, or one another answer answers (an operation its transaction's
/// abort ends), it forgets. Dropped otherwise, it tells the client the
/// request failed (Chromium's IndexedDB reply callbacks, wrapped to answer
/// with an error when destroyed unrun).
pub trait Reply {
    /// The request's number: a request's [`RequestId`], a transaction's
    /// [`TransactionId`].
    fn id(&self) -> u64;

    /// Ends the request with nothing said to its client.
    fn forget(self);
}

/// A request known by its number alone: dropped, it tells no one (the
/// engine's own tests, which read its answers from what it gives back).
impl Reply for u64 {
    fn id(&self) -> u64 {
        *self
    }

    fn forget(self) {}
}

/// Caller-supplied identifier for a server-side live cursor scoped to one
/// transaction (automatically released when the transaction finishes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CursorId(pub u64);

/// Monotonic identifier distinguishing one live or retired SQLite database
/// instance from a later database re-created under the same `(storage_key, name)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct DbInstanceId(pub u64);

/// One pre-fetched `Blob` / `File` payload stored alongside a record write in
/// IndexedDB schema v2. Empty payloads persist metadata only with
/// `blob_number = NULL`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobInput {
    pub content_type: String,
    pub file: Option<WireFileInfo>,
    pub data: Vec<u8>,
}

/// Metadata and active-lease coordinates returned for one `Blob` / `File` slot
/// attached to a read record.
///
/// When `blob_number` is `Some(n)`, [`IndexedDbEngine`] has incremented the
/// active reference count for `(instance_id, n)`; the caller must eventually
/// call `release_blob(instance_id, n)` exactly once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredBlobRef {
    pub instance_id: DbInstanceId,
    pub blob_number: Option<i64>,
    pub size: u64,
    pub content_type: String,
    pub file: Option<WireFileInfo>,
}

/// Opaque serialized record value paired with its out-of-band schema v2 blob
/// descriptor side table (`blobs[i]` corresponds to `slot_index = i`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredValue {
    pub value: Vec<u8>,
    pub blobs: Vec<StoredBlobRef>,
}

impl StoredValue {
    /// Wraps serialized bytes that carry no external `Blob` / `File` slots.
    #[must_use]
    pub fn inline(value: Vec<u8>) -> Self {
        Self {
            value,
            blobs: Vec::new(),
        }
    }
}

/// Domain errors mapped directly to IndexedDB `DOMException` names on the
/// renderer side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdbError {
    Security,
    Version,
    Abort,
    Constraint,
    Data,
    InvalidAccess,
    InvalidState,
    NotFound,
    ReadOnly,
    Syntax,
    TransactionInactive,
    PayloadTooLarge,
    /// The disk had no room for what was written.
    DiskFull,
    Unknown(String),
}

/// Extracted index keys supplied alongside a `put`, `add`, or cursor `update`
/// operation (the browser process does not inspect V8 serialized payloads).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexKeys {
    pub index_id: i64,
    pub keys: Vec<EncodedIdbKey>,
}

/// Write payload for `IDBObjectStore.put` (`no_overwrite = false`) and `add`
/// (`no_overwrite = true`). Index keys may contain
/// [`protocol::indexed_db::IdbWireIndexKey::GeneratedPrimaryKey`] placeholders
/// when `key` is `None`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordInput {
    pub key: Option<EncodedIdbKey>,
    pub value: Vec<u8>,
    pub blobs: Vec<BlobInput>,
    pub index_keys: Vec<IdbWireIndexKeys>,
    pub no_overwrite: bool,
}

/// Primary key, opaque serialized value, and schema v2 blob descriptors stored
/// in an object store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordEntry {
    pub key: EncodedIdbKey,
    pub value: Vec<u8>,
    pub blobs: Vec<StoredBlobRef>,
}

/// Existing record's extracted keys supplied when creating or populating an
/// index during a `versionchange` transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexBackfillEntry {
    pub primary_key: EncodedIdbKey,
    pub keys: Vec<EncodedIdbKey>,
}

/// Target object store or index for read queries and live cursors.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuerySource {
    ObjectStore { store_id: i64 },
    Index { store_id: i64, index_id: i64 },
}

/// Position yielded when opening or stepping a live cursor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CursorEntry {
    pub key: EncodedIdbKey,
    pub primary_key: EncodedIdbKey,
    pub value: Option<Vec<u8>>,
    pub blobs: Vec<StoredBlobRef>,
}

/// Single operation queued onto an IndexedDB transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxOp {
    CreateObjectStore {
        store_id: i64,
        name: IdbString,
        key_path: Option<IdbKeyPath>,
        auto_increment: bool,
    },
    DeleteObjectStore {
        store_id: i64,
    },
    RenameObjectStore {
        store_id: i64,
        new_name: IdbString,
    },
    CreateIndex {
        store_id: i64,
        index_id: i64,
        name: IdbString,
        key_path: IdbKeyPath,
        unique: bool,
        multi_entry: bool,
        backfill: Vec<IndexBackfillEntry>,
    },
    PopulateIndex {
        store_id: i64,
        index_id: i64,
        entries: Vec<IndexBackfillEntry>,
    },
    DeleteIndex {
        store_id: i64,
        index_id: i64,
    },
    RenameIndex {
        store_id: i64,
        index_id: i64,
        new_name: IdbString,
    },
    Put {
        store_id: i64,
        record: RecordInput,
    },
    Delete {
        store_id: i64,
        range: IdbKeyRange,
    },
    Clear {
        store_id: i64,
    },
    Get {
        source: QuerySource,
        range: IdbKeyRange,
    },
    GetKey {
        source: QuerySource,
        range: IdbKeyRange,
    },
    GetAll {
        source: QuerySource,
        range: IdbKeyRange,
        count: Option<u32>,
    },
    GetAllKeys {
        source: QuerySource,
        range: IdbKeyRange,
        count: Option<u32>,
    },
    Count {
        source: QuerySource,
        range: IdbKeyRange,
    },
    ScanStoreRecords {
        store_id: i64,
    },
    OpenCursor {
        cursor_id: CursorId,
        source: QuerySource,
        range: IdbKeyRange,
        direction: IdbCursorDirection,
        key_only: bool,
    },
    CursorAdvance {
        cursor_id: CursorId,
        count: u32,
    },
    CursorContinue {
        cursor_id: CursorId,
        key: Option<EncodedIdbKey>,
        primary_key: Option<EncodedIdbKey>,
    },
    CursorUpdate {
        cursor_id: CursorId,
        value: Vec<u8>,
        blobs: Vec<BlobInput>,
        index_keys: Vec<IndexKeys>,
    },
    CursorDelete {
        cursor_id: CursorId,
    },
}

/// Successful payload returned in [`IdbEvent::OpResult`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TxOpResult {
    Unit,
    ObjectStoreCreated(IdbObjectStoreMetadata),
    IndexCreated(IdbIndexMetadata),
    Key(EncodedIdbKey),
    OptionalValue(Option<StoredValue>),
    OptionalRecord(Option<RecordEntry>),
    OptionalKey(Option<EncodedIdbKey>),
    Values(Vec<StoredValue>),
    Keys(Vec<EncodedIdbKey>),
    Count(u64),
    Records(Vec<RecordEntry>),
    Cursor(Option<CursorEntry>),
}

impl TxOpResult {
    /// Visits every [`StoredBlobRef`] emitted inside this operation result in
    /// record and slot order.
    pub fn for_each_blob(&self, mut f: impl FnMut(&StoredBlobRef)) {
        match self {
            Self::OptionalValue(Some(entry)) => entry.blobs.iter().for_each(&mut f),
            Self::OptionalRecord(Some(entry)) => entry.blobs.iter().for_each(&mut f),
            Self::Values(entries) => {
                for entry in entries {
                    entry.blobs.iter().for_each(&mut f);
                }
            }
            Self::Records(entries) => {
                for entry in entries {
                    entry.blobs.iter().for_each(&mut f);
                }
            }
            Self::Cursor(Some(entry)) => entry.blobs.iter().for_each(&mut f),
            Self::Unit
            | Self::ObjectStoreCreated(_)
            | Self::IndexCreated(_)
            | Self::Key(_)
            | Self::OptionalValue(None)
            | Self::OptionalRecord(None)
            | Self::OptionalKey(_)
            | Self::Keys(_)
            | Self::Count(_)
            | Self::Cursor(None) => {}
        }
    }
}

/// Outbound notification targeted at a specific [`ClientId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetedEvent<R = u64> {
    pub client: ClientId,
    pub event: IdbEvent,
    /// The request `event` answers, given up with it; none for a
    /// notification (`VersionChange`, `ConnectionClosed`) or what comes
    /// before an `open`'s answer (`Blocked`, `UpgradeNeeded`, its
    /// `versionchange` transaction's end).
    pub reply: Option<R>,
}

/// Asynchronous reply or lifecycle notification produced by the engine.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdbEvent {
    DatabasesResult {
        request_id: RequestId,
        result: Result<Vec<IdbDatabaseInfo>, IdbError>,
    },
    VersionChange {
        connection_id: ConnectionId,
        request_id: RequestId,
        old_version: u64,
        new_version: Option<u64>,
    },
    Blocked {
        request_id: RequestId,
        old_version: u64,
        new_version: Option<u64>,
    },
    UpgradeNeeded {
        request_id: RequestId,
        connection_id: ConnectionId,
        transaction_id: TransactionId,
        old_version: u64,
        new_version: u64,
        metadata: IdbDatabaseMetadata,
    },
    OpenSuccess {
        request_id: RequestId,
        connection_id: ConnectionId,
        metadata: IdbDatabaseMetadata,
    },
    OpenError {
        request_id: RequestId,
        error: IdbError,
    },
    DeleteSuccess {
        request_id: RequestId,
        old_version: u64,
    },
    DeleteError {
        request_id: RequestId,
        error: IdbError,
    },
    OpResult {
        transaction_id: TransactionId,
        request_id: RequestId,
        result: Result<TxOpResult, IdbError>,
    },
    TransactionComplete {
        transaction_id: TransactionId,
    },
    TransactionAbort {
        transaction_id: TransactionId,
        error: IdbError,
    },
    ConnectionClosed {
        connection_id: ConnectionId,
    },
}
