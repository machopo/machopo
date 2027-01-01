//! Per-origin site permissions for a profile (Chromium's
//! `HostContentSettingsMap`): kept in memory for O(1) lookup on the UI thread
//! and persisted to the profile's `ContentSettings` SQLite database on a
//! dedicated writer thread when the profile is on disk.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base::memory::{self, Part};
use crossbeam_channel::{Receiver, Sender};
use site::{PermissionName, PermissionState, Site};
use sql::Database;
use sql::rusqlite::params;

use crate::Profile;

/// The database's filename in the profile's folder.
const DATABASE: &str = "ContentSettings";

/// Setting name for unprompted popups (`ContentSettingsType::POPUPS`).
const SETTING_POPUPS: &str = "popups";

/// Stored integer value for `CONTENT_SETTING_ALLOW`.
const VALUE_ALLOW: i64 = 1;

/// Stored integer value for `CONTENT_SETTING_BLOCK`.
const VALUE_DENY: i64 = 2;

/// Lifetime of an explicit Storage Access `Allow` grant (Chromium's
/// `kStorageAccessAPIExplicitPermissionLifetime`, 30 days).
pub const STORAGE_ACCESS_EXPLICIT_LIFETIME: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Schema migrations for `ContentSettings`, indexed by `PRAGMA user_version`.
const MIGRATIONS: &[&str] = &[
    "CREATE TABLE content_settings (
        origin TEXT NOT NULL,
        setting TEXT NOT NULL,
        value INTEGER NOT NULL,
        PRIMARY KEY (origin, setting)
    ) WITHOUT ROWID;",
    "CREATE TABLE storage_access_grants (
        embedded_site TEXT NOT NULL,
        top_level_site TEXT NOT NULL,
        decision INTEGER NOT NULL,
        expires_at_secs INTEGER,
        PRIMARY KEY (embedded_site, top_level_site)
    ) WITHOUT ROWID;",
    "CREATE TABLE external_protocols (
        origin TEXT NOT NULL,
        scheme TEXT NOT NULL,
        PRIMARY KEY (origin, scheme)
    ) WITHOUT ROWID;",
];

/// Persisted Storage Access decision for an `(embedded_site, top_level_site)`
/// pair (Chromium's `ContentSettingsType::STORAGE_ACCESS`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageAccessDecision {
    /// No stored decision (or an `Allow` grant has expired): prompt the user.
    Prompt,
    /// Explicitly allowed (expires after [`STORAGE_ACCESS_EXPLICIT_LIFETIME`]).
    Allow,
    /// Explicitly denied (persists until manually changed or cleared).
    Deny,
}

/// One active Storage Access entry under a top-level site, for UI display and
/// revocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StorageAccessEntry {
    /// Serialized schemeful embedded site (e.g. `"https://idp.example"`).
    pub embedded_site: String,
    /// Current non-prompt decision (`Allow` or `Deny`).
    pub decision: StorageAccessDecision,
}

/// That `origin` may have other programs open the URLs of `scheme` without
/// the user being asked, as they said once (an entry of Chromium's
/// `prefs::kProtocolHandlerPerOriginAllowedProtocols`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalProtocolPermission {
    pub origin: url::Origin,
    /// In lower case.
    pub scheme: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct StoredGrant {
    decision: StorageAccessDecision,
    expires_at_secs: Option<i64>,
}

impl StoredGrant {
    fn effective_at(self, now_secs: i64) -> StorageAccessDecision {
        match self.decision {
            StorageAccessDecision::Allow => {
                if self.expires_at_secs.is_some_and(|exp| now_secs < exp) {
                    StorageAccessDecision::Allow
                } else {
                    StorageAccessDecision::Prompt
                }
            }
            StorageAccessDecision::Deny => StorageAccessDecision::Deny,
            StorageAccessDecision::Prompt => StorageAccessDecision::Prompt,
        }
    }
}

fn unix_secs(now: SystemTime) -> i64 {
    now.duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

fn expiry_secs(now: SystemTime, lifetime: Duration) -> i64 {
    let delta = i64::try_from(lifetime.as_secs()).unwrap_or(i64::MAX);
    unix_secs(now).saturating_add(delta)
}

/// The profile's per-origin content settings (Chromium's
/// `HostContentSettingsMap`). Clones share the same in-memory table and
/// background persistence thread (when the profile is backed by a directory).
#[derive(Clone)]
pub struct ContentSettings {
    shared: Arc<Shared>,
}

struct Shared {
    /// Serialized tuple origins currently allowed to open unprompted popups.
    allowed_popups: RwLock<HashSet<String>>,
    /// Persisted Storage Access grants keyed by
    /// `(embedded_site.serialize(), top_level_site.serialize())`.
    storage_access: RwLock<HashMap<(String, String), StoredGrant>>,
    /// What automation says a permission is for an origin (serialized),
    /// whatever it is of itself: in memory alone, as it is a session's
    /// (Chromium's `PermissionControllerImpl`'s overrides).
    overrides: RwLock<HashMap<(PermissionName, String), PermissionState>>,
    /// The schemes of [`ExternalProtocolPermission`]s, by their origin.
    external_protocols: RwLock<HashMap<url::Origin, BTreeSet<String>>>,
    /// Disk writer thread, present only for disk-backed profiles whose database
    /// opened successfully.
    writer: Option<Writer>,
}

struct Writer {
    to_thread: Option<Sender<WriteTask>>,
    thread: Option<JoinHandle<()>>,
    /// Disconnected when the writer thread exits, giving [`ContentSettings::closed_by`]
    /// a deadline-bounded wait that `JoinHandle::join` does not provide.
    ended: Receiver<()>,
    /// Set when [`ContentSettings::close`] was called during shutdown.
    closed: AtomicBool,
}

impl Drop for Shared {
    fn drop(&mut self) {
        let Some(writer) = &mut self.writer else {
            return;
        };
        drop(writer.to_thread.take());
        // If shutdown already timed out waiting for this thread, let the
        // process exit rather than blocking indefinitely on a stuck disk.
        let given_up = *writer.closed.get_mut()
            && !matches!(
                writer.ended.try_recv(),
                Err(crossbeam_channel::TryRecvError::Disconnected)
            );
        if given_up {
            return;
        }
        if let Some(thread) = writer.thread.take() {
            drop(thread.join());
        }
    }
}

enum WriteTask {
    Set {
        origin: String,
        setting: &'static str,
        allow: bool,
    },
    SetStorageAccess {
        embedded_site: String,
        top_level_site: String,
        grant: Option<StoredGrant>,
    },
    ClearStorageAccess,
    SetExternalProtocol {
        origin: String,
        scheme: String,
        allow: bool,
    },
    /// Shutdown signal: finish queued writes, close the database, and exit.
    Close,
}

impl ContentSettings {
    /// Opens `profile`'s content settings: loaded synchronously from disk into
    /// memory if `profile` has a directory, with subsequent mutations written
    /// asynchronously on a dedicated thread. An in-memory profile keeps
    /// settings in memory only and spawns no thread.
    pub fn new(profile: &Profile) -> std::io::Result<Self> {
        Self::new_at(profile, SystemTime::now())
    }

    fn new_at(profile: &Profile, now: SystemTime) -> std::io::Result<Self> {
        let Some(dir) = profile.dir() else {
            return Ok(Self {
                shared: Arc::new(Shared {
                    allowed_popups: RwLock::new(HashSet::new()),
                    storage_access: RwLock::new(HashMap::new()),
                    overrides: RwLock::new(HashMap::new()),
                    external_protocols: RwLock::new(HashMap::new()),
                    writer: None,
                }),
            });
        };

        let opened = Database::open(Some(dir), DATABASE).and_then(|mut database| {
            database.migrate(MIGRATIONS)?;
            Ok(database)
        });
        let mut database = match opened {
            Ok(database) => database,
            Err(error) => {
                tracing::warn!(%error, "couldn't open content settings database: kept in memory");
                return Ok(Self {
                    shared: Arc::new(Shared {
                        allowed_popups: RwLock::new(HashSet::new()),
                        storage_access: RwLock::new(HashMap::new()),
                        overrides: RwLock::new(HashMap::new()),
                        external_protocols: RwLock::new(HashMap::new()),
                        writer: None,
                    }),
                });
            }
        };

        let allowed_popups = load_allowed_popups(&mut database);
        let storage_access = load_storage_access_grants(&mut database, unix_secs(now));
        let external_protocols = load_external_protocols(&mut database);
        let (to_thread, tasks) = crossbeam_channel::unbounded();
        let (end, ended) = crossbeam_channel::bounded(0);
        let thread = std::thread::Builder::new()
            .name("ContentSettings".into())
            .spawn(move || {
                let _end: Sender<()> = end;
                let _part = memory::part(Part::Storage);
                run_writer(database, &tasks);
            })?;

        Ok(Self {
            shared: Arc::new(Shared {
                allowed_popups: RwLock::new(allowed_popups),
                storage_access: RwLock::new(storage_access),
                overrides: RwLock::new(HashMap::new()),
                external_protocols: RwLock::new(external_protocols),
                writer: Some(Writer {
                    to_thread: Some(to_thread),
                    thread: Some(thread),
                    ended,
                    closed: AtomicBool::new(false),
                }),
            }),
        })
    }

    /// Whether `origin` is permitted to open unprompted popups.
    ///
    /// Opaque origins (`file:`, `data:`, `about:blank`, sandboxed documents
    /// without `allow-same-origin`) are never permitted by persisted settings
    /// and always return `false`.
    pub fn is_popup_allowed(&self, origin: &url::Origin) -> bool {
        if !origin.is_tuple() {
            return false;
        }
        let serialized = origin.ascii_serialization();
        let allowed = self
            .shared
            .allowed_popups
            .read()
            .unwrap_or_else(|e| e.into_inner());
        allowed.contains(&serialized)
    }

    /// Updates whether `origin` is allowed to open unprompted popups, queuing
    /// the change for disk persistence when backed by a profile directory.
    ///
    /// Returns `false` without mutating state if `origin` is opaque.
    pub fn set_popup_allowed(&self, origin: &url::Origin, allow: bool) -> bool {
        if !origin.is_tuple() {
            return false;
        }
        let serialized = origin.ascii_serialization();
        // Hold the write lock while enqueueing so concurrent toggles arrive at
        // the writer thread in the exact order applied to memory.
        let mut allowed = self
            .shared
            .allowed_popups
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let changed = if allow {
            allowed.insert(serialized.clone())
        } else {
            allowed.remove(&serialized)
        };
        if changed
            && let Some(writer) = &self.shared.writer
            && let Some(to_thread) = &writer.to_thread
        {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_thread.send(WriteTask::Set {
                origin: serialized,
                setting: SETTING_POPUPS,
                allow,
            });
        }
        true
    }

    /// Returns the persisted Storage Access decision for
    /// `(embedded_site, top_level_site)` at the current wall-clock time.
    ///
    /// Opaque sites always return [`StorageAccessDecision::Prompt`].
    pub fn storage_access_decision(
        &self,
        embedded_site: &Site,
        top_level_site: &Site,
    ) -> StorageAccessDecision {
        self.storage_access_decision_at(embedded_site, top_level_site, SystemTime::now())
    }

    /// Deterministic-clock variant of [`storage_access_decision`](Self::storage_access_decision).
    pub fn storage_access_decision_at(
        &self,
        embedded_site: &Site,
        top_level_site: &Site,
        now: SystemTime,
    ) -> StorageAccessDecision {
        if embedded_site.is_opaque() || top_level_site.is_opaque() {
            return StorageAccessDecision::Prompt;
        }
        let key = (embedded_site.serialize(), top_level_site.serialize());
        let grants = self
            .shared
            .storage_access
            .read()
            .unwrap_or_else(|e| e.into_inner());
        grants
            .get(&key)
            .copied()
            .map_or(StorageAccessDecision::Prompt, |grant| {
                grant.effective_at(unix_secs(now))
            })
    }

    /// Updates the persisted Storage Access decision for
    /// `(embedded_site, top_level_site)`.
    ///
    /// - [`StorageAccessDecision::Allow`] records an explicit grant expiring in
    ///   [`STORAGE_ACCESS_EXPLICIT_LIFETIME`] (30 days).
    /// - [`StorageAccessDecision::Deny`] records an explicit block without expiry.
    /// - [`StorageAccessDecision::Prompt`] deletes any stored decision.
    ///
    /// Returns `false` without mutating state if either site is opaque.
    pub fn set_storage_access(
        &self,
        embedded_site: &Site,
        top_level_site: &Site,
        decision: StorageAccessDecision,
    ) -> bool {
        self.set_storage_access_at(embedded_site, top_level_site, decision, SystemTime::now())
    }

    /// Deterministic-clock variant of [`set_storage_access`](Self::set_storage_access).
    pub fn set_storage_access_at(
        &self,
        embedded_site: &Site,
        top_level_site: &Site,
        decision: StorageAccessDecision,
        now: SystemTime,
    ) -> bool {
        if embedded_site.is_opaque() || top_level_site.is_opaque() {
            return false;
        }
        let embedded = embedded_site.serialize();
        let top = top_level_site.serialize();
        let key = (embedded.clone(), top.clone());
        let grant = match decision {
            StorageAccessDecision::Prompt => None,
            StorageAccessDecision::Allow => Some(StoredGrant {
                decision: StorageAccessDecision::Allow,
                expires_at_secs: Some(expiry_secs(now, STORAGE_ACCESS_EXPLICIT_LIFETIME)),
            }),
            StorageAccessDecision::Deny => Some(StoredGrant {
                decision: StorageAccessDecision::Deny,
                expires_at_secs: None,
            }),
        };
        // Hold the write lock while enqueueing so concurrent updates arrive at
        // the writer thread in the exact order applied to memory.
        let mut grants = self
            .shared
            .storage_access
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let should_write = match grant {
            Some(stored) => {
                grants.insert(key, stored);
                true
            }
            None => grants.remove(&key).is_some(),
        };
        if should_write
            && let Some(writer) = &self.shared.writer
            && let Some(to_thread) = &writer.to_thread
            && let Err(error) = to_thread.send(WriteTask::SetStorageAccess {
                embedded_site: embedded,
                top_level_site: top,
                grant,
            })
        {
            tracing::warn!(%error, "couldn't enqueue storage access setting update");
        }
        true
    }

    /// What automation says `origin`'s permission `name` is, if it did.
    pub fn permission_override(
        &self,
        name: PermissionName,
        origin: &url::Origin,
    ) -> Option<PermissionState> {
        let overrides = self
            .shared
            .overrides
            .read()
            .unwrap_or_else(|e| e.into_inner());
        if overrides.is_empty() {
            return None;
        }
        overrides
            .get(&(name, origin.ascii_serialization()))
            .copied()
    }

    /// `origin`'s permission `name` is `state` from now on, until
    /// [`clear_permission_overrides`](Self::clear_permission_overrides).
    ///
    /// Returns `false` without mutating state if `origin` is opaque.
    pub fn override_permission(
        &self,
        name: PermissionName,
        origin: &url::Origin,
        state: PermissionState,
    ) -> bool {
        if !origin.is_tuple() {
            return false;
        }
        self.shared
            .overrides
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert((name, origin.ascii_serialization()), state);
        true
    }

    /// Every permission is what it is of itself again.
    pub fn clear_permission_overrides(&self) {
        self.shared
            .overrides
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }

    /// Removes every stored Storage Access grant and denial (both in memory and
    /// on disk), leaving other content settings (such as popups) untouched.
    pub fn clear_storage_access_grants(&self) {
        let mut grants = self
            .shared
            .storage_access
            .write()
            .unwrap_or_else(|e| e.into_inner());
        if grants.is_empty() {
            return;
        }
        grants.clear();
        if let Some(writer) = &self.shared.writer
            && let Some(to_thread) = &writer.to_thread
            && let Err(error) = to_thread.send(WriteTask::ClearStorageAccess)
        {
            tracing::warn!(%error, "couldn't enqueue storage access grant clear");
        }
    }

    /// Lists all active (`Allow` and `Deny`, excluding expired) Storage Access
    /// entries recorded under `top_level_site`, sorted by `embedded_site`.
    pub fn storage_access_entries_for_top_site(
        &self,
        top_level_site: &Site,
    ) -> Vec<StorageAccessEntry> {
        self.storage_access_entries_for_top_site_at(top_level_site, SystemTime::now())
    }

    /// Deterministic-clock variant of
    /// [`storage_access_entries_for_top_site`](Self::storage_access_entries_for_top_site).
    pub fn storage_access_entries_for_top_site_at(
        &self,
        top_level_site: &Site,
        now: SystemTime,
    ) -> Vec<StorageAccessEntry> {
        if top_level_site.is_opaque() {
            return Vec::new();
        }
        let target_top = top_level_site.serialize();
        let now_secs = unix_secs(now);
        let grants = self
            .shared
            .storage_access
            .read()
            .unwrap_or_else(|e| e.into_inner());
        let mut entries: Vec<StorageAccessEntry> = grants
            .iter()
            .filter_map(|((embedded, top), grant)| {
                if top != &target_top {
                    return None;
                }
                let decision = grant.effective_at(now_secs);
                if decision == StorageAccessDecision::Prompt {
                    return None;
                }
                Some(StorageAccessEntry {
                    embedded_site: embedded.clone(),
                    decision,
                })
            })
            .collect();
        entries.sort_by(|a, b| a.embedded_site.cmp(&b.embedded_site));
        entries
    }

    /// Whether `origin` may have another program open the URLs of `scheme`,
    /// in lower case, without the user being asked.
    pub fn is_external_protocol_allowed(&self, origin: &url::Origin, scheme: &str) -> bool {
        let allowed = self
            .shared
            .external_protocols
            .read()
            .unwrap_or_else(|e| e.into_inner());
        allowed
            .get(origin)
            .is_some_and(|schemes| schemes.contains(scheme))
    }

    /// The user is asked no more (`allow`), or again, before another program
    /// opens the URLs of `permission`'s scheme for its origin.
    ///
    /// Returns `false` without mutating state if that can't be remembered of
    /// the origin: only of a potentially trustworthy one can it be, as
    /// anybody on the way could speak for another (Chromium's
    /// `MayRememberAllowDecisionsForThisOrigin`).
    pub fn set_external_protocol_allowed(
        &self,
        permission: &ExternalProtocolPermission,
        allow: bool,
    ) -> bool {
        let ExternalProtocolPermission { origin, scheme } = permission;
        if !site::is_potentially_trustworthy_origin(origin) {
            return false;
        }
        // The write lock is held as the writer thread is told, so that it
        // hears of what changed in the order it did.
        let mut allowed = self
            .shared
            .external_protocols
            .write()
            .unwrap_or_else(|e| e.into_inner());
        let changed = if allow {
            let schemes = allowed.entry(origin.clone()).or_default();
            schemes.insert(scheme.clone())
        } else if let Some(schemes) = allowed.get_mut(origin) {
            let removed = schemes.remove(scheme);
            if schemes.is_empty() {
                allowed.remove(origin);
            }
            removed
        } else {
            false
        };
        if changed
            && let Some(writer) = &self.shared.writer
            && let Some(to_thread) = &writer.to_thread
            && let Err(error) = to_thread.send(WriteTask::SetExternalProtocol {
                origin: origin.ascii_serialization(),
                scheme: scheme.clone(),
                allow,
            })
        {
            tracing::warn!(%error, "couldn't enqueue external protocol setting update");
        }
        true
    }

    /// What is allowed to any of `origins`, sorted by origin, then scheme.
    pub fn external_protocols_allowed_to<'a>(
        &self,
        origins: impl IntoIterator<Item = &'a url::Origin>,
    ) -> Vec<ExternalProtocolPermission> {
        let allowed = self
            .shared
            .external_protocols
            .read()
            .unwrap_or_else(|e| e.into_inner());
        // Asked for as often as the browser's UI is brought up to date, and
        // seldom is there any.
        if allowed.is_empty() {
            return Vec::new();
        }
        let origins: HashSet<&url::Origin> = origins.into_iter().collect();
        let mut found: Vec<(String, &url::Origin, &BTreeSet<String>)> = origins
            .into_iter()
            .filter_map(|origin| Some((origin.ascii_serialization(), origin, allowed.get(origin)?)))
            .collect();
        found.sort_by(|(a, ..), (b, ..)| a.cmp(b));
        found
            .into_iter()
            .flat_map(|(_, origin, schemes)| {
                schemes.iter().map(|scheme| ExternalProtocolPermission {
                    origin: origin.clone(),
                    scheme: scheme.clone(),
                })
            })
            .collect()
    }

    /// Signals the writer thread to finish queued writes and close its
    /// database without waiting; [`closed_by`](Self::closed_by) waits.
    pub fn close(&self) {
        let Some(writer) = &self.shared.writer else {
            return;
        };
        writer.closed.store(true, Ordering::Relaxed);
        if let Some(to_thread) = &writer.to_thread {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_thread.send(WriteTask::Close);
        }
    }

    /// Returns a weak [`net::StorageAccessPolicy`] view for the detached
    /// `NetworkService` thread so `CookieJar` never extends the lifetime of
    /// this handle's disk writer thread past `StoragePartition` drop.
    pub(crate) fn weak_storage_access_policy(&self) -> Arc<dyn net::StorageAccessPolicy> {
        Arc::new(WeakStorageAccessPolicy(Arc::downgrade(&self.shared)))
    }

    /// Whether the writer thread started by a disk-backed profile has exited
    /// by `deadline` (always `true` for in-memory profiles).
    pub fn closed_by(&self, deadline: Instant) -> bool {
        let Some(writer) = &self.shared.writer else {
            return true;
        };
        matches!(
            writer.ended.recv_deadline(deadline),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        )
    }
}

struct WeakStorageAccessPolicy(Weak<Shared>);

impl net::StorageAccessPolicy for WeakStorageAccessPolicy {
    fn is_storage_access_allowed(&self, embedded_site: &Site, top_frame_site: &Site) -> bool {
        self.0.upgrade().is_some_and(|shared| {
            ContentSettings { shared }.is_storage_access_allowed(embedded_site, top_frame_site)
        })
    }
}

impl net::StorageAccessPolicy for ContentSettings {
    fn is_storage_access_allowed(&self, embedded_site: &Site, top_frame_site: &Site) -> bool {
        self.storage_access_decision(embedded_site, top_frame_site) == StorageAccessDecision::Allow
    }
}

fn load_allowed_popups(database: &mut Database) -> HashSet<String> {
    let loaded = database
        .connection()
        .prepare("SELECT origin FROM content_settings WHERE setting = ?1 AND value = ?2")
        .and_then(|mut statement| {
            statement
                .query_map(params![SETTING_POPUPS, VALUE_ALLOW], |row| {
                    row.get::<_, String>(0)
                })?
                .collect::<Result<HashSet<String>, _>>()
        });
    loaded.unwrap_or_else(|error| {
        tracing::warn!(%error, "couldn't read content settings");
        HashSet::new()
    })
}

fn load_storage_access_grants(
    database: &mut Database,
    now_secs: i64,
) -> HashMap<(String, String), StoredGrant> {
    if let Err(error) = database.connection().execute(
        "DELETE FROM storage_access_grants \
         WHERE decision = ?1 AND (expires_at_secs IS NULL OR expires_at_secs <= ?2)",
        params![VALUE_ALLOW, now_secs],
    ) {
        tracing::warn!(%error, "couldn't prune expired storage access grants");
    }
    let loaded = database
        .connection()
        .prepare(
            "SELECT embedded_site, top_level_site, decision, expires_at_secs \
             FROM storage_access_grants",
        )
        .and_then(|mut statement| {
            let rows = statement.query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                    row.get::<_, Option<i64>>(3)?,
                ))
            })?;
            let mut grants = HashMap::new();
            for row in rows {
                let (embedded_site, top_level_site, raw_decision, expires_at_secs) = row?;
                let grant = match raw_decision {
                    VALUE_ALLOW => StoredGrant {
                        decision: StorageAccessDecision::Allow,
                        expires_at_secs,
                    },
                    VALUE_DENY => StoredGrant {
                        decision: StorageAccessDecision::Deny,
                        expires_at_secs: None,
                    },
                    _ => continue,
                };
                if grant.effective_at(now_secs) != StorageAccessDecision::Prompt {
                    grants.insert((embedded_site, top_level_site), grant);
                }
            }
            Ok(grants)
        });
    loaded.unwrap_or_else(|error| {
        tracing::warn!(%error, "couldn't read storage access grants");
        HashMap::new()
    })
}

fn load_external_protocols(database: &mut Database) -> HashMap<url::Origin, BTreeSet<String>> {
    let loaded = database
        .connection()
        .prepare("SELECT origin, scheme FROM external_protocols")
        .and_then(|mut statement| {
            statement
                .query_map([], |row| {
                    Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                })?
                .collect::<Result<Vec<_>, _>>()
        })
        .unwrap_or_else(|error| {
            tracing::warn!(%error, "couldn't read external protocol settings");
            Vec::new()
        });
    let mut allowed: HashMap<url::Origin, BTreeSet<String>> = HashMap::new();
    for (origin, scheme) in loaded {
        if let Ok(url) = url::Url::parse(&origin) {
            allowed.entry(url.origin()).or_default().insert(scheme);
        }
    }
    allowed
}

fn run_writer(mut database: Database, tasks: &Receiver<WriteTask>) {
    while let Ok(task) = tasks.recv() {
        match task {
            WriteTask::Set {
                origin,
                setting,
                allow,
            } => {
                let result = if allow {
                    database.connection().execute(
                        "INSERT OR REPLACE INTO content_settings (origin, setting, value) \
                         VALUES (?1, ?2, ?3)",
                        params![origin, setting, VALUE_ALLOW],
                    )
                } else {
                    database.connection().execute(
                        "DELETE FROM content_settings WHERE origin = ?1 AND setting = ?2",
                        params![origin, setting],
                    )
                };
                if let Err(error) = result {
                    tracing::warn!(%error, "couldn't write content settings");
                }
            }
            WriteTask::SetStorageAccess {
                embedded_site,
                top_level_site,
                grant,
            } => {
                let result = match grant {
                    Some(stored) => {
                        let raw_decision = match stored.decision {
                            StorageAccessDecision::Allow => VALUE_ALLOW,
                            StorageAccessDecision::Deny => VALUE_DENY,
                            StorageAccessDecision::Prompt => continue,
                        };
                        database.connection().execute(
                            "INSERT OR REPLACE INTO storage_access_grants \
                             (embedded_site, top_level_site, decision, expires_at_secs) \
                             VALUES (?1, ?2, ?3, ?4)",
                            params![
                                embedded_site,
                                top_level_site,
                                raw_decision,
                                stored.expires_at_secs
                            ],
                        )
                    }
                    None => database.connection().execute(
                        "DELETE FROM storage_access_grants \
                         WHERE embedded_site = ?1 AND top_level_site = ?2",
                        params![embedded_site, top_level_site],
                    ),
                };
                if let Err(error) = result {
                    tracing::warn!(%error, "couldn't write storage access grant");
                }
            }
            WriteTask::ClearStorageAccess => {
                if let Err(error) = database
                    .connection()
                    .execute("DELETE FROM storage_access_grants", [])
                {
                    tracing::warn!(%error, "couldn't clear storage access grants");
                }
            }
            WriteTask::SetExternalProtocol {
                origin,
                scheme,
                allow,
            } => {
                let statement = if allow {
                    "INSERT OR IGNORE INTO external_protocols (origin, scheme) VALUES (?1, ?2)"
                } else {
                    "DELETE FROM external_protocols WHERE origin = ?1 AND scheme = ?2"
                };
                if let Err(error) = database
                    .connection()
                    .execute(statement, params![origin, scheme])
                {
                    tracing::warn!(%error, "couldn't write external protocol setting");
                }
            }
            WriteTask::Close => return,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::*;

    fn scratch(name: &str) -> base::ScopedTempDir {
        base::ScopedTempDir::new(&format!("content-settings-{name}")).unwrap()
    }

    fn origin(raw: &str) -> url::Origin {
        url::Url::parse(raw).unwrap().origin()
    }

    #[test]
    fn in_memory_profile_toggles_tuple_origins_and_rejects_opaque() {
        let settings = ContentSettings::new(&Profile::in_memory()).unwrap();
        assert!(settings.shared.writer.is_none());
        assert!(settings.closed_by(Instant::now()));

        let example = origin("https://example.com/path");
        let other = origin("https://other.example/");
        let opaque = url::Origin::new_opaque();
        let file = origin("file:///tmp/index.html");
        let data = origin("data:text/html,<p>hi</p>");

        assert!(!settings.is_popup_allowed(&example));
        assert!(settings.set_popup_allowed(&example, true));
        assert!(settings.is_popup_allowed(&example));
        assert!(!settings.is_popup_allowed(&other));

        assert!(settings.set_popup_allowed(&example, false));
        assert!(!settings.is_popup_allowed(&example));

        for bad in [&opaque, &file, &data] {
            assert!(!settings.set_popup_allowed(bad, true));
            assert!(!settings.is_popup_allowed(bad));
        }
    }

    #[test]
    fn overrides_are_an_origin_s_and_of_this_run_alone() {
        let temp = scratch("overrides");
        let profile = Profile::open(temp.path()).unwrap();
        let settings = ContentSettings::new(&profile).unwrap();
        let a = origin("https://a.example/page");
        let lock = PermissionName::ScreenWakeLock;
        assert_eq!(settings.permission_override(lock, &a), None);
        assert!(settings.override_permission(lock, &a, PermissionState::Denied));
        assert_eq!(
            settings.permission_override(lock, &a),
            Some(PermissionState::Denied)
        );
        for other in [
            "https://b.example/",
            "http://a.example/",
            "https://a.example:1/",
        ] {
            assert_eq!(settings.permission_override(lock, &origin(other)), None);
        }
        assert_eq!(
            settings.permission_override(PermissionName::StorageAccess, &a),
            None
        );
        let opaque = url::Origin::new_opaque();
        assert!(!settings.override_permission(lock, &opaque, PermissionState::Denied));
        assert_eq!(settings.permission_override(lock, &opaque), None);
        drop(settings);

        let settings = ContentSettings::new(&profile).unwrap();
        assert_eq!(settings.permission_override(lock, &a), None);
        assert!(settings.override_permission(lock, &a, PermissionState::Prompt));
        settings.clear_permission_overrides();
        assert_eq!(settings.permission_override(lock, &a), None);
    }

    #[test]
    fn disk_profile_persists_allow_and_revoke_across_reopen() {
        let temp = scratch("persist");
        let dir = temp.path();
        let a = origin("https://a.example:8443/page");
        let b = origin("http://b.example/");

        {
            let profile = Profile::open(dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(settings.shared.writer.is_some());
            assert!(settings.set_popup_allowed(&a, true));
            assert!(settings.set_popup_allowed(&b, true));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }

        // Reopen and verify both origins were loaded synchronously.
        {
            let profile = Profile::open(dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(settings.is_popup_allowed(&a));
            assert!(settings.is_popup_allowed(&b));

            // Revoke `a`, keep `b`.
            assert!(settings.set_popup_allowed(&a, false));
            assert!(!settings.is_popup_allowed(&a));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }

        // Reopen again and verify the revocation persisted.
        {
            let profile = Profile::open(dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(!settings.is_popup_allowed(&a));
            assert!(settings.is_popup_allowed(&b));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }
    }

    #[test]
    fn corrupt_database_file_recovers_cleanly() {
        let temp = scratch("corrupt");
        let dir = temp.path();
        std::fs::write(dir.join(DATABASE), b"not a sqlite database").unwrap();

        let a = origin("https://recovered.example/");
        {
            let profile = Profile::open(dir).unwrap();
            let settings = ContentSettings::new(&profile).unwrap();
            assert!(!settings.is_popup_allowed(&a));
            assert!(settings.set_popup_allowed(&a, true));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }
        assert!(dir.join(format!("{DATABASE}.corrupt")).exists());

        let profile = Profile::open(dir).unwrap();
        let settings = ContentSettings::new(&profile).unwrap();
        assert!(settings.is_popup_allowed(&a));
        settings.close();
        assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
    }

    #[test]
    fn closed_writer_given_up_on_is_let_go_on_drop() {
        let (release, held) = crossbeam_channel::bounded::<()>(0);
        let (to_thread, _tasks) = crossbeam_channel::unbounded();
        let (end, ended) = crossbeam_channel::bounded::<()>(0);
        let thread = std::thread::spawn(move || {
            let _end = end;
            let _ = held.recv();
        });
        let settings = ContentSettings {
            shared: Arc::new(Shared {
                allowed_popups: RwLock::new(HashSet::new()),
                storage_access: RwLock::new(HashMap::new()),
                overrides: RwLock::new(HashMap::new()),
                external_protocols: RwLock::new(HashMap::new()),
                writer: Some(Writer {
                    to_thread: Some(to_thread),
                    thread: Some(thread),
                    ended,
                    closed: AtomicBool::new(false),
                }),
            }),
        };
        settings.close();
        assert!(!settings.closed_by(Instant::now() + Duration::from_millis(20)));
        let dropped = std::thread::spawn(move || drop(settings));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dropped.is_finished() {
            assert!(Instant::now() < deadline, "drop waited for a stuck writer");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(release);
    }

    fn site(raw: &str) -> Site {
        Site::of_url(&url::Url::parse(raw).unwrap())
    }

    #[test]
    fn storage_access_decisions_expire_reject_opaque_and_implement_policy() {
        use net::StorageAccessPolicy;

        let settings = ContentSettings::new(&Profile::in_memory()).unwrap();
        let idp = site("https://sub.idp.example/login");
        let idp_root = site("https://idp.example/");
        let news = site("https://www.news.example/article");
        let other = site("https://other.example/");
        let opaque = Site::of(&url::Origin::new_opaque());
        let t0 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);

        // Opaque sites always fail closed and never mutate state.
        assert!(!settings.set_storage_access_at(&opaque, &news, StorageAccessDecision::Allow, t0));
        assert!(!settings.set_storage_access_at(&idp, &opaque, StorageAccessDecision::Allow, t0));
        assert_eq!(
            settings.storage_access_decision_at(&opaque, &news, t0),
            StorageAccessDecision::Prompt
        );
        assert_eq!(
            settings.storage_access_decision_at(&idp, &opaque, t0),
            StorageAccessDecision::Prompt
        );
        assert!(
            settings
                .storage_access_entries_for_top_site_at(&opaque, t0)
                .is_empty()
        );

        // Schemeful site equivalence: sub.idp.example matches idp.example.
        assert!(settings.set_storage_access_at(&idp, &news, StorageAccessDecision::Allow, t0));
        assert_eq!(
            settings.storage_access_decision_at(&idp_root, &news, t0),
            StorageAccessDecision::Allow
        );
        assert_eq!(
            settings.storage_access_decision_at(&idp_root, &other, t0),
            StorageAccessDecision::Prompt
        );
        // Just before 30 days: still allowed.
        let before_expiry = t0 + STORAGE_ACCESS_EXPLICIT_LIFETIME - Duration::from_secs(1);
        assert_eq!(
            settings.storage_access_decision_at(&idp_root, &news, before_expiry),
            StorageAccessDecision::Allow
        );
        // At 30 days: expired back to Prompt.
        let at_expiry = t0 + STORAGE_ACCESS_EXPLICIT_LIFETIME;
        assert_eq!(
            settings.storage_access_decision_at(&idp_root, &news, at_expiry),
            StorageAccessDecision::Prompt
        );
        assert!(
            settings
                .storage_access_entries_for_top_site_at(&news, at_expiry)
                .is_empty()
        );

        // Deny does not expire.
        let ads = site("https://ads.example/");
        assert!(settings.set_storage_access_at(&ads, &news, StorageAccessDecision::Deny, t0));
        let far_future = t0 + STORAGE_ACCESS_EXPLICIT_LIFETIME * 10;
        assert_eq!(
            settings.storage_access_decision_at(&ads, &news, far_future),
            StorageAccessDecision::Deny
        );

        // Entries for top site are sorted by embedded_site and exclude expired rows.
        assert_eq!(
            settings.storage_access_entries_for_top_site_at(&news, before_expiry),
            vec![
                StorageAccessEntry {
                    embedded_site: "https://ads.example".to_owned(),
                    decision: StorageAccessDecision::Deny,
                },
                StorageAccessEntry {
                    embedded_site: "https://idp.example".to_owned(),
                    decision: StorageAccessDecision::Allow,
                },
            ]
        );

        // StorageAccessPolicy uses live wall-clock decisions.
        assert!(settings.set_storage_access(&idp, &news, StorageAccessDecision::Allow));
        assert!(settings.is_storage_access_allowed(&idp_root, &news));
        assert!(!settings.is_storage_access_allowed(&ads, &news));
        assert!(!settings.is_storage_access_allowed(&idp_root, &other));

        // Prompt resets a single pair; clear_storage_access_grants wipes all without touching popups.
        let popup_origin = origin("https://news.example/");
        assert!(settings.set_popup_allowed(&popup_origin, true));
        assert!(settings.set_storage_access(&idp, &news, StorageAccessDecision::Prompt));
        assert!(!settings.is_storage_access_allowed(&idp_root, &news));
        settings.clear_storage_access_grants();
        assert_eq!(
            settings.storage_access_decision(&ads, &news),
            StorageAccessDecision::Prompt
        );
        assert!(settings.is_popup_allowed(&popup_origin));
    }

    #[test]
    fn v1_database_migrates_to_v2_and_persists_and_prunes_storage_access_grants() {
        let temp = scratch("storage-access-v1-to-v2");
        let dir = temp.path();
        let popup_origin = origin("https://pop.example/");
        let idp = site("https://idp.example/");
        let ads = site("https://ads.example/");
        let news = site("https://news.example/");

        // Seed a v1 database manually (only `content_settings` table, user_version = 1).
        {
            let mut db = Database::open(Some(dir), DATABASE).unwrap();
            db.migrate(&MIGRATIONS[..1]).unwrap();
            db.connection()
                .execute(
                    "INSERT INTO content_settings (origin, setting, value) VALUES (?1, ?2, ?3)",
                    params![
                        popup_origin.ascii_serialization(),
                        SETTING_POPUPS,
                        VALUE_ALLOW
                    ],
                )
                .unwrap();
        }

        let t0 = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        // Open with v2 migrations: popup setting survives; write Allow + Deny grants.
        {
            let profile = Profile::open(dir).unwrap();
            let settings = ContentSettings::new_at(&profile, t0).unwrap();
            assert!(settings.is_popup_allowed(&popup_origin));
            assert!(settings.set_storage_access_at(&idp, &news, StorageAccessDecision::Allow, t0));
            assert!(settings.set_storage_access_at(&ads, &news, StorageAccessDecision::Deny, t0));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }

        // Reopen before expiry: both Allow and Deny are restored.
        {
            let profile = Profile::open(dir).unwrap();
            let t1 = t0 + Duration::from_secs(3600);
            let settings = ContentSettings::new_at(&profile, t1).unwrap();
            assert!(settings.is_popup_allowed(&popup_origin));
            assert_eq!(
                settings.storage_access_decision_at(&idp, &news, t1),
                StorageAccessDecision::Allow
            );
            assert_eq!(
                settings.storage_access_decision_at(&ads, &news, t1),
                StorageAccessDecision::Deny
            );
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }

        // Reopen after 30 days: Allow is pruned from disk and memory; Deny persists.
        {
            let profile = Profile::open(dir).unwrap();
            let t_expired = t0 + STORAGE_ACCESS_EXPLICIT_LIFETIME + Duration::from_secs(1);
            let settings = ContentSettings::new_at(&profile, t_expired).unwrap();
            assert_eq!(
                settings.storage_access_decision_at(&idp, &news, t_expired),
                StorageAccessDecision::Prompt
            );
            assert_eq!(
                settings.storage_access_decision_at(&ads, &news, t_expired),
                StorageAccessDecision::Deny
            );
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }
        // Verify the expired Allow row was physically pruned from SQLite on open
        // (reopening at an earlier clock `t0` must not resurrect it).
        {
            let profile = Profile::open(dir).unwrap();
            let settings = ContentSettings::new_at(&profile, t0).unwrap();
            assert_eq!(
                settings.storage_access_decision_at(&idp, &news, t0),
                StorageAccessDecision::Prompt
            );
            assert_eq!(
                settings.storage_access_decision_at(&ads, &news, t0),
                StorageAccessDecision::Deny
            );
            // Clear all storage access grants and verify persistence.
            settings.clear_storage_access_grants();
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }

        {
            let profile = Profile::open(dir).unwrap();
            let settings = ContentSettings::new_at(&profile, t0).unwrap();
            assert_eq!(
                settings.storage_access_decision_at(&ads, &news, t0),
                StorageAccessDecision::Prompt
            );
            assert!(settings.is_popup_allowed(&popup_origin));
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        }
    }

    fn permission(url: &str, scheme: &str) -> ExternalProtocolPermission {
        ExternalProtocolPermission {
            origin: origin(url),
            scheme: scheme.to_owned(),
        }
    }

    #[test]
    fn external_protocols_are_allowed_to_an_origin_by_scheme() {
        let settings = ContentSettings::new(&Profile::in_memory()).unwrap();
        let slack = permission("https://team.example/a", "slack");
        let is_allowed =
            |url: &str, scheme: &str| settings.is_external_protocol_allowed(&origin(url), scheme);
        assert!(!is_allowed("https://team.example", "slack"));
        assert!(settings.set_external_protocol_allowed(&slack, true));
        assert!(is_allowed("https://team.example/b", "slack"));
        assert!(!is_allowed("https://team.example", "zoom"));
        for other in [
            "http://team.example",
            "https://team.example:8443",
            "https://www.team.example",
        ] {
            assert!(!is_allowed(other, "slack"), "{other}");
        }
        // One of two taken back leaves the other.
        let zoom = permission("https://team.example", "zoom");
        assert!(settings.set_external_protocol_allowed(&zoom, true));
        assert!(settings.set_external_protocol_allowed(&slack, false));
        assert!(!is_allowed("https://team.example", "slack"));
        assert!(is_allowed("https://team.example", "zoom"));
    }

    /// Of a site that anybody on the way may speak for, or that is none.
    #[test]
    fn external_protocols_are_remembered_only_of_a_trustworthy_origin() {
        let settings = ContentSettings::new(&Profile::in_memory()).unwrap();
        let local = permission("http://a.localhost:8080", "slack");
        assert!(settings.set_external_protocol_allowed(&local, true));
        for url in ["http://team.example", "file:///a.html", "data:,a"] {
            let permission = permission(url, "slack");
            assert!(!settings.set_external_protocol_allowed(&permission, true));
            assert!(!settings.is_external_protocol_allowed(&permission.origin, "slack"));
        }
    }

    #[test]
    fn external_protocols_are_listed_for_the_origins_asked_about() {
        let settings = ContentSettings::new(&Profile::in_memory()).unwrap();
        let (a, b, c) = (
            origin("https://a.example"),
            origin("https://b.example"),
            origin("https://c.example"),
        );
        assert_eq!(settings.external_protocols_allowed_to([&a]), []);
        let allowed = [
            permission("https://a.example", "slack"),
            permission("https://a.example", "zoom"),
            permission("https://b.example", "msteams"),
            permission("https://c.example", "slack"),
        ];
        for permission in allowed.iter().rev() {
            assert!(settings.set_external_protocol_allowed(permission, true));
        }
        let none = url::Origin::new_opaque();
        // Each once, however many frames are its.
        let listed = settings.external_protocols_allowed_to([&b, &none, &a, &b, &a]);
        assert_eq!(listed, allowed[..3]);
        assert_eq!(settings.external_protocols_allowed_to([&c]), allowed[3..]);
        assert_eq!(settings.external_protocols_allowed_to([&none]), []);
    }

    #[test]
    fn external_protocols_are_kept_on_disk_beside_what_a_v2_database_has() {
        let temp = scratch("external-protocols");
        let dir = temp.path();
        let popup_origin = origin("https://pop.example/");
        {
            let mut db = Database::open(Some(dir), DATABASE).unwrap();
            db.migrate(&MIGRATIONS[..2]).unwrap();
            db.connection()
                .execute(
                    "INSERT INTO content_settings (origin, setting, value) VALUES (?1, ?2, ?3)",
                    params![
                        popup_origin.ascii_serialization(),
                        SETTING_POPUPS,
                        VALUE_ALLOW
                    ],
                )
                .unwrap();
        }
        let slack = permission("https://team.example:8443", "slack");
        let zoom = permission("https://team.example:8443", "zoom");
        // Opens it, sees what it has, and changes it.
        let visit = |has: &[&ExternalProtocolPermission],
                     changes: &[(&ExternalProtocolPermission, bool)]| {
            let settings = ContentSettings::new(&Profile::open(dir).unwrap()).unwrap();
            assert!(settings.is_popup_allowed(&popup_origin));
            let kept = settings.external_protocols_allowed_to([&slack.origin]);
            assert_eq!(kept.iter().collect::<Vec<_>>(), has);
            for (permission, allow) in changes {
                assert!(settings.set_external_protocol_allowed(permission, *allow));
            }
            settings.close();
            assert!(settings.closed_by(Instant::now() + Duration::from_secs(5)));
        };
        visit(&[], &[(&slack, true), (&zoom, true)]);
        visit(&[&slack, &zoom], &[(&slack, false)]);
        visit(&[&zoom], &[]);
    }

    #[test]
    fn weak_storage_access_policy_reads_while_alive_and_does_not_keep_writer_alive() {
        let temp = base::ScopedTempDir::new("content-settings-weak").unwrap();
        let profile = Profile::open(temp.path()).unwrap();
        let settings = ContentSettings::new(&profile).unwrap();
        let policy = settings.weak_storage_access_policy();

        let idp = Site::of(&url::Url::parse("https://idp.example/").unwrap().origin());
        let news = Site::of(&url::Url::parse("https://news.example/").unwrap().origin());
        assert!(!policy.is_storage_access_allowed(&idp, &news));
        assert!(settings.set_storage_access(&idp, &news, StorageAccessDecision::Allow));
        assert!(policy.is_storage_access_allowed(&idp, &news));

        // Dropping `settings` must close its writer thread synchronously even
        // though `policy` is still alive.
        drop(settings);
        assert!(!policy.is_storage_access_allowed(&idp, &news));
    }
}
