//! Web Storage's areas (Chromium's `LocalStorageImpl` and
//! `SessionStorageImpl` in the storage service, `DOMStorageContextWrapper`
//! the browser's handle on them): each storage key's items in
//! `localStorage`, kept on a thread of their own and in the profile's
//! `LocalStorage` database, and in each tab's `sessionStorage`, in memory,
//! for the renderers that opened them. A renderer gets each area once,
//! with its items, and keeps its own copy (Blink's `CachedStorageArea`):
//! what it changes it changes first, then tells; every renderer with a
//! `localStorage` area is told what changes in it, for its `storage`
//! events.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use protocol::control_channel::SendError;
use protocol::renderer::{
    BoundedStorageAreaItems, MAX_STORAGE_AREA_WIRE_BYTES, OpenedStorageArea,
    PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE, PER_STORAGE_AREA_QUOTA, RendererMsg, StorageChange,
    StorageKind, storage_quota_for,
};
use protocol::{BoundedUrl, TabId};
use site::StorageKey;
use sql::Database;
use sql::rusqlite::params;

use crate::Profile;

/// The database's name in the profile's folder.
const DATABASE: &str = "LocalStorage";

/// The database's schema, by version.
const MIGRATIONS: &[&str] = &["CREATE TABLE items (
        storage_key TEXT NOT NULL,
        key TEXT NOT NULL,
        value TEXT NOT NULL,
        PRIMARY KEY (storage_key, key)
    ) WITHOUT ROWID;"];

/// The way to a renderer's main thread, for the answers and the changes
/// it is told of (the renderer's end of its `StorageArea` pipes).
pub type ToRenderer = Arc<dyn Fn(RendererMsg) + Send + Sync>;

/// The answer to a renderer's frame opening its area
/// ([`DomStorageContext::open`]): sends it the area, or none, once, and
/// says if the channel refused it (or the renderer has gone), when the
/// renderer doesn't have the area. Dropped unsent, it tells the renderer
/// its call failed.
pub type OpenAnswer = Box<dyn FnOnce(Option<OpenedStorageArea>) -> Result<(), SendError> + Send>;

/// The browser's handle on the profile's Web Storage: `localStorage`'s,
/// and each tab's `sessionStorage` (Chromium's `SessionStorageImpl`, in
/// memory alone: machopo has no session restore). Clones share the
/// thread, which ends once the last has gone, what it was told written by
/// then.
#[derive(Clone)]
pub struct DomStorageContext {
    shared: Arc<Shared>,
}

struct Shared {
    to_thread: Option<Sender<Task>>,
    thread: Option<JoinHandle<()>>,
    /// Disconnected as the thread ends: what `closed_by` waits for, with a
    /// deadline a join doesn't have.
    ended: crossbeam_channel::Receiver<()>,
    /// Told to close as machopo ends (`close`); set through the shared
    /// handle, so atomic.
    closed: AtomicBool,
}

impl Drop for Shared {
    fn drop(&mut self) {
        // The thread ends once its queue is empty, its database closed:
        // the next machopo of the profile opens it.
        drop(self.to_thread.take());
        // But one closed as machopo ends that hasn't ended by now was given
        // up on: machopo ends without it, else the end would wait for a
        // disk that hangs after all.
        let given_up = *self.closed.get_mut()
            && !matches!(
                self.ended.try_recv(),
                Err(crossbeam_channel::TryRecvError::Disconnected)
            );
        if given_up {
            return;
        }
        if let Some(thread) = self.thread.take() {
            drop(thread.join());
        }
    }
}

/// An area's place: a storage key's in `localStorage` (no namespace), or
/// in a tab's `sessionStorage` namespace.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct AreaKey {
    namespace: Option<TabId>,
    key: StorageKey,
}

enum Task {
    Open {
        renderer: u64,
        to_renderer: ToRenderer,
        area: AreaKey,
        answer: OpenAnswer,
    },
    Change {
        renderer: u64,
        area: u64,
        change: StorageChange,
        source: u64,
        url: BoundedUrl,
    },
    Forget {
        renderer: u64,
    },
    ForgetNamespace {
        namespace: TabId,
    },
    CloneNamespace {
        from: TabId,
        to: TabId,
    },
    ClearForStorageKey {
        key: StorageKey,
        done: Box<dyn FnOnce() + Send>,
    },
    /// machopo is ending: what is left is written, and the thread ends.
    Close,
}

/// When `localStorage`'s changes are written to disk (Chromium's
/// `StorageAreaImpl::Options`): each area's in a batch, a transaction,
/// once the longest of `delay` and what the area's rates allow has passed
/// (its commits and bytes in an hour, from its first change; 0 is no
/// limit).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommitOptions {
    pub delay: Duration,
    pub max_commits_per_hour: u64,
    pub max_bytes_per_hour: u64,
}

impl Default for CommitOptions {
    /// Chromium's (`LocalStorageImpl`): 5 seconds, 60 commits and 10 MiB
    /// (`kPerStorageAreaQuota`) an hour.
    fn default() -> Self {
        Self {
            delay: Duration::from_secs(5),
            max_commits_per_hour: 60,
            max_bytes_per_hour: 10 * 1024 * 1024,
        }
    }
}

impl DomStorageContext {
    /// `profile`'s: `localStorage` on disk in its folder, if it has one
    /// (the database opened as it is first needed), else in memory.
    pub fn new(profile: &Profile) -> std::io::Result<Self> {
        Self::with_commit_options(profile, CommitOptions::default())
    }

    /// [`new`](Self::new), its changes written to disk as `options` say.
    pub fn with_commit_options(profile: &Profile, options: CommitOptions) -> std::io::Result<Self> {
        let (to_thread, tasks) = crossbeam_channel::unbounded();
        let profile = profile.clone();
        let (end, ended) = crossbeam_channel::bounded(0);
        let thread = std::thread::Builder::new()
            .name("LocalStorage".into())
            .spawn(move || {
                let _end: Sender<()> = end;
                LocalStorage::new(profile, options).run(&tasks);
                while let Ok(task) = tasks.try_recv() {
                    if let Task::ClearForStorageKey { done, .. } = task {
                        done();
                    }
                }
                drop(tasks);
            })?;
        Ok(Self {
            shared: Arc::new(Shared {
                to_thread: Some(to_thread),
                thread: Some(thread),
                ended,
                closed: AtomicBool::new(false),
            }),
        })
    }

    /// Renderer `renderer`'s frame of `key` opens its area of `kind` (a
    /// `sessionStorage`'s in tab `tab`'s namespace): the renderer is told
    /// (`answer`) its area, with its items unless it has it already, or
    /// none for an opaque origin's key (no storage, HTML's
    /// `SecurityError`). It is told of the changes to a `localStorage` area
    /// from then on, through `to_renderer`. An area whose answer didn't get
    /// there isn't the renderer's: the next time, it is given its items.
    pub fn open(
        &self,
        renderer: u64,
        to_renderer: ToRenderer,
        kind: StorageKind,
        tab: TabId,
        key: StorageKey,
        answer: OpenAnswer,
    ) {
        let namespace = match kind {
            StorageKind::Local => None,
            StorageKind::Session => Some(tab),
        };
        self.send(Task::Open {
            renderer,
            to_renderer,
            area: AreaKey { namespace, key },
            answer,
        });
    }

    /// Renderer `renderer` changed its area `area`, its `Storage` numbered
    /// `source` of the document at `url` did: nothing if it isn't one the
    /// renderer opened.
    pub fn change(
        &self,
        renderer: u64,
        area: u64,
        change: StorageChange,
        source: u64,
        url: BoundedUrl,
    ) {
        self.send(Task::Change {
            renderer,
            area,
            change,
            source,
            url,
        });
    }

    /// Renderer `renderer` has none of its areas any more (it has gone, or
    /// its DOM did): it opens them again.
    pub fn forget(&self, renderer: u64) {
        self.send(Task::Forget { renderer });
    }

    /// Tab `tab` has closed: its `sessionStorage` goes.
    pub fn forget_namespace(&self, tab: TabId) {
        self.send(Task::ForgetNamespace { namespace: tab });
    }

    /// Tab `to` was opened by a page of tab `from` (`window.open`, not
    /// noopener): its `sessionStorage` starts as a copy of `from`'s, as it
    /// is now (Chromium's `SessionStorageNamespaceImpl::CloneFrom` as the
    /// window is made; the changes `from`'s renderer sent before it asked
    /// for the window were sent here before this).
    pub fn clone_namespace(&self, from: TabId, to: TabId) {
        self.send(Task::CloneNamespace { from, to });
    }

    /// Clears `localStorage` (memory, pending batch, and SQLite rows) and every
    /// tab's `sessionStorage` for `key`, notifies live renderers that opened
    /// matching areas (without firing `storage` events), and then invokes
    /// `done` (or immediately if the background thread has stopped).
    pub fn clear_for_storage_key(&self, key: StorageKey, done: Box<dyn FnOnce() + Send>) {
        if self.shared.closed.load(Ordering::Relaxed) {
            done();
            return;
        }
        let Some(to_thread) = &self.shared.to_thread else {
            done();
            return;
        };
        if let Err(crossbeam_channel::SendError(Task::ClearForStorageKey { done, .. })) =
            to_thread.send(Task::ClearForStorageKey { key, done })
        {
            done();
        }
    }

    /// Closes the database as machopo ends, whichever handles are still
    /// about: the thread writes what is left and ends (what renderers tell
    /// it after is not written), without waiting;
    /// [`closed_by`](Self::closed_by) waits.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        self.send(Task::Close);
    }

    /// Whether the thread [`close`](Self::close) ends has by `deadline`.
    pub fn closed_by(&self, deadline: Instant) -> bool {
        matches!(
            self.shared.ended.recv_deadline(deadline),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        )
    }

    fn send(&self, task: Task) {
        if let Some(to_thread) = &self.shared.to_thread {
            #[expect(
                clippy::let_underscore_must_use,
                reason = "legacy unhandled send result"
            )]
            let _ = to_thread.send(task);
        }
    }
}

/// The thread's state.
struct LocalStorage {
    profile: Profile,
    /// Opened as it is first needed: the profile's, or one in memory if
    /// that couldn't be opened.
    database: Option<Database>,
    /// Each area's items, once a renderer opened it.
    areas: HashMap<AreaKey, Stored>,
    /// Each renderer's areas, by number and by place, and its way.
    renderers: HashMap<u64, RendererAreas>,
    /// The areas' numbers, from 1.
    area_ids: SequenceNumber<u64>,
    options: CommitOptions,
    /// Each `localStorage` area's changes not on disk yet, by its key as
    /// written, and when they are due.
    batches: HashMap<String, Batch>,
    /// Each `localStorage` area's commits so far (`RateLimiter`'s).
    rates: HashMap<String, CommitRate>,
}

/// Pending SQLite mutations for one `localStorage` area, coalesced by key
/// (matching Chromium's `StorageAreaImpl::CommitBatch`).
struct Batch {
    /// Whether a `Clear` occurred before the current `changed_values` map;
    /// `commit` deletes all stored rows for this storage key first.
    clear_all_first: bool,
    /// Final pending state per key: `Some(value)` to upsert, `None` to delete.
    changed_values: BTreeMap<String, Option<String>>,
    due: Instant,
}

impl Batch {
    fn apply(&mut self, change: &StorageChange) {
        match change {
            StorageChange::Set { key, value } => {
                self.changed_values
                    .insert(key.as_str().to_owned(), Some(value.as_str().to_owned()));
            }
            StorageChange::Remove { key } => {
                if self.clear_all_first {
                    self.changed_values.remove(key.as_str());
                } else {
                    self.changed_values.insert(key.as_str().to_owned(), None);
                }
            }
            StorageChange::Clear => {
                self.clear_all_first = true;
                self.changed_values.clear();
            }
        }
    }

    /// Net bytes written when this batch commits, used to update the area's
    /// write rate limiter.
    fn commit_bytes(&self) -> usize {
        self.changed_values
            .iter()
            .map(|(key, value)| match value {
                Some(value) => storage_quota_for(key, value),
                None => storage_quota_for(key, ""),
            })
            .fold(0, usize::saturating_add)
    }
}

/// An area's commits and the bytes they wrote since its first change
/// (Chromium's two `RateLimiter`s of a `StorageAreaImpl`).
struct CommitRate {
    start: Instant,
    commits: u64,
    bytes: u64,
}

/// How long a rate of `max` an hour takes for `samples` (Chromium's
/// `RateLimiter::ComputeTimeNeeded`), whole seconds; none without a limit.
fn time_needed(samples: u64, max: u64) -> Duration {
    Duration::from_secs(
        3600u64
            .saturating_mul(samples)
            .checked_div(max)
            .unwrap_or(0),
    )
}

/// How long to wait from `now` to commit an area's batch: the longest of
/// `options`' delay and what its rate allows, `elapsed` after its first
/// change (Chromium's `StorageAreaImpl::ComputeCommitDelay`).
fn commit_delay(options: &CommitOptions, rate: &CommitRate, elapsed: Duration) -> Duration {
    let commits = time_needed(rate.commits, options.max_commits_per_hour).saturating_sub(elapsed);
    let bytes = time_needed(rate.bytes, options.max_bytes_per_hour).saturating_sub(elapsed);
    options.delay.max(commits).max(bytes)
}

/// An area's items, and the bytes they take of its quota
/// (`storage_quota_for`).
#[derive(Default)]
struct Stored {
    items: BTreeMap<String, String>,
    used: usize,
}

impl Stored {
    fn new(items: BTreeMap<String, String>) -> Self {
        let used = items
            .iter()
            .map(|(key, value)| storage_quota_for(key, value))
            .fold(0, usize::saturating_add);
        Self { items, used }
    }

    /// Whether `key` may be `value`: always if the item doesn't grow, else
    /// within the quota and the allowance (several renderers write at
    /// once; Chromium's `StorageAreaImpl::Put`).
    fn fits(&self, key: &str, value: &str) -> bool {
        let old = self
            .items
            .get(key)
            .map_or(0, |old| storage_quota_for(key, old));
        let new = storage_quota_for(key, value);
        new <= old
            || self.used.saturating_sub(old).saturating_add(new)
                <= PER_STORAGE_AREA_QUOTA.saturating_add(PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE)
    }

    fn insert(&mut self, key: &str, value: &str) -> Option<String> {
        let old = self.items.insert(key.to_owned(), value.to_owned());
        if let Some(old) = &old {
            self.used = self.used.saturating_sub(storage_quota_for(key, old));
        }
        self.used = self.used.saturating_add(storage_quota_for(key, value));
        old
    }

    fn remove(&mut self, key: &str) -> Option<String> {
        let old = self.items.remove(key)?;
        self.used = self.used.saturating_sub(storage_quota_for(key, &old));
        Some(old)
    }

    fn clear(&mut self) {
        self.items.clear();
        self.used = 0;
    }
}

struct RendererAreas {
    to_renderer: ToRenderer,
    by_key: HashMap<AreaKey, u64>,
    keys: HashMap<u64, AreaKey>,
}

impl LocalStorage {
    fn new(profile: Profile, options: CommitOptions) -> Self {
        Self {
            profile,
            database: None,
            areas: HashMap::new(),
            renderers: HashMap::new(),
            area_ids: SequenceNumber::starting_at(1),
            options,
            batches: HashMap::new(),
            rates: HashMap::new(),
        }
    }

    fn run(mut self, tasks: &Receiver<Task>) {
        loop {
            let next_due = self.batches.values().map(|batch| batch.due).min();
            let task = match next_due {
                None => tasks.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(due) => tasks.recv_timeout(due.saturating_duration_since(Instant::now())),
            };
            let task = match task {
                Ok(task) => task,
                Err(RecvTimeoutError::Timeout) => {
                    self.commit_due(Instant::now());
                    continue;
                }
                // Every handle gone (machopo closing): what is left is
                // written now (`ScheduleImmediateCommit`).
                Err(RecvTimeoutError::Disconnected) => {
                    self.commit_all();
                    return;
                }
            };
            match task {
                Task::Open {
                    renderer,
                    to_renderer,
                    area,
                    answer,
                } => {
                    let opened = self.open(renderer, to_renderer, area.clone());
                    // The area the renderer is given its items of now.
                    let made = opened
                        .as_ref()
                        .and_then(|opened| opened.items.is_some().then_some(opened.area));
                    if answer(opened).is_err()
                        && let Some(made) = made
                    {
                        self.not_opened(renderer, &area, made);
                    }
                }
                Task::Change {
                    renderer,
                    area,
                    change,
                    source,
                    url,
                } => self.change(renderer, area, change, source, url),
                Task::Forget { renderer } => {
                    self.renderers.remove(&renderer);
                }
                Task::ForgetNamespace { namespace } => self.forget_namespace(namespace),
                Task::CloneNamespace { from, to } => self.clone_namespace(from, to),
                Task::ClearForStorageKey { key, done } => {
                    self.clear_for_storage_key(&key);
                    done();
                }
                // Closed as machopo ends, the handles still about: the same.
                Task::Close => {
                    self.commit_all();
                    return;
                }
            }
            self.commit_due(Instant::now());
        }
    }

    /// Every batch, written now.
    fn commit_all(&mut self) {
        let keys: Vec<String> = self.batches.keys().cloned().collect();
        for key in keys {
            self.commit(&key);
        }
    }

    /// The batches due by `now`, written.
    fn commit_due(&mut self, now: Instant) {
        let due: Vec<String> = self
            .batches
            .iter()
            .filter(|(_, batch)| batch.due <= now)
            .map(|(key, _)| key.clone())
            .collect();
        for key in due {
            self.commit(&key);
        }
    }

    fn open(
        &mut self,
        renderer: u64,
        to_renderer: ToRenderer,
        place: AreaKey,
    ) -> Option<OpenedStorageArea> {
        if !place.key.origin().is_tuple() {
            return None;
        }
        let areas = self
            .renderers
            .entry(renderer)
            .or_insert_with(|| RendererAreas {
                to_renderer: to_renderer.clone(),
                by_key: HashMap::new(),
                keys: HashMap::new(),
            });
        areas.to_renderer = to_renderer;
        if let Some(&area) = areas.by_key.get(&place) {
            return Some(OpenedStorageArea { area, items: None });
        }
        let area = self.area_ids.get_next();
        areas.by_key.insert(place.clone(), area);
        areas.keys.insert(area, place.clone());
        if !self.areas.contains_key(&place) {
            let items = self.read(&place);
            self.areas.insert(place.clone(), Stored::new(items));
        }
        let items = self.areas.get(&place).map_or_else(Vec::new, |stored| {
            stored
                .items
                .iter()
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect()
        });
        let encoded = encode_storage_area_items(&items);
        Some(OpenedStorageArea {
            area,
            items: Some(encoded),
        })
    }

    /// Renderer `renderer` wasn't told it has `area`, of `place`, which it
    /// was opened as: it doesn't, and opens it anew next time, given its
    /// items (none would leave it an empty copy).
    fn not_opened(&mut self, renderer: u64, place: &AreaKey, area: u64) {
        if let Some(areas) = self.renderers.get_mut(&renderer) {
            areas.by_key.remove(place);
            areas.keys.remove(&area);
        }
    }

    fn change(
        &mut self,
        renderer: u64,
        area: u64,
        change: StorageChange,
        source: u64,
        url: BoundedUrl,
    ) {
        let Some(place) = self
            .renderers
            .get(&renderer)
            .and_then(|areas| areas.keys.get(&area))
            .cloned()
        else {
            return;
        };
        let items = self.areas.entry(place.clone()).or_default();
        let (old_value, changed) = match &change {
            StorageChange::Set { key, value } => {
                if !items.fits(key, value) {
                    // The renderer's copy goes back to the browser's.
                    let value = items.items.get(key.as_str()).and_then(|existing| {
                        protocol::BoundedStorageString::try_new(existing).ok()
                    });
                    if let Some(areas) = self.renderers.get(&renderer) {
                        (areas.to_renderer)(RendererMsg::StorageAreaChangeFailed {
                            area,
                            key: key.clone(),
                            value,
                        });
                    }
                    return;
                }
                let old = items.insert(key, value);
                let changed = old.as_deref() != Some(value.as_str());
                (old, changed)
            }
            StorageChange::Remove { key } => {
                let old = items.remove(key);
                let changed = old.is_some();
                (old, changed)
            }
            StorageChange::Clear => {
                let changed = !items.items.is_empty();
                items.clear();
                (None, changed)
            }
        };
        if place.namespace.is_some() {
            // `sessionStorage`'s events are the renderer's: the tab's
            // documents are all in it.
            return;
        }
        if changed {
            self.write(&place, &change);
        }
        let old_value = old_value.and_then(|old| protocol::BoundedStorageString::try_new(old).ok());
        // Every renderer with the area, the one that made the change too
        // (its `Storage` told, to skip): each fires `storage` at its
        // documents of the area (`StorageAreaObserver`).
        for (&other, areas) in &self.renderers {
            let Some(&their_area) = areas.by_key.get(&place) else {
                continue;
            };
            (areas.to_renderer)(RendererMsg::StorageAreaChanged {
                area: their_area,
                change: change.clone(),
                old_value: old_value.clone(),
                changed,
                url: url.clone(),
                source: (other == renderer).then_some(source),
            });
        }
    }

    fn forget_namespace(&mut self, namespace: TabId) {
        self.areas
            .retain(|place, _| place.namespace != Some(namespace));
        for areas in self.renderers.values_mut() {
            areas
                .by_key
                .retain(|place, _| place.namespace != Some(namespace));
            areas
                .keys
                .retain(|_, place| place.namespace != Some(namespace));
        }
    }

    fn clone_namespace(&mut self, from: TabId, to: TabId) {
        let copies: Vec<_> = self
            .areas
            .iter()
            .filter(|(place, _)| place.namespace == Some(from))
            .map(|(place, stored)| {
                (
                    AreaKey {
                        namespace: Some(to),
                        key: place.key.clone(),
                    },
                    Stored {
                        items: stored.items.clone(),
                        used: stored.used,
                    },
                )
            })
            .collect();
        for (place, stored) in copies {
            self.areas.insert(place, stored);
        }
    }

    /// Clears `localStorage` and every tab's `sessionStorage` for `key`,
    /// cancels pending batched writes, immediately deletes persisted rows from
    /// SQLite (when a database already exists or is open), and pushes
    /// `StorageAreaChanged { Clear, changed: false, source: None }` onto every
    /// live renderer that opened a matching area.
    fn clear_for_storage_key(&mut self, key: &StorageKey) {
        for (place, stored) in &mut self.areas {
            if &place.key == key {
                stored.clear();
            }
        }
        if let Some(serialized) = key.serialize() {
            self.batches.remove(&serialized);
            let db_exists_on_disk = self
                .profile
                .dir()
                .is_some_and(|dir| dir.join(DATABASE).exists());
            if self.database.is_some() || db_exists_on_disk {
                let connection = self.database().connection();
                if let Err(error) = connection.execute(
                    "DELETE FROM items WHERE storage_key = ?1",
                    params![serialized],
                ) {
                    tracing::warn!(%error, "couldn't clear localStorage");
                }
            }
        }
        let empty_url = BoundedUrl::new();
        for areas in self.renderers.values() {
            for (place, &area_id) in &areas.by_key {
                if &place.key == key {
                    (areas.to_renderer)(RendererMsg::StorageAreaChanged {
                        area: area_id,
                        change: StorageChange::Clear,
                        old_value: None,
                        changed: false,
                        url: empty_url.clone(),
                        source: None,
                    });
                }
            }
        }
    }

    /// `place`'s items on disk; none for one that isn't kept there (a
    /// `sessionStorage`'s, an opaque top-level site's). Re-validates rows
    /// against the area quota and wire budget so a tampered or corrupted
    /// SQLite database cannot exceed `OpenedStorageArea`'s wire bound.
    fn read(&mut self, place: &AreaKey) -> BTreeMap<String, String> {
        if place.namespace.is_some() {
            return BTreeMap::new();
        }
        let Some(serialized) = place.key.serialize() else {
            return BTreeMap::new();
        };
        let connection = self.database().connection();
        let max_quota =
            PER_STORAGE_AREA_QUOTA.saturating_add(PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE);
        let max_wire_entries_bytes = MAX_STORAGE_AREA_WIRE_BYTES.saturating_sub(5);
        let read: sql::rusqlite::Result<BTreeMap<String, String>> = connection
            .prepare_cached(
                "SELECT key, value FROM items WHERE storage_key = ?1 ORDER BY key",
            )
            .and_then(|mut statement| {
                let mut rows = statement.query([&serialized])?;
                let mut out = BTreeMap::new();
                let mut used_quota: usize = 0;
                let mut used_wire: usize = 0;
                while let Some(row) = rows.next()? {
                    let key: String = row.get(0)?;
                    let value: String = row.get(1)?;
                    let row_quota = storage_quota_for(&key, &value);
                    let row_wire = storage_entry_wire_len(&key, &value);
                    let next_quota = used_quota.checked_add(row_quota);
                    let next_wire = used_wire.checked_add(row_wire);
                    let fits_quota = next_quota.is_some_and(|total| total <= max_quota);
                    let fits_wire = next_wire.is_some_and(|total| total <= max_wire_entries_bytes);
                    if !fits_quota || !fits_wire {
                        tracing::warn!(
                            storage_key = %serialized,
                            used_quota,
                            row_quota,
                            used_wire,
                            row_wire,
                            "localStorage on disk exceeds quota or wire budget; truncating loaded items"
                        );
                        break;
                    }
                    if let (Some(q), Some(w)) = (next_quota, next_wire) {
                        used_quota = q;
                        used_wire = w;
                    }
                    out.insert(key, value);
                }
                Ok(out)
            });
        read.unwrap_or_else(|error| {
            tracing::warn!(%error, "couldn't read localStorage");
            BTreeMap::new()
        })
    }

    /// `change` of a `localStorage` area kept on disk, coalesced into its
    /// area's batch, which is due once its delay has passed from the first
    /// change in it.
    fn write(&mut self, place: &AreaKey, change: &StorageChange) {
        let Some(serialized) = place.key.serialize() else {
            return;
        };
        let now = Instant::now();
        let batch = self.batches.entry(serialized.clone()).or_insert_with(|| {
            let rate = self.rates.entry(serialized).or_insert(CommitRate {
                start: now,
                commits: 0,
                bytes: 0,
            });
            let delay = commit_delay(
                &self.options,
                rate,
                now.saturating_duration_since(rate.start),
            );
            Batch {
                clear_all_first: false,
                changed_values: BTreeMap::new(),
                // A wait too long to count: an hour (or none).
                due: now
                    .checked_add(delay)
                    .or_else(|| now.checked_add(Duration::from_secs(3600)))
                    .unwrap_or(now),
            }
        });
        batch.apply(change);
    }

    /// The batch of the area written as `serialized`, written in one
    /// transaction (Chromium's `StorageAreaImpl::CommitChanges`).
    fn commit(&mut self, serialized: &str) {
        let Some(batch) = self.batches.remove(serialized) else {
            return;
        };
        let bytes = batch.commit_bytes();
        if let Some(rate) = self.rates.get_mut(serialized) {
            rate.commits = rate.commits.saturating_add(1);
            rate.bytes = rate
                .bytes
                .saturating_add(u64::try_from(bytes).unwrap_or(u64::MAX));
        }
        let connection = self.database().connection();
        let written = connection.transaction().and_then(|transaction| {
            if batch.clear_all_first {
                transaction.execute(
                    "DELETE FROM items WHERE storage_key = ?1",
                    params![serialized],
                )?;
            }
            for (key, value) in &batch.changed_values {
                match value {
                    Some(value) => transaction.execute(
                        "INSERT OR REPLACE INTO items (storage_key, key, value) VALUES (?1, ?2, ?3)",
                        params![serialized, key, value],
                    ),
                    None => transaction.execute(
                        "DELETE FROM items WHERE storage_key = ?1 AND key = ?2",
                        params![serialized, key],
                    ),
                }?;
            }
            transaction.commit()
        });
        if let Err(error) = written {
            tracing::warn!(%error, "couldn't write localStorage");
        }
    }

    /// The database, opened the first time: the profile's, or one in
    /// memory if that can't be opened (what is stored lasts as long as
    /// this machopo, as Chromium's does when its database fails).
    fn database(&mut self) -> &mut Database {
        let dir = self.profile.dir();
        self.database.get_or_insert_with(|| {
            let opened = Database::open(dir, DATABASE).and_then(|mut database| {
                database.migrate(MIGRATIONS)?;
                Ok(database)
            });
            opened.unwrap_or_else(|error| {
                tracing::warn!(%error, "couldn't open localStorage's database: kept in memory");
                #[expect(
                    clippy::expect_used,
                    reason = "a database in memory of the schema this crate has: it opens and \
                              takes the schema but out of memory (no renderer's to say)"
                )]
                let mut database =
                    Database::open(None, DATABASE).expect("a database in memory opens");
                #[expect(clippy::expect_used, reason = "as above")]
                database
                    .migrate(MIGRATIONS)
                    .expect("a new database in memory takes the schema");
                database
            })
        })
    }
}

/// Exact postcard wire byte length of one `(key, value)` entry inside
/// `Vec<(String, String)>`: each string is encoded as `varint(len) + utf8 bytes`.
fn storage_entry_wire_len(key: &str, value: &str) -> usize {
    protocol::bounded::varint_max_len(key.len())
        .saturating_add(key.len())
        .saturating_add(protocol::bounded::varint_max_len(value.len()))
        .saturating_add(value.len())
}

/// Pre-encodes initial storage area items into [`BoundedStorageAreaItems`].
/// If an area ever exceeds [`MAX_STORAGE_AREA_WIRE_BYTES`], keeps the longest
/// wire-fitting prefix so `StorageAreaOpened` always transmits cleanly.
fn encode_storage_area_items(items: &[(String, String)]) -> BoundedStorageAreaItems {
    let slice_vec: Vec<(String, String)> = items.to_vec();
    if let Ok(encoded) = BoundedStorageAreaItems::try_encode(&slice_vec) {
        return encoded;
    }
    tracing::warn!(
        count = items.len(),
        "localStorage area exceeded wire budget; truncating OpenedStorageArea snapshot"
    );
    let max_entries_bytes = MAX_STORAGE_AREA_WIRE_BYTES.saturating_sub(5);
    let mut prefix = Vec::new();
    let mut used: usize = 0;
    for (key, value) in items {
        let cost = storage_entry_wire_len(key, value);
        let Some(next) = used.checked_add(cost) else {
            break;
        };
        if next > max_entries_bytes {
            break;
        }
        used = next;
        prefix.push((key.clone(), value.clone()));
    }
    if let Ok(encoded) = BoundedStorageAreaItems::try_encode(&prefix) {
        return encoded;
    }
    #[expect(
        clippy::expect_used,
        reason = "an empty Vec<(String, String)> encodes to 1 byte, always within MAX_STORAGE_AREA_WIRE_BYTES"
    )]
    BoundedStorageAreaItems::try_encode(&Vec::new()).expect("empty storage area fits in wire bound")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The thread closed as machopo ends that hasn't ended by then is let
    /// go: the last handle goes though the thread never ends.
    #[test]
    fn a_closed_thread_given_up_on_is_let_go() {
        let (release, held) = crossbeam_channel::bounded::<()>(0);
        let (to_thread, _tasks) = crossbeam_channel::unbounded();
        let (end, ended) = crossbeam_channel::bounded::<()>(0);
        let thread = std::thread::spawn(move || {
            let _end = end;
            let _ = held.recv();
        });
        let context = DomStorageContext {
            shared: Arc::new(Shared {
                to_thread: Some(to_thread),
                thread: Some(thread),
                ended,
                closed: AtomicBool::new(false),
            }),
        };
        context.close();
        assert!(!context.closed_by(Instant::now() + Duration::from_millis(20)));
        let dropped = std::thread::spawn(move || drop(context));
        let deadline = Instant::now() + Duration::from_secs(10);
        while !dropped.is_finished() {
            assert!(Instant::now() < deadline, "the drop waited for it");
            std::thread::sleep(Duration::from_millis(10));
        }
        drop(release);
    }

    /// A batch waits the delay at least; once the area has committed
    /// often, or written much, in its first hour, longer: the rest of the
    /// time its rate takes for them (Chromium's `RateLimiter`).
    #[test]
    fn a_batch_waits_for_its_areas_rate() {
        let options = CommitOptions::default();
        let rate = |commits, bytes| CommitRate {
            start: Instant::now(),
            commits,
            bytes,
        };
        let secs = Duration::from_secs;
        assert_eq!(commit_delay(&options, &rate(0, 0), secs(0)), secs(5));
        // A commit a minute is the rate: the second waits out the first's.
        assert_eq!(commit_delay(&options, &rate(1, 0), secs(10)), secs(50));
        assert_eq!(commit_delay(&options, &rate(1, 0), secs(58)), secs(5));
        assert_eq!(commit_delay(&options, &rate(30, 0), secs(600)), secs(1200));
        // 10 MiB an hour: half of it written, half an hour's wait.
        assert_eq!(
            commit_delay(&options, &rate(1, 5 * 1024 * 1024), secs(60)),
            secs(1740)
        );
        // No limits: the delay alone.
        let unlimited = CommitOptions {
            delay: Duration::ZERO,
            max_commits_per_hour: 0,
            max_bytes_per_hour: 0,
        };
        assert_eq!(
            commit_delay(&unlimited, &rate(1000, 1 << 30), secs(0)),
            Duration::ZERO
        );
    }

    /// Pending SQLite writes coalesce by key (retaining only the latest value
    /// per key and billing `CommitRate::bytes` once per coalesced entry),
    /// unchanged writes skip queuing a batch, `Remove` without a prior `Clear`
    /// keeps a delete tombstone for on-disk rows, and `Clear` drops prior
    /// entries and causes subsequent `Remove`s to elide per-key deletes.
    #[test]
    fn batch_coalesces_by_key_tracks_clear_and_skips_unchanged_writes() {
        let mut storage = LocalStorage::new(Profile::in_memory(), CommitOptions::default());
        let key = StorageKey::first_party(
            &url::Url::parse("https://coalesce.example/")
                .unwrap()
                .origin(),
        );
        let serialized = key.serialize().unwrap();
        let place = AreaKey {
            namespace: None,
            key: key.clone(),
        };
        let to_renderer: ToRenderer = Arc::new(|_| {});
        let area = storage
            .open(1, to_renderer, place.clone())
            .expect("area opens")
            .area;
        let url = BoundedUrl::try_new("https://coalesce.example/").unwrap();
        let set = |k: &str, v: &str| StorageChange::Set {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
            value: protocol::BoundedStorageString::try_new(v).unwrap(),
        };
        let remove = |k: &str| StorageChange::Remove {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
        };

        // 1. Unchanged operations on an empty area queue no batch at all.
        storage.change(1, area, remove("missing"), 1, url.clone());
        storage.change(1, area, StorageChange::Clear, 1, url.clone());
        assert!(storage.batches.is_empty());

        // 2. 100 overwrites of the same key coalesce to 1 entry and 1× rate.bytes.
        for i in 0..100u32 {
            storage.change(1, area, set("k", &format!("val-{i:03}")), 1, url.clone());
        }
        {
            let batch = storage.batches.get(&serialized).expect("batch queued");
            assert!(!batch.clear_all_first);
            assert_eq!(batch.changed_values.len(), 1);
            assert_eq!(
                batch.changed_values.get("k"),
                Some(&Some("val-099".to_owned()))
            );
            assert_eq!(batch.commit_bytes(), storage_quota_for("k", "val-099"));
        }
        storage.commit(&serialized);
        assert!(storage.batches.is_empty());
        assert_eq!(
            storage.rates.get(&serialized).map(|r| (r.commits, r.bytes)),
            Some((1, storage_quota_for("k", "val-099") as u64))
        );
        assert_eq!(
            storage.read(&place),
            BTreeMap::from([("k".to_owned(), "val-099".to_owned())])
        );

        // 3. Repeating the identical value (`changed == false`) queues no batch.
        storage.change(1, area, set("k", "val-099"), 1, url.clone());
        assert!(storage.batches.is_empty());

        // 4. `Set` then `Remove` on a key without `Clear` keeps a `None` tombstone
        //    so `commit` deletes the previously committed row from SQLite.
        storage.change(1, area, set("k", "temp"), 1, url.clone());
        storage.change(1, area, remove("k"), 1, url.clone());
        storage.change(1, area, set("stay", "yes"), 1, url.clone());
        {
            let batch = storage.batches.get(&serialized).expect("batch queued");
            assert!(!batch.clear_all_first);
            assert_eq!(batch.changed_values.get("k"), Some(&None));
            assert_eq!(
                batch.changed_values.get("stay"),
                Some(&Some("yes".to_owned()))
            );
            assert_eq!(
                batch.commit_bytes(),
                storage_quota_for("k", "") + storage_quota_for("stay", "yes")
            );
        }
        storage.commit(&serialized);
        assert_eq!(
            storage.read(&place),
            BTreeMap::from([("stay".to_owned(), "yes".to_owned())])
        );

        // 5. `Clear` sets `clear_all_first`, drops earlier pending values, and lets
        //    subsequent `Remove` remove keys from `changed_values` instead of
        //    queuing redundant per-key `DELETE`s.
        storage.change(1, area, set("before", "gone"), 1, url.clone());
        storage.change(1, area, StorageChange::Clear, 1, url.clone());
        storage.change(1, area, set("ephemeral", "1"), 1, url.clone());
        storage.change(1, area, remove("ephemeral"), 1, url.clone());
        storage.change(1, area, set("after", "kept"), 1, url);
        {
            let batch = storage.batches.get(&serialized).expect("batch queued");
            assert!(batch.clear_all_first);
            assert_eq!(batch.changed_values.len(), 1);
            assert_eq!(
                batch.changed_values.get("after"),
                Some(&Some("kept".to_owned()))
            );
        }
        storage.commit(&serialized);
        assert_eq!(
            storage.read(&place),
            BTreeMap::from([("after".to_owned(), "kept".to_owned())])
        );
    }

    #[test]
    fn clear_for_storage_key_clears_local_disk_session_and_notifies_silently() {
        let dir =
            std::env::temp_dir().join(format!("machopo-dom-storage-csd-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let sk_a =
            StorageKey::first_party(&url::Url::parse("https://a.example/").unwrap().origin());
        let sk_b =
            StorageKey::first_party(&url::Url::parse("https://b.example/").unwrap().origin());
        let db_path = dir.join(DATABASE);

        // 1. Clearing on a fresh disk profile does NOT create an empty SQLite file.
        {
            let mut empty = LocalStorage::new(
                Profile::open(dir.clone()).unwrap(),
                CommitOptions::default(),
            );
            empty.clear_for_storage_key(&sk_a);
            assert!(!db_path.exists());
        }

        // 2. Populated profile with committed + uncommitted localStorage and
        //    multi-tab sessionStorage across two StorageKeys.
        let msgs: Arc<std::sync::Mutex<Vec<RendererMsg>>> = Arc::default();
        let capture = Arc::clone(&msgs);
        let to_renderer: ToRenderer = Arc::new(move |msg| {
            capture.lock().unwrap().push(msg);
        });
        let local_a = AreaKey {
            namespace: None,
            key: sk_a.clone(),
        };
        let local_b = AreaKey {
            namespace: None,
            key: sk_b.clone(),
        };
        let sess_a1 = AreaKey {
            namespace: Some(TabId(1)),
            key: sk_a.clone(),
        };
        let sess_a2 = AreaKey {
            namespace: Some(TabId(2)),
            key: sk_a.clone(),
        };
        let sess_b1 = AreaKey {
            namespace: Some(TabId(1)),
            key: sk_b.clone(),
        };

        {
            let mut storage = LocalStorage::new(
                Profile::open(dir.clone()).unwrap(),
                CommitOptions::default(),
            );
            let a_local = storage
                .open(1, to_renderer.clone(), local_a.clone())
                .unwrap()
                .area;
            let b_local = storage
                .open(1, to_renderer.clone(), local_b.clone())
                .unwrap()
                .area;
            let a_s1 = storage
                .open(1, to_renderer.clone(), sess_a1.clone())
                .unwrap()
                .area;
            let a_s2 = storage
                .open(1, to_renderer.clone(), sess_a2.clone())
                .unwrap()
                .area;
            let b_s1 = storage
                .open(1, to_renderer.clone(), sess_b1.clone())
                .unwrap()
                .area;
            let url = BoundedUrl::try_new("https://a.example/").unwrap();
            let set = |k: &str, v: &str| StorageChange::Set {
                key: protocol::BoundedStorageString::try_new(k).unwrap(),
                value: protocol::BoundedStorageString::try_new(v).unwrap(),
            };

            storage.change(1, a_local, set("k1", "v1"), 1, url.clone());
            storage.change(1, b_local, set("kb", "vb"), 1, url.clone());
            storage.commit(&sk_a.serialize().unwrap());
            storage.commit(&sk_b.serialize().unwrap());
            // Queue an uncommitted batch on `sk_a` as well.
            storage.change(1, a_local, set("k2", "pending"), 1, url.clone());
            storage.change(1, a_s1, set("s1", "tab1"), 1, url.clone());
            storage.change(1, a_s2, set("s2", "tab2"), 1, url.clone());
            storage.change(1, b_s1, set("sb", "keep"), 1, url);
            msgs.lock().unwrap().clear();

            // Sanity-check in-memory items before clear.
            assert_eq!(
                storage.areas[&sess_a1].items.get("s1").map(String::as_str),
                Some("tab1")
            );
            assert_eq!(
                storage.areas[&sess_a2].items.get("s2").map(String::as_str),
                Some("tab2")
            );
            assert_eq!(
                storage.areas[&sess_b1].items.get("sb").map(String::as_str),
                Some("keep")
            );

            storage.clear_for_storage_key(&sk_a);

            // In-memory local + both tabs' sessionStorage cleared; pending batch dropped.
            assert!(storage.areas[&local_a].items.is_empty());
            assert!(storage.areas[&sess_a1].items.is_empty());
            assert!(storage.areas[&sess_a2].items.is_empty());
            assert!(storage.read(&local_a).is_empty());
            assert!(!storage.batches.contains_key(&sk_a.serialize().unwrap()));
            // `sk_b` stayed intact in memory and on disk.
            assert_eq!(
                storage.areas[&local_b].items,
                BTreeMap::from([("kb".to_owned(), "vb".to_owned())])
            );
            assert_eq!(
                storage.read(&local_b),
                BTreeMap::from([("kb".to_owned(), "vb".to_owned())])
            );
            assert_eq!(
                storage.areas[&sess_b1].items,
                BTreeMap::from([("sb".to_owned(), "keep".to_owned())])
            );

            // Renderers received silent clears (`changed: false, source: None`) for
            // all three `sk_a` areas and none for `sk_b`.
            let cleared_areas: std::collections::BTreeSet<u64> = msgs
                .lock()
                .unwrap()
                .iter()
                .map(|msg| match msg {
                    RendererMsg::StorageAreaChanged {
                        area,
                        change: StorageChange::Clear,
                        changed: false,
                        source: None,
                        ..
                    } => *area,
                    other => panic!("unexpected renderer message: {other:?}"),
                })
                .collect();
            assert_eq!(
                cleared_areas,
                std::collections::BTreeSet::from([a_local, a_s1, a_s2])
            );
            assert!(!cleared_areas.contains(&b_local));
            assert!(!cleared_areas.contains(&b_s1));
        }

        // Reopen from disk: `sk_a` is gone immediately on disk, `sk_b` survives.
        {
            let mut reopened = LocalStorage::new(
                Profile::open(dir.clone()).unwrap(),
                CommitOptions::default(),
            );
            assert!(reopened.read(&local_a).is_empty());
            assert_eq!(
                reopened.read(&local_b),
                BTreeMap::from([("kb".to_owned(), "vb".to_owned())])
            );
        }

        // 3. `DomStorageContext::clear_for_storage_key` runs `done` normally and
        //    still runs `done` immediately once closed.
        let ctx = DomStorageContext::new(&Profile::in_memory()).unwrap();
        let (tx, rx) = crossbeam_channel::bounded(1);
        ctx.clear_for_storage_key(
            sk_a.clone(),
            Box::new(move || {
                let _ = tx.send(());
            }),
        );
        rx.recv_timeout(Duration::from_secs(2)).unwrap();
        ctx.close();
        assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
        let (tx2, rx2) = crossbeam_channel::bounded(1);
        ctx.clear_for_storage_key(
            sk_a,
            Box::new(move || {
                let _ = tx2.send(());
            }),
        );
        rx2.recv_timeout(Duration::from_secs(2)).unwrap();

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Tampered or oversized `LocalStorage` SQLite rows on disk are re-validated
    /// against `PER_STORAGE_AREA_QUOTA + PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE`
    /// and `MAX_STORAGE_AREA_WIRE_BYTES` during `LocalStorage::read`, so
    /// `LocalStorage::open` always produces a valid `BoundedStorageAreaItems`.
    #[test]
    fn read_and_open_enforce_quota_and_wire_budget_on_tampered_disk_db() {
        let dir = std::env::temp_dir().join(format!(
            "machopo-dom-storage-tampered-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let key = StorageKey::first_party(
            &url::Url::parse("https://tampered.example/")
                .unwrap()
                .origin(),
        );
        let serialized = key.serialize().unwrap();
        let place = AreaKey {
            namespace: None,
            key: key.clone(),
        };

        // Write a valid small row followed by an oversized row exceeding quota.
        {
            let mut writer = LocalStorage::new(
                Profile::open(dir.clone()).unwrap(),
                CommitOptions::default(),
            );
            let conn = writer.database().connection();
            conn.execute(
                "INSERT INTO items (storage_key, key, value) VALUES (?1, ?2, ?3)",
                params![serialized, "a_ok", "small"],
            )
            .unwrap();
            let oversized = "z".repeat(
                (PER_STORAGE_AREA_QUOTA + PER_STORAGE_AREA_OVER_QUOTA_ALLOWANCE) / 2 + 1024,
            );
            conn.execute(
                "INSERT INTO items (storage_key, key, value) VALUES (?1, ?2, ?3)",
                params![serialized, "b_huge", oversized],
            )
            .unwrap();
            conn.execute(
                "INSERT INTO items (storage_key, key, value) VALUES (?1, ?2, ?3)",
                params![serialized, "c_after", "dropped"],
            )
            .unwrap();
        }

        // Reopen from disk: only the prefix within quota is loaded and open() succeeds.
        {
            let mut reader = LocalStorage::new(
                Profile::open(dir.clone()).unwrap(),
                CommitOptions::default(),
            );
            let loaded = reader.read(&place);
            assert_eq!(
                loaded,
                BTreeMap::from([("a_ok".to_owned(), "small".to_owned())])
            );
            let to_renderer: ToRenderer = Arc::new(|_| {});
            let opened = reader.open(1, to_renderer, place).unwrap();
            let decoded = opened.items.unwrap().decode().unwrap();
            assert_eq!(decoded, vec![("a_ok".to_owned(), "small".to_owned())]);
        }

        // Defensive encoder truncates cleanly if passed an oversized slice directly.
        let huge = vec![
            ("k1".to_owned(), "v1".to_owned()),
            ("k2".to_owned(), "x".repeat(MAX_STORAGE_AREA_WIRE_BYTES)),
        ];
        let encoded = encode_storage_area_items(&huge);
        assert_eq!(
            encoded.decode().unwrap(),
            vec![("k1".to_owned(), "v1".to_owned())]
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
