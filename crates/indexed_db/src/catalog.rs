//! Materialized SQLite catalog for enumerating IndexedDB databases per
//! serialized `site::StorageKey` without opening every per-database file.
//!
//! Each per-database SQLite file's `db_meta` row is the single source of truth;
//! if `Catalog` is missing or was isolated to `Catalog.corrupt`, it is rebuilt
//! by scanning valid `db-*.sqlite` files inside the profile's IndexedDB folder.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use protocol::indexed_db::{IdbDatabaseInfo, IdbString};
use sha2::{Digest, Sha256};
use sql::Database;
use sql::rusqlite::{Connection, OpenFlags, params};

use crate::IdbError;
use crate::shrink::COPY_SUFFIX;
use crate::store::{DB_SCHEMA_VERSION, read_readonly_header};

const CATALOG_NAME: &str = "Catalog";
const DB_FILE_PREFIX: &str = "db-";
const DB_FILE_SUFFIX: &str = ".sqlite";
const DELETED_MARKER: &str = ".deleted-";

const CATALOG_MIGRATIONS: &[&str] = &["CREATE TABLE databases (
        storage_key TEXT NOT NULL,
        name BLOB NOT NULL,
        version INTEGER NOT NULL,
        filename TEXT NOT NULL,
        PRIMARY KEY (storage_key, name)
    ) WITHOUT ROWID;"];

/// Computes the deterministic flat filename inside `<profile>/IndexedDB/` for a
/// `(serialized_storage_key, sortable_encoded_db_name)` pair.
pub(crate) fn filename_for(storage_key: &str, encoded_name: &[u8]) -> String {
    let mut hasher = Sha256::new();
    let sk_len = u64::try_from(storage_key.len()).unwrap_or(u64::MAX);
    hasher.update(sk_len.to_le_bytes());
    hasher.update(storage_key.as_bytes());
    hasher.update(encoded_name);
    let digest = hasher.finalize();

    let mut out = String::with_capacity(
        DB_FILE_PREFIX
            .len()
            .saturating_add(64)
            .saturating_add(DB_FILE_SUFFIX.len()),
    );
    out.push_str(DB_FILE_PREFIX);
    for byte in digest {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out.push_str(DB_FILE_SUFFIX);
    out
}

/// Builds the retired filename `db-<sha256>.deleted-<gen>.sqlite` used when
/// deleting a file-backed database that still serves active blob leases.
pub(crate) fn retired_filename_for(filename: &str, generation: u64) -> String {
    let stem = filename.strip_suffix(DB_FILE_SUFFIX).unwrap_or(filename);
    format!("{stem}{DELETED_MARKER}{generation}{DB_FILE_SUFFIX}")
}

/// Removes what an unclean shutdown left in `dir`: deleted databases kept for
/// their blobs (`db-*.deleted-*.sqlite*`), and copies being made of others
/// ([`crate::shrink`]).
pub(crate) fn sweep_leftover_files(dir: &Path) {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return,
        Err(err) => {
            tracing::warn!(dir = %dir.display(), %err, "failed to scan IndexedDB directory for leftover files");
            return;
        }
    };
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let Some(name) = name_os.to_str() else {
            continue;
        };
        if !is_retired_artifact(name) && !is_shrunk_copy(name) {
            continue;
        }
        let path = entry.path();
        if let Err(err) = std::fs::remove_file(&path)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            tracing::warn!(path = %path.display(), %err, "failed to remove leftover IndexedDB file");
        }
    }
}

fn is_retired_artifact(name: &str) -> bool {
    let Some(rest) = name.strip_prefix(DB_FILE_PREFIX) else {
        return false;
    };
    let Some((_, after)) = rest.split_once(DELETED_MARKER) else {
        return false;
    };
    after.contains(DB_FILE_SUFFIX)
}

/// A copy, or its journal.
fn is_shrunk_copy(name: &str) -> bool {
    name.strip_prefix(DB_FILE_PREFIX)
        .and_then(|rest| rest.split_once(DB_FILE_SUFFIX))
        .is_some_and(|(_, after)| after.starts_with(COPY_SUFFIX))
}

/// Removes a database file's rollback journal if present, ignoring `NotFound`.
pub(crate) fn remove_journal_file(dir: &Path, filename: &str) {
    let mut journal = dir.join(filename).into_os_string();
    journal.push("-journal");
    let path = PathBuf::from(journal);
    if let Err(err) = std::fs::remove_file(&path)
        && err.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(path = %path.display(), %err, "failed to remove IndexedDB rollback journal");
    }
}

/// Removes a per-database SQLite file and its rollback journal if present.
pub(crate) fn remove_db_files(dir: &Path, filename: &str) -> Result<(), std::io::Error> {
    let path = dir.join(filename);
    let mut journal = path.clone().into_os_string();
    journal.push("-journal");
    for file in [path, PathBuf::from(journal)] {
        match std::fs::remove_file(&file) {
            Err(err) if err.kind() != std::io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
    }
    Ok(())
}

/// Failure opening or mutating [`Catalog`].
#[derive(Debug)]
pub(crate) enum CatalogError {
    NewerSchema { version: u32, known: u32 },
    DiskFull,
    Failed(String),
}

impl From<CatalogError> for IdbError {
    fn from(err: CatalogError) -> Self {
        match err {
            CatalogError::NewerSchema { version, known } => Self::Unknown(format!(
                "IndexedDB catalog schema version {version} is newer than known {known}"
            )),
            CatalogError::DiskFull => Self::DiskFull,
            CatalogError::Failed(msg) => Self::Unknown(msg),
        }
    }
}

impl From<sql::Error> for CatalogError {
    fn from(err: sql::Error) -> Self {
        match err {
            sql::Error::Newer { version, known } => Self::NewerSchema { version, known },
            full if full.is_disk_full() => Self::DiskFull,
            other => Self::Failed(other.to_string()),
        }
    }
}

/// Lazily initialized wrapper over `<profile>/IndexedDB/Catalog`.
pub(crate) struct Catalog {
    dir: PathBuf,
    db: Database,
}

impl Catalog {
    /// Opens `<dir>/Catalog`, creating `dir` if missing. Rebuilds rows from
    /// existing `db-*.sqlite` files when `Catalog` starts at schema version 0
    /// (first run, manual removal, or `.corrupt` recovery).
    pub(crate) fn open(dir: &Path) -> Result<Self, CatalogError> {
        std::fs::create_dir_all(dir).map_err(|error| sql::Error::Io {
            path: dir.to_path_buf(),
            error,
        })?;
        let mut db = Database::open(Some(dir), CATALOG_NAME)?;
        let was_empty = db.version()? == 0;
        db.migrate(CATALOG_MIGRATIONS)?;
        let mut catalog = Self {
            dir: dir.to_path_buf(),
            db,
        };
        if was_empty {
            catalog.rebuild_from_dir();
        }
        Ok(catalog)
    }

    /// Lists all recorded committed databases (`version > 0`) for `storage_key`
    /// ordered by UTF-16 code-unit name order.
    pub(crate) fn list(&mut self, storage_key: &str) -> Result<Vec<IdbDatabaseInfo>, CatalogError> {
        let mut attempt = 0_u8;
        loop {
            match self.list_once(storage_key) {
                Ok(rows) => return Ok(rows),
                Err(err) if attempt == 0 && sql::is_corrupt(&err) => {
                    attempt = 1;
                    self.recover_corrupt(&err)?;
                }
                Err(err) => return Err(sql::Error::from(err).into()),
            }
        }
    }

    fn list_once(
        &mut self,
        storage_key: &str,
    ) -> Result<Vec<IdbDatabaseInfo>, sql::rusqlite::Error> {
        let mut stmt = self.db.connection().prepare_cached(
            "SELECT name, version FROM databases
             WHERE storage_key = ?1 AND version > 0
             ORDER BY name ASC",
        )?;
        let rows = stmt.query_map(params![storage_key], |row| {
            let encoded_name: Vec<u8> = row.get(0)?;
            let version: i64 = row.get(1)?;
            Ok((encoded_name, version))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (encoded_name, version_i64) = row?;
            let Ok(name) = IdbString::decode_sortable(&encoded_name) else {
                tracing::warn!("skipping catalog entry with invalid encoded database name");
                continue;
            };
            let Ok(version) = u64::try_from(version_i64) else {
                continue;
            };
            if version > 0 {
                out.push(IdbDatabaseInfo { name, version });
            }
        }
        Ok(out)
    }

    /// The files of `storage_key`'s databases.
    pub(crate) fn filenames(&mut self, storage_key: &str) -> Result<Vec<String>, CatalogError> {
        let mut attempt = 0_u8;
        loop {
            match self.filenames_once(storage_key) {
                Ok(filenames) => return Ok(filenames),
                Err(err) if attempt == 0 && sql::is_corrupt(&err) => {
                    attempt = 1;
                    self.recover_corrupt(&err)?;
                }
                Err(err) => return Err(sql::Error::from(err).into()),
            }
        }
    }

    fn filenames_once(&mut self, storage_key: &str) -> Result<Vec<String>, sql::rusqlite::Error> {
        let mut stmt = self
            .db
            .connection()
            .prepare_cached("SELECT filename FROM databases WHERE storage_key = ?1")?;
        let rows = stmt.query_map(params![storage_key], |row| row.get::<_, String>(0))?;
        rows.collect()
    }

    /// Inserts or updates a committed database's catalog entry.
    pub(crate) fn upsert(
        &mut self,
        storage_key: &str,
        encoded_name: &[u8],
        version: u64,
        filename: &str,
    ) -> Result<(), CatalogError> {
        let version_i64 = i64::try_from(version)
            .map_err(|_| CatalogError::Failed("database version exceeds SQLite i64".to_owned()))?;
        let mut attempt = 0_u8;
        loop {
            let res = self.db.connection().execute(
                "INSERT INTO databases (storage_key, name, version, filename)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT (storage_key, name)
                 DO UPDATE SET version = excluded.version, filename = excluded.filename
                 WHERE version != excluded.version OR filename != excluded.filename",
                params![storage_key, encoded_name, version_i64, filename],
            );
            match res {
                Ok(_) => return Ok(()),
                Err(err) if attempt == 0 && sql::is_corrupt(&err) => {
                    attempt = 1;
                    self.recover_corrupt(&err)?;
                }
                Err(err) => return Err(sql::Error::from(err).into()),
            }
        }
    }

    /// Removes a database's catalog entry if present.
    pub(crate) fn remove(
        &mut self,
        storage_key: &str,
        encoded_name: &[u8],
    ) -> Result<(), CatalogError> {
        let mut attempt = 0_u8;
        loop {
            let res = self.db.connection().execute(
                "DELETE FROM databases WHERE storage_key = ?1 AND name = ?2",
                params![storage_key, encoded_name],
            );
            match res {
                Ok(_) => return Ok(()),
                Err(err) if attempt == 0 && sql::is_corrupt(&err) => {
                    attempt = 1;
                    self.recover_corrupt(&err)?;
                }
                Err(err) => return Err(sql::Error::from(err).into()),
            }
        }
    }

    /// Removes every catalog entry for `storage_key` and returns their recorded
    /// database filenames so the caller can unlink the backing SQLite files.
    pub(crate) fn remove_for_storage_key(
        &mut self,
        storage_key: &str,
    ) -> Result<Vec<String>, CatalogError> {
        let mut attempt = 0_u8;
        loop {
            match self.remove_for_storage_key_once(storage_key) {
                Ok(filenames) => return Ok(filenames),
                Err(err) if attempt == 0 && sql::is_corrupt(&err) => {
                    attempt = 1;
                    self.recover_corrupt(&err)?;
                }
                Err(err) => return Err(sql::Error::from(err).into()),
            }
        }
    }

    fn remove_for_storage_key_once(
        &mut self,
        storage_key: &str,
    ) -> Result<Vec<String>, sql::rusqlite::Error> {
        let tx = self.db.connection().transaction()?;
        let filenames = {
            let mut stmt =
                tx.prepare_cached("SELECT filename FROM databases WHERE storage_key = ?1")?;
            let rows = stmt.query_map(params![storage_key], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };
        tx.execute(
            "DELETE FROM databases WHERE storage_key = ?1",
            params![storage_key],
        )?;
        tx.commit()?;
        Ok(filenames)
    }

    fn recover_corrupt(&mut self, cause: &sql::rusqlite::Error) -> Result<(), CatalogError> {
        tracing::warn!(%cause, dir = %self.dir.display(), "IndexedDB catalog corrupt: razing and rebuilding");
        self.db.raze()?;
        self.db.migrate(CATALOG_MIGRATIONS)?;
        self.rebuild_from_dir();
        Ok(())
    }

    fn rebuild_from_dir(&mut self) {
        let entries = match std::fs::read_dir(&self.dir) {
            Ok(entries) => entries,
            Err(err) => {
                tracing::warn!(dir = %self.dir.display(), %err, "failed to read IndexedDB directory during catalog rebuild");
                return;
            }
        };
        for entry in entries.flatten() {
            let file_name_os = entry.file_name();
            let Some(file_name) = file_name_os.to_str() else {
                continue;
            };
            if !file_name.starts_with(DB_FILE_PREFIX)
                || !file_name.ends_with(DB_FILE_SUFFIX)
                || file_name.contains(DELETED_MARKER)
            {
                continue;
            }
            let path = entry.path();
            let conn = match Connection::open_with_flags(&path, OpenFlags::SQLITE_OPEN_READ_ONLY) {
                Ok(conn) => conn,
                Err(err) => {
                    tracing::warn!(path = %path.display(), %err, "skipping unreadable IndexedDB file during catalog rebuild");
                    continue;
                }
            };
            let Some(header) = read_readonly_header(&conn, DB_SCHEMA_VERSION) else {
                continue;
            };
            if header.version == 0 {
                continue;
            }
            let expected_name = filename_for(&header.storage_key, &header.encoded_name);
            if expected_name != file_name {
                tracing::warn!(
                    path = %path.display(),
                    expected = %expected_name,
                    "skipping mismatched IndexedDB filename during catalog rebuild"
                );
                continue;
            }
            let Ok(version_i64) = i64::try_from(header.version) else {
                continue;
            };
            if let Err(err) = self.db.connection().execute(
                "INSERT OR REPLACE INTO databases (storage_key, name, version, filename)
                 VALUES (?1, ?2, ?3, ?4)",
                params![
                    header.storage_key,
                    header.encoded_name,
                    version_i64,
                    file_name
                ],
            ) {
                tracing::warn!(path = %path.display(), %err, "failed to insert rebuilt IndexedDB catalog row");
            }
        }
    }
}
