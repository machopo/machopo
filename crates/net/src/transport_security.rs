//! Dynamic HTTP Strict Transport Security (HSTS) state and persistence
//! (RFC 6797; Chromium's `net::TransportSecurityState` and
//! `net::TransportSecurityPersister`).
//!
//! Entries are keyed in memory and on disk by `SHA-256(canonical_host)` so
//! plaintext visited hostnames are never written to the profile's
//! `TransportSecurity` SQLite database. For disk profiles without an existing
//! `TransportSecurity` file, no SQLite database or background thread is opened
//! during startup; the `TransportSecurityStore` thread is spawned lazily upon
//! the first persisted HSTS write (`max-age > 0`). When a file already exists,
//! it loads asynchronously on a background thread and only plaintext `http:` /
//! `ws:` lookups await completion (`https:` / `wss:` and in-memory profiles
//! never wait).
//!
//! Anti-supercookie policy: top-level main-frame navigations and first-party
//! same-site contexts may read and write dynamic HSTS state; cross-site
//! third-party subresources and cross-site subframes neither write nor trigger
//! upgrades.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use base::memory::{self, Part};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use protocol::network::TrustedParams;
use sha2::{Digest as _, Sha256};
use site::Site;
use sql::Database;
use sql::rusqlite::{self, params};
use tokio::sync::oneshot;
use url::Url;

use crate::cookies::Time;
use crate::database_thread::DatabaseThread;

/// Maximum number of dynamic HSTS hosts kept in memory and persisted on disk.
pub(crate) const MAX_DYNAMIC_STS_ENTRIES: usize = 16_384;

/// Maximum `max-age` retained for a dynamic HSTS entry: 1 year (365 days),
/// matching Chromium's `kMaxHSTSAgeSecs`.
pub(crate) const MAX_STS_MAX_AGE_SECS: u64 = 31_536_000;

/// Database filename inside `NetworkContextParams.data_directory`.
const DATABASE: &str = "TransportSecurity";

const MIGRATIONS: &[&str] = &["CREATE TABLE sts_entries (
        host_hash BLOB PRIMARY KEY NOT NULL,
        expiry_us INTEGER NOT NULL,
        include_sub_domains INTEGER NOT NULL,
        last_observed_us INTEGER NOT NULL
    ) WITHOUT ROWID;"];

/// Batching parameters for the background `TransportSecurityStore` thread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CommitOptions {
    interval: Duration,
    batch_size: usize,
}

impl Default for CommitOptions {
    fn default() -> Self {
        Self {
            interval: Duration::from_secs(30),
            batch_size: 256,
        }
    }
}

/// One dynamic HSTS record (`TransportSecurityState::STSState`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct DynamicStsEntry {
    expiry: Time,
    include_sub_domains: bool,
    last_observed: Time,
}

/// Computes the 32-byte SHA-256 key of a canonicalized HSTS host.
pub(crate) fn host_hash(canonical_host: &str) -> [u8; 32] {
    Sha256::digest(canonical_host.as_bytes()).into()
}

/// Reserved static HSTS preload lookup hook (no static preload list is
/// compiled in yet).
const fn static_sts_upgrade(_canonical_host: &str) -> bool {
    false
}

/// Whether `url` in the context described by `trusted` is eligible to read or
/// write dynamic HSTS state under the anti-supercookie policy:
/// - top-level main-frame navigations (`trusted.is_main_frame_navigation`)
///   targeting any non-opaque URL, or
/// - first-party same-site contexts (schemeless `SiteForCookies` match,
///   which naturally rejects cross-site subresources, cross-site subframes,
///   `A -> B -> A` nested cross-site-ancestor frames, and opaque documents).
///
/// Fails closed (`false`) when `trusted` is absent.
pub(crate) fn allows_hsts_for_trusted(url: &Url, trusted: Option<&TrustedParams>) -> bool {
    let Some(trusted) = trusted else {
        return false;
    };
    if trusted.is_main_frame_navigation {
        return !Site::of_url(url).is_opaque();
    }
    crate::cookies::site_for_cookies_at(url, trusted).is_first_party_schemeless(url)
}

/// Maximum queued background persistence operations before dropping extra
/// disk writes to keep `NetworkService` non-blocking if the disk stalls.
const MAX_PENDING_PERSIST_OPS: usize = 4_096;

enum Op {
    Upsert([u8; 32], DynamicStsEntry),
    Delete([u8; 32]),
}

struct StsMap {
    entries: HashMap<[u8; 32], DynamicStsEntry>,
    /// Hosts deleted via `max-age=0` before an asynchronous startup load
    /// merged disk rows, so stale disk rows cannot resurrect a deleted host.
    deleted_before_load: HashSet<[u8; 32]>,
    loaded_from_disk: bool,
    max_entries: usize,
}

impl StsMap {
    fn new(loaded_from_disk: bool, max_entries: usize) -> Self {
        Self {
            entries: HashMap::new(),
            deleted_before_load: HashSet::new(),
            loaded_from_disk,
            max_entries,
        }
    }

    fn insert(&mut self, hash: [u8; 32], entry: DynamicStsEntry, now: Time) -> Vec<[u8; 32]> {
        self.deleted_before_load.remove(&hash);
        let mut evicted = Vec::new();
        if !self.entries.contains_key(&hash) && self.entries.len() >= self.max_entries {
            let expired: Vec<[u8; 32]> = self
                .entries
                .iter()
                .filter_map(|(&key, stored)| (stored.expiry <= now).then_some(key))
                .collect();
            for key in expired {
                self.entries.remove(&key);
                evicted.push(key);
            }
            while self.entries.len() >= self.max_entries {
                let oldest = self
                    .entries
                    .iter()
                    .min_by_key(|(key, stored)| (stored.last_observed, stored.expiry, **key))
                    .map(|(&key, _)| key);
                let Some(oldest) = oldest else {
                    break;
                };
                self.entries.remove(&oldest);
                evicted.push(oldest);
            }
        }
        self.entries.insert(hash, entry);
        evicted
    }

    fn remove(&mut self, hash: [u8; 32]) {
        if !self.loaded_from_disk {
            self.deleted_before_load.insert(hash);
        }
        self.entries.remove(&hash);
    }

    fn merge_loaded(&mut self, rows: Vec<([u8; 32], DynamicStsEntry)>, now: Time) {
        for (hash, entry) in rows {
            if entry.expiry <= now || self.deleted_before_load.contains(&hash) {
                continue;
            }
            if !self.entries.contains_key(&hash) && self.entries.len() >= self.max_entries {
                continue;
            }
            self.entries.entry(hash).or_insert(entry);
        }
        self.deleted_before_load.clear();
        self.loaded_from_disk = true;
    }

    fn should_upgrade(&self, canonical_host: &str, now: Time) -> bool {
        if static_sts_upgrade(canonical_host) {
            return true;
        }
        for (depth, candidate) in site::hsts::hsts_host_ancestors(canonical_host).enumerate() {
            let hash = host_hash(candidate);
            if let Some(entry) = self.entries.get(&hash)
                && entry.expiry > now
                && (depth == 0 || entry.include_sub_domains)
            {
                return true;
            }
        }
        false
    }
}

enum PersistState {
    /// In-memory profile (`data_directory == None`).
    Memory,
    /// Disk profile with no `TransportSecurity` file yet; spawns the
    /// background `DatabaseThread` lazily on the first `max-age > 0` write.
    LazyDisk { dir: PathBuf },
    /// Background `TransportSecurityStore` thread is active.
    Running {
        ops: Sender<Op>,
        thread: DatabaseThread,
    },
    /// `close()` was requested; awaiting shutdown via `ended_by` or drop.
    Closing { thread: DatabaseThread },
    /// Shutdown completed; never spawn new background threads.
    Closed,
}

type LoadedRows = oneshot::Receiver<Vec<([u8; 32], DynamicStsEntry)>>;

struct TransportSecurityInner {
    map: Mutex<StsMap>,
    loaded: tokio::sync::OnceCell<()>,
    loading: Mutex<Option<LoadedRows>>,
    persist: Mutex<PersistState>,
    commit_options: CommitOptions,
}

/// Shared handle to a `NetworkContext`'s HSTS state (`net::TransportSecurityState`).
#[derive(Clone)]
pub(crate) struct TransportSecurityState {
    inner: Arc<TransportSecurityInner>,
}

/// Lifecycle owner held exclusively by `NetworkContext` (never cloned into the
/// `NetworkService` thread) so dropping the last `NetworkContext` immediately
/// flushes and joins any active `TransportSecurityStore` thread.
pub(crate) struct TransportSecurityOwner {
    inner: Arc<TransportSecurityInner>,
}

impl TransportSecurityOwner {
    /// Tells any running `TransportSecurityStore` thread to flush pending
    /// writes and exit, without blocking (`NetworkContext::close`).
    pub(crate) fn close(&self) {
        let mut persist = self
            .inner
            .persist
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let prev = std::mem::replace(&mut *persist, PersistState::Closed);
        *persist = match prev {
            PersistState::Running { ops, thread } => {
                thread.closing();
                // Dropping the sole sender disconnects the channel so the
                // background thread drains queued writes, flushes, and exits
                // even if the bounded queue was full.
                drop(ops);
                PersistState::Closing { thread }
            }
            PersistState::Closing { thread } => PersistState::Closing { thread },
            PersistState::Memory | PersistState::LazyDisk { .. } | PersistState::Closed => {
                PersistState::Closed
            }
        };
    }

    /// Whether any running `TransportSecurityStore` thread has exited by
    /// `deadline` (`NetworkContext::closed_by`).
    pub(crate) fn ended_by(&self, deadline: Instant) -> bool {
        let ended = {
            let persist = self
                .inner
                .persist
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match &*persist {
                PersistState::Running { thread, .. } | PersistState::Closing { thread } => {
                    Some(thread.ended_receiver())
                }
                PersistState::Memory | PersistState::LazyDisk { .. } | PersistState::Closed => None,
            }
        };
        ended.is_none_or(|rx| {
            matches!(
                rx.recv_deadline(deadline),
                Err(crossbeam_channel::RecvTimeoutError::Disconnected)
            )
        })
    }
}

impl Drop for TransportSecurityOwner {
    fn drop(&mut self) {
        let prev = {
            let mut persist = self
                .inner
                .persist
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            std::mem::replace(&mut *persist, PersistState::Closed)
        };
        match prev {
            PersistState::Running { ops, mut thread } => {
                drop(ops);
                thread.join();
            }
            PersistState::Closing { mut thread } => {
                thread.join();
            }
            PersistState::Memory | PersistState::LazyDisk { .. } | PersistState::Closed => {}
        }
    }
}

impl TransportSecurityState {
    /// Opens HSTS state for `data_directory` (`None`: pure in-memory).
    ///
    /// When `data_directory` is `Some(dir)` and `dir/TransportSecurity` does
    /// not yet exist, returns immediately without spawning a thread or opening
    /// SQLite.
    pub(crate) fn open(
        data_directory: Option<&Path>,
    ) -> std::io::Result<(Self, TransportSecurityOwner)> {
        Self::open_with_options(
            data_directory,
            CommitOptions::default(),
            MAX_DYNAMIC_STS_ENTRIES,
        )
    }

    fn open_with_options(
        data_directory: Option<&Path>,
        commit_options: CommitOptions,
        max_entries: usize,
    ) -> std::io::Result<(Self, TransportSecurityOwner)> {
        let (persist, loaded, loading, loaded_from_disk) = match data_directory {
            None => (
                PersistState::Memory,
                tokio::sync::OnceCell::new_with(Some(())),
                None,
                true,
            ),
            Some(dir) if !dir.join(DATABASE).exists() => (
                PersistState::LazyDisk {
                    dir: dir.to_path_buf(),
                },
                tokio::sync::OnceCell::new_with(Some(())),
                None,
                true,
            ),
            Some(dir) => {
                let (ops, thread, loaded_rx) = spawn_store(dir, commit_options, true)?;
                (
                    PersistState::Running { ops, thread },
                    tokio::sync::OnceCell::new(),
                    Some(loaded_rx),
                    false,
                )
            }
        };
        let inner = Arc::new(TransportSecurityInner {
            map: Mutex::new(StsMap::new(loaded_from_disk, max_entries)),
            loaded,
            loading: Mutex::new(loading),
            persist: Mutex::new(persist),
            commit_options,
        });
        Ok((
            Self {
                inner: Arc::clone(&inner),
            },
            TransportSecurityOwner { inner },
        ))
    }

    /// Waits for any asynchronous startup load from disk to merge into memory.
    ///
    /// Returns immediately without locking for in-memory profiles, fresh disk
    /// profiles without an existing `TransportSecurity` file, and all calls
    /// after the first load completes.
    pub(crate) async fn wait_for_load(&self) {
        self.inner
            .loaded
            .get_or_init(|| async {
                let loading = self
                    .inner
                    .loading
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .take();
                if let Some(loading) = loading {
                    let rows = loading.await.unwrap_or_default();
                    self.inner
                        .map
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .merge_loaded(rows, Time::now());
                }
            })
            .await;
    }

    /// Whether `url`'s host (or an `includeSubDomains` ancestor) has an active
    /// HSTS policy. Callers must invoke [`wait_for_load`](Self::wait_for_load)
    /// first on plaintext `http:` / `ws:` lookups.
    pub(crate) fn should_upgrade(&self, url: &Url) -> bool {
        self.should_upgrade_at(url, Time::now())
    }

    fn should_upgrade_at(&self, url: &Url, now: Time) -> bool {
        let Some(canonical_host) = site::hsts::canonicalize_hsts_host(url) else {
            return false;
        };
        self.inner
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .should_upgrade(&canonical_host, now)
    }

    /// Processes `Strict-Transport-Security` from a validated, non-cached
    /// `https:` response for `url` (RFC 6797 §8.1).
    pub(crate) fn update_from_response(&self, url: &Url, headers: &[(String, String)]) {
        self.update_from_response_at(url, headers, Time::now());
    }

    fn update_from_response_at(&self, url: &Url, headers: &[(String, String)], now: Time) {
        let Some(directive) = site::hsts::parse_strict_transport_security(headers) else {
            return;
        };
        let Some(canonical_host) = site::hsts::canonicalize_hsts_host(url) else {
            return;
        };
        let hash = host_hash(&canonical_host);
        if directive.max_age == 0 {
            self.inner
                .map
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .remove(hash);
            let persist = self
                .inner
                .persist
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let PersistState::Running { ops, .. } = &*persist {
                let _ = ops.try_send(Op::Delete(hash));
            }
            return;
        }
        let clamped_secs = directive.max_age.min(MAX_STS_MAX_AGE_SECS);
        let secs_i64 = i64::try_from(clamped_secs).unwrap_or(i64::MAX);
        let entry = DynamicStsEntry {
            expiry: now.saturating_add_seconds(secs_i64),
            include_sub_domains: directive.include_sub_domains,
            last_observed: now,
        };
        let evicted = self
            .inner
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(hash, entry, now);

        let mut persist = self
            .inner
            .persist
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let PersistState::LazyDisk { dir } = &*persist {
            match spawn_store(dir, self.inner.commit_options, false) {
                Ok((ops, thread, _)) => {
                    *persist = PersistState::Running { ops, thread };
                }
                Err(error) => {
                    tracing::warn!(%error, "couldn't start the TransportSecurity database thread: HSTS kept in memory");
                    *persist = PersistState::Memory;
                }
            }
        }
        if let PersistState::Running { ops, .. } = &*persist {
            for evicted_hash in evicted {
                let _ = ops.try_send(Op::Delete(evicted_hash));
            }
            let _ = ops.try_send(Op::Upsert(hash, entry));
        }
    }
}

fn spawn_store(
    dir: &Path,
    options: CommitOptions,
    load_existing: bool,
) -> std::io::Result<(Sender<Op>, DatabaseThread, LoadedRows)> {
    let (ops, received) = crossbeam_channel::bounded(MAX_PENDING_PERSIST_OPS);
    let (loaded, loaded_rx) = oneshot::channel();
    let dir = dir.to_owned();
    let thread = DatabaseThread::spawn("TransportSecurityStore", move || {
        let _part = memory::part(Part::Storage);
        run_store(&dir, options, load_existing, &received, loaded);
    })?;
    Ok((ops, thread, loaded_rx))
}

fn run_store(
    dir: &Path,
    options: CommitOptions,
    load_existing: bool,
    ops: &Receiver<Op>,
    loaded: oneshot::Sender<Vec<([u8; 32], DynamicStsEntry)>>,
) {
    let Some(mut database) = open_database(dir) else {
        let _ = loaded.send(Vec::new());
        while ops.recv().is_ok() {}
        return;
    };
    let rows = if load_existing {
        load_entries(database.connection(), Time::now()).unwrap_or_else(|error| {
            tracing::warn!(%error, "couldn't read the TransportSecurity database");
            Vec::new()
        })
    } else {
        Vec::new()
    };
    let _ = loaded.send(rows);

    let mut pending = Vec::new();
    let mut since = Instant::now();
    loop {
        let op = if pending.is_empty() {
            ops.recv().map_err(|_| RecvTimeoutError::Disconnected)
        } else {
            ops.recv_timeout(options.interval.saturating_sub(since.elapsed()))
        };
        match op {
            Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => commit_entries(database.connection(), &mut pending),
            Ok(op) => {
                if pending.is_empty() {
                    since = Instant::now();
                }
                pending.push(op);
                if pending.len() >= options.batch_size {
                    commit_entries(database.connection(), &mut pending);
                }
            }
        }
    }
    commit_entries(database.connection(), &mut pending);
}

fn open_database(dir: &Path) -> Option<Database> {
    let mut database = match Database::open(Some(dir), DATABASE) {
        Ok(database) => database,
        Err(error) => {
            tracing::warn!(%error, "couldn't open the TransportSecurity database: HSTS kept in memory");
            return None;
        }
    };
    if let Err(error) = database.migrate(MIGRATIONS) {
        tracing::warn!(%error, "couldn't migrate the TransportSecurity database: HSTS kept in memory");
        return None;
    }
    Some(database)
}

fn load_entries(
    connection: &mut rusqlite::Connection,
    now: Time,
) -> rusqlite::Result<Vec<([u8; 32], DynamicStsEntry)>> {
    let _ = connection.execute(
        "DELETE FROM sts_entries WHERE expiry_us <= ?1",
        params![now.unix_micros()],
    );
    let mut stmt = connection.prepare(
        "SELECT host_hash, expiry_us, include_sub_domains, last_observed_us \
         FROM sts_entries WHERE expiry_us > ?1 \
         ORDER BY last_observed_us DESC LIMIT ?2",
    )?;
    let limit = i64::try_from(MAX_DYNAMIC_STS_ENTRIES).unwrap_or(i64::MAX);
    let rows = stmt.query_map(params![now.unix_micros(), limit], |row| {
        let hash_blob: Vec<u8> = row.get(0)?;
        let expiry_us: i64 = row.get(1)?;
        let include_sub_domains: i64 = row.get(2)?;
        let last_observed_us: i64 = row.get(3)?;
        Ok((hash_blob, expiry_us, include_sub_domains, last_observed_us))
    })?;
    let mut out = Vec::new();
    for row in rows {
        let (hash_blob, expiry_us, include_sub_domains, last_observed_us) = row?;
        let Ok(hash) = <[u8; 32]>::try_from(hash_blob.as_slice()) else {
            continue;
        };
        out.push((
            hash,
            DynamicStsEntry {
                expiry: Time::from_unix_micros(expiry_us),
                include_sub_domains: include_sub_domains != 0,
                last_observed: Time::from_unix_micros(last_observed_us),
            },
        ));
    }
    Ok(out)
}

fn commit_entries(connection: &mut rusqlite::Connection, pending: &mut Vec<Op>) {
    if pending.is_empty() {
        return;
    }
    let drained = std::mem::take(pending);
    let result: rusqlite::Result<()> = (|| {
        let tx = connection.transaction()?;
        {
            let mut upsert = tx.prepare_cached(
                "INSERT OR REPLACE INTO sts_entries \
                 (host_hash, expiry_us, include_sub_domains, last_observed_us) \
                 VALUES (?1, ?2, ?3, ?4)",
            )?;
            let mut delete = tx.prepare_cached("DELETE FROM sts_entries WHERE host_hash = ?1")?;
            for op in drained {
                match op {
                    Op::Upsert(hash, entry) => {
                        upsert.execute(params![
                            hash.as_slice(),
                            entry.expiry.unix_micros(),
                            i64::from(entry.include_sub_domains),
                            entry.last_observed.unix_micros(),
                        ])?;
                    }
                    Op::Delete(hash) => {
                        delete.execute(params![hash.as_slice()])?;
                    }
                }
            }
        }
        tx.commit()
    })();
    if let Err(error) = result {
        tracing::warn!(%error, "couldn't write the TransportSecurity database");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(label: &str) -> PathBuf {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "machopo-hsts-{label}-{}-{unique}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn url(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn sts(value: &str) -> Vec<(String, String)> {
        vec![("strict-transport-security".to_owned(), value.to_owned())]
    }

    #[test]
    fn exact_and_subdomain_matching_expiry_and_fallthrough() {
        let (state, _owner) = TransportSecurityState::open(None).unwrap();
        let t0 = Time::from_unix_seconds(1_700_000_000);

        state.update_from_response_at(
            &url("https://example.test/"),
            &sts("max-age=600; includeSubDomains"),
            t0,
        );
        state.update_from_response_at(&url("https://sub.example.test/"), &sts("max-age=60"), t0);
        state.update_from_response_at(&url("https://only.example/"), &sts("max-age=600"), t0);

        assert!(state.should_upgrade_at(&url("http://example.test/a"), t0));
        assert!(state.should_upgrade_at(&url("http://sub.example.test/a"), t0));
        assert!(state.should_upgrade_at(&url("http://deep.sub.example.test/a"), t0));
        assert!(state.should_upgrade_at(&url("http://only.example/"), t0));
        assert!(!state.should_upgrade_at(&url("http://child.only.example/"), t0));

        // After `sub.example.test` expires at t0 + 60s, it must fall through to
        // its still-active `includeSubDomains` parent `example.test`.
        let t_sub_expired = t0.saturating_add_seconds(60);
        assert!(state.should_upgrade_at(&url("http://sub.example.test/a"), t_sub_expired));

        // After `example.test` also expires at t0 + 600s, neither upgrades.
        let t_all_expired = t0.saturating_add_seconds(600);
        assert!(!state.should_upgrade_at(&url("http://example.test/a"), t_all_expired));
        assert!(!state.should_upgrade_at(&url("http://sub.example.test/a"), t_all_expired));
    }

    #[test]
    fn max_age_is_clamped_to_one_year_and_zero_removes_exact_host() {
        let (state, _owner) = TransportSecurityState::open(None).unwrap();
        let t0 = Time::from_unix_seconds(1_700_000_000);

        state.update_from_response_at(
            &url("https://clamped.test/"),
            &sts("max-age=99999999999999"),
            t0,
        );
        assert!(state.should_upgrade_at(
            &url("http://clamped.test/"),
            t0.saturating_add_seconds(MAX_STS_MAX_AGE_SECS as i64 - 1),
        ));
        assert!(!state.should_upgrade_at(
            &url("http://clamped.test/"),
            t0.saturating_add_seconds(MAX_STS_MAX_AGE_SECS as i64),
        ));

        // `max-age=0` immediately deletes the exact host.
        state.update_from_response_at(&url("https://clamped.test/"), &sts("max-age=0"), t0);
        assert!(!state.should_upgrade_at(&url("http://clamped.test/"), t0));

        // Raw IP hosts are ignored.
        state.update_from_response_at(&url("https://127.0.0.1/"), &sts("max-age=3600"), t0);
        assert!(!state.should_upgrade_at(&url("http://127.0.0.1/"), t0));
    }

    #[test]
    fn capacity_evicts_expired_first_then_lru() {
        let (state, _owner) =
            TransportSecurityState::open_with_options(None, CommitOptions::default(), 2).unwrap();
        let t0 = Time::from_unix_seconds(1_700_000_000);

        state.update_from_response_at(&url("https://a.test/"), &sts("max-age=10"), t0);
        state.update_from_response_at(
            &url("https://b.test/"),
            &sts("max-age=100"),
            t0.saturating_add_seconds(1),
        );
        // At t0 + 20, `a.test` is expired; inserting `c.test` evicts `a.test`
        // and keeps `b.test`.
        let t1 = t0.saturating_add_seconds(20);
        state.update_from_response_at(&url("https://c.test/"), &sts("max-age=100"), t1);
        assert!(!state.should_upgrade_at(&url("http://a.test/"), t1));
        assert!(state.should_upgrade_at(&url("http://b.test/"), t1));
        assert!(state.should_upgrade_at(&url("http://c.test/"), t1));

        // Refresh `b.test` so `c.test` becomes the least recently observed;
        // inserting `d.test` must evict `c.test` and keep `b.test` + `d.test`.
        let t2 = t0.saturating_add_seconds(25);
        state.update_from_response_at(&url("https://b.test/"), &sts("max-age=100"), t2);
        let t3 = t0.saturating_add_seconds(30);
        state.update_from_response_at(&url("https://d.test/"), &sts("max-age=100"), t3);
        assert!(state.should_upgrade_at(&url("http://b.test/"), t3));
        assert!(!state.should_upgrade_at(&url("http://c.test/"), t3));
        assert!(state.should_upgrade_at(&url("http://d.test/"), t3));
    }

    #[test]
    fn lazy_disk_does_not_create_file_until_first_write_and_persists_hashed_hosts() {
        let dir = temp_dir("persist");
        let db_path = dir.join(DATABASE);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        // Opening on a fresh profile must not create `TransportSecurity` on disk.
        {
            let (state, _owner) = TransportSecurityState::open(Some(&dir)).unwrap();
            assert!(!db_path.exists());
            rt.block_on(state.wait_for_load());
            assert!(!state.should_upgrade(&url("http://secret-hsts-host.test/")));
            // `max-age=0` on a fresh profile also must not create an empty DB.
            state.update_from_response(&url("https://secret-hsts-host.test/"), &sts("max-age=0"));
            assert!(!db_path.exists());
        }
        assert!(!db_path.exists());

        // First positive write creates the DB and persists on drop.
        {
            let (state, _owner) = TransportSecurityState::open(Some(&dir)).unwrap();
            state.update_from_response(
                &url("https://secret-hsts-host.test/"),
                &sts("max-age=3600; includeSubDomains"),
            );
        }
        assert!(db_path.exists());

        // The on-disk SQLite file must never contain the plaintext hostname.
        let raw_bytes = std::fs::read(&db_path).unwrap();
        assert!(
            !raw_bytes
                .windows(b"secret-hsts-host".len())
                .any(|w| w == b"secret-hsts-host"),
            "plaintext hostname leaked into TransportSecurity database"
        );

        // Reopen on the same directory: asynchronous load restores the entry.
        {
            let (state, _owner) = TransportSecurityState::open(Some(&dir)).unwrap();
            rt.block_on(state.wait_for_load());
            assert!(state.should_upgrade(&url("http://secret-hsts-host.test/page")));
            assert!(state.should_upgrade(&url("http://sub.secret-hsts-host.test/page")));
            // `max-age=0` deletes on disk too.
            state.update_from_response(&url("https://secret-hsts-host.test/"), &sts("max-age=0"));
        }

        // Reopen again: deletion persisted.
        {
            let (state, _owner) = TransportSecurityState::open(Some(&dir)).unwrap();
            rt.block_on(state.wait_for_load());
            assert!(!state.should_upgrade(&url("http://secret-hsts-host.test/page")));
            assert!(!state.should_upgrade(&url("http://sub.secret-hsts-host.test/page")));
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn anti_supercookie_policy_allows_top_level_and_first_party_blocks_third_party() {
        let a_http = url("http://a.test/page");
        let a_sub_http = url("http://api.a.test/data");
        let b_http = url("http://b.test/frame");

        // Missing trusted params fails closed.
        assert!(!allows_hsts_for_trusted(&a_http, None));

        // Top-level main-frame navigation is always allowed (even cross-site).
        let main_nav = TrustedParams {
            is_main_frame_navigation: true,
            ..TrustedParams::default()
        };
        assert!(allows_hsts_for_trusted(&a_http, Some(&main_nav)));
        assert!(allows_hsts_for_trusted(&b_http, Some(&main_nav)));
        assert!(!allows_hsts_for_trusted(
            &url("data:text/html,hi"),
            Some(&main_nav)
        ));

        // First-party subresource / child frame under `http://a.test`:
        // same-site allowed (scheme-agnostic), cross-site blocked.
        let first_party = TrustedParams {
            site_for_cookies: Some("http://a.test".to_owned()),
            top_frame_site: Some("http://a.test".to_owned()),
            is_main_frame_navigation: false,
            ..TrustedParams::default()
        };
        assert!(allows_hsts_for_trusted(&a_http, Some(&first_party)));
        assert!(allows_hsts_for_trusted(&a_sub_http, Some(&first_party)));
        assert!(!allows_hsts_for_trusted(&b_http, Some(&first_party)));

        // Cross-site nested ancestor (`A -> B -> A`) or opaque document has
        // `site_for_cookies == None`: blocked even when target is `a.test`.
        let aba_nested = TrustedParams {
            site_for_cookies: None,
            top_frame_site: Some("https://a.test".to_owned()),
            is_main_frame_navigation: false,
            ..TrustedParams::default()
        };
        assert!(!allows_hsts_for_trusted(&a_http, Some(&aba_nested)));
    }
}
