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
mod store;

pub use context::{IndexedDbContext, OnEvent};
pub use engine::IndexedDbEngine;
use protocol::indexed_db::{
    EncodedIdbKey, IdbCursorDirection, IdbDatabaseInfo, IdbDatabaseMetadata, IdbIndexMetadata,
    IdbKeyPath, IdbKeyRange, IdbObjectStoreMetadata, IdbString, IdbWireIndexKeys,
};

/// Default LRU cap on idle file-backed SQLite database connections kept open in
/// memory. Active databases and in-memory databases are never evicted.
pub const DEFAULT_MAX_IDLE_DBS: usize = 64;

/// Maximum number of live server-side cursors permitted concurrently within a
/// single transaction.
pub const MAX_CURSORS_PER_TRANSACTION: usize = 1_024;

/// Identifies one client host (renderer process) so disconnect cleans up its
/// open connections, pending open/delete requests, and active transactions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ClientId(pub u64);

/// Caller-supplied identifier correlating an asynchronous factory request or
/// transaction operation with its [`IdbEvent`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RequestId(pub u64);

/// Identifier for an opened IndexedDB database connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ConnectionId(pub u64);

/// Identifier for a transaction scheduled on a connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TransactionId(pub u64);

/// Caller-supplied identifier for a server-side live cursor scoped to one
/// transaction (automatically released when the transaction finishes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CursorId(pub u64);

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
    pub index_keys: Vec<IdbWireIndexKeys>,
    pub no_overwrite: bool,
}

/// Primary key and opaque serialized value stored in an object store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordEntry {
    pub key: EncodedIdbKey,
    pub value: Vec<u8>,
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
    OptionalValue(Option<Vec<u8>>),
    OptionalRecord(Option<RecordEntry>),
    OptionalKey(Option<EncodedIdbKey>),
    Values(Vec<Vec<u8>>),
    Keys(Vec<EncodedIdbKey>),
    Count(u64),
    Records(Vec<RecordEntry>),
    Cursor(Option<CursorEntry>),
}

/// Outbound notification targeted at a specific [`ClientId`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TargetedEvent {
    pub client: ClientId,
    pub event: IdbEvent,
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
