//! Per-database SQLite backing store (fixed 5-table schema at
//! `PRAGMA user_version = 1`), cached metadata, per-operation `SAVEPOINT`
//! rollback, and live 4-direction cursor queries.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use protocol::blob::{BlobError, MAX_BLOB_ITEMS, WireFileInfo};
use protocol::indexed_db::{
    BoundedIdbMetadata, EncodedIdbKey, IdbCursorDirection, IdbDatabaseMetadata, IdbIndexMetadata,
    IdbKey, IdbKeyPath, IdbKeyRange, IdbObjectStoreMetadata, IdbString, IdbWireError,
    IdbWireIndexKey, IdbWireIndexKeys, KEY_GENERATOR_EXHAUSTED, MAX_IDB_INDEXES_PER_STORE,
    MAX_IDB_METADATA_WIRE_BYTES, MAX_IDB_NAME_UTF16_UNITS, MAX_IDB_OBJECT_STORES,
    MAX_IDB_RESULT_WIRE_BYTES, MAX_IPC_PAYLOAD_BYTES, MAX_KEY_GENERATOR_VALUE,
    advance_key_generator,
};
use sql::Database;
use sql::rusqlite::types::Value as SqlValue;
use sql::rusqlite::{
    Connection, ErrorCode, MAIN_DB, OpenFlags, OptionalExtension, params, params_from_iter,
};

use crate::pages::PageCounts;
use crate::{
    BlobInput, CursorEntry, CursorId, DbInstanceId, IdbError, IndexBackfillEntry, IndexKeys,
    MAX_CURSORS_PER_TRANSACTION, QuerySource, RecordEntry, RecordInput, StoredBlobRef, StoredValue,
    TxOp, TxOpResult,
};

/// Current `PRAGMA user_version` for per-database IndexedDB SQLite files.
pub(crate) const DB_SCHEMA_VERSION: u32 = 2;

const DB_MIGRATIONS: &[&str] = &[
    "
    CREATE TABLE db_meta (
        id INTEGER PRIMARY KEY CHECK (id = 1),
        storage_key TEXT NOT NULL,
        name BLOB NOT NULL,
        version INTEGER NOT NULL,
        next_store_id INTEGER NOT NULL,
        next_index_id INTEGER NOT NULL
    );
    CREATE TABLE object_stores (
        id INTEGER PRIMARY KEY,
        name BLOB NOT NULL UNIQUE,
        key_path BLOB,
        auto_increment INTEGER NOT NULL CHECK (auto_increment IN (0, 1)),
        next_key INTEGER NOT NULL
    );
    CREATE TABLE indexes (
        id INTEGER PRIMARY KEY,
        store_id INTEGER NOT NULL,
        name BLOB NOT NULL,
        key_path BLOB NOT NULL,
        is_unique INTEGER NOT NULL CHECK (is_unique IN (0, 1)),
        multi_entry INTEGER NOT NULL CHECK (multi_entry IN (0, 1)),
        UNIQUE (store_id, name)
    );
    CREATE TABLE records (
        row_id INTEGER PRIMARY KEY,
        store_id INTEGER NOT NULL,
        key BLOB NOT NULL,
        value BLOB NOT NULL,
        UNIQUE (store_id, key)
    );
    CREATE TABLE index_entries (
        index_id INTEGER NOT NULL,
        store_id INTEGER NOT NULL,
        is_unique INTEGER NOT NULL CHECK (is_unique IN (0, 1)),
        index_key BLOB NOT NULL,
        primary_key BLOB NOT NULL,
        record_row_id INTEGER NOT NULL,
        PRIMARY KEY (index_id, index_key, primary_key)
    ) WITHOUT ROWID;
    CREATE UNIQUE INDEX index_entries_unique
        ON index_entries (index_id, index_key)
        WHERE is_unique = 1;
    CREATE INDEX index_entries_by_record
        ON index_entries (record_row_id);
",
    "
    ALTER TABLE db_meta
        ADD COLUMN next_blob_number INTEGER NOT NULL DEFAULT 1;
    CREATE TABLE blobs (
        blob_number INTEGER PRIMARY KEY,
        data BLOB NOT NULL
    );
    CREATE TABLE record_blobs (
        record_row_id INTEGER NOT NULL,
        store_id INTEGER NOT NULL,
        slot_index INTEGER NOT NULL,
        blob_number INTEGER,
        size INTEGER NOT NULL,
        content_type TEXT NOT NULL,
        is_file INTEGER NOT NULL CHECK (is_file IN (0, 1)),
        file_name TEXT,
        last_modified INTEGER,
        PRIMARY KEY (record_row_id, slot_index)
    ) WITHOUT ROWID;
    CREATE INDEX record_blobs_by_store
        ON record_blobs (store_id, record_row_id);
    CREATE INDEX record_blobs_by_blob
        ON record_blobs (blob_number)
        WHERE blob_number IS NOT NULL;
",
];

/// Minimal database header read without writing during `Catalog` rebuild.
pub(crate) struct ReadonlyHeader {
    pub(crate) storage_key: String,
    pub(crate) encoded_name: Vec<u8>,
    pub(crate) version: u64,
}

/// Reads `db_meta` from an already-opened read-only SQLite connection if its
/// schema version lies within `1..=max_schema_version`.
pub(crate) fn read_readonly_header(
    conn: &Connection,
    max_schema_version: u32,
) -> Option<ReadonlyHeader> {
    let schema_version: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .ok()?;
    if !(1..=max_schema_version).contains(&schema_version) {
        return None;
    }
    let (storage_key, encoded_name, version_i64): (String, Vec<u8>, i64) = conn
        .query_row(
            "SELECT storage_key, name, version FROM db_meta WHERE id = 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()
        .ok()??;
    IdbString::decode_sortable(&encoded_name).ok()?;
    let version = u64::try_from(version_i64).ok()?;
    Some(ReadonlyHeader {
        storage_key,
        encoded_name,
        version,
    })
}

/// Failure opening a [`DatabaseStore`].
#[derive(Debug)]
pub(crate) enum OpenStoreError {
    NewerSchema(String),
    DiskFull,
    Failed(String),
}

/// Failure running a query or transaction transition against a
/// [`DatabaseStore`].
#[derive(Debug)]
pub(crate) enum StoreError {
    Idb(IdbError),
    Corrupt(String),
}

impl From<IdbError> for StoreError {
    fn from(err: IdbError) -> Self {
        Self::Idb(err)
    }
}

fn map_sqlite_err(err: sql::rusqlite::Error) -> StoreError {
    if sql::is_corrupt(&err) {
        return StoreError::Corrupt(err.to_string());
    }
    if sql::is_disk_full(&err) {
        return StoreError::Idb(IdbError::DiskFull);
    }
    if matches!(
        err,
        sql::rusqlite::Error::SqliteFailure(inner, _)
            if inner.code == ErrorCode::ConstraintViolation
    ) {
        return StoreError::Idb(IdbError::Constraint);
    }
    StoreError::Idb(IdbError::Unknown(err.to_string()))
}

#[derive(Debug, Clone)]
struct StoreRecord {
    id: i64,
    name: IdbString,
    key_path: Option<IdbKeyPath>,
    auto_increment: bool,
    next_key: i64,
    indexes: BTreeMap<i64, IdbIndexMetadata>,
}

/// Server-side live cursor position scoped to a single active transaction.
#[derive(Debug, Clone)]
pub(crate) struct CursorState {
    source: QuerySource,
    range: IdbKeyRange,
    direction: IdbCursorDirection,
    key_only: bool,
    position: Option<EncodedIdbKey>,
    object_store_position: Option<EncodedIdbKey>,
    exhausted: bool,
}

/// Per-database schema bounds enforced by [`DatabaseStore`] before committing
/// structural DDL mutations so database metadata always fits in IPC bounds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SchemaLimits {
    pub(crate) max_object_stores: usize,
    pub(crate) max_indexes_per_store: usize,
    pub(crate) max_metadata_wire_bytes: usize,
    /// [`crate::IndexedDbLimits::max_database_pages`].
    pub(crate) max_pages: Option<u32>,
}

impl Default for SchemaLimits {
    fn default() -> Self {
        Self {
            max_object_stores: MAX_IDB_OBJECT_STORES,
            max_indexes_per_store: MAX_IDB_INDEXES_PER_STORE,
            max_metadata_wire_bytes: MAX_IDB_METADATA_WIRE_BYTES,
            max_pages: None,
        }
    }
}

/// Fixed wire-framing estimate charged per result entry (covers postcard tags,
/// length varints, and struct delimiters so millions of 0-byte records fail
/// fast before exceeding [`MAX_IDB_RESULT_WIRE_BYTES`]).
const WIRE_OVERHEAD_PER_RECORD_BYTES: usize = 64;

/// Fixed wire-framing estimate charged per [`StoredBlobRef`] slot returned
/// inside a query or cursor result.
const WIRE_OVERHEAD_PER_BLOB_BYTES: usize = 64;

/// Tracks both raw payload bytes (bounded by [`MAX_IPC_PAYLOAD_BYTES`]) and
/// wire-estimated bytes including per-record / per-blob framing overhead
/// (bounded by [`MAX_IDB_RESULT_WIRE_BYTES`]).
#[derive(Default)]
struct ResultBudget {
    raw: usize,
    wire: usize,
}

impl ResultBudget {
    fn charge(&mut self, raw_bytes: usize, fixed_overhead: usize) -> Result<(), IdbError> {
        self.raw = self
            .raw
            .checked_add(raw_bytes)
            .ok_or(IdbError::PayloadTooLarge)?;
        if self.raw > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbError::PayloadTooLarge);
        }
        let wire_cost = raw_bytes
            .checked_add(fixed_overhead)
            .ok_or(IdbError::PayloadTooLarge)?;
        self.wire = self
            .wire
            .checked_add(wire_cost)
            .ok_or(IdbError::PayloadTooLarge)?;
        if self.wire > MAX_IDB_RESULT_WIRE_BYTES {
            return Err(IdbError::PayloadTooLarge);
        }
        Ok(())
    }

    fn charge_blobs(&mut self, blobs: &[StoredBlobRef]) -> Result<(), IdbError> {
        let meta_bytes = blobs_metadata_bytes(blobs).ok_or(IdbError::PayloadTooLarge)?;
        let blob_overhead = blobs
            .len()
            .checked_mul(WIRE_OVERHEAD_PER_BLOB_BYTES)
            .ok_or(IdbError::PayloadTooLarge)?;
        self.charge(meta_bytes, blob_overhead)
    }
}

/// Wraps one per-database SQLite file (or `:memory:` database) and caches its
/// metadata for fast validation and `IDBDatabaseMetadata` snapshots.
pub(crate) struct DatabaseStore {
    db: Database,
    storage_key: String,
    name: IdbString,
    encoded_name: Vec<u8>,
    committed_version: u64,
    working_version: u64,
    next_store_id: i64,
    next_index_id: i64,
    next_blob_number: i64,
    committed_next_blob_number: i64,
    stores: BTreeMap<i64, StoreRecord>,
    schema_limits: SchemaLimits,
}

/// Opens a retired on-disk schema v2 database strictly read-only without
/// creating missing files or renaming corrupt ones.
pub(crate) fn open_retired_readonly(path: &Path) -> Result<Connection, BlobError> {
    if !path.is_file() {
        return Err(BlobError::NotReadable);
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| BlobError::NotReadable)?;
    conn.busy_timeout(std::time::Duration::ZERO)
        .map_err(|_| BlobError::NotReadable)?;
    let version: u32 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|_| BlobError::NotReadable)?;
    if version != DB_SCHEMA_VERSION {
        return Err(BlobError::NotReadable);
    }
    Ok(conn)
}

/// Reads up to `max_len` bytes starting at `offset` from `blobs.data` row
/// `blob_number` using a short-lived read-only incremental `sqlite3_blob`
/// handle, failing with [`BlobError::NotReadable`] if the row is missing or
/// its byte length diverges from `expected_size`.
pub(crate) fn read_sqlite_blob_chunk(
    conn: &Connection,
    blob_number: i64,
    expected_size: u64,
    offset: u64,
    max_len: usize,
) -> Result<Vec<u8>, BlobError> {
    if offset > expected_size {
        return Err(BlobError::OutOfRange);
    }
    let blob = conn
        .blob_open(MAIN_DB, "blobs", "data", blob_number, true)
        .map_err(|_| BlobError::NotReadable)?;
    let actual_size = u64::try_from(blob.len()).map_err(|_| BlobError::NotReadable)?;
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
    let mut buf = vec![0_u8; to_read];
    blob.read_at_exact(&mut buf, start)
        .map_err(|_| BlobError::NotReadable)?;
    Ok(buf)
}

fn validate_blob_inputs(value_len: usize, blobs: &[BlobInput]) -> Result<(), IdbError> {
    if value_len > MAX_IPC_PAYLOAD_BYTES || blobs.len() > MAX_BLOB_ITEMS {
        return Err(IdbError::PayloadTooLarge);
    }
    let mut total = value_len;
    for blob in blobs {
        total = total
            .checked_add(blob.data.len())
            .ok_or(IdbError::PayloadTooLarge)?;
        if total > MAX_IPC_PAYLOAD_BYTES {
            return Err(IdbError::PayloadTooLarge);
        }
    }
    Ok(())
}

fn blobs_metadata_bytes(blobs: &[StoredBlobRef]) -> Option<usize> {
    let mut total: usize = 0;
    for blob in blobs {
        total = total.checked_add(blob.content_type.len())?;
        if let Some(file) = &blob.file {
            total = total.checked_add(file.name.len())?;
        }
    }
    Some(total)
}

fn collect_store_blob_numbers(conn: &Connection, store_id: i64) -> Result<Vec<i64>, StoreError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT blob_number FROM record_blobs
             WHERE store_id = ?1 AND blob_number IS NOT NULL",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![store_id], |row| row.get::<_, i64>(0))
        .map_err(map_sqlite_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(map_sqlite_err)?);
    }
    Ok(out)
}

fn collect_record_blob_numbers(conn: &Connection, row_id: i64) -> Result<Vec<i64>, StoreError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT blob_number FROM record_blobs
             WHERE record_row_id = ?1 AND blob_number IS NOT NULL",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![row_id], |row| row.get::<_, i64>(0))
        .map_err(map_sqlite_err)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row.map_err(map_sqlite_err)?);
    }
    Ok(out)
}

fn delete_or_defer_blobs(
    conn: &Connection,
    blob_numbers: &[i64],
    is_blob_active: &dyn Fn(i64) -> bool,
    deferred: &mut Vec<i64>,
) -> Result<(), StoreError> {
    if blob_numbers.is_empty() {
        return Ok(());
    }
    let mut del_stmt = conn
        .prepare_cached(
            "DELETE FROM blobs
             WHERE blob_number = ?1
               AND NOT EXISTS (
                   SELECT 1 FROM record_blobs WHERE blob_number = ?1
               )",
        )
        .map_err(map_sqlite_err)?;
    for &blob_number in blob_numbers {
        if is_blob_active(blob_number) {
            deferred.push(blob_number);
        } else {
            del_stmt
                .execute(params![blob_number])
                .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

fn write_record_blobs(
    conn: &Connection,
    store_id: i64,
    row_id: i64,
    blobs: &[BlobInput],
    initial_next_blob_number: i64,
) -> Result<i64, StoreError> {
    if blobs.is_empty() {
        return Ok(initial_next_blob_number);
    }
    let mut next_blob_number = initial_next_blob_number;
    let mut ins_blob = conn
        .prepare_cached("INSERT INTO blobs (blob_number, data) VALUES (?1, ?2)")
        .map_err(map_sqlite_err)?;
    let mut ins_ref = conn
        .prepare_cached(
            "INSERT INTO record_blobs
             (record_row_id, store_id, slot_index, blob_number, size, content_type, is_file, file_name, last_modified)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
        )
        .map_err(map_sqlite_err)?;
    for (slot_index, blob) in blobs.iter().enumerate() {
        let slot_i64 = i64::try_from(slot_index).map_err(|_| IdbError::PayloadTooLarge)?;
        let size_i64 = i64::try_from(blob.data.len()).map_err(|_| IdbError::PayloadTooLarge)?;
        let blob_number = if blob.data.is_empty() {
            None
        } else {
            let assigned = next_blob_number;
            next_blob_number = next_blob_number
                .checked_add(1)
                .ok_or_else(|| IdbError::Unknown("IndexedDB blob_number exhausted".to_owned()))?;
            ins_blob
                .execute(params![assigned, blob.data.as_slice()])
                .map_err(map_sqlite_err)?;
            Some(assigned)
        };
        let (is_file, file_name, last_modified) = match &blob.file {
            Some(info) => (1_i64, Some(info.name.as_str()), Some(info.last_modified)),
            None => (0_i64, None, None),
        };
        ins_ref
            .execute(params![
                row_id,
                store_id,
                slot_i64,
                blob_number,
                size_i64,
                blob.content_type.as_str(),
                is_file,
                file_name,
                last_modified,
            ])
            .map_err(map_sqlite_err)?;
    }
    if next_blob_number != initial_next_blob_number {
        conn.execute(
            "UPDATE db_meta SET next_blob_number = ?1 WHERE id = 1",
            params![next_blob_number],
        )
        .map_err(map_sqlite_err)?;
    }
    Ok(next_blob_number)
}

fn load_record_blobs(
    conn: &Connection,
    instance_id: DbInstanceId,
    row_id: i64,
) -> Result<Vec<StoredBlobRef>, StoreError> {
    let mut stmt = conn
        .prepare_cached(
            "SELECT slot_index, blob_number, size, content_type, is_file, file_name, last_modified
             FROM record_blobs
             WHERE record_row_id = ?1
             ORDER BY slot_index ASC",
        )
        .map_err(map_sqlite_err)?;
    let rows = stmt
        .query_map(params![row_id], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, i64>(4)?,
                row.get::<_, Option<String>>(5)?,
                row.get::<_, Option<i64>>(6)?,
            ))
        })
        .map_err(map_sqlite_err)?;
    let mut out = Vec::new();
    let mut expected_slot: i64 = 0;
    for row in rows {
        let (slot_index, blob_number, size_i64, content_type, is_file, file_name, last_modified) =
            row.map_err(map_sqlite_err)?;
        if slot_index != expected_slot {
            return Err(StoreError::Corrupt(
                "non-contiguous slot_index in record_blobs".to_owned(),
            ));
        }
        expected_slot = expected_slot
            .checked_add(1)
            .ok_or_else(|| StoreError::Corrupt("slot_index overflow in record_blobs".to_owned()))?;
        let size = u64::try_from(size_i64)
            .map_err(|_| StoreError::Corrupt("negative blob size in record_blobs".to_owned()))?;
        if (size == 0) != blob_number.is_none() {
            return Err(StoreError::Corrupt(
                "record_blobs nullability disagrees with blob size".to_owned(),
            ));
        }
        let file = if is_file != 0 {
            let (Some(name), Some(last_modified)) = (file_name, last_modified) else {
                return Err(StoreError::Corrupt(
                    "record_blobs file row missing name or last_modified".to_owned(),
                ));
            };
            Some(WireFileInfo {
                name,
                last_modified,
            })
        } else {
            None
        };
        out.push(StoredBlobRef {
            instance_id,
            blob_number,
            size,
            content_type,
            file,
        });
    }
    Ok(out)
}

impl DatabaseStore {
    /// Opens an existing database file (or creates an uninitialized version-0
    /// one) in `dir`, or opens a dedicated in-memory database when `dir` is
    /// `None`.
    pub(crate) fn open(
        dir: Option<&Path>,
        filename: &str,
        storage_key: &str,
        name: &IdbString,
        schema_limits: SchemaLimits,
    ) -> Result<Self, OpenStoreError> {
        let mut db = Database::open(dir, filename).map_err(map_open_err)?;
        if let Some(pages) = schema_limits.max_pages {
            db.connection()
                .pragma_update_and_check(None, "max_page_count", pages, |_| Ok(()))
                .map_err(|err| map_open_err(err.into()))?;
        }
        db.migrate(DB_MIGRATIONS).map_err(map_open_err)?;
        let encoded_name = name.encode_sortable();

        let existing: Option<(String, Vec<u8>)> = db
            .connection()
            .query_row(
                "SELECT storage_key, name FROM db_meta WHERE id = 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()
            .map_err(|err| OpenStoreError::Failed(err.to_string()))?;

        match existing {
            None => {
                db.connection()
                    .execute(
                        "INSERT INTO db_meta
                         (id, storage_key, name, version, next_store_id, next_index_id, next_blob_number)
                         VALUES (1, ?1, ?2, 0, 1, 1, 1)",
                        params![storage_key, encoded_name],
                    )
                    .map_err(|err| map_open_err(err.into()))?;
            }
            Some((disk_sk, disk_name)) => {
                if disk_sk != storage_key || disk_name != encoded_name {
                    return Err(OpenStoreError::Failed(
                        "IndexedDB file metadata does not match requested database".to_owned(),
                    ));
                }
            }
        }

        let mut store = Self {
            db,
            storage_key: storage_key.to_owned(),
            name: name.clone(),
            encoded_name,
            committed_version: 0,
            working_version: 0,
            next_store_id: 1,
            next_index_id: 1,
            next_blob_number: 1,
            committed_next_blob_number: 1,
            stores: BTreeMap::new(),
            schema_limits,
        };
        store.reload_metadata().map_err(|err| match err {
            StoreError::Corrupt(msg) | StoreError::Idb(IdbError::Unknown(msg)) => {
                OpenStoreError::Failed(msg)
            }
            StoreError::Idb(other) => OpenStoreError::Failed(format!("{other:?}")),
        })?;
        store.committed_version = store.working_version;
        Ok(store)
    }

    pub(crate) fn committed_version(&self) -> u64 {
        self.committed_version
    }

    /// How much of its file it uses; `None` if SQLite can't say.
    pub(crate) fn page_counts(&mut self) -> Option<PageCounts> {
        PageCounts::of(self.db.connection())
            .inspect_err(
                |err| tracing::warn!(%err, "failed to count an IndexedDB database's pages"),
            )
            .ok()
    }

    pub(crate) fn next_blob_number(&self) -> i64 {
        self.next_blob_number
    }

    /// Raises the in-memory blob ID floor so reopening after idle eviction
    /// never aliases a blob number still referenced by an active lease from an
    /// earlier rolled-back transaction.
    pub(crate) fn raise_next_blob_number(&mut self, floor: i64) {
        self.next_blob_number = self.next_blob_number.max(floor);
    }

    /// Deletes any rows in `blobs` no longer referenced by `record_blobs`.
    /// Must only run when no active blob lease exists for this database instance.
    pub(crate) fn sweep_orphan_blobs(&mut self) -> Result<(), StoreError> {
        self.db
            .connection()
            .execute(
                "DELETE FROM blobs
                 WHERE NOT EXISTS (
                     SELECT 1 FROM record_blobs WHERE record_blobs.blob_number = blobs.blob_number
                 )",
                [],
            )
            .map_err(map_sqlite_err)?;
        Ok(())
    }

    /// Deletes each candidate blob number no longer referenced by
    /// `record_blobs` inside a single immediate write transaction. Must only
    /// run when no IndexedDB transaction is active on this connection.
    pub(crate) fn delete_unreferenced_blobs(
        &mut self,
        blob_numbers: &[i64],
    ) -> Result<(), StoreError> {
        if blob_numbers.is_empty() {
            return Ok(());
        }
        let tx = self
            .db
            .connection()
            .transaction_with_behavior(sql::rusqlite::TransactionBehavior::Immediate)
            .map_err(map_sqlite_err)?;
        {
            let mut stmt = tx
                .prepare_cached(
                    "DELETE FROM blobs
                     WHERE blob_number = ?1
                       AND NOT EXISTS (
                           SELECT 1 FROM record_blobs WHERE blob_number = ?1
                       )",
                )
                .map_err(map_sqlite_err)?;
            for &blob_number in blob_numbers {
                stmt.execute(params![blob_number]).map_err(map_sqlite_err)?;
            }
        }
        tx.commit().map_err(map_sqlite_err)?;
        Ok(())
    }

    pub(crate) fn committed_next_blob_number(&self) -> i64 {
        self.committed_next_blob_number
    }

    /// Reads the entire contents of `blob_number` into memory when its byte
    /// length fits within `max_bytes`. Used right before rolling back a write
    /// transaction so uncommitted blobs already returned to script stay
    /// readable as immutable snapshots after `txn.abort()`.
    pub(crate) fn read_blob_all(&mut self, blob_number: i64, max_bytes: usize) -> Option<Vec<u8>> {
        let blob = self
            .db
            .connection()
            .blob_open(MAIN_DB, "blobs", "data", blob_number, true)
            .ok()?;
        let len = blob.len();
        if len > max_bytes {
            return None;
        }
        let mut buf = vec![0_u8; len];
        if len > 0 {
            blob.read_at_exact(&mut buf, 0).ok()?;
        }
        Some(buf)
    }

    /// Reads up to `max_len` bytes from row `blob_number` at `offset`.
    pub(crate) fn read_blob_chunk(
        &mut self,
        blob_number: i64,
        expected_size: u64,
        offset: u64,
        max_len: usize,
    ) -> Result<Vec<u8>, BlobError> {
        read_sqlite_blob_chunk(
            self.db.connection(),
            blob_number,
            expected_size,
            offset,
            max_len,
        )
    }

    pub(crate) fn has_store(&self, store_id: i64) -> bool {
        self.stores.contains_key(&store_id)
    }

    pub(crate) fn metadata(&self) -> IdbDatabaseMetadata {
        let mut object_stores: Vec<IdbObjectStoreMetadata> = self
            .stores
            .values()
            .map(|store| {
                let mut indexes: Vec<IdbIndexMetadata> = store.indexes.values().cloned().collect();
                indexes.sort_by(|a, b| a.name.cmp(&b.name));
                IdbObjectStoreMetadata {
                    id: store.id,
                    name: store.name.clone(),
                    key_path: store.key_path.clone(),
                    auto_increment: store.auto_increment,
                    indexes,
                }
            })
            .collect();
        object_stores.sort_by(|a, b| a.name.cmp(&b.name));
        IdbDatabaseMetadata {
            name: self.name.clone(),
            version: self.working_version,
            next_store_id: self.next_store_id,
            next_index_id: self.next_index_id,
            object_stores,
        }
    }

    fn source_needs_key_injection(&self, source: QuerySource) -> bool {
        let store_id = match source {
            QuerySource::ObjectStore { store_id } | QuerySource::Index { store_id, .. } => store_id,
        };
        self.stores
            .get(&store_id)
            .is_some_and(|s| s.auto_increment && s.key_path.is_some())
    }

    pub(crate) fn begin_read(&mut self) -> Result<(), StoreError> {
        self.db
            .connection()
            .execute_batch("BEGIN DEFERRED;")
            .map_err(map_sqlite_err)
    }

    pub(crate) fn end_read(&mut self) -> Result<(), StoreError> {
        self.db
            .connection()
            .execute_batch("ROLLBACK;")
            .map_err(map_sqlite_err)
    }

    pub(crate) fn begin_write(&mut self) -> Result<(), StoreError> {
        self.db
            .connection()
            .execute_batch("BEGIN IMMEDIATE;")
            .map_err(map_sqlite_err)?;
        self.committed_next_blob_number = self.next_blob_number;
        Ok(())
    }

    pub(crate) fn commit_write(&mut self) -> Result<(), StoreError> {
        self.db
            .connection()
            .execute_batch("COMMIT;")
            .map_err(map_sqlite_err)?;
        self.committed_version = self.working_version;
        Ok(())
    }

    /// Whether SQLite has ended the write transaction by itself, and undone
    /// it, as it may when the disk is full or fails it: what is written from
    /// here on would be a transaction of its own, kept.
    pub(crate) fn write_was_undone(&mut self) -> bool {
        self.db.connection().is_autocommit()
    }

    pub(crate) fn rollback_write(&mut self) -> Result<(), StoreError> {
        if !self.write_was_undone() {
            self.db
                .connection()
                .execute_batch("ROLLBACK;")
                .map_err(map_sqlite_err)?;
        }
        self.reload_metadata()?;
        self.committed_version = self.working_version;
        Ok(())
    }

    pub(crate) fn set_version(&mut self, version: u64) -> Result<(), StoreError> {
        let version_i64 = i64::try_from(version)
            .map_err(|_| StoreError::Idb(IdbError::Unknown("version exceeds i64".to_owned())))?;
        self.db
            .connection()
            .execute(
                "UPDATE db_meta SET version = ?1 WHERE id = 1",
                params![version_i64],
            )
            .map_err(map_sqlite_err)?;
        self.working_version = version;
        Ok(())
    }

    /// Destroys the backing file (and journal) after runtime corruption.
    pub(crate) fn raze(&mut self) {
        if let Err(err) = self.db.raze() {
            tracing::warn!(
                storage_key = %self.storage_key,
                db = %self.name.to_string_lossy(),
                %err,
                "failed to raze corrupt IndexedDB database"
            );
        }
        let _ = &self.encoded_name;
    }

    /// Executes one already-authorized [`TxOp`] inside the currently active
    /// SQLite transaction. Mutating operations run within `SAVEPOINT idb_op` so
    /// a rejected request leaves records, index entries, metadata, and
    /// `next_key` untouched when the transaction stays alive.
    pub(crate) fn execute_op(
        &mut self,
        instance_id: DbInstanceId,
        op: TxOp,
        cursors: &mut HashMap<CursorId, CursorState>,
        is_blob_active: &dyn Fn(i64) -> bool,
        deferred_gc: &mut Vec<i64>,
    ) -> Result<TxOpResult, StoreError> {
        match op {
            TxOp::CreateObjectStore {
                store_id,
                name,
                key_path,
                auto_increment,
            } => self
                .create_object_store(store_id, name, key_path, auto_increment)
                .map(TxOpResult::ObjectStoreCreated),
            TxOp::DeleteObjectStore { store_id } => self
                .delete_object_store(store_id, is_blob_active, deferred_gc)
                .map(|()| TxOpResult::Unit),
            TxOp::RenameObjectStore { store_id, new_name } => self
                .rename_object_store(store_id, new_name)
                .map(|()| TxOpResult::Unit),
            TxOp::CreateIndex {
                store_id,
                index_id,
                name,
                key_path,
                unique,
                multi_entry,
                backfill,
            } => self
                .create_index(
                    store_id,
                    index_id,
                    name,
                    key_path,
                    unique,
                    multi_entry,
                    backfill,
                )
                .map(TxOpResult::IndexCreated),
            TxOp::PopulateIndex {
                store_id,
                index_id,
                entries,
            } => self
                .populate_index(store_id, index_id, entries)
                .map(|()| TxOpResult::Unit),
            TxOp::DeleteIndex { store_id, index_id } => self
                .delete_index(store_id, index_id)
                .map(|()| TxOpResult::Unit),
            TxOp::RenameIndex {
                store_id,
                index_id,
                new_name,
            } => self
                .rename_index(store_id, index_id, new_name)
                .map(|()| TxOpResult::Unit),
            TxOp::Put { store_id, record } => self
                .put(store_id, record, is_blob_active, deferred_gc)
                .map(TxOpResult::Key),
            TxOp::Delete { store_id, range } => self
                .delete(store_id, range, is_blob_active, deferred_gc)
                .map(|()| TxOpResult::Unit),
            TxOp::Clear { store_id } => self
                .clear(store_id, is_blob_active, deferred_gc)
                .map(|()| TxOpResult::Unit),
            TxOp::Get { source, range } => {
                if self.source_needs_key_injection(source) {
                    self.get_all_records(instance_id, source, &range, Some(1))
                        .map(|mut records| TxOpResult::OptionalRecord(records.pop()))
                } else {
                    self.get(instance_id, source, &range)
                        .map(TxOpResult::OptionalValue)
                }
            }
            TxOp::GetKey { source, range } => {
                self.get_key(source, &range).map(TxOpResult::OptionalKey)
            }
            TxOp::GetAll {
                source,
                range,
                count,
            } => {
                if self.source_needs_key_injection(source) {
                    self.get_all_records(instance_id, source, &range, count)
                        .map(TxOpResult::Records)
                } else {
                    self.get_all(instance_id, source, &range, count)
                        .map(TxOpResult::Values)
                }
            }
            TxOp::GetAllKeys {
                source,
                range,
                count,
            } => self
                .get_all_keys(source, &range, count)
                .map(TxOpResult::Keys),
            TxOp::Count { source, range } => self.count(source, &range).map(TxOpResult::Count),
            TxOp::ScanStoreRecords { store_id } => self
                .scan_store_records(instance_id, store_id)
                .map(TxOpResult::Records),
            TxOp::OpenCursor {
                cursor_id,
                source,
                range,
                direction,
                key_only,
            } => self
                .open_cursor(
                    instance_id,
                    cursors,
                    cursor_id,
                    source,
                    range,
                    direction,
                    key_only,
                )
                .map(TxOpResult::Cursor),
            TxOp::CursorAdvance { cursor_id, count } => self
                .cursor_advance(instance_id, cursors, cursor_id, count)
                .map(TxOpResult::Cursor),
            TxOp::CursorContinue {
                cursor_id,
                key,
                primary_key,
            } => self
                .cursor_continue(instance_id, cursors, cursor_id, key, primary_key)
                .map(TxOpResult::Cursor),
            TxOp::CursorUpdate {
                cursor_id,
                value,
                blobs,
                index_keys,
            } => self
                .cursor_update(
                    cursors,
                    cursor_id,
                    value,
                    blobs,
                    index_keys,
                    is_blob_active,
                    deferred_gc,
                )
                .map(TxOpResult::Key),
            TxOp::CursorDelete { cursor_id } => self
                .cursor_delete(cursors, cursor_id, is_blob_active, deferred_gc)
                .map(|()| TxOpResult::Unit),
        }
    }

    fn reload_metadata(&mut self) -> Result<(), StoreError> {
        let (version_i64, next_store_id, next_index_id, next_blob_number): (i64, i64, i64, i64) =
            self.db
                .connection()
                .query_row(
                    "SELECT version, next_store_id, next_index_id, next_blob_number
                     FROM db_meta WHERE id = 1",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )
                .map_err(map_sqlite_err)?;
        let version = u64::try_from(version_i64)
            .map_err(|_| StoreError::Corrupt("negative IndexedDB version in db_meta".to_owned()))?;
        if next_store_id < 1 || next_index_id < 1 || next_blob_number < 1 {
            return Err(StoreError::Corrupt(
                "non-positive id counter in db_meta".to_owned(),
            ));
        }

        let mut stores = BTreeMap::new();
        {
            let mut stmt = self
                .db
                .connection()
                .prepare("SELECT id, name, key_path, auto_increment, next_key FROM object_stores")
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Option<Vec<u8>>>(2)?,
                        row.get::<_, i64>(3)?,
                        row.get::<_, i64>(4)?,
                    ))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (id, raw_name, raw_key_path, auto_inc_i64, next_key) =
                    row.map_err(map_sqlite_err)?;
                let name = IdbString::decode_sortable(&raw_name)
                    .map_err(|err| StoreError::Corrupt(err.to_string()))?;
                let key_path = raw_key_path
                    .as_deref()
                    .map(IdbKeyPath::decode_blob)
                    .transpose()
                    .map_err(|err| StoreError::Corrupt(err.to_string()))?;
                if !(1..=KEY_GENERATOR_EXHAUSTED).contains(&next_key) {
                    return Err(StoreError::Corrupt(
                        "key generator value out of range".to_owned(),
                    ));
                }
                stores.insert(
                    id,
                    StoreRecord {
                        id,
                        name,
                        key_path,
                        auto_increment: auto_inc_i64 != 0,
                        next_key,
                        indexes: BTreeMap::new(),
                    },
                );
            }
        }

        {
            let mut stmt = self
                .db
                .connection()
                .prepare("SELECT id, store_id, name, key_path, is_unique, multi_entry FROM indexes")
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map([], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                        row.get::<_, Vec<u8>>(3)?,
                        row.get::<_, i64>(4)?,
                        row.get::<_, i64>(5)?,
                    ))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (id, store_id, raw_name, raw_key_path, is_unique, multi_entry) =
                    row.map_err(map_sqlite_err)?;
                let Some(store) = stores.get_mut(&store_id) else {
                    return Err(StoreError::Corrupt(
                        "orphan index row referencing missing object store".to_owned(),
                    ));
                };
                let name = IdbString::decode_sortable(&raw_name)
                    .map_err(|err| StoreError::Corrupt(err.to_string()))?;
                let key_path = IdbKeyPath::decode_blob(&raw_key_path)
                    .map_err(|err| StoreError::Corrupt(err.to_string()))?;
                store.indexes.insert(
                    id,
                    IdbIndexMetadata {
                        id,
                        name,
                        key_path,
                        unique: is_unique != 0,
                        multi_entry: multi_entry != 0,
                    },
                );
            }
        }

        self.working_version = version;
        self.next_store_id = next_store_id;
        self.next_index_id = next_index_id;
        // Never move `next_blob_number` backward across a write rollback so a
        // subsequent transaction cannot alias a blob number already handed out
        // from an uncommitted read inside the aborted transaction.
        self.next_blob_number = self.next_blob_number.max(next_blob_number);
        self.stores = stores;
        Ok(())
    }

    fn with_savepoint<T>(
        &mut self,
        f: impl FnOnce(&mut Connection) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        let conn = self.db.connection();
        conn.execute_batch("SAVEPOINT idb_op;")
            .map_err(map_sqlite_err)?;
        match f(conn) {
            Ok(value) => {
                conn.execute_batch("RELEASE SAVEPOINT idb_op;")
                    .map_err(map_sqlite_err)?;
                Ok(value)
            }
            Err(err) => {
                // `ROLLBACK TO` keeps the savepoint active; always follow with `RELEASE`.
                if let Err(rb_err) =
                    conn.execute_batch("ROLLBACK TO SAVEPOINT idb_op; RELEASE SAVEPOINT idb_op;")
                    && sql::is_corrupt(&rb_err)
                {
                    return Err(StoreError::Corrupt(rb_err.to_string()));
                }
                Err(err)
            }
        }
    }

    fn check_metadata_wire_limit(&self, metadata: &IdbDatabaseMetadata) -> Result<(), StoreError> {
        let encoded =
            BoundedIdbMetadata::try_encode(metadata).map_err(|_| IdbError::PayloadTooLarge)?;
        if encoded.wire_len() > self.schema_limits.max_metadata_wire_bytes {
            return Err(IdbError::PayloadTooLarge.into());
        }
        Ok(())
    }

    fn create_object_store(
        &mut self,
        id: i64,
        name: IdbString,
        key_path: Option<IdbKeyPath>,
        auto_increment: bool,
    ) -> Result<IdbObjectStoreMetadata, StoreError> {
        if name.0.len() > MAX_IDB_NAME_UTF16_UNITS {
            return Err(IdbError::PayloadTooLarge.into());
        }
        if key_path.as_ref().is_some_and(|kp| !kp.is_within_bounds()) {
            return Err(IdbError::PayloadTooLarge.into());
        }
        if id < self.next_store_id || self.stores.contains_key(&id) {
            return Err(IdbError::Data.into());
        }
        let next_store_id = id.checked_add(1).ok_or(IdbError::Data)?;
        if let Some(kp) = &key_path {
            if !kp.is_valid() {
                return Err(IdbError::Syntax.into());
            }
            if auto_increment && !kp.is_valid_for_auto_increment() {
                return Err(IdbError::InvalidAccess.into());
            }
        }
        if self.stores.values().any(|store| store.name == name) {
            return Err(IdbError::Constraint.into());
        }
        if self.stores.len() >= self.schema_limits.max_object_stores {
            return Err(IdbError::PayloadTooLarge.into());
        }
        let mut candidate = self.metadata();
        candidate.next_store_id = next_store_id;
        candidate.object_stores.push(IdbObjectStoreMetadata {
            id,
            name: name.clone(),
            key_path: key_path.clone(),
            auto_increment,
            indexes: Vec::new(),
        });
        self.check_metadata_wire_limit(&candidate)?;
        let encoded_name = name.encode_sortable();
        let encoded_kp = key_path
            .as_ref()
            .map(IdbKeyPath::encode_blob)
            .transpose()
            .map_err(|_| IdbError::Syntax)?;
        let auto_inc_flag = i64::from(auto_increment);

        self.with_savepoint(|conn| {
            conn.execute(
                "INSERT INTO object_stores (id, name, key_path, auto_increment, next_key)
                 VALUES (?1, ?2, ?3, ?4, 1)",
                params![id, encoded_name, encoded_kp, auto_inc_flag],
            )
            .map_err(map_sqlite_err)?;
            conn.execute(
                "UPDATE db_meta SET next_store_id = ?1 WHERE id = 1",
                params![next_store_id],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })?;

        self.next_store_id = next_store_id;
        self.stores.insert(
            id,
            StoreRecord {
                id,
                name: name.clone(),
                key_path: key_path.clone(),
                auto_increment,
                next_key: 1,
                indexes: BTreeMap::new(),
            },
        );
        Ok(IdbObjectStoreMetadata {
            id,
            name,
            key_path,
            auto_increment,
            indexes: Vec::new(),
        })
    }

    fn delete_object_store(
        &mut self,
        store_id: i64,
        is_blob_active: &dyn Fn(i64) -> bool,
        deferred_gc: &mut Vec<i64>,
    ) -> Result<(), StoreError> {
        if !self.stores.contains_key(&store_id) {
            return Err(IdbError::NotFound.into());
        }
        let local_deferred = self.with_savepoint(|conn| {
            let removed = collect_store_blob_numbers(conn, store_id)?;
            conn.execute(
                "DELETE FROM record_blobs WHERE store_id = ?1",
                params![store_id],
            )
            .map_err(map_sqlite_err)?;
            let mut deferred = Vec::new();
            delete_or_defer_blobs(conn, &removed, is_blob_active, &mut deferred)?;
            conn.execute(
                "DELETE FROM index_entries WHERE store_id = ?1",
                params![store_id],
            )
            .map_err(map_sqlite_err)?;
            conn.execute("DELETE FROM indexes WHERE store_id = ?1", params![store_id])
                .map_err(map_sqlite_err)?;
            conn.execute("DELETE FROM records WHERE store_id = ?1", params![store_id])
                .map_err(map_sqlite_err)?;
            conn.execute("DELETE FROM object_stores WHERE id = ?1", params![store_id])
                .map_err(map_sqlite_err)?;
            Ok(deferred)
        })?;
        deferred_gc.extend(local_deferred);
        self.stores.remove(&store_id);
        Ok(())
    }

    fn rename_object_store(
        &mut self,
        store_id: i64,
        new_name: IdbString,
    ) -> Result<(), StoreError> {
        if new_name.0.len() > MAX_IDB_NAME_UTF16_UNITS {
            return Err(IdbError::PayloadTooLarge.into());
        }
        let Some(existing) = self.stores.get(&store_id) else {
            return Err(IdbError::NotFound.into());
        };
        if existing.name == new_name {
            return Ok(());
        }
        if self.stores.values().any(|store| store.name == new_name) {
            return Err(IdbError::Constraint.into());
        }
        let mut candidate = self.metadata();
        for store in &mut candidate.object_stores {
            if store.id == store_id {
                store.name = new_name.clone();
                break;
            }
        }
        self.check_metadata_wire_limit(&candidate)?;
        let encoded_name = new_name.encode_sortable();
        self.with_savepoint(|conn| {
            conn.execute(
                "UPDATE object_stores SET name = ?1 WHERE id = ?2",
                params![encoded_name, store_id],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })?;
        if let Some(store) = self.stores.get_mut(&store_id) {
            store.name = new_name;
        }
        Ok(())
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors the CreateIndex schema metadata fields directly"
    )]
    fn create_index(
        &mut self,
        store_id: i64,
        id: i64,
        name: IdbString,
        key_path: IdbKeyPath,
        unique: bool,
        multi_entry: bool,
        backfill: Vec<IndexBackfillEntry>,
    ) -> Result<IdbIndexMetadata, StoreError> {
        if name.0.len() > MAX_IDB_NAME_UTF16_UNITS || !key_path.is_within_bounds() {
            return Err(IdbError::PayloadTooLarge.into());
        }
        if id < self.next_index_id || self.stores.values().any(|s| s.indexes.contains_key(&id)) {
            return Err(IdbError::Data.into());
        }
        let next_index_id = id.checked_add(1).ok_or(IdbError::Data)?;
        if !key_path.is_valid() {
            return Err(IdbError::Syntax.into());
        }
        if multi_entry && matches!(key_path, IdbKeyPath::Sequence(_)) {
            return Err(IdbError::InvalidAccess.into());
        }
        let Some(store) = self.stores.get(&store_id) else {
            return Err(IdbError::NotFound.into());
        };
        if store.indexes.values().any(|index| index.name == name) {
            return Err(IdbError::Constraint.into());
        }
        if store.indexes.len() >= self.schema_limits.max_indexes_per_store {
            return Err(IdbError::PayloadTooLarge.into());
        }
        validate_backfill_entries(&backfill)?;
        let mut candidate = self.metadata();
        candidate.next_index_id = next_index_id;
        for store_meta in &mut candidate.object_stores {
            if store_meta.id == store_id {
                store_meta.indexes.push(IdbIndexMetadata {
                    id,
                    name: name.clone(),
                    key_path: key_path.clone(),
                    unique,
                    multi_entry,
                });
                break;
            }
        }
        self.check_metadata_wire_limit(&candidate)?;

        let encoded_name = name.encode_sortable();
        let encoded_kp = key_path.encode_blob().map_err(|_| IdbError::Syntax)?;
        let unique_flag = i64::from(unique);
        let multi_flag = i64::from(multi_entry);

        self.with_savepoint(|conn| {
            conn.execute(
                "INSERT INTO indexes (id, store_id, name, key_path, is_unique, multi_entry)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    id,
                    store_id,
                    encoded_name,
                    encoded_kp,
                    unique_flag,
                    multi_flag
                ],
            )
            .map_err(map_sqlite_err)?;
            conn.execute(
                "UPDATE db_meta SET next_index_id = ?1 WHERE id = 1",
                params![next_index_id],
            )
            .map_err(map_sqlite_err)?;
            insert_backfill_rows(conn, store_id, id, unique_flag, &backfill)?;
            Ok(())
        })?;

        let meta = IdbIndexMetadata {
            id,
            name,
            key_path,
            unique,
            multi_entry,
        };
        self.next_index_id = next_index_id;
        if let Some(store) = self.stores.get_mut(&store_id) {
            store.indexes.insert(id, meta.clone());
        }
        Ok(meta)
    }

    fn populate_index(
        &mut self,
        store_id: i64,
        index_id: i64,
        entries: Vec<IndexBackfillEntry>,
    ) -> Result<(), StoreError> {
        let unique_flag = {
            let Some(store) = self.stores.get(&store_id) else {
                return Err(IdbError::NotFound.into());
            };
            let Some(index) = store.indexes.get(&index_id) else {
                return Err(IdbError::NotFound.into());
            };
            i64::from(index.unique)
        };
        validate_backfill_entries(&entries)?;
        self.with_savepoint(|conn| {
            insert_backfill_rows(conn, store_id, index_id, unique_flag, &entries)
        })
    }

    fn delete_index(&mut self, store_id: i64, index_id: i64) -> Result<(), StoreError> {
        let Some(store) = self.stores.get(&store_id) else {
            return Err(IdbError::NotFound.into());
        };
        if !store.indexes.contains_key(&index_id) {
            return Err(IdbError::NotFound.into());
        }
        self.with_savepoint(|conn| {
            conn.execute(
                "DELETE FROM index_entries WHERE index_id = ?1",
                params![index_id],
            )
            .map_err(map_sqlite_err)?;
            conn.execute(
                "DELETE FROM indexes WHERE id = ?1 AND store_id = ?2",
                params![index_id, store_id],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })?;
        if let Some(store) = self.stores.get_mut(&store_id) {
            store.indexes.remove(&index_id);
        }
        Ok(())
    }

    fn rename_index(
        &mut self,
        store_id: i64,
        index_id: i64,
        new_name: IdbString,
    ) -> Result<(), StoreError> {
        if new_name.0.len() > MAX_IDB_NAME_UTF16_UNITS {
            return Err(IdbError::PayloadTooLarge.into());
        }
        let Some(store) = self.stores.get(&store_id) else {
            return Err(IdbError::NotFound.into());
        };
        let Some(existing) = store.indexes.get(&index_id) else {
            return Err(IdbError::NotFound.into());
        };
        if existing.name == new_name {
            return Ok(());
        }
        if store.indexes.values().any(|index| index.name == new_name) {
            return Err(IdbError::Constraint.into());
        }
        let mut candidate = self.metadata();
        for store_meta in &mut candidate.object_stores {
            if store_meta.id == store_id {
                for index in &mut store_meta.indexes {
                    if index.id == index_id {
                        index.name = new_name.clone();
                        break;
                    }
                }
                break;
            }
        }
        self.check_metadata_wire_limit(&candidate)?;
        let encoded_name = new_name.encode_sortable();
        self.with_savepoint(|conn| {
            conn.execute(
                "UPDATE indexes SET name = ?1 WHERE id = ?2 AND store_id = ?3",
                params![encoded_name, index_id, store_id],
            )
            .map_err(map_sqlite_err)?;
            Ok(())
        })?;
        if let Some(store) = self.stores.get_mut(&store_id)
            && let Some(index) = store.indexes.get_mut(&index_id)
        {
            index.name = new_name;
        }
        Ok(())
    }

    fn put(
        &mut self,
        store_id: i64,
        record: RecordInput,
        is_blob_active: &dyn Fn(i64) -> bool,
        deferred_gc: &mut Vec<i64>,
    ) -> Result<EncodedIdbKey, StoreError> {
        validate_blob_inputs(record.value.len(), &record.blobs)?;
        let Some(store) = self.stores.get(&store_id) else {
            return Err(IdbError::NotFound.into());
        };

        let was_generated = record.key.is_none();
        let (primary_key, next_key_update) = match record.key {
            None => {
                if !store.auto_increment {
                    return Err(IdbError::Data.into());
                }
                if store.next_key > MAX_KEY_GENERATOR_VALUE {
                    return Err(IdbError::Constraint.into());
                }
                let generated = store.next_key;
                let bumped = generated.checked_add(1).ok_or(IdbError::Constraint)?;
                #[expect(
                    clippy::cast_precision_loss,
                    reason = "generated is strictly within [1, 2^53], exact in IEEE 754 f64"
                )]
                let encoded = IdbKey::number(generated as f64)
                    .and_then(|key| key.encode())
                    .map_err(|_| IdbError::Data)?;
                (encoded, Some(bumped))
            }
            Some(key) => {
                key.validate().map_err(|_| IdbError::Data)?;
                let bumped = if store.auto_increment {
                    key.as_number()
                        .map(|num| advance_key_generator(store.next_key, num))
                        .filter(|&updated| updated != store.next_key)
                } else {
                    None
                };
                (key, bumped)
            }
        };

        // Resolve any generated primary-key placeholders and deduplicate keys
        // per index so repeated multiEntry values inside a single record
        // collapse before SQLite's unique check.
        let generated_ref = was_generated.then_some(&primary_key);
        let mut grouped_indexes: BTreeMap<i64, (i64, BTreeSet<Vec<u8>>)> = BTreeMap::new();
        for entry in &record.index_keys {
            let Some(index_meta) = store.indexes.get(&entry.index_id) else {
                return Err(IdbError::NotFound.into());
            };
            let bucket = grouped_indexes
                .entry(entry.index_id)
                .or_insert_with(|| (i64::from(index_meta.unique), BTreeSet::new()));
            for idx_key in &entry.keys {
                let resolved = idx_key
                    .resolve(generated_ref, MAX_IPC_PAYLOAD_BYTES)
                    .map_err(|err| match err {
                        IdbWireError::PayloadTooLarge => IdbError::PayloadTooLarge,
                        _ => IdbError::Data,
                    })?;
                bucket.1.insert(resolved.as_bytes().to_vec());
            }
        }
        let has_indexes = !store.indexes.is_empty();
        let pk_bytes = primary_key.as_bytes();
        let value_bytes = record.value.as_slice();
        let blobs = record.blobs.as_slice();
        let no_overwrite = record.no_overwrite;
        let initial_next_blob_number = self.next_blob_number;

        let (updated_next_blob_number, local_deferred) = self.with_savepoint(|conn| {
            let mut deferred = Vec::new();
            if let Some(new_next_key) = next_key_update {
                conn.execute(
                    "UPDATE object_stores SET next_key = ?1 WHERE id = ?2",
                    params![new_next_key, store_id],
                )
                .map_err(map_sqlite_err)?;
            }

            let existing_row_id: Option<i64> = {
                let mut stmt = conn
                    .prepare_cached("SELECT row_id FROM records WHERE store_id = ?1 AND key = ?2")
                    .map_err(map_sqlite_err)?;
                stmt.query_row(params![store_id, pk_bytes], |row| row.get(0))
                    .optional()
                    .map_err(map_sqlite_err)?
            };

            let row_id = match existing_row_id {
                Some(_) if no_overwrite => return Err(IdbError::Constraint.into()),
                Some(row_id) => {
                    let removed = collect_record_blob_numbers(conn, row_id)?;
                    let mut del_rb = conn
                        .prepare_cached("DELETE FROM record_blobs WHERE record_row_id = ?1")
                        .map_err(map_sqlite_err)?;
                    del_rb.execute(params![row_id]).map_err(map_sqlite_err)?;
                    delete_or_defer_blobs(conn, &removed, is_blob_active, &mut deferred)?;
                    if has_indexes {
                        let mut del_stmt = conn
                            .prepare_cached("DELETE FROM index_entries WHERE record_row_id = ?1")
                            .map_err(map_sqlite_err)?;
                        del_stmt.execute(params![row_id]).map_err(map_sqlite_err)?;
                    }
                    let mut upd_stmt = conn
                        .prepare_cached("UPDATE records SET value = ?1 WHERE row_id = ?2")
                        .map_err(map_sqlite_err)?;
                    upd_stmt
                        .execute(params![value_bytes, row_id])
                        .map_err(map_sqlite_err)?;
                    row_id
                }
                None => {
                    let mut ins_stmt = conn
                        .prepare_cached(
                            "INSERT INTO records (store_id, key, value) VALUES (?1, ?2, ?3)",
                        )
                        .map_err(map_sqlite_err)?;
                    ins_stmt
                        .execute(params![store_id, pk_bytes, value_bytes])
                        .map_err(map_sqlite_err)?;
                    conn.last_insert_rowid()
                }
            };

            let updated_next =
                write_record_blobs(conn, store_id, row_id, blobs, initial_next_blob_number)?;

            if !grouped_indexes.is_empty() {
                let mut ins_idx = conn
                    .prepare_cached(
                        "INSERT INTO index_entries
                         (index_id, store_id, is_unique, index_key, primary_key, record_row_id)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    )
                    .map_err(map_sqlite_err)?;
                for (index_id, (unique_flag, keys)) in &grouped_indexes {
                    for idx_key in keys {
                        ins_idx
                            .execute(params![
                                index_id,
                                store_id,
                                unique_flag,
                                idx_key.as_slice(),
                                pk_bytes,
                                row_id
                            ])
                            .map_err(map_sqlite_err)?;
                    }
                }
            }
            Ok((updated_next, deferred))
        })?;

        self.next_blob_number = self.next_blob_number.max(updated_next_blob_number);
        deferred_gc.extend(local_deferred);
        if let Some(new_next_key) = next_key_update
            && let Some(store) = self.stores.get_mut(&store_id)
        {
            store.next_key = new_next_key;
        }
        Ok(primary_key)
    }

    fn delete(
        &mut self,
        store_id: i64,
        range: IdbKeyRange,
        is_blob_active: &dyn Fn(i64) -> bool,
        deferred_gc: &mut Vec<i64>,
    ) -> Result<(), StoreError> {
        range.validate().map_err(|_| IdbError::Data)?;
        let Some(store) = self.stores.get(&store_id) else {
            return Err(IdbError::NotFound.into());
        };
        let has_indexes = !store.indexes.is_empty();
        let mut where_sql = String::from("store_id = ?1");
        let mut bind = vec![SqlValue::Integer(store_id)];
        append_range_predicates("key", &range, &mut where_sql, &mut bind);

        let local_deferred = self.with_savepoint(|conn| {
            let select_blobs_sql = format!(
                "SELECT blob_number FROM record_blobs
                 WHERE record_row_id IN (SELECT row_id FROM records WHERE {where_sql})
                   AND blob_number IS NOT NULL"
            );
            let removed = {
                let mut stmt = conn.prepare(&select_blobs_sql).map_err(map_sqlite_err)?;
                let rows = stmt
                    .query_map(params_from_iter(bind.iter().cloned()), |row| {
                        row.get::<_, i64>(0)
                    })
                    .map_err(map_sqlite_err)?;
                let mut nums = Vec::new();
                for row in rows {
                    nums.push(row.map_err(map_sqlite_err)?);
                }
                nums
            };
            let del_rb_sql = format!(
                "DELETE FROM record_blobs
                 WHERE record_row_id IN (SELECT row_id FROM records WHERE {where_sql})"
            );
            conn.execute(&del_rb_sql, params_from_iter(bind.iter().cloned()))
                .map_err(map_sqlite_err)?;
            let mut deferred = Vec::new();
            delete_or_defer_blobs(conn, &removed, is_blob_active, &mut deferred)?;
            if has_indexes {
                let idx_sql = format!(
                    "DELETE FROM index_entries
                     WHERE record_row_id IN (SELECT row_id FROM records WHERE {where_sql})"
                );
                conn.execute(&idx_sql, params_from_iter(bind.iter().cloned()))
                    .map_err(map_sqlite_err)?;
            }
            let rec_sql = format!("DELETE FROM records WHERE {where_sql}");
            conn.execute(&rec_sql, params_from_iter(bind.iter().cloned()))
                .map_err(map_sqlite_err)?;
            Ok(deferred)
        })?;
        deferred_gc.extend(local_deferred);
        Ok(())
    }

    fn clear(
        &mut self,
        store_id: i64,
        is_blob_active: &dyn Fn(i64) -> bool,
        deferred_gc: &mut Vec<i64>,
    ) -> Result<(), StoreError> {
        let Some(store) = self.stores.get(&store_id) else {
            return Err(IdbError::NotFound.into());
        };
        let has_indexes = !store.indexes.is_empty();
        let local_deferred = self.with_savepoint(|conn| {
            let removed = collect_store_blob_numbers(conn, store_id)?;
            conn.execute(
                "DELETE FROM record_blobs WHERE store_id = ?1",
                params![store_id],
            )
            .map_err(map_sqlite_err)?;
            let mut deferred = Vec::new();
            delete_or_defer_blobs(conn, &removed, is_blob_active, &mut deferred)?;
            if has_indexes {
                conn.execute(
                    "DELETE FROM index_entries WHERE store_id = ?1",
                    params![store_id],
                )
                .map_err(map_sqlite_err)?;
            }
            conn.execute("DELETE FROM records WHERE store_id = ?1", params![store_id])
                .map_err(map_sqlite_err)?;
            Ok(deferred)
        })?;
        deferred_gc.extend(local_deferred);
        Ok(())
    }

    fn get(
        &mut self,
        instance_id: DbInstanceId,
        source: QuerySource,
        range: &IdbKeyRange,
    ) -> Result<Option<StoredValue>, StoreError> {
        let mut values = self.get_all(instance_id, source, range, Some(1))?;
        Ok(values.pop())
    }

    fn get_key(
        &mut self,
        source: QuerySource,
        range: &IdbKeyRange,
    ) -> Result<Option<EncodedIdbKey>, StoreError> {
        let mut keys = self.get_all_keys(source, range, Some(1))?;
        Ok(keys.pop())
    }

    fn get_all(
        &mut self,
        instance_id: DbInstanceId,
        source: QuerySource,
        range: &IdbKeyRange,
        count: Option<u32>,
    ) -> Result<Vec<StoredValue>, StoreError> {
        range.validate().map_err(|_| IdbError::Data)?;
        self.ensure_source_exists(source)?;
        let limit = count.filter(|&c| c > 0).map(i64::from);
        let mut bind = Vec::new();
        let sql = match source {
            QuerySource::ObjectStore { store_id } => {
                bind.push(SqlValue::Integer(store_id));
                let mut where_sql = String::from("store_id = ?1");
                append_range_predicates("key", range, &mut where_sql, &mut bind);
                let mut query =
                    format!("SELECT row_id, value FROM records WHERE {where_sql} ORDER BY key ASC");
                append_limit(limit, &mut query, &mut bind);
                query
            }
            QuerySource::Index { index_id, .. } => {
                bind.push(SqlValue::Integer(index_id));
                let mut where_sql = String::from("e.index_id = ?1");
                append_range_predicates("e.index_key", range, &mut where_sql, &mut bind);
                let mut query = format!(
                    "SELECT r.row_id, r.value FROM index_entries e
                     JOIN records r ON r.row_id = e.record_row_id
                     WHERE {where_sql}
                     ORDER BY e.index_key ASC, e.primary_key ASC"
                );
                append_limit(limit, &mut query, &mut bind);
                query
            }
        };
        let conn = self.db.connection();
        let mut raw_rows = Vec::new();
        let mut budget = ResultBudget::default();
        {
            let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params_from_iter(bind), |row| {
                    Ok((row.get::<_, i64>(0)?, row.get::<_, Vec<u8>>(1)?))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (row_id, value) = row.map_err(map_sqlite_err)?;
                budget.charge(value.len(), WIRE_OVERHEAD_PER_RECORD_BYTES)?;
                raw_rows.push((row_id, value));
            }
        }
        let mut out = Vec::with_capacity(raw_rows.len());
        for (row_id, value) in raw_rows {
            let blobs = load_record_blobs(conn, instance_id, row_id)?;
            budget.charge_blobs(&blobs)?;
            out.push(StoredValue { value, blobs });
        }
        Ok(out)
    }

    fn get_all_records(
        &mut self,
        instance_id: DbInstanceId,
        source: QuerySource,
        range: &IdbKeyRange,
        count: Option<u32>,
    ) -> Result<Vec<RecordEntry>, StoreError> {
        range.validate().map_err(|_| IdbError::Data)?;
        self.ensure_source_exists(source)?;
        let limit = count.filter(|&c| c > 0).map(i64::from);
        let mut bind = Vec::new();
        let sql = match source {
            QuerySource::ObjectStore { store_id } => {
                bind.push(SqlValue::Integer(store_id));
                let mut where_sql = String::from("store_id = ?1");
                append_range_predicates("key", range, &mut where_sql, &mut bind);
                let mut query = format!(
                    "SELECT row_id, key, value FROM records WHERE {where_sql} ORDER BY key ASC"
                );
                append_limit(limit, &mut query, &mut bind);
                query
            }
            QuerySource::Index { index_id, .. } => {
                bind.push(SqlValue::Integer(index_id));
                let mut where_sql = String::from("e.index_id = ?1");
                append_range_predicates("e.index_key", range, &mut where_sql, &mut bind);
                let mut query = format!(
                    "SELECT r.row_id, r.key, r.value FROM index_entries e
                     JOIN records r ON r.row_id = e.record_row_id
                     WHERE {where_sql}
                     ORDER BY e.index_key ASC, e.primary_key ASC"
                );
                append_limit(limit, &mut query, &mut bind);
                query
            }
        };
        let conn = self.db.connection();
        let mut raw_rows = Vec::new();
        let mut budget = ResultBudget::default();
        {
            let mut stmt = conn.prepare(&sql).map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params_from_iter(bind), |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (row_id, raw_key, value) = row.map_err(map_sqlite_err)?;
                let entry_bytes = raw_key
                    .len()
                    .checked_add(value.len())
                    .ok_or(IdbError::PayloadTooLarge)?;
                budget.charge(entry_bytes, WIRE_OVERHEAD_PER_RECORD_BYTES)?;
                raw_rows.push((row_id, decode_stored_key(raw_key)?, value));
            }
        }
        let mut out = Vec::with_capacity(raw_rows.len());
        for (row_id, key, value) in raw_rows {
            let blobs = load_record_blobs(conn, instance_id, row_id)?;
            budget.charge_blobs(&blobs)?;
            out.push(RecordEntry { key, value, blobs });
        }
        Ok(out)
    }

    fn get_all_keys(
        &mut self,
        source: QuerySource,
        range: &IdbKeyRange,
        count: Option<u32>,
    ) -> Result<Vec<EncodedIdbKey>, StoreError> {
        range.validate().map_err(|_| IdbError::Data)?;
        self.ensure_source_exists(source)?;
        let limit = count.filter(|&c| c > 0).map(i64::from);
        let mut bind = Vec::new();
        let sql = match source {
            QuerySource::ObjectStore { store_id } => {
                bind.push(SqlValue::Integer(store_id));
                let mut where_sql = String::from("store_id = ?1");
                append_range_predicates("key", range, &mut where_sql, &mut bind);
                let mut query =
                    format!("SELECT key FROM records WHERE {where_sql} ORDER BY key ASC");
                append_limit(limit, &mut query, &mut bind);
                query
            }
            QuerySource::Index { index_id, .. } => {
                bind.push(SqlValue::Integer(index_id));
                let mut where_sql = String::from("index_id = ?1");
                append_range_predicates("index_key", range, &mut where_sql, &mut bind);
                let mut query = format!(
                    "SELECT primary_key FROM index_entries
                     WHERE {where_sql}
                     ORDER BY index_key ASC, primary_key ASC"
                );
                append_limit(limit, &mut query, &mut bind);
                query
            }
        };
        let mut stmt = self.db.connection().prepare(&sql).map_err(map_sqlite_err)?;
        let rows = stmt
            .query_map(params_from_iter(bind), |row| row.get::<_, Vec<u8>>(0))
            .map_err(map_sqlite_err)?;
        let mut out = Vec::new();
        let mut budget = ResultBudget::default();
        for row in rows {
            let raw = row.map_err(map_sqlite_err)?;
            budget.charge(raw.len(), WIRE_OVERHEAD_PER_RECORD_BYTES)?;
            out.push(decode_stored_key(raw)?);
        }
        Ok(out)
    }

    fn count(&mut self, source: QuerySource, range: &IdbKeyRange) -> Result<u64, StoreError> {
        range.validate().map_err(|_| IdbError::Data)?;
        self.ensure_source_exists(source)?;
        let mut bind = Vec::new();
        let sql = match source {
            QuerySource::ObjectStore { store_id } => {
                bind.push(SqlValue::Integer(store_id));
                let mut where_sql = String::from("store_id = ?1");
                append_range_predicates("key", range, &mut where_sql, &mut bind);
                format!("SELECT COUNT(*) FROM records WHERE {where_sql}")
            }
            QuerySource::Index { index_id, .. } => {
                bind.push(SqlValue::Integer(index_id));
                let mut where_sql = String::from("index_id = ?1");
                append_range_predicates("index_key", range, &mut where_sql, &mut bind);
                format!("SELECT COUNT(*) FROM index_entries WHERE {where_sql}")
            }
        };
        let raw_count: i64 = self
            .db
            .connection()
            .query_row(&sql, params_from_iter(bind), |row| row.get(0))
            .map_err(map_sqlite_err)?;
        u64::try_from(raw_count)
            .map_err(|_| StoreError::Corrupt("negative COUNT(*) from SQLite".to_owned()))
    }

    fn scan_store_records(
        &mut self,
        instance_id: DbInstanceId,
        store_id: i64,
    ) -> Result<Vec<RecordEntry>, StoreError> {
        if !self.stores.contains_key(&store_id) {
            return Err(IdbError::NotFound.into());
        }
        let conn = self.db.connection();
        let mut raw_rows = Vec::new();
        let mut budget = ResultBudget::default();
        {
            let mut stmt = conn
                .prepare_cached(
                    "SELECT row_id, key, value FROM records WHERE store_id = ?1 ORDER BY key ASC",
                )
                .map_err(map_sqlite_err)?;
            let rows = stmt
                .query_map(params![store_id], |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, Vec<u8>>(1)?,
                        row.get::<_, Vec<u8>>(2)?,
                    ))
                })
                .map_err(map_sqlite_err)?;
            for row in rows {
                let (row_id, raw_key, value) = row.map_err(map_sqlite_err)?;
                let entry_bytes = raw_key
                    .len()
                    .checked_add(value.len())
                    .ok_or(IdbError::PayloadTooLarge)?;
                budget.charge(entry_bytes, WIRE_OVERHEAD_PER_RECORD_BYTES)?;
                raw_rows.push((row_id, decode_stored_key(raw_key)?, value));
            }
        }
        let mut out = Vec::with_capacity(raw_rows.len());
        for (row_id, key, value) in raw_rows {
            let blobs = load_record_blobs(conn, instance_id, row_id)?;
            budget.charge_blobs(&blobs)?;
            out.push(RecordEntry { key, value, blobs });
        }
        Ok(out)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "mirrors OpenCursor fields plus the owning DbInstanceId"
    )]
    fn open_cursor(
        &mut self,
        instance_id: DbInstanceId,
        cursors: &mut HashMap<CursorId, CursorState>,
        cursor_id: CursorId,
        source: QuerySource,
        range: IdbKeyRange,
        direction: IdbCursorDirection,
        key_only: bool,
    ) -> Result<Option<CursorEntry>, StoreError> {
        if cursors.contains_key(&cursor_id) {
            return Err(IdbError::InvalidState.into());
        }
        if cursors.len() >= MAX_CURSORS_PER_TRANSACTION {
            return Err(IdbError::Unknown("too many open cursors".to_owned()).into());
        }
        range.validate().map_err(|_| IdbError::Data)?;
        self.ensure_source_exists(source)?;
        let mut state = CursorState {
            source,
            range,
            direction,
            key_only,
            position: None,
            object_store_position: None,
            exhausted: false,
        };
        let entry = self.iterate_cursor(instance_id, &mut state, None, None, 1)?;
        if entry.is_some() {
            cursors.insert(cursor_id, state);
        }
        Ok(entry)
    }

    fn cursor_advance(
        &mut self,
        instance_id: DbInstanceId,
        cursors: &mut HashMap<CursorId, CursorState>,
        cursor_id: CursorId,
        count: u32,
    ) -> Result<Option<CursorEntry>, StoreError> {
        if count == 0 {
            return Err(IdbError::Data.into());
        }
        let Some(mut state) = cursors.get(&cursor_id).cloned() else {
            return Err(IdbError::InvalidState.into());
        };
        if state.exhausted {
            return Err(IdbError::InvalidState.into());
        }
        self.ensure_source_exists(state.source)?;
        let entry = self.iterate_cursor(instance_id, &mut state, None, None, count)?;
        if entry.is_some() {
            cursors.insert(cursor_id, state);
        } else {
            cursors.remove(&cursor_id);
        }
        Ok(entry)
    }

    fn cursor_continue(
        &mut self,
        instance_id: DbInstanceId,
        cursors: &mut HashMap<CursorId, CursorState>,
        cursor_id: CursorId,
        key: Option<EncodedIdbKey>,
        primary_key: Option<EncodedIdbKey>,
    ) -> Result<Option<CursorEntry>, StoreError> {
        if let Some(k) = &key {
            k.validate().map_err(|_| IdbError::Data)?;
        }
        if let Some(pk) = &primary_key {
            pk.validate().map_err(|_| IdbError::Data)?;
        }
        if key.is_none() && primary_key.is_some() {
            return Err(IdbError::Data.into());
        }
        let Some(mut state) = cursors.get(&cursor_id).cloned() else {
            return Err(IdbError::InvalidState.into());
        };
        if state.exhausted {
            return Err(IdbError::InvalidState.into());
        }
        if primary_key.is_some()
            && (matches!(state.source, QuerySource::ObjectStore { .. })
                || matches!(
                    state.direction,
                    IdbCursorDirection::NextUnique | IdbCursorDirection::PrevUnique
                ))
        {
            return Err(IdbError::InvalidAccess.into());
        }
        self.ensure_source_exists(state.source)?;
        validate_cursor_target(&state, key.as_ref(), primary_key.as_ref())?;
        let entry = self.iterate_cursor(
            instance_id,
            &mut state,
            key.as_ref(),
            primary_key.as_ref(),
            1,
        )?;
        if entry.is_some() {
            cursors.insert(cursor_id, state);
        } else {
            cursors.remove(&cursor_id);
        }
        Ok(entry)
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "forwards CursorUpdate fields and active-blob GC hook to put()"
    )]
    fn cursor_update(
        &mut self,
        cursors: &HashMap<CursorId, CursorState>,
        cursor_id: CursorId,
        value: Vec<u8>,
        blobs: Vec<BlobInput>,
        index_keys: Vec<IndexKeys>,
        is_blob_active: &dyn Fn(i64) -> bool,
        deferred_gc: &mut Vec<i64>,
    ) -> Result<EncodedIdbKey, StoreError> {
        let (store_id, source, primary_key) = positioned_value_cursor(cursors, cursor_id)?;
        self.ensure_source_exists(source)?;
        let wire_index_keys = index_keys
            .into_iter()
            .map(|entry| IdbWireIndexKeys {
                index_id: entry.index_id,
                keys: entry.keys.into_iter().map(IdbWireIndexKey::Exact).collect(),
            })
            .collect();
        self.put(
            store_id,
            RecordInput {
                key: Some(primary_key),
                value,
                blobs,
                index_keys: wire_index_keys,
                no_overwrite: false,
            },
            is_blob_active,
            deferred_gc,
        )
    }

    fn cursor_delete(
        &mut self,
        cursors: &HashMap<CursorId, CursorState>,
        cursor_id: CursorId,
        is_blob_active: &dyn Fn(i64) -> bool,
        deferred_gc: &mut Vec<i64>,
    ) -> Result<(), StoreError> {
        let (store_id, source, primary_key) = positioned_value_cursor(cursors, cursor_id)?;
        self.ensure_source_exists(source)?;
        self.delete(
            store_id,
            IdbKeyRange::only(primary_key),
            is_blob_active,
            deferred_gc,
        )
    }

    fn iterate_cursor(
        &mut self,
        instance_id: DbInstanceId,
        state: &mut CursorState,
        target_key: Option<&EncodedIdbKey>,
        target_primary_key: Option<&EncodedIdbKey>,
        count: u32,
    ) -> Result<Option<CursorEntry>, StoreError> {
        let offset = i64::from(count.saturating_sub(1));
        let ascending = matches!(
            state.direction,
            IdbCursorDirection::Next | IdbCursorDirection::NextUnique
        );
        let unique = matches!(
            state.direction,
            IdbCursorDirection::NextUnique | IdbCursorDirection::PrevUnique
        );

        let found = match state.source {
            QuerySource::ObjectStore { store_id } => {
                let mut where_sql = String::from("store_id = ?1");
                let mut bind = vec![SqlValue::Integer(store_id)];
                append_range_predicates("key", &state.range, &mut where_sql, &mut bind);
                if let Some(tk) = target_key {
                    let op = if ascending { ">=" } else { "<=" };
                    let idx = push_blob(&mut bind, tk.as_bytes());
                    where_sql.push_str(&format!(" AND key {op} ?{idx}"));
                } else if let Some(pos) = &state.position {
                    let op = if ascending { ">" } else { "<" };
                    let idx = push_blob(&mut bind, pos.as_bytes());
                    where_sql.push_str(&format!(" AND key {op} ?{idx}"));
                }
                let order = if ascending { "ASC" } else { "DESC" };
                let off_idx = push_int(&mut bind, offset);
                let sql = if state.key_only {
                    format!(
                        "SELECT key FROM records WHERE {where_sql}
                         ORDER BY key {order} LIMIT 1 OFFSET ?{off_idx}"
                    )
                } else {
                    format!(
                        "SELECT row_id, key, value FROM records WHERE {where_sql}
                         ORDER BY key {order} LIMIT 1 OFFSET ?{off_idx}"
                    )
                };
                if state.key_only {
                    self.db
                        .connection()
                        .query_row(&sql, params_from_iter(bind), |row| row.get::<_, Vec<u8>>(0))
                        .optional()
                        .map_err(map_sqlite_err)?
                        .map(|k| (k.clone(), k, None))
                } else {
                    self.db
                        .connection()
                        .query_row(&sql, params_from_iter(bind), |row| {
                            Ok((
                                row.get::<_, i64>(0)?,
                                row.get::<_, Vec<u8>>(1)?,
                                row.get::<_, Vec<u8>>(2)?,
                            ))
                        })
                        .optional()
                        .map_err(map_sqlite_err)?
                        .map(|(row_id, k, v)| (k.clone(), k, Some((row_id, v))))
                }
            }
            QuerySource::Index { store_id, index_id } => {
                let mut where_sql = String::from("index_id = ?1");
                let mut bind = vec![SqlValue::Integer(index_id)];
                append_range_predicates("index_key", &state.range, &mut where_sql, &mut bind);
                if let Some(tk) = target_key {
                    if let Some(tpk) = target_primary_key {
                        let strict_op = if ascending { ">" } else { "<" };
                        let incl_op = if ascending { ">=" } else { "<=" };
                        let k_idx = push_blob(&mut bind, tk.as_bytes());
                        let pk_idx = push_blob(&mut bind, tpk.as_bytes());
                        where_sql.push_str(&format!(
                            " AND (index_key {strict_op} ?{k_idx} OR (index_key = ?{k_idx} AND primary_key {incl_op} ?{pk_idx}))"
                        ));
                    } else {
                        let incl_op = if ascending { ">=" } else { "<=" };
                        let k_idx = push_blob(&mut bind, tk.as_bytes());
                        where_sql.push_str(&format!(" AND index_key {incl_op} ?{k_idx}"));
                    }
                } else if let Some(pos) = &state.position {
                    let strict_op = if ascending { ">" } else { "<" };
                    let k_idx = push_blob(&mut bind, pos.as_bytes());
                    if unique {
                        where_sql.push_str(&format!(" AND index_key {strict_op} ?{k_idx}"));
                    } else if let Some(obj_pos) = &state.object_store_position {
                        let pk_idx = push_blob(&mut bind, obj_pos.as_bytes());
                        where_sql.push_str(&format!(
                            " AND (index_key {strict_op} ?{k_idx} OR (index_key = ?{k_idx} AND primary_key {strict_op} ?{pk_idx}))"
                        ));
                    }
                }
                let order = if ascending { "ASC" } else { "DESC" };
                let off_idx = push_int(&mut bind, offset);
                // Per W3C IndexedDB 3.0 §5.7, both `nextunique` and `prevunique`
                // yield the smallest `primary_key` for each distinct `index_key`.
                let sql = if unique {
                    format!(
                        "SELECT index_key, MIN(primary_key) FROM index_entries
                         WHERE {where_sql}
                         GROUP BY index_key
                         ORDER BY index_key {order}
                         LIMIT 1 OFFSET ?{off_idx}"
                    )
                } else {
                    format!(
                        "SELECT index_key, primary_key FROM index_entries
                         WHERE {where_sql}
                         ORDER BY index_key {order}, primary_key {order}
                         LIMIT 1 OFFSET ?{off_idx}"
                    )
                };
                let pair = self
                    .db
                    .connection()
                    .query_row(&sql, params_from_iter(bind), |row| {
                        Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?))
                    })
                    .optional()
                    .map_err(map_sqlite_err)?;
                match pair {
                    None => None,
                    Some((idx_key, pk)) if state.key_only => Some((idx_key, pk, None)),
                    Some((idx_key, pk)) => {
                        let mut val_stmt = self
                            .db
                            .connection()
                            .prepare_cached(
                                "SELECT row_id, value FROM records WHERE store_id = ?1 AND key = ?2",
                            )
                            .map_err(map_sqlite_err)?;
                        let (row_id, value): (i64, Vec<u8>) = val_stmt
                            .query_row(params![store_id, pk.as_slice()], |row| {
                                Ok((row.get(0)?, row.get(1)?))
                            })
                            .map_err(map_sqlite_err)?;
                        Some((idx_key, pk, Some((row_id, value))))
                    }
                }
            }
        };

        match found {
            None => {
                state.exhausted = true;
                state.position = None;
                state.object_store_position = None;
                Ok(None)
            }
            Some((raw_key, raw_pk, row_and_value)) => {
                let (value, blobs) = match row_and_value {
                    Some((row_id, value)) => {
                        let blobs = load_record_blobs(self.db.connection(), instance_id, row_id)?;
                        (Some(value), blobs)
                    }
                    None => (None, Vec::new()),
                };
                let mut budget = ResultBudget::default();
                let entry_raw = raw_key
                    .len()
                    .checked_add(raw_pk.len())
                    .and_then(|n| n.checked_add(value.as_ref().map_or(0, Vec::len)))
                    .ok_or(IdbError::PayloadTooLarge)?;
                budget.charge(entry_raw, WIRE_OVERHEAD_PER_RECORD_BYTES)?;
                budget.charge_blobs(&blobs)?;
                let key = decode_stored_key(raw_key)?;
                let primary_key = decode_stored_key(raw_pk)?;
                state.position = Some(key.clone());
                state.object_store_position = Some(primary_key.clone());
                Ok(Some(CursorEntry {
                    key,
                    primary_key,
                    value,
                    blobs,
                }))
            }
        }
    }

    fn ensure_source_exists(&self, source: QuerySource) -> Result<(), StoreError> {
        match source {
            QuerySource::ObjectStore { store_id } => {
                if self.stores.contains_key(&store_id) {
                    Ok(())
                } else {
                    Err(IdbError::NotFound.into())
                }
            }
            QuerySource::Index { store_id, index_id } => {
                let exists = self
                    .stores
                    .get(&store_id)
                    .is_some_and(|store| store.indexes.contains_key(&index_id));
                if exists {
                    Ok(())
                } else {
                    Err(IdbError::NotFound.into())
                }
            }
        }
    }
}

fn positioned_value_cursor(
    cursors: &HashMap<CursorId, CursorState>,
    cursor_id: CursorId,
) -> Result<(i64, QuerySource, EncodedIdbKey), StoreError> {
    let Some(cursor) = cursors.get(&cursor_id) else {
        return Err(IdbError::InvalidState.into());
    };
    if cursor.key_only || cursor.exhausted {
        return Err(IdbError::InvalidState.into());
    }
    let Some(pk) = cursor.object_store_position.clone() else {
        return Err(IdbError::InvalidState.into());
    };
    let store_id = match cursor.source {
        QuerySource::ObjectStore { store_id } | QuerySource::Index { store_id, .. } => store_id,
    };
    Ok((store_id, cursor.source, pk))
}

fn validate_cursor_target(
    state: &CursorState,
    target_key: Option<&EncodedIdbKey>,
    target_primary_key: Option<&EncodedIdbKey>,
) -> Result<(), StoreError> {
    let Some(tk) = target_key else {
        return Ok(());
    };
    let Some(pos) = state.position.as_ref() else {
        return Ok(());
    };
    let ascending = matches!(
        state.direction,
        IdbCursorDirection::Next | IdbCursorDirection::NextUnique
    );
    let valid = if let Some(tpk) = target_primary_key {
        let Some(obj_pos) = state.object_store_position.as_ref() else {
            return Err(IdbError::InvalidState.into());
        };
        if ascending {
            (tk, tpk) > (pos, obj_pos)
        } else {
            (tk, tpk) < (pos, obj_pos)
        }
    } else if ascending {
        tk > pos
    } else {
        tk < pos
    };
    if valid {
        Ok(())
    } else {
        Err(IdbError::Data.into())
    }
}

fn validate_backfill_entries(entries: &[IndexBackfillEntry]) -> Result<(), StoreError> {
    for entry in entries {
        entry.primary_key.validate().map_err(|_| IdbError::Data)?;
        for key in &entry.keys {
            key.validate().map_err(|_| IdbError::Data)?;
        }
    }
    Ok(())
}

fn insert_backfill_rows(
    conn: &mut Connection,
    store_id: i64,
    index_id: i64,
    unique_flag: i64,
    entries: &[IndexBackfillEntry],
) -> Result<(), StoreError> {
    if entries.is_empty() {
        return Ok(());
    }
    let mut find_row = conn
        .prepare_cached("SELECT row_id FROM records WHERE store_id = ?1 AND key = ?2")
        .map_err(map_sqlite_err)?;
    let mut ins_idx = conn
        .prepare_cached(
            "INSERT INTO index_entries
             (index_id, store_id, is_unique, index_key, primary_key, record_row_id)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )
        .map_err(map_sqlite_err)?;
    for entry in entries {
        let pk_bytes = entry.primary_key.as_bytes();
        let Some(row_id) = find_row
            .query_row(params![store_id, pk_bytes], |row| row.get::<_, i64>(0))
            .optional()
            .map_err(map_sqlite_err)?
        else {
            return Err(IdbError::NotFound.into());
        };
        let unique_keys: BTreeSet<&[u8]> = entry.keys.iter().map(EncodedIdbKey::as_bytes).collect();
        for idx_key in unique_keys {
            ins_idx
                .execute(params![
                    index_id,
                    store_id,
                    unique_flag,
                    idx_key,
                    pk_bytes,
                    row_id
                ])
                .map_err(map_sqlite_err)?;
        }
    }
    Ok(())
}

fn append_range_predicates(
    column: &str,
    range: &IdbKeyRange,
    where_sql: &mut String,
    bind: &mut Vec<SqlValue>,
) {
    if let Some(lower) = &range.lower {
        let op = if range.lower_open { ">" } else { ">=" };
        let idx = push_blob(bind, lower.as_bytes());
        where_sql.push_str(&format!(" AND {column} {op} ?{idx}"));
    }
    if let Some(upper) = &range.upper {
        let op = if range.upper_open { "<" } else { "<=" };
        let idx = push_blob(bind, upper.as_bytes());
        where_sql.push_str(&format!(" AND {column} {op} ?{idx}"));
    }
}

fn append_limit(limit: Option<i64>, query: &mut String, bind: &mut Vec<SqlValue>) {
    if let Some(limit) = limit {
        let idx = push_int(bind, limit);
        query.push_str(&format!(" LIMIT ?{idx}"));
    }
}

fn push_blob(bind: &mut Vec<SqlValue>, bytes: &[u8]) -> usize {
    bind.push(SqlValue::Blob(bytes.to_vec()));
    bind.len()
}

fn push_int(bind: &mut Vec<SqlValue>, value: i64) -> usize {
    bind.push(SqlValue::Integer(value));
    bind.len()
}

fn decode_stored_key(bytes: Vec<u8>) -> Result<EncodedIdbKey, StoreError> {
    EncodedIdbKey::from_validated_bytes(bytes).map_err(|err| StoreError::Corrupt(err.to_string()))
}

fn map_open_err(err: sql::Error) -> OpenStoreError {
    match err {
        sql::Error::Newer { .. } => OpenStoreError::NewerSchema(err.to_string()),
        other if other.is_disk_full() => OpenStoreError::DiskFull,
        other => OpenStoreError::Failed(other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn result_budget_allows_single_64mib_record_but_caps_empty_record_flood() {
        let mut single = ResultBudget::default();
        assert_eq!(
            single.charge(MAX_IPC_PAYLOAD_BYTES, WIRE_OVERHEAD_PER_RECORD_BYTES),
            Ok(())
        );
        assert_eq!(
            single.charge(1, WIRE_OVERHEAD_PER_RECORD_BYTES),
            Err(IdbError::PayloadTooLarge)
        );

        let mut empty_flood = ResultBudget::default();
        let max_empty = MAX_IDB_RESULT_WIRE_BYTES / WIRE_OVERHEAD_PER_RECORD_BYTES;
        for _ in 0..max_empty {
            assert_eq!(
                empty_flood.charge(0, WIRE_OVERHEAD_PER_RECORD_BYTES),
                Ok(())
            );
        }
        assert_eq!(
            empty_flood.charge(0, WIRE_OVERHEAD_PER_RECORD_BYTES),
            Err(IdbError::PayloadTooLarge)
        );

        let mut blob_flood = ResultBudget::default();
        let blob_ref = StoredBlobRef {
            instance_id: DbInstanceId(1),
            blob_number: Some(1),
            size: 1,
            content_type: String::new(),
            file: None,
        };
        let batch = vec![blob_ref; 1024];
        let mut batches = 0usize;
        while blob_flood.charge_blobs(&batch).is_ok() {
            batches += 1;
            assert!(batches <= MAX_IDB_RESULT_WIRE_BYTES / (1024 * WIRE_OVERHEAD_PER_BLOB_BYTES));
        }
        assert_eq!(
            batches,
            MAX_IDB_RESULT_WIRE_BYTES / (1024 * WIRE_OVERHEAD_PER_BLOB_BYTES)
        );
    }
}
