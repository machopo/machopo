//! The profile's `Cookies` database (Chromium's
//! `net::SQLitePersistentCookieStore`): the persistent cookies, read in all
//! at once when the network context starts and written in batches, on a
//! thread of its own so the network service's never waits on the disk.
//! Session cookies are never written.
//!
//! Values are encrypted at rest via [`CookieCryptoDelegate`] (schema v3), with
//! each row's ciphertext bound to its full unique row key via AEAD AAD and the
//! database's wrapped DEK stored in the `meta` table. Fail-closed: if the OS
//! keystore is unavailable or access is denied, existing files are left
//! untouched and cookies stay in memory; if the keystore succeeds but the
//! stored wrapped DEK fails authentication, the unreadable database is moved
//! aside as `Cookies.undecryptable` and recreated cleanly.

use std::path::Path;
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use base::memory::{self, Part};
use sql::Database;
use sql::rusqlite::{self, OptionalExtension as _, params};
use tokio::sync::oneshot;

use super::canonical_cookie::CanonicalCookie;
use super::cookie_constants::{
    CookiePriority, CookieSameSite, CookieSourceScheme, CookieSourceType,
};
use super::cookie_monster::PersistentCookieStore;
use super::cookie_partition_key::CookiePartitionKey;
use super::time::Time;
use crate::database_thread::DatabaseThread;

/// The database's file in the profile's folder (Chromium's
/// `chrome::kCookieFilename`).
const DATABASE: &str = "Cookies";

/// Backup filename used when a v3 database's wrapped DEK definitively fails
/// authentication against the OS master key (parallels `sql`'s `.corrupt`).
const UNDECRYPTABLE_BACKUP: &str = "Cookies.undecryptable";

/// Rollback journal filename accompanying `Cookies`.
const JOURNAL_FILE: &str = "Cookies-journal";

/// Key under which the wrapped per-database DEK is stored in the `meta` table.
const META_OS_CRYPT_KEY: &str = "os_crypt_key";

/// Schema version that stores encrypted cookie values (`encrypted_value`) and
/// the `meta` table without a plaintext `value` column.
const SCHEMA_VERSION_ENCRYPTED: u32 = 3;

/// Domain-separation tag for the AEAD AAD bound to every cookie row.
const ROW_AAD_DOMAIN: &[u8] = b"machopo:cookie:v1";

/// Outcome of initializing a per-database encryptor on the background
/// `CookieStore` thread.
pub enum CookieCryptoInit {
    /// Ready to encrypt/decrypt; when `wrapped_key` is `Some`, persist it into
    /// the database's `meta` table before storing any cookies.
    Ready {
        crypto: Box<dyn CookieValueCrypto>,
        wrapped_key: Option<Vec<u8>>,
    },
    /// The OS keystore is unavailable, locked, or access was denied. Leave any
    /// existing database untouched and keep cookies in memory for this session.
    Unavailable(String),
    /// The OS keystore returned a master key, but the stored `wrapped_key`
    /// failed verification (e.g. keyring entry deleted or profile copied from
    /// another machine). Move the database aside as `Cookies.undecryptable`
    /// and reinitialize with a fresh key.
    KeyMismatch(String),
}

/// Browser-provided factory for initializing cookie encryption on the
/// background `CookieStore` thread (Chromium's `net::CookieCryptoDelegate`).
pub trait CookieCryptoDelegate: Send + Sync {
    /// Unwraps an existing `wrapped_key` (if present in `meta`), or generates
    /// and wraps a fresh per-database DEK when `wrapped_key` is `None`.
    fn init(&self, wrapped_key: Option<&[u8]>) -> CookieCryptoInit;
}

/// Per-database AEAD encryptor used exclusively on the background
/// `CookieStore` thread to protect cookie values at rest.
pub trait CookieValueCrypto: Send {
    /// Encrypts `plaintext` and binds `aad` into its authentication tag.
    fn encrypt(&self, plaintext: &str, aad: &[u8]) -> Option<Vec<u8>>;
    /// Authenticates `ciphertext` against `aad` and returns the UTF-8 cookie
    /// value.
    fn decrypt(&self, ciphertext: &[u8], aad: &[u8]) -> Option<String>;
}

/// Each version of the schema, from the one before. Chromium's columns,
/// minus `has_expires`, `is_persistent` (only persistent cookies are written),
/// `last_update_utc`, and (from v3 onward) plaintext `value`. A cookie is its
/// name, domain, path and partition, as the jar has one of each; times are
/// microseconds since the Unix epoch (Chromium's, since 1601).
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE cookies (
        creation_utc INTEGER NOT NULL,
        host_key TEXT NOT NULL,
        top_frame_site_key TEXT NOT NULL,
        has_cross_site_ancestor INTEGER NOT NULL,
        name TEXT NOT NULL,
        value TEXT NOT NULL,
        path TEXT NOT NULL,
        expires_utc INTEGER NOT NULL,
        is_secure INTEGER NOT NULL,
        is_httponly INTEGER NOT NULL,
        last_access_utc INTEGER NOT NULL,
        samesite INTEGER NOT NULL,
        source_scheme INTEGER NOT NULL,
        source_port INTEGER NOT NULL,
        source_type INTEGER NOT NULL,
        UNIQUE (host_key, top_frame_site_key, has_cross_site_ancestor, name, path)
    );",
    "ALTER TABLE cookies ADD COLUMN priority INTEGER NOT NULL DEFAULT 1;",
    "DELETE FROM cookies;
     ALTER TABLE cookies DROP COLUMN value;
     ALTER TABLE cookies ADD COLUMN encrypted_value BLOB NOT NULL DEFAULT x'';
     CREATE TABLE meta (
         key TEXT PRIMARY KEY NOT NULL,
         value BLOB NOT NULL
     );",
];

/// When the batched changes are written (Chromium's `kCommitInterval` and
/// `kCommitAfterBatchSize`): `interval` after the first of a batch, or as
/// soon as there are `batch_size`, and when the store closes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct CommitOptions {
    pub(crate) interval: Duration,
    pub(crate) batch_size: usize,
}

impl Default for CommitOptions {
    /// Chromium's: 30 seconds, 512 changes.
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(30),
            batch_size: 512,
        }
    }
}

/// Which row a cookie is: its name, domain, path and partition (the
/// table's unique columns; an unpartitioned cookie's site is empty).
#[derive(Debug, Clone, PartialEq, Eq)]
struct RowKey {
    host_key: String,
    top_frame_site_key: String,
    has_cross_site_ancestor: bool,
    name: String,
    path: String,
}

impl RowKey {
    /// `cookie`'s row; none for a cookie of an opaque partition, which
    /// isn't written (no later machopo can be in that partition).
    fn of(cookie: &CanonicalCookie) -> Option<Self> {
        let (top_frame_site_key, has_cross_site_ancestor) = match cookie.partition_key() {
            Some(key) => key.serialize()?,
            None => (String::new(), false),
        };
        Some(Self {
            host_key: cookie.domain().to_owned(),
            top_frame_site_key,
            has_cross_site_ancestor,
            name: cookie.name().to_owned(),
            path: cookie.path().to_owned(),
        })
    }
}

/// Length-prefixed canonical AAD binding a cookie's ciphertext to its full
/// unique row key so ciphertext cannot be transplanted across domains, CHIPS
/// partitions, cookie names, or paths.
fn row_aad(row: &RowKey) -> Vec<u8> {
    let cap = ROW_AAD_DOMAIN
        .len()
        .saturating_add(17)
        .saturating_add(row.host_key.len())
        .saturating_add(row.top_frame_site_key.len())
        .saturating_add(row.name.len())
        .saturating_add(row.path.len());
    let mut out = Vec::with_capacity(cap);
    out.extend_from_slice(ROW_AAD_DOMAIN);
    for field in [
        row.host_key.as_bytes(),
        row.top_frame_site_key.as_bytes(),
        row.name.as_bytes(),
        row.path.as_bytes(),
    ] {
        let len = u32::try_from(field.len()).unwrap_or(u32::MAX);
        out.extend_from_slice(&len.to_le_bytes());
        out.extend_from_slice(field);
    }
    out.push(u8::from(row.has_cross_site_ancestor));
    out
}

/// A change to the database, as the thread is told of it (Chromium's
/// `PendingOperation`), and the order to close.
enum Op {
    Add(Box<CanonicalCookie>),
    UpdateAccessTime(RowKey, Time),
    Delete(RowKey),
    Close,
}

/// The jar's way to the database thread: it is told of each change to a
/// persistent cookie as it happens, and batches them.
pub(crate) struct SqlitePersistentCookieStore {
    ops: Sender<Op>,
}

impl PersistentCookieStore for SqlitePersistentCookieStore {
    fn add_cookie(&mut self, cookie: &CanonicalCookie) {
        if RowKey::of(cookie).is_some() {
            // Gone only once the thread has closed: no more is written.
            let _ = self.ops.send(Op::Add(Box::new(cookie.clone())));
        }
    }

    fn update_cookie_access_time(&mut self, cookie: &CanonicalCookie) {
        if let Some(row) = RowKey::of(cookie) {
            let _ = self
                .ops
                .send(Op::UpdateAccessTime(row, cookie.last_access_date()));
        }
    }

    fn delete_cookie(&mut self, cookie: &CanonicalCookie) {
        if let Some(row) = RowKey::of(cookie) {
            let _ = self.ops.send(Op::Delete(row));
        }
    }
}

/// The database thread, which ends (what it was told written) once this
/// is dropped, or closed: the network context's handles keep it, so the
/// last of them to go waits for the writes, wherever the jar is.
pub(crate) struct CookieStoreThread {
    ops: Sender<Op>,
    thread: DatabaseThread,
}

impl CookieStoreThread {
    /// Tells the thread to end as machopo ends, what it was told written:
    /// what the jar tells the store after is not.
    pub(crate) fn close(&self) {
        self.thread.closing();
        let _ = self.ops.send(Op::Close);
    }

    /// Whether the thread has ended by `deadline`.
    pub(crate) fn ended_by(&self, deadline: Instant) -> bool {
        self.thread.ended_by(deadline)
    }
}

impl Drop for CookieStoreThread {
    fn drop(&mut self) {
        let _ = self.ops.send(Op::Close);
        self.thread.join();
    }
}

/// The cookies read from the database, once they are.
pub(crate) type Loaded = oneshot::Receiver<Vec<CanonicalCookie>>;

/// Opens the `Cookies` database of the profile's folder `dir` on a thread
/// of its own, which initializes encryption via `crypto`, reads in every
/// persistent cookie not expired (and deletes the expired), then writes the
/// changes it is told of as `options` say: the store the jar tells them to,
/// the thread's handle, and the cookies read, once they are (none if the
/// database or keystore can't be opened: the cookies are then kept in memory
/// alone, as Chromium's are). `committed`, if given, is told how many changes
/// each commit wrote.
pub(crate) fn open(
    dir: &Path,
    options: CommitOptions,
    crypto: Arc<dyn CookieCryptoDelegate>,
    committed: Option<Sender<usize>>,
) -> std::io::Result<(SqlitePersistentCookieStore, CookieStoreThread, Loaded)> {
    let (ops, received) = mpsc::channel();
    let (loaded, loaded_rx) = oneshot::channel();
    let dir = dir.to_owned();
    let thread = DatabaseThread::spawn("CookieStore", move || {
        let _part = memory::part(Part::Storage);
        run(
            &dir,
            options,
            crypto.as_ref(),
            &received,
            loaded,
            committed.as_ref(),
        );
    })?;
    Ok((
        SqlitePersistentCookieStore { ops: ops.clone() },
        CookieStoreThread { ops, thread },
        loaded_rx,
    ))
}

fn run(
    dir: &Path,
    options: CommitOptions,
    delegate: &dyn CookieCryptoDelegate,
    ops: &Receiver<Op>,
    loaded: oneshot::Sender<Vec<CanonicalCookie>>,
    committed: Option<&Sender<usize>>,
) {
    let Some((mut database, crypto)) = open_encrypted_database(dir, delegate) else {
        let _ = loaded.send(Vec::new());
        // Until the network context goes: nothing to write them to.
        while !matches!(ops.recv(), Ok(Op::Close) | Err(_)) {}
        return;
    };
    let cookies =
        load(database.connection(), crypto.as_ref(), Time::now()).unwrap_or_else(|error| {
            tracing::warn!(%error, "couldn't read the cookie database");
            Vec::new()
        });
    // The network context may have gone already.
    let _ = loaded.send(cookies);

    let write = |database: &mut Database, pending: &mut Vec<Op>| {
        let count = pending.len();
        commit(database.connection(), crypto.as_ref(), pending);
        if count > 0
            && let Some(committed) = committed
        {
            let _ = committed.send(count);
        }
    };
    let mut pending = Vec::new();
    let mut since = Instant::now();
    loop {
        let op = if pending.is_empty() {
            ops.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            ops.recv_timeout(options.interval.saturating_sub(since.elapsed()))
        };
        match op {
            Ok(Op::Close) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => write(&mut database, &mut pending),
            Ok(op) => {
                if pending.is_empty() {
                    since = Instant::now();
                }
                pending.push(op);
                if pending.len() >= options.batch_size {
                    write(&mut database, &mut pending);
                }
            }
        }
    }
    write(&mut database, &mut pending);
}

/// Opens (or initializes / upgrades) the encrypted v3 `Cookies` database.
///
/// Ordering guarantees:
/// - Never creates or migrates a database file before `delegate.init` succeeds,
///   so an unavailable/denied keystore leaves existing files untouched.
/// - On v1/v2 -> v3 upgrade, runs `VACUUM` after clearing legacy plaintext
///   rows so deleted plaintext pages do not remain in the SQLite file.
/// - On v3 `KeyMismatch`, moves the database aside as `Cookies.undecryptable`
///   and retries fresh initialization once.
fn open_encrypted_database(
    dir: &Path,
    delegate: &dyn CookieCryptoDelegate,
) -> Option<(Database, Box<dyn CookieValueCrypto>)> {
    let db_path = dir.join(DATABASE);
    if !db_path.exists() {
        return init_fresh_database(dir, delegate);
    }

    let mut database = match Database::open(Some(dir), DATABASE) {
        Ok(database) => database,
        Err(error) => {
            tracing::warn!(%error, "couldn't open the cookie database: cookies kept in memory");
            return None;
        }
    };

    let version = match database.version() {
        Ok(version) => version,
        Err(error) => {
            tracing::warn!(%error, "couldn't read cookie database schema version: cookies kept in memory");
            return None;
        }
    };

    if version > SCHEMA_VERSION_ENCRYPTED {
        tracing::warn!(
            version,
            known = SCHEMA_VERSION_ENCRYPTED,
            "cookie database schema is newer than supported: cookies kept in memory"
        );
        return None;
    }

    if version < SCHEMA_VERSION_ENCRYPTED {
        // Check the keystore BEFORE migrating so a denied/unavailable keystore
        // never wipes an existing v1/v2 file.
        let (crypto, wrapped) = match delegate.init(None) {
            CookieCryptoInit::Ready {
                crypto,
                wrapped_key: Some(wrapped),
            } => (crypto, wrapped),
            CookieCryptoInit::Ready {
                wrapped_key: None, ..
            } => {
                tracing::warn!(
                    "cookie crypto delegate returned no wrapped key for fresh v3 schema: cookies kept in memory"
                );
                return None;
            }
            CookieCryptoInit::Unavailable(reason) => {
                tracing::warn!(%reason, "cookie keystore unavailable; preserving existing database and keeping cookies in memory");
                return None;
            }
            CookieCryptoInit::KeyMismatch(reason) => {
                tracing::warn!(%reason, "unexpected key mismatch during fresh cookie init: cookies kept in memory");
                return None;
            }
        };
        if let Err(error) = database.migrate(MIGRATIONS) {
            tracing::warn!(%error, "couldn't migrate the cookie database: cookies kept in memory");
            return None;
        }
        if let Err(error) = write_wrapped_key(database.connection(), &wrapped) {
            tracing::warn!(%error, "couldn't persist cookie encryption key: cookies kept in memory");
            return None;
        }
        if version > 0
            && let Err(error) = database.connection().execute_batch("VACUUM;")
        {
            tracing::warn!(%error, "couldn't VACUUM cookie database after legacy plaintext wipe");
        }
        return Some((database, crypto));
    }

    // Existing v3 database: read the wrapped DEK from `meta`.
    let stored = match read_wrapped_key(database.connection()) {
        Ok(stored) => stored,
        Err(error) => {
            tracing::warn!(%error, "couldn't read cookie encryption metadata: cookies kept in memory");
            return None;
        }
    };

    // If the DB already contains encrypted rows but `meta` is missing its key,
    // treat as KeyMismatch so we preserve it as `.undecryptable` and recreate.
    let missing_key_with_rows = stored.is_none()
        && database
            .connection()
            .query_row("SELECT EXISTS(SELECT 1 FROM cookies)", [], |row| {
                row.get::<_, bool>(0)
            })
            .unwrap_or(false);

    let init_result = if missing_key_with_rows {
        CookieCryptoInit::KeyMismatch(
            "v3 cookie database has rows but no wrapped key in meta".to_owned(),
        )
    } else {
        delegate.init(stored.as_deref())
    };

    match init_result {
        CookieCryptoInit::Ready {
            crypto,
            wrapped_key,
        } => {
            if let Some(wrapped) = wrapped_key
                && let Err(error) = write_wrapped_key(database.connection(), &wrapped)
            {
                tracing::warn!(%error, "couldn't persist cookie encryption key: cookies kept in memory");
                return None;
            }
            Some((database, crypto))
        }
        CookieCryptoInit::Unavailable(reason) => {
            tracing::warn!(%reason, "cookie keystore unavailable; preserving existing database and keeping cookies in memory");
            None
        }
        CookieCryptoInit::KeyMismatch(reason) => {
            tracing::warn!(
                %reason,
                "stored cookie encryption key failed verification; moving database aside as {UNDECRYPTABLE_BACKUP} and recreating"
            );
            // Drop the exclusive connection before renaming the file (required on Windows).
            drop(database);
            if let Err(error) = move_aside_undecryptable(dir) {
                tracing::warn!(%error, "couldn't move aside undecryptable cookie database: cookies kept in memory");
                return None;
            }
            init_fresh_database(dir, delegate)
        }
    }
}

/// Initializes a brand-new v3 encrypted `Cookies` database after verifying the
/// keystore can provide a fresh DEK.
fn init_fresh_database(
    dir: &Path,
    delegate: &dyn CookieCryptoDelegate,
) -> Option<(Database, Box<dyn CookieValueCrypto>)> {
    let (crypto, wrapped) = match delegate.init(None) {
        CookieCryptoInit::Ready {
            crypto,
            wrapped_key: Some(wrapped),
        } => (crypto, wrapped),
        CookieCryptoInit::Ready {
            wrapped_key: None, ..
        } => {
            tracing::warn!(
                "cookie crypto delegate returned no wrapped key for new database: cookies kept in memory"
            );
            return None;
        }
        CookieCryptoInit::Unavailable(reason) => {
            tracing::warn!(%reason, "cookie keystore unavailable: cookies kept in memory");
            return None;
        }
        CookieCryptoInit::KeyMismatch(reason) => {
            tracing::warn!(%reason, "unexpected key mismatch creating cookie database: cookies kept in memory");
            return None;
        }
    };
    let mut database = match Database::open(Some(dir), DATABASE) {
        Ok(database) => database,
        Err(error) => {
            tracing::warn!(%error, "couldn't open the cookie database: cookies kept in memory");
            return None;
        }
    };
    if let Err(error) = database.migrate(MIGRATIONS) {
        tracing::warn!(%error, "couldn't migrate the cookie database: cookies kept in memory");
        return None;
    }
    if let Err(error) = write_wrapped_key(database.connection(), &wrapped) {
        tracing::warn!(%error, "couldn't persist cookie encryption key: cookies kept in memory");
        return None;
    }
    Some((database, crypto))
}

fn read_wrapped_key(connection: &rusqlite::Connection) -> rusqlite::Result<Option<Vec<u8>>> {
    connection
        .query_row(
            "SELECT value FROM meta WHERE key = ?1",
            params![META_OS_CRYPT_KEY],
            |row| row.get::<_, Vec<u8>>(0),
        )
        .optional()
}

fn write_wrapped_key(connection: &rusqlite::Connection, wrapped: &[u8]) -> rusqlite::Result<usize> {
    connection.execute(
        "INSERT OR REPLACE INTO meta (key, value) VALUES (?1, ?2)",
        params![META_OS_CRYPT_KEY, wrapped],
    )
}

fn move_aside_undecryptable(dir: &Path) -> std::io::Result<()> {
    let path = dir.join(DATABASE);
    let backup = dir.join(UNDECRYPTABLE_BACKUP);
    // On Windows, `rename` fails with `AlreadyExists` if the destination exists.
    match std::fs::remove_file(&backup) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    std::fs::rename(&path, &backup)?;
    let journal = dir.join(JOURNAL_FILE);
    match std::fs::remove_file(&journal) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    Ok(())
}

/// Deletes the cookies expired by `now` and reads the others
/// (`LoadCookiesForKey` of every key, `MakeCookiesFromSQLStatement`): a row
/// whose ciphertext fails authentication or that isn't a cookie `create` could
/// have made is left out.
fn load(
    connection: &mut rusqlite::Connection,
    crypto: &dyn CookieValueCrypto,
    now: Time,
) -> rusqlite::Result<Vec<CanonicalCookie>> {
    connection.execute(
        "DELETE FROM cookies WHERE expires_utc <= ?1",
        params![now.unix_micros()],
    )?;
    let mut statement = connection.prepare(
        "SELECT creation_utc, host_key, top_frame_site_key, has_cross_site_ancestor, name, \
         encrypted_value, path, expires_utc, is_secure, is_httponly, last_access_utc, samesite, \
         source_scheme, source_port, source_type, priority FROM cookies",
    )?;
    let rows = statement.query_map([], |row| {
        let host_key: String = row.get(1)?;
        let site: String = row.get(2)?;
        let has_cross_site_ancestor: bool = row.get(3)?;
        let name: String = row.get(4)?;
        let encrypted_value: Vec<u8> = row.get(5)?;
        let path: String = row.get(6)?;
        let aad = row_aad(&RowKey {
            host_key: host_key.clone(),
            top_frame_site_key: site.clone(),
            has_cross_site_ancestor,
            name: name.clone(),
            path: path.clone(),
        });
        let Some(value) = crypto.decrypt(&encrypted_value, &aad) else {
            tracing::warn!("a row of the cookie database failed decryption: left out");
            return Ok(None);
        };
        let partition_key = if site.is_empty() {
            Some(None)
        } else {
            CookiePartitionKey::from_storage(&site, has_cross_site_ancestor).map(Some)
        };
        Ok(partition_key.and_then(|partition_key| {
            CanonicalCookie::from_storage(
                name,
                value,
                host_key,
                path,
                Time::from_unix_micros(row.get(0).ok()?),
                Some(Time::from_unix_micros(row.get(7).ok()?)),
                Time::from_unix_micros(row.get(10).ok()?),
                row.get(8).ok()?,
                row.get(9).ok()?,
                same_site_from_storage(row.get(11).ok()?)?,
                priority_from_storage(row.get(15).ok()?)?,
                partition_key,
                source_scheme_from_storage(row.get(12).ok()?)?,
                source_port_from_storage(row.get(13).ok()?)?,
                source_type_from_storage(row.get(14).ok()?)?,
            )
        }))
    })?;
    let mut cookies = Vec::new();
    for row in rows {
        match row? {
            Some(cookie) => cookies.push(cookie),
            None => tracing::warn!("a row of the cookie database isn't a cookie: left out"),
        }
    }
    Ok(cookies)
}

/// Writes `pending`, in order, in one transaction (`Commit`), and empties
/// it. A batch that fails is dropped, as Chromium's is.
fn commit(
    connection: &mut rusqlite::Connection,
    crypto: &dyn CookieValueCrypto,
    pending: &mut Vec<Op>,
) {
    if pending.is_empty() {
        return;
    }
    let written = connection.transaction().and_then(|transaction| {
        for op in pending.drain(..) {
            match op {
                Op::Add(cookie) => add(&transaction, crypto, &cookie)?,
                Op::UpdateAccessTime(row, last_access) => transaction.execute(
                    "UPDATE cookies SET last_access_utc = ?6 WHERE host_key = ?1 AND \
                     top_frame_site_key = ?2 AND has_cross_site_ancestor = ?3 AND name = ?4 AND \
                     path = ?5",
                    params![
                        row.host_key,
                        row.top_frame_site_key,
                        row.has_cross_site_ancestor,
                        row.name,
                        row.path,
                        last_access.unix_micros()
                    ],
                )?,
                Op::Delete(row) => transaction.execute(
                    "DELETE FROM cookies WHERE host_key = ?1 AND top_frame_site_key = ?2 AND \
                     has_cross_site_ancestor = ?3 AND name = ?4 AND path = ?5",
                    params![
                        row.host_key,
                        row.top_frame_site_key,
                        row.has_cross_site_ancestor,
                        row.name,
                        row.path
                    ],
                )?,
                Op::Close => 0,
            };
        }
        transaction.commit()
    });
    pending.clear();
    if let Err(error) = written {
        tracing::warn!(%error, "couldn't write the cookie database");
    }
}

/// Writes `cookie`'s row, encrypting its value bound to its full row key, in
/// place of the one of its name, domain, path and partition if there is one.
fn add(
    transaction: &rusqlite::Transaction<'_>,
    crypto: &dyn CookieValueCrypto,
    cookie: &CanonicalCookie,
) -> rusqlite::Result<usize> {
    let Some(row) = RowKey::of(cookie) else {
        return Ok(0);
    };
    let aad = row_aad(&row);
    let Some(encrypted_value) = crypto.encrypt(cookie.value(), &aad) else {
        tracing::warn!("couldn't encrypt cookie value: skipped");
        return Ok(0);
    };
    transaction.execute(
        "INSERT OR REPLACE INTO cookies (creation_utc, host_key, top_frame_site_key, \
         has_cross_site_ancestor, name, encrypted_value, path, expires_utc, is_secure, \
         is_httponly, last_access_utc, samesite, source_scheme, source_port, source_type, \
         priority) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
        params![
            cookie.creation_date().unix_micros(),
            row.host_key,
            row.top_frame_site_key,
            row.has_cross_site_ancestor,
            row.name,
            encrypted_value,
            row.path,
            // Only persistent cookies are written.
            cookie.expiry_date().unwrap_or(Time::MAX).unix_micros(),
            cookie.is_secure(),
            cookie.is_http_only(),
            cookie.last_access_date().unix_micros(),
            same_site_to_storage(cookie.same_site()),
            source_scheme_to_storage(cookie.source_scheme()),
            cookie.source_port().map_or(-1, i64::from),
            source_type_to_storage(cookie.source_type()),
            priority_to_storage(cookie.priority()),
        ],
    )
}

// The enums as Chromium's database writes them (`CookieSameSiteForStorage`,
// `CookieSourceScheme`, `CookieSourceType`).

fn same_site_to_storage(same_site: CookieSameSite) -> i64 {
    match same_site {
        CookieSameSite::Unspecified => -1,
        CookieSameSite::NoRestriction => 0,
        CookieSameSite::LaxMode => 1,
        CookieSameSite::StrictMode => 2,
    }
}

fn same_site_from_storage(value: i64) -> Option<CookieSameSite> {
    Some(match value {
        -1 => CookieSameSite::Unspecified,
        0 => CookieSameSite::NoRestriction,
        1 => CookieSameSite::LaxMode,
        2 => CookieSameSite::StrictMode,
        _ => return None,
    })
}

fn priority_to_storage(priority: CookiePriority) -> i64 {
    match priority {
        CookiePriority::Low => 0,
        CookiePriority::Medium => 1,
        CookiePriority::High => 2,
    }
}

fn priority_from_storage(value: i64) -> Option<CookiePriority> {
    Some(match value {
        0 => CookiePriority::Low,
        1 => CookiePriority::Medium,
        2 => CookiePriority::High,
        _ => return None,
    })
}

fn source_scheme_to_storage(scheme: CookieSourceScheme) -> i64 {
    match scheme {
        CookieSourceScheme::NonSecure => 1,
        CookieSourceScheme::Secure => 2,
    }
}

fn source_scheme_from_storage(value: i64) -> Option<CookieSourceScheme> {
    Some(match value {
        1 => CookieSourceScheme::NonSecure,
        2 => CookieSourceScheme::Secure,
        _ => return None,
    })
}

/// A port as the database keeps it: -1 for none (`url::PORT_UNSPECIFIED`).
fn source_port_from_storage(value: i64) -> Option<Option<u16>> {
    match value {
        -1 => Some(None),
        port => u16::try_from(port).ok().map(Some),
    }
}

fn source_type_to_storage(source: CookieSourceType) -> i64 {
    match source {
        CookieSourceType::Http => 1,
        CookieSourceType::Script => 2,
        CookieSourceType::Other => 3,
    }
}

fn source_type_from_storage(value: i64) -> Option<CookieSourceType> {
    Some(match value {
        1 => CookieSourceType::Http,
        2 => CookieSourceType::Script,
        3 => CookieSourceType::Other,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use site::{AncestorChainBit, Site};
    use url::Url;

    use super::*;

    struct TestOsCryptValue(os_crypt::Encryptor);

    impl CookieValueCrypto for TestOsCryptValue {
        fn encrypt(&self, plaintext: &str, aad: &[u8]) -> Option<Vec<u8>> {
            self.0.encrypt(plaintext.as_bytes(), aad).ok()
        }

        fn decrypt(&self, ciphertext: &[u8], aad: &[u8]) -> Option<String> {
            let plain = self.0.decrypt(ciphertext, aad).ok()?;
            String::from_utf8(plain.to_vec()).ok()
        }
    }

    struct TestOsCryptDelegate(Arc<dyn os_crypt::KeyProvider>);

    impl CookieCryptoDelegate for TestOsCryptDelegate {
        fn init(&self, wrapped_key: Option<&[u8]>) -> CookieCryptoInit {
            match os_crypt::Encryptor::init(self.0.as_ref(), wrapped_key) {
                Ok((encryptor, wrapped_key)) => CookieCryptoInit::Ready {
                    crypto: Box::new(TestOsCryptValue(encryptor)),
                    wrapped_key,
                },
                Err(os_crypt::InitError::Unavailable(msg)) => CookieCryptoInit::Unavailable(msg),
                Err(os_crypt::InitError::KeyMismatch(msg)) => CookieCryptoInit::KeyMismatch(msg),
                Err(os_crypt::InitError::Crypto(err)) => {
                    CookieCryptoInit::Unavailable(err.to_string())
                }
            }
        }
    }

    fn mock_crypto() -> Arc<dyn CookieCryptoDelegate> {
        Arc::new(TestOsCryptDelegate(Arc::new(
            os_crypt::MockKeyProvider::default(),
        )))
    }

    fn mock_crypto_key(key: [u8; os_crypt::KEY_LEN]) -> Arc<dyn CookieCryptoDelegate> {
        Arc::new(TestOsCryptDelegate(Arc::new(
            os_crypt::MockKeyProvider::from_key(key),
        )))
    }

    fn failing_crypto() -> Arc<dyn CookieCryptoDelegate> {
        Arc::new(TestOsCryptDelegate(Arc::new(
            os_crypt::FailingKeyProvider::new("keychain denied"),
        )))
    }

    fn scratch(name: &str) -> base::ScopedTempDir {
        base::ScopedTempDir::new(&format!("cookie-store-{name}")).unwrap()
    }

    fn cookie(url: &str, line: &str, partition: Option<&CookiePartitionKey>) -> CanonicalCookie {
        CanonicalCookie::create(
            &Url::parse(url).unwrap(),
            line,
            Time::now(),
            None,
            partition,
            CookieSourceType::Http,
        )
        .unwrap()
    }

    fn partition(site: &str) -> CookiePartitionKey {
        CookiePartitionKey::new(
            Site::of_url(&Url::parse(site).unwrap()),
            AncestorChainBit::CrossSite,
        )
    }

    /// Opens the store of `dir` with `crypto` and waits for its cookies.
    fn open_loaded_with(
        dir: &Path,
        options: CommitOptions,
        crypto: Arc<dyn CookieCryptoDelegate>,
        committed: Option<Sender<usize>>,
    ) -> (
        SqlitePersistentCookieStore,
        CookieStoreThread,
        Vec<CanonicalCookie>,
    ) {
        let (store, thread, loaded) = open(dir, options, crypto, committed).unwrap();
        (store, thread, loaded.blocking_recv().unwrap())
    }

    fn open_loaded(
        dir: &Path,
        options: CommitOptions,
        committed: Option<Sender<usize>>,
    ) -> (
        SqlitePersistentCookieStore,
        CookieStoreThread,
        Vec<CanonicalCookie>,
    ) {
        open_loaded_with(dir, options, mock_crypto(), committed)
    }

    fn sorted(mut cookies: Vec<CanonicalCookie>) -> Vec<CanonicalCookie> {
        cookies.sort_by(|a, b| {
            (a.name(), a.partition_key().is_some()).cmp(&(b.name(), b.partition_key().is_some()))
        });
        cookies
    }

    /// What the store is told is in the database once its thread has gone:
    /// each cookie as it was (but for its last use, as updated), in its
    /// partition, one of each name, domain, path and partition; deleted
    /// ones gone; a cookie of an opaque partition never. Values are stored
    /// encrypted and absent in plaintext on disk.
    #[test]
    fn the_database_keeps_what_the_store_is_told() {
        let temp = scratch("keeps");
        let dir = temp.path();
        let (_, _, loaded) = open_loaded(dir, CommitOptions::default(), None);
        assert!(loaded.is_empty());
        let secret_val = "super-secret-session-token-9f8e7d6c";
        let one = cookie(
            "https://www.a.example/p/q",
            &format!(
                "one={secret_val}; Domain=a.example; Path=/p; Max-Age=3600; Secure; HttpOnly; SameSite=Strict; Priority=High"
            ),
            None,
        );
        let mut two = cookie(
            "http://localhost:8080/",
            "two=; Max-Age=3600; SameSite=Lax; Priority=Low",
            None,
        );
        let in_partition = cookie(
            "https://a.example/",
            "two=3; Max-Age=3600; Secure; Partitioned; SameSite=None",
            Some(&partition("https://top.example")),
        );
        let opaque = cookie(
            "https://a.example/",
            "opaque=1; Max-Age=3600; Secure; Partitioned",
            Some(&CookiePartitionKey::new(
                Site::of_url(&Url::parse("data:,").unwrap()),
                AncestorChainBit::CrossSite,
            )),
        );
        let gone = cookie("https://a.example/", "gone=1; Max-Age=3600", None);
        let replaced = cookie(
            "https://a.example/",
            "one=0; Domain=a.example; Path=/p; Max-Age=60",
            None,
        );
        {
            let (mut store, _thread, _) = open_loaded(dir, CommitOptions::default(), None);
            store.add_cookie(&replaced);
            for cookie in [&one, &two, &in_partition, &opaque, &gone] {
                store.add_cookie(cookie);
            }
            two.set_last_access_date(two.last_access_date().saturating_add_seconds(90));
            store.update_cookie_access_time(&two);
            store.delete_cookie(&gone);
        }

        // Verify disk file contains no plaintext cookie value and schema v3
        // has dropped the legacy `value` column.
        let raw_bytes = std::fs::read(dir.join(DATABASE)).unwrap();
        assert!(
            !raw_bytes
                .windows(secret_val.len())
                .any(|w| w == secret_val.as_bytes()),
            "plaintext cookie value must never appear in the Cookies file on disk"
        );

        let (_, thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
        let loaded = sorted(loaded);
        assert_eq!(loaded, [one, two, in_partition]);
        assert_eq!(loaded[0].value(), secret_val);
        assert_eq!(loaded[0].priority(), CookiePriority::High);
        assert_eq!(loaded[1].value(), "");
        assert_eq!(loaded[1].priority(), CookiePriority::Low);
        assert_eq!(loaded[2].priority(), CookiePriority::Medium);
        drop(thread);

        let mut database = Database::open(Some(dir), DATABASE).unwrap();
        assert_eq!(database.version().unwrap(), SCHEMA_VERSION_ENCRYPTED);
        let rows: i64 = database
            .connection()
            .query_row("SELECT count(*) FROM cookies", [], |row| row.get(0))
            .unwrap();
        assert_eq!(rows, 3);
        // Plaintext `value` column no longer exists in v3.
        assert!(
            database
                .connection()
                .prepare("SELECT value FROM cookies")
                .is_err()
        );
    }

    /// Changes are written `interval` after the first of a batch, or once
    /// there are `batch_size`, and the rest when the store closes.
    #[test]
    fn changes_are_written_in_batches() {
        let temp = scratch("batches");
        let dir = temp.path();
        let (committed, commits) = mpsc::channel();
        let options = CommitOptions {
            interval: Duration::from_millis(300),
            batch_size: 1000,
        };
        let (mut store, thread, _) = open_loaded(dir, options, Some(committed.clone()));
        let at = |name: &str| cookie("https://a.example/", &format!("{name}=1; Max-Age=60"), None);
        store.add_cookie(&at("a"));
        store.add_cookie(&at("b"));
        assert!(commits.recv_timeout(Duration::from_millis(50)).is_err());
        assert_eq!(commits.recv_timeout(Duration::from_secs(10)), Ok(2));
        store.add_cookie(&at("c"));
        drop(thread);
        assert_eq!(commits.try_recv(), Ok(1));

        let options = CommitOptions {
            interval: Duration::from_secs(3600),
            batch_size: 3,
        };
        let (mut store, _thread, loaded) = open_loaded(dir, options, Some(committed));
        assert_eq!(loaded.len(), 3);
        for name in ["d", "e", "f", "g"] {
            store.add_cookie(&at(name));
        }
        assert_eq!(commits.recv_timeout(Duration::from_secs(10)), Ok(3));
        assert!(commits.recv_timeout(Duration::from_millis(50)).is_err());
    }

    /// Opening deletes the rows expired by then; a row that isn't a cookie
    /// (or whose ciphertext is tampered) is left out.
    #[test]
    fn expired_rows_and_rows_that_arent_cookies_are_left_out() {
        let temp = scratch("left-out");
        let dir = temp.path();
        {
            let (mut database, crypto) =
                open_encrypted_database(dir, mock_crypto().as_ref()).unwrap();
            let connection = database.connection();
            let transaction = connection.transaction().unwrap();
            let kept = cookie("https://a.example/", "kept=1; Max-Age=60", None);
            add(&transaction, crypto.as_ref(), &kept).unwrap();
            let mut expired = cookie("https://a.example/", "expired=1; Max-Age=60", None);
            expired.set_creation_date(Time::UNIX_EPOCH);
            add(&transaction, crypto.as_ref(), &expired).unwrap();
            transaction
                .execute(
                    "UPDATE cookies SET expires_utc = 1, creation_utc = 0 WHERE name = 'expired'",
                    [],
                )
                .unwrap();
            // Corrupted ciphertext fails authentication and is skipped.
            let tampered = cookie("https://a.example/", "tampered=1; Max-Age=60", None);
            add(&transaction, crypto.as_ref(), &tampered).unwrap();
            transaction
                .execute(
                    "UPDATE cookies SET encrypted_value = x'6d313000112233' WHERE name = 'tampered'",
                    [],
                )
                .unwrap();
            // Each but for one column, which isn't a cookie's; `Secure`
            // but where that is what makes it none.
            for (name, column, value) in [
                ("same_site", "samesite", "7"),
                ("priority", "priority", "9"),
                ("scheme", "source_scheme", "0"),
                ("type", "source_type", "0"),
                ("port", "source_port", "70000"),
                ("path", "path", "'p'"),
                ("site", "top_frame_site_key", "'https://www.top.example'"),
                ("insecure", "top_frame_site_key", "'https://top.example'"),
                ("name", "name", "'a;b'"),
                ("none", "samesite", "0"),
                ("backwards", "creation_utc", "expires_utc + 1"),
            ] {
                let secure = if matches!(name, "insecure" | "none") {
                    ""
                } else {
                    "; Secure"
                };
                let line = format!("{name}=1; Max-Age=60{secure}");
                add(
                    &transaction,
                    crypto.as_ref(),
                    &cookie("https://a.example/", &line, None),
                )
                .unwrap();
                transaction
                    .execute(
                        &format!("UPDATE cookies SET {column} = {value} WHERE name = '{name}'"),
                        [],
                    )
                    .unwrap();
            }
            transaction.commit().unwrap();
        }
        let (_, thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
        let names: Vec<&str> = loaded.iter().map(CanonicalCookie::name).collect();
        assert_eq!(names, ["kept"]);
        drop(thread);
        let mut database = Database::open(Some(dir), DATABASE).unwrap();
        let expired: i64 = database
            .connection()
            .query_row(
                "SELECT count(*) FROM cookies WHERE name = 'expired'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(expired, 0);
    }

    /// Transplanting ciphertext across domains, CHIPS partitions, names, or
    /// paths fails GCM AAD authentication and is skipped while legitimate
    /// cookies still load.
    #[test]
    fn transplanted_ciphertext_across_row_key_fields_is_rejected_by_aad() {
        let temp = scratch("aad-swap");
        let dir = temp.path();
        let legitimate = cookie(
            "https://good.example/",
            "ok=legit; Max-Age=3600; Secure",
            None,
        );
        let donor = cookie(
            "https://donor.example/p",
            "tok=stolen-value; Path=/p; Max-Age=3600; Secure; Partitioned",
            Some(&CookiePartitionKey::new(
                Site::of_url(&Url::parse("https://top-a.example").unwrap()),
                AncestorChainBit::CrossSite,
            )),
        );
        {
            let (mut store, _thread, _) = open_loaded(dir, CommitOptions::default(), None);
            store.add_cookie(&legitimate);
            store.add_cookie(&donor);
        }
        // Copy `donor`'s encrypted_value into rows that differ in strictly one
        // RowKey field at a time: host_key, top_frame_site_key,
        // has_cross_site_ancestor, name, and path.
        {
            let mut database = Database::open(Some(dir), DATABASE).unwrap();
            let conn = database.connection();
            let (d_host, d_top, d_cross, d_name, d_path, donor_ct): (
                String,
                String,
                i64,
                String,
                String,
                Vec<u8>,
            ) = conn
                .query_row(
                    "SELECT host_key, top_frame_site_key, has_cross_site_ancestor, name, path, \
                     encrypted_value FROM cookies WHERE host_key = 'donor.example'",
                    [],
                    |r| {
                        Ok((
                            r.get(0)?,
                            r.get(1)?,
                            r.get(2)?,
                            r.get(3)?,
                            r.get(4)?,
                            r.get(5)?,
                        ))
                    },
                )
                .unwrap();
            assert_eq!(d_host, "donor.example");
            assert_eq!(d_top, "https://top-a.example");
            assert_eq!(d_cross, 1);
            assert_eq!(d_name, "tok");
            assert_eq!(d_path, "/p");
            let now = Time::now().unix_micros();
            let exp = Time::now().saturating_add_seconds(3600).unix_micros();
            for (host, top, cross, name, path) in [
                (
                    "victim.example",
                    d_top.as_str(),
                    d_cross,
                    d_name.as_str(),
                    d_path.as_str(),
                ),
                (
                    d_host.as_str(),
                    "https://top-b.example",
                    d_cross,
                    d_name.as_str(),
                    d_path.as_str(),
                ),
                (
                    d_host.as_str(),
                    d_top.as_str(),
                    0i64,
                    d_name.as_str(),
                    d_path.as_str(),
                ),
                (
                    d_host.as_str(),
                    d_top.as_str(),
                    d_cross,
                    "other",
                    d_path.as_str(),
                ),
                (
                    d_host.as_str(),
                    d_top.as_str(),
                    d_cross,
                    d_name.as_str(),
                    "/other",
                ),
            ] {
                conn.execute(
                    "INSERT INTO cookies (creation_utc, host_key, top_frame_site_key, \
                     has_cross_site_ancestor, name, encrypted_value, path, expires_utc, \
                     is_secure, is_httponly, last_access_utc, samesite, source_scheme, \
                     source_port, source_type, priority) VALUES \
                     (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 1, 0, ?1, 0, 2, 443, 1, 1)",
                    params![now, host, top, cross, name, donor_ct, path, exp],
                )
                .unwrap();
            }
        }
        let (_, _thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
        let loaded = sorted(loaded);
        let names: Vec<(&str, &str)> = loaded.iter().map(|c| (c.domain(), c.name())).collect();
        assert_eq!(names, [("good.example", "ok"), ("donor.example", "tok")]);
    }

    /// A legacy v1/v2 plaintext database upgrades cleanly to v3: legacy
    /// plaintext rows are wiped, `VACUUM` scrubs residual plaintext bytes from
    /// disk, and new encrypted cookies persist across reopen.
    #[test]
    fn legacy_v2_plaintext_database_is_wiped_vacuumed_and_upgraded_to_v3() {
        let temp = scratch("v2-upgrade");
        let dir = temp.path();
        let legacy_secret = "legacy-plaintext-cookie-secret-xyz987654";
        let now = Time::now().unix_micros();
        let expires = Time::now().saturating_add_seconds(3600).unix_micros();
        {
            let mut database = Database::open(Some(dir), DATABASE).unwrap();
            database.migrate(&MIGRATIONS[..2]).unwrap();
            // Insert enough rows to span multiple SQLite leaf pages so deleted
            // plaintext pages would remain on the freelist unless VACUUM runs.
            let padded = format!("{legacy_secret}-{}", "x".repeat(2048));
            for i in 0..40u32 {
                database
                    .connection()
                    .execute(
                        "INSERT INTO cookies (\
                            creation_utc, host_key, top_frame_site_key, has_cross_site_ancestor, \
                            name, value, path, expires_utc, is_secure, is_httponly, \
                            last_access_utc, samesite, source_scheme, source_port, source_type, priority\
                        ) VALUES (?1, 'a.example', '', 0, ?4, ?3, '/', ?2, 1, 0, ?1, -1, 2, 443, 1, 2)",
                        params![now, expires, padded, format!("legacy-{i}")],
                    )
                    .unwrap();
            }
        }
        // Confirm the legacy plaintext exists in the raw v2 file before upgrade.
        let before = std::fs::read(dir.join(DATABASE)).unwrap();
        assert!(
            before
                .windows(legacy_secret.len())
                .any(|w| w == legacy_secret.as_bytes())
        );

        // If the keystore is unavailable during upgrade, the legacy v2 file is
        // preserved untouched (not wiped or migrated).
        {
            let (_, _thread, loaded) =
                open_loaded_with(dir, CommitOptions::default(), failing_crypto(), None);
            assert!(loaded.is_empty());
        }
        let still_v2 = std::fs::read(dir.join(DATABASE)).unwrap();
        assert_eq!(
            still_v2, before,
            "unavailable keystore must not touch v2 file"
        );

        // Now open with a working keystore: v2 is wiped, upgraded to v3, and VACUUMed.
        {
            let (mut store, _thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
            assert!(
                loaded.is_empty(),
                "legacy plaintext cookies are cleared on v3 upgrade"
            );
            store.add_cookie(&cookie(
                "https://a.example/",
                "fresh=encrypted-v3; Max-Age=3600; Priority=High",
                None,
            ));
        }
        let after = std::fs::read(dir.join(DATABASE)).unwrap();
        assert!(
            !after
                .windows(legacy_secret.len())
                .any(|w| w == legacy_secret.as_bytes()),
            "VACUUM must remove deleted v2 plaintext pages from disk"
        );

        let (_, _thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name(), "fresh");
        assert_eq!(loaded[0].value(), "encrypted-v3");
        assert_eq!(loaded[0].priority(), CookiePriority::High);
    }

    /// When the keystore is unavailable/denied on an existing v3 database, the
    /// database file is preserved untouched and recovers cleanly once access
    /// returns. When no database exists yet, none is created.
    #[test]
    fn unavailable_keystore_preserves_existing_v3_and_skips_new_file() {
        // Fresh directory + unavailable keystore -> no Cookies file created.
        let fresh_temp = scratch("unavail-fresh");
        let fresh_dir = fresh_temp.path();
        {
            let (mut store, _thread, loaded) =
                open_loaded_with(fresh_dir, CommitOptions::default(), failing_crypto(), None);
            assert!(loaded.is_empty());
            store.add_cookie(&cookie("https://a.example/", "a=1; Max-Age=3600", None));
        }
        assert!(
            !fresh_dir.join(DATABASE).exists(),
            "unavailable keystore must not create a Cookies file"
        );

        // Existing v3 DB + unavailable keystore -> file untouched, cookies recover later.
        let temp = scratch("unavail-existing");
        let dir = temp.path();
        {
            let (mut store, _thread, _) = open_loaded(dir, CommitOptions::default(), None);
            store.add_cookie(&cookie(
                "https://a.example/",
                "keep=still-here; Max-Age=3600",
                None,
            ));
        }
        let before = std::fs::read(dir.join(DATABASE)).unwrap();
        {
            let (mut store, _thread, loaded) =
                open_loaded_with(dir, CommitOptions::default(), failing_crypto(), None);
            assert!(loaded.is_empty());
            store.add_cookie(&cookie(
                "https://a.example/",
                "tmp=mem-only; Max-Age=3600",
                None,
            ));
        }
        let after = std::fs::read(dir.join(DATABASE)).unwrap();
        assert_eq!(
            before, after,
            "existing v3 DB must remain byte-for-byte untouched"
        );

        // Keystore available again -> original cookie loads back intact.
        let (_, _thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name(), "keep");
        assert_eq!(loaded[0].value(), "still-here");
    }

    /// When the keystore succeeds with a different master key (KeyMismatch),
    /// the old v3 database is moved aside as `Cookies.undecryptable` and a
    /// fresh encrypted database is created so new cookies persist. A second
    /// mismatch cleanly replaces the previous backup.
    #[test]
    fn key_mismatch_moves_aside_undecryptable_and_recreates() {
        let temp = scratch("key-mismatch");
        let dir = temp.path();
        let key_a = mock_crypto_key([0x11; os_crypt::KEY_LEN]);
        let key_b = mock_crypto_key([0x22; os_crypt::KEY_LEN]);
        let key_c = mock_crypto_key([0x33; os_crypt::KEY_LEN]);

        {
            let (mut store, _thread, _) =
                open_loaded_with(dir, CommitOptions::default(), Arc::clone(&key_a), None);
            store.add_cookie(&cookie(
                "https://a.example/",
                "old=from-a; Max-Age=3600",
                None,
            ));
        }
        let original_bytes = std::fs::read(dir.join(DATABASE)).unwrap();

        // Open with key B: original backed up to Cookies.undecryptable, new cookie saved.
        {
            let (mut store, _thread, loaded) =
                open_loaded_with(dir, CommitOptions::default(), Arc::clone(&key_b), None);
            assert!(loaded.is_empty());
            store.add_cookie(&cookie(
                "https://a.example/",
                "new=from-b; Max-Age=3600",
                None,
            ));
        }
        assert_eq!(
            std::fs::read(dir.join(UNDECRYPTABLE_BACKUP)).unwrap(),
            original_bytes
        );

        // Reopen with key B -> new cookie persists.
        {
            let (_, _thread, loaded) =
                open_loaded_with(dir, CommitOptions::default(), Arc::clone(&key_b), None);
            assert_eq!(loaded.len(), 1);
            assert_eq!(loaded[0].name(), "new");
            assert_eq!(loaded[0].value(), "from-b");
        }

        // Open with key C while Cookies.undecryptable already exists -> replaces backup cleanly.
        {
            let (mut store, _thread, loaded) =
                open_loaded_with(dir, CommitOptions::default(), Arc::clone(&key_c), None);
            assert!(loaded.is_empty());
            store.add_cookie(&cookie(
                "https://a.example/",
                "newest=from-c; Max-Age=3600",
                None,
            ));
        }
        let (_, _thread, loaded) = open_loaded_with(dir, CommitOptions::default(), key_c, None);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name(), "newest");
        assert_eq!(loaded[0].value(), "from-c");
    }

    /// A v3 database that has encrypted rows but is missing its `meta` key is
    /// treated as `KeyMismatch`, backed up to `Cookies.undecryptable`, and
    /// recreated cleanly.
    #[test]
    fn v3_rows_without_meta_key_moves_aside_and_recreates() {
        let temp = scratch("missing-meta-key");
        let dir = temp.path();
        {
            let (mut store, _thread, _) = open_loaded(dir, CommitOptions::default(), None);
            store.add_cookie(&cookie(
                "https://a.example/",
                "orphan=val; Max-Age=3600",
                None,
            ));
        }
        {
            let mut database = Database::open(Some(dir), DATABASE).unwrap();
            database
                .connection()
                .execute(
                    "DELETE FROM meta WHERE key = ?1",
                    params![META_OS_CRYPT_KEY],
                )
                .unwrap();
        }
        {
            let (mut store, _thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
            assert!(loaded.is_empty());
            store.add_cookie(&cookie(
                "https://a.example/",
                "recovered=yes; Max-Age=3600",
                None,
            ));
        }
        assert!(dir.join(UNDECRYPTABLE_BACKUP).is_file());
        let (_, _thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].name(), "recovered");
        assert_eq!(loaded[0].value(), "yes");
    }

    /// A database that can't be opened has no cookies, and the store
    /// closes all the same: they are kept in memory alone.
    #[test]
    fn a_database_that_cant_be_opened_has_none() {
        let temp = scratch("cant-open");
        let dir = temp.path();
        std::fs::create_dir(dir.join(DATABASE)).unwrap();
        let (mut store, thread, loaded) = open_loaded(dir, CommitOptions::default(), None);
        assert!(loaded.is_empty());
        store.add_cookie(&cookie("https://a.example/", "a=1; Max-Age=60", None));
        drop(thread);
    }
}
