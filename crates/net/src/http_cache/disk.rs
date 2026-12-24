//! The cache's entries on disk (Chromium's SQL disk cache backend,
//! `SqlBackendImpl`): what a profile in a folder has. The entries are the
//! store's, on its thread; what is known of them here is its index in
//! memory (`SqlPersistentStoreInMemoryIndex`): each entry's size and when
//! it was last used, read in as the store opens. A key the index doesn't
//! have is a miss at once; one it has is read on the store's thread. Which
//! pieces of its body an entry has is known here only while it is in use,
//! told by the store as it is opened: what is missing of it, and what goes
//! when it takes too much, is then known at once, where Chromium asks its
//! database each time.
//!
//! Its size is bounded by what it was opened with: unless told, what
//! Chromium's `PreferredCacheSize` makes of what the disk has free
//! ([`preferred_size_for`]). One entry may take an eighth of it, or 5 MiB if
//! that is more; one that parts are added to loses those farthest from the
//! last (Chromium's loses all the others, past a tenth). Past 95% of the
//! bound, entries go until it is down to 90%, those longest unused and
//! biggest first: by how long since each was used times its size and 300
//! bytes (Chromium's `CalculateSortValue`, Simple Cache's alike), so of two
//! as old the bigger goes, of two as big the older. Those in use go last.
//!
//! An entry whose body is being read as it goes (replaced, evicted,
//! cleared) is no longer found, but its rows stay until it is read
//! (Chromium's `doomed_entries_`). They count in the cache's size, and take
//! at most a quarter of it, which Chromium doesn't bound: a page that keeps
//! replacing what it doesn't finish reading would fill the disk. Past that
//! the oldest go, and their reads fail.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::Path;

use bytes::Bytes;
use tokio::sync::oneshot;

use super::body::Use;
use super::entry::{EntryId, StoredResponse};
use super::length_of;
use super::pieces::{Pieces, Step};
use super::range::ByteRange;
use super::sql_store::{Gone, IndexEntry, Opened, SqlStore};
use crate::cookies::Time;

/// Chromium's `kDefaultCacheSize`.
const DEFAULT_CACHE_SIZE: u64 = 80 * 1024 * 1024;

/// How `PreferredCacheSize` scales the HTTP cache's (`DISK_CACHE`'s) size:
/// fourfold, but on Windows.
const SCALE_PERCENT: u64 = if cfg!(windows) { 100 } else { 400 };

/// What a cache in the folder `dir` is bounded at unless told
/// (`PreferredCacheSizeForPath`): as [`preferred_size`] has it for what
/// the disk `dir` is on has free. The folder is made, if it isn't there,
/// to ask.
pub(crate) fn preferred_size_for(dir: &Path) -> u64 {
    let _ = std::fs::create_dir_all(dir);
    preferred_size(ipc::platform::available_disk_space(dir).ok(), SCALE_PERCENT)
}

/// Chromium's `PreferredCacheSize` for a disk with `available` bytes free
/// (none: it couldn't be read), its size scaled by `percent`: for little
/// room, most of it; then 80 MiB; then a tenth, 200 MiB, a hundredth
/// (`PreferredCacheSizeInternal`); scaled, but to no more than a fifth of
/// what is free; and never more than four times the scaled 80 MiB.
fn preferred_size(available: Option<u64>, percent: u64) -> u64 {
    let scaled_default = DEFAULT_CACHE_SIZE.saturating_mul(percent) / 100;
    let preferred = match available {
        None => scaled_default,
        Some(available) => {
            let preferred = preferred_size_internal(available);
            let fifth = available / 5;
            if preferred < fifth {
                (preferred.saturating_mul(percent) / 100).min(fifth)
            } else {
                preferred
            }
        }
    };
    preferred.min(scaled_default.saturating_mul(4))
}

fn preferred_size_internal(available: u64) -> u64 {
    const LITTLE: u64 = DEFAULT_CACHE_SIZE * 10 / 8;
    const ENOUGH: u64 = DEFAULT_CACHE_SIZE * 10;
    const MORE: u64 = DEFAULT_CACHE_SIZE * 25;
    const PLENTY: u64 = DEFAULT_CACHE_SIZE * 250;
    if available < LITTLE {
        // 80% of it, which fits.
        u64::try_from(u128::from(available) * 8 / 10).unwrap_or(available)
    } else if available < ENOUGH {
        DEFAULT_CACHE_SIZE
    } else if available < MORE {
        available / 10
    } else if available < PLENTY {
        DEFAULT_CACHE_SIZE * 5 / 2
    } else {
        available / 100
    }
}

/// What an entry may take at least, whatever the bound
/// (`kSqlBackendMinFileSizeLimit`).
const MIN_MAX_ENTRY_SIZE: u64 = 5 * 1024 * 1024;

/// What an entry counts beyond its size when picking which go
/// (`kSqlBackendStaticResourceSize`).
const ENTRY_OVERHEAD: u64 = 300;

pub(crate) struct DiskBackend {
    store: SqlStore,
    max_size: u64,
    /// What the entries take, the doomed ones' too.
    size: u64,
    index: HashMap<String, Indexed>,
    /// The entries in use, their keys' or not.
    active: HashMap<EntryId, Active>,
    /// The entries no key has any more, still being read: their sizes, the
    /// oldest first.
    doomed: BTreeMap<EntryId, u64>,
    /// What those take.
    doomed_size: u64,
}

struct Indexed {
    id: EntryId,
    size: u64,
    last_used: Time,
}

/// An entry in use.
#[derive(Default)]
struct Active {
    /// How many read its body.
    reading: usize,
    /// How many write pieces of it.
    writing: usize,
    /// Until the store has said, none.
    known: Option<Known>,
}

/// What an entry has.
struct Known {
    /// It is written, but not its key's yet.
    is_new: bool,
    /// What its head takes.
    head: u64,
    /// How long all of its body is, if that is known.
    length: Option<u64>,
    /// What there is of that.
    pieces: Pieces<u64>,
}

impl Known {
    /// What it takes.
    fn size(&self) -> u64 {
        self.head.saturating_add(self.pieces.size())
    }
}

impl DiskBackend {
    /// The entries of `store` (none until [`Self::load`]), bounded at
    /// `max_size` bytes.
    pub(crate) fn new(store: SqlStore, max_size: u64) -> Self {
        Self {
            store,
            max_size,
            size: 0,
            index: HashMap::new(),
            active: HashMap::new(),
            doomed: BTreeMap::new(),
            doomed_size: 0,
        }
    }

    /// The entries the store read as it opened, past the bound's evicted.
    pub(crate) fn load(&mut self, entries: Vec<IndexEntry>, now: Time) {
        let mut gone = Gone::default();
        for entry in entries {
            self.set(
                entry.key,
                Indexed {
                    id: entry.id,
                    size: entry.size,
                    last_used: entry.last_used,
                },
                &mut gone,
            );
        }
        self.store.remove(gone);
        self.evict(now);
    }

    /// The most one entry may take (`MaxFileSize`).
    pub(crate) fn max_entry_size(&self) -> u64 {
        (self.max_size / 8).max(MIN_MAX_ENTRY_SIZE)
    }

    /// `key`'s entry, now used, as the store opens it, its body or the part
    /// of it `range` asks for; none if there is none. It counts as read
    /// until [`Self::use_over`] says it isn't.
    pub(crate) fn open(
        &mut self,
        key: &str,
        range: Option<ByteRange>,
        now: Time,
    ) -> Option<(EntryId, oneshot::Receiver<Option<Opened>>)> {
        let indexed = self.index.get_mut(key)?;
        indexed.last_used = now;
        let id = indexed.id;
        self.use_entry(id, Use::Read);
        self.store.touch(id, now);
        Some((id, self.store.open_entry(id, range)))
    }

    /// What the store said entry `id` has, as it opened it. If others use
    /// it, what is known of it already is newer.
    pub(crate) fn opened(&mut self, id: EntryId, opened: &Opened) {
        if let Some(active) = self.active.get_mut(&id) {
            active.known.get_or_insert_with(|| Known {
                is_new: false,
                head: opened.response.size(),
                length: Some(opened.length),
                pieces: opened.pieces.clone(),
            });
        }
    }

    /// One more uses entry `id`, for `what`.
    pub(crate) fn use_entry(&mut self, id: EntryId, what: Use) {
        let active = self.active.entry(id).or_default();
        let users = match what {
            Use::Read => &mut active.reading,
            Use::Write => &mut active.writing,
        };
        *users = users.saturating_add(1);
    }

    /// One of those using entry `id`, `key`'s once, for `what` no longer
    /// does. A doomed one goes with the last that reads it; one that nothing
    /// came of, with the last that uses it.
    pub(crate) fn use_over(&mut self, key: &str, id: EntryId, what: Use) {
        let Some(active) = self.active.get_mut(&id) else {
            return;
        };
        let users = match what {
            Use::Read => &mut active.reading,
            Use::Write => &mut active.writing,
        };
        *users = users.saturating_sub(1);
        if active.reading > 0 {
            return;
        }
        let is_over = active.writing == 0;
        if let Some(size) = self.doomed.remove(&id) {
            self.doomed_size = self.doomed_size.saturating_sub(size);
            self.size = self.size.saturating_sub(size);
            self.store.remove(Gone::deleted(id));
        }
        if is_over
            && let Some(Active {
                known: Some(known), ..
            }) = self.active.remove(&id)
            && known.pieces.size() == 0
            && known.length != Some(0)
        {
            self.remove_entry(key, id);
        }
    }

    fn known(&self, id: EntryId) -> Option<&Known> {
        self.active.get(&id)?.known.as_ref()
    }

    /// What comes next of the bytes `wanted` of entry `id`'s body.
    pub(crate) fn step(&self, id: EntryId, wanted: &Range<u64>) -> Step {
        self.known(id).map_or_else(
            || Step::Missing(wanted.clone()),
            |known| known.pieces.step(wanted),
        )
    }

    /// Whether every one of the bytes `wanted` of entry `id`'s body is
    /// there.
    pub(crate) fn has_all(&self, id: EntryId, wanted: &Range<u64>) -> bool {
        self.known(id)
            .is_some_and(|known| known.pieces.has_all(wanted))
    }

    /// The store hadn't the byte of entry `id`'s body at `at`, which `key`
    /// had. If it ought to have it, none of it is trusted to be there any
    /// more, and the entry goes; if not, that went meanwhile.
    pub(crate) fn unreadable(&mut self, key: &str, id: EntryId, at: u64) {
        let known = self.active.get_mut(&id).and_then(|a| a.known.as_mut());
        if let Some(known) = known
            && known.pieces.has_all(&(at..at.saturating_add(1)))
        {
            known.pieces = Pieces::default();
            self.remove_entry(key, id);
        }
    }

    /// Whether entry `id` is `key`'s.
    pub(crate) fn is_keys(&self, key: &str, id: EntryId) -> bool {
        self.index.get(key).is_some_and(|indexed| indexed.id == id)
    }

    /// The store, for a body to be read on from.
    pub(crate) fn store(&self) -> SqlStore {
        self.store.clone()
    }

    /// A new entry for `key` begins, `id`: `head`, its body, `length` bytes
    /// if that is known, to come. It counts as written until
    /// [`Self::use_over`] says it isn't.
    pub(crate) fn begin(
        &mut self,
        id: EntryId,
        key: &str,
        head: &StoredResponse,
        length: Option<u64>,
    ) {
        self.use_entry(id, Use::Write);
        if let Some(active) = self.active.get_mut(&id) {
            active.known = Some(Known {
                is_new: true,
                head: head.size(),
                length,
                pieces: Pieces::default(),
            });
        }
        self.store.begin(id, key, head.clone(), length);
    }

    /// `bytes` are entry `id`'s body from `start` on; nothing if it is
    /// neither `key`'s nor to be. One that takes too much loses the pieces
    /// farthest from them.
    pub(crate) fn write(&mut self, key: &str, id: EntryId, start: u64, bytes: &Bytes, now: Time) {
        let most = self.max_entry_size();
        let indexed = self.index.get_mut(key).filter(|indexed| indexed.id == id);
        let known = self.active.get_mut(&id).and_then(|a| a.known.as_mut());
        let Some(known) = known.filter(|known| known.is_new || indexed.is_some()) else {
            return;
        };
        for (at, piece) in known.pieces.missing_of(start, bytes) {
            known.pieces.insert(at, length_of(&piece));
            self.store.write(id, at, piece, known.size());
        }
        let Some(indexed) = indexed else {
            return;
        };
        let around = start..start.saturating_add(length_of(bytes));
        let dropped = known.pieces.trim(&around, most.saturating_sub(known.head));
        if !dropped.is_empty() {
            self.store.trim(id, dropped, known.size());
        }
        self.size = self
            .size
            .saturating_sub(indexed.size)
            .saturating_add(known.size());
        indexed.size = known.size();
        self.evict(now);
    }

    /// Entry `id`, not its key's yet, won't be.
    pub(crate) fn abandon(&self, id: EntryId) {
        self.store.remove(Gone::deleted(id));
    }

    /// Entry `id`, what was written of a body `length` bytes long in all, is
    /// `key`'s: it replaces the one before.
    pub(crate) fn keep(&mut self, key: &str, id: EntryId, length: u64, now: Time) {
        let known = self.active.get_mut(&id).and_then(|a| a.known.as_mut());
        let Some(known) = known else {
            return;
        };
        known.is_new = false;
        known.length = Some(length);
        let size = known.size();
        let mut gone = Gone::default();
        self.set(
            key.to_owned(),
            Indexed {
                id,
                size,
                last_used: now,
            },
            &mut gone,
        );
        self.store.keep(id, length, now, gone);
        self.evict(now);
    }

    /// `key`'s entry has `response`'s head (a `304`'s), its body as it was,
    /// if it is still entry `id`, which is in use; one grown too big goes.
    pub(crate) fn update(&mut self, key: &str, id: EntryId, response: StoredResponse, now: Time) {
        let max_size = self.max_entry_size();
        let indexed = self.index.get_mut(key).filter(|indexed| indexed.id == id);
        let known = self.active.get_mut(&id).and_then(|a| a.known.as_mut());
        let (Some(indexed), Some(known)) = (indexed, known) else {
            return;
        };
        known.head = response.size();
        let size = known.size();
        if size > max_size {
            self.remove(key);
            return;
        }
        self.size = self.size.saturating_sub(indexed.size).saturating_add(size);
        indexed.size = size;
        indexed.last_used = now;
        self.store.update_head(id, response, size, now);
        self.evict(now);
    }

    /// `key`'s entry goes (`DoomEntry`).
    pub(crate) fn remove(&mut self, key: &str) {
        if let Some(indexed) = self.index.remove(key) {
            let mut gone = Gone::default();
            self.doom(&indexed, &mut gone);
            self.store.remove(gone);
        }
    }

    /// `key`'s entry goes if it is still entry `id`.
    pub(crate) fn remove_entry(&mut self, key: &str, id: EntryId) {
        if self.is_keys(key, id) {
            self.remove(key);
        }
    }

    fn is_read(&self, id: EntryId) -> bool {
        self.active
            .get(&id)
            .is_some_and(|active| active.reading > 0)
    }

    /// `indexed` is no longer a key's entry: its rows go with `gone`, or
    /// stay while it is being read. Those that stay take a quarter of the
    /// cache at most.
    fn doom(&mut self, indexed: &Indexed, gone: &mut Gone) {
        if !self.is_read(indexed.id) {
            self.size = self.size.saturating_sub(indexed.size);
            gone.deleted.push(indexed.id);
            return;
        }
        gone.doomed.push(indexed.id);
        self.doomed.insert(indexed.id, indexed.size);
        self.doomed_size = self.doomed_size.saturating_add(indexed.size);
        while self.doomed_size > self.max_size / 4
            && let Some((id, size)) = self.doomed.pop_first()
        {
            self.doomed_size = self.doomed_size.saturating_sub(size);
            self.size = self.size.saturating_sub(size);
            gone.deleted.push(id);
        }
    }

    /// Every entry goes, those being written too; then `done`.
    pub(crate) fn clear(&mut self, done: impl FnOnce() + Send + 'static) {
        let mut gone = Gone::default();
        for indexed in std::mem::take(&mut self.index).into_values() {
            self.doom(&indexed, &mut gone);
        }
        // The rest of what there is goes with those.
        self.store
            .clear(self.doomed.keys().copied().collect(), done);
    }

    /// Drops every indexed entry whose key matches `predicate` immediately so
    /// subsequent loads miss at once, and deletes those keys plus what the
    /// loads `written` wrote from disk in one transaction before calling `done`.
    pub(crate) fn remove_matching(
        &mut self,
        mut predicate: impl FnMut(&str) -> bool,
        written: Vec<EntryId>,
        done: impl FnOnce() + Send + 'static,
    ) {
        let mut gone = Gone {
            deleted: written,
            doomed: Vec::new(),
        };
        let matching: Vec<Indexed> = self
            .index
            .extract_if(|key, _| predicate(key))
            .map(|(_, indexed)| indexed)
            .collect();
        for indexed in &matching {
            self.doom(indexed, &mut gone);
        }
        if gone.is_empty() {
            done();
            return;
        }
        self.store.remove_then(gone, done);
    }

    /// The store started over: none of what was known is there.
    pub(crate) fn razed(&mut self) {
        self.index.clear();
        self.active.clear();
        self.doomed.clear();
        self.doomed_size = 0;
        self.size = 0;
    }

    /// What its entries take, in bytes.
    #[cfg(test)]
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    #[cfg(test)]
    pub(crate) fn has(&self, key: &str) -> bool {
        self.index.contains_key(key)
    }

    /// `indexed` is `key`'s entry; the one before goes with `gone`.
    fn set(&mut self, key: String, indexed: Indexed, gone: &mut Gone) {
        self.size = self.size.saturating_add(indexed.size);
        if let Some(old) = self.index.insert(key, indexed) {
            self.doom(&old, gone);
        }
    }

    /// Past 95% of the bound, entries go until it is down to 90%, by how
    /// long unused times how big (`StartEvictionIfNeeded`,
    /// `kSqlBackendEvictionHighWaterMarkPermille`); those in use (which
    /// Chromium never evicts) only once no other is left.
    fn evict(&mut self, now: Time) {
        let twentieth = self.max_size / 20;
        if self.size <= self.max_size.saturating_sub(twentieth) {
            return;
        }
        let low = self.max_size.saturating_sub(twentieth.saturating_mul(2));
        let mut by_score: Vec<(bool, Reverse<u128>, String)> = self
            .index
            .iter()
            .map(|(key, indexed)| {
                let used = self.active.contains_key(&indexed.id);
                (used, Reverse(score(indexed, now)), key.clone())
            })
            .collect();
        // The highest first; of the same score, by key, so it is always the
        // same.
        by_score.sort_unstable();
        let mut gone = Gone::default();
        for (_, _, key) in by_score {
            if self.size <= low {
                break;
            }
            if let Some(indexed) = self.index.remove(&key) {
                self.doom(&indexed, &mut gone);
            }
        }
        self.store.remove(gone);
    }
}

/// How much an entry ought to go: the microseconds since it was last used
/// times its size and [`ENTRY_OVERHEAD`]. One used later than now (the
/// clock went back) counts as just used.
fn score(indexed: &Indexed, now: Time) -> u128 {
    let age = now
        .unix_micros()
        .saturating_sub(indexed.last_used.unix_micros());
    let age = u128::try_from(age).unwrap_or(0);
    age.saturating_mul(u128::from(indexed.size.saturating_add(ENTRY_OVERHEAD)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http_cache::sql_store::SqlStoreThread;

    fn scratch(name: &str) -> base::ScopedTempDir {
        base::ScopedTempDir::new(&format!("http-cache-disk-{name}")).unwrap()
    }

    /// The directory first: it goes last, after the store's thread.
    fn backend(name: &str, max_size: u64) -> (base::ScopedTempDir, DiskBackend, SqlStoreThread) {
        let temp = scratch(name);
        let (store, thread, loaded) = SqlStore::open(temp.path(), || {}).unwrap();
        assert_eq!(loaded.blocking_recv().unwrap(), []);
        (temp, DiskBackend::new(store, max_size), thread)
    }

    /// One of another number each time.
    fn entry(key: &str, size: u64, last_used: i64) -> IndexEntry {
        static ID: base::AtomicSequenceNumber<u64> = base::AtomicSequenceNumber::<u64>::new();
        IndexEntry {
            id: 1000 + i64::try_from(ID.get_next()).unwrap(),
            key: key.to_owned(),
            size,
            last_used: Time::from_unix_micros(last_used),
        }
    }

    const NOW: Time = Time::from_unix_micros(1_000_000);

    #[test]
    fn of_two_the_one_long_unused_times_big_goes_first() {
        let (_temp, mut disk, _thread) = backend("score", 1000);
        // Scores: 1e6 * 310, 6e5 * 900, 0. Least recently used would take
        // the small old one first.
        disk.load(
            vec![
                entry("old-small", 10, 0),
                entry("newer-big", 600, 400_000),
                entry("fresh", 400, 1_000_000),
            ],
            NOW,
        );
        assert!(!disk.has("newer-big"));
        assert!(disk.has("old-small"));
        assert!(disk.has("fresh"));
        assert_eq!(disk.size(), 410);
    }

    #[test]
    fn past_95_percent_it_goes_down_to_90() {
        let (_temp, mut disk, _thread) = backend("watermarks", 1000);
        // 950: not past it.
        disk.load(vec![entry("a", 40, 0), entry("b", 890, 900_000)], NOW);
        disk.load(vec![entry("c", 20, 999_000)], NOW);
        assert_eq!(disk.size(), 950);
        // 960: `a` goes first (1e6 * 340, against 1e5 * 1190 and 1e3 *
        // 320), leaving 920, under 95% but past 90%: `b` goes too.
        disk.load(vec![entry("d", 10, 1_000_000)], NOW);
        assert!(!disk.has("a"));
        assert!(!disk.has("b"));
        assert!(disk.has("c"));
        assert!(disk.has("d"));
        assert_eq!(disk.size(), 30);
    }

    fn head() -> StoredResponse {
        StoredResponse {
            status: 200,
            status_text: String::new(),
            protocol: "http/1.1",
            headers: Vec::new(),
            request_time: Time::UNIX_EPOCH,
            response_time: Time::UNIX_EPOCH,
            vary: None,
        }
    }

    /// `count` bytes, from the byte at `start` of a body on: no two pieces of
    /// it alike.
    fn bytes(start: u64, count: u64) -> Bytes {
        (start..start + count).map(|n| (n % 251) as u8).collect()
    }

    /// `key`'s new entry `id`, all of its body, `size` bytes, there and no
    /// longer written.
    fn keep(disk: &mut DiskBackend, id: EntryId, key: &str, size: u64, now: Time) {
        disk.begin(id, key, &head(), None);
        disk.write(key, id, 0, &bytes(0, size), now);
        disk.keep(key, id, size, now);
        disk.use_over(key, id, Use::Write);
    }

    #[test]
    fn a_304_that_grows_an_entry_evicts() {
        let (_temp, mut disk, _thread) = backend("304", 1000);
        disk.load(vec![entry("old", 100, 0)], NOW);
        keep(&mut disk, 1, "b", 100, NOW);
        keep(&mut disk, 2, "other", 0, NOW);
        for id in [1, 2] {
            disk.use_entry(id, Use::Read);
        }
        let grown = StoredResponse {
            headers: vec![("x".to_owned(), "x".repeat(799))],
            ..head()
        };
        disk.opened(1, &open_now(&disk, 1));
        disk.opened(2, &open_now(&disk, 2));
        // Not another entry's than the one it has.
        disk.update("b", 2, grown.clone(), NOW);
        assert_eq!(disk.size(), 200);
        disk.update("b", 1, grown, NOW);
        assert!(!disk.has("old"));
        assert_eq!(disk.size(), 900);
        assert_eq!(open_now(&disk, 1).response.size(), 800);
    }

    /// Entry `id`, as the store has it.
    fn open_now(disk: &DiskBackend, id: EntryId) -> Opened {
        let opened = disk.store.open_entry(id, None);
        opened.blocking_recv().unwrap().unwrap()
    }

    /// One whose rest can be had.
    fn resumable() -> StoredResponse {
        StoredResponse {
            headers: vec![("etag".to_owned(), "1".to_owned())],
            ..head()
        }
    }

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn parts_are_added_until_it_takes_too_much_then_those_farthest_go() {
        let temp = scratch("trimmed");
        let dir = temp.path();
        let (store, thread, _) = SqlStore::open(dir, || {}).unwrap();
        // 5 MiB an entry, 20 of all.
        let mut disk = DiskBackend::new(store, 20 * MIB);
        disk.begin(1, "k", &resumable(), Some(100 * MIB));
        disk.keep("k", 1, 100 * MIB, NOW);
        for at in [0, 1, 2, 50] {
            disk.write("k", 1, at * MIB, &bytes(at * MIB, MIB), NOW);
        }
        let head = resumable().size();
        assert_eq!(disk.size(), head + 4 * MIB);
        // Of what is there already nothing is written; 5 MiB with its head
        // is too much, and the start is farthest.
        disk.write("k", 1, 50 * MIB + 10, &bytes(50 * MIB + 10, MIB), NOW);
        assert_eq!(disk.size(), head + 4 * MIB + 10);
        disk.write("k", 1, 52 * MIB, &bytes(52 * MIB, MIB), NOW);
        assert_eq!(disk.size(), head + 4 * MIB + 10);
        let there = |disk: &DiskBackend, part: Range<u64>| disk.has_all(1, &part);
        assert!(!there(&disk, 0..1));
        assert!(there(&disk, MIB..3 * MIB));
        assert!(there(&disk, 50 * MIB..51 * MIB + 10));
        assert!(there(&disk, 52 * MIB..53 * MIB));
        assert!(!there(&disk, 0..100 * MIB));
        // The store has the same, now and after a restart.
        let known = disk.known(1).unwrap().pieces.clone();
        assert_eq!(open_now(&disk, 1).pieces, known);
        disk.use_over("k", 1, Use::Write);
        assert!(disk.has("k"));
        drop(thread);
        let (store, _thread, loaded) = SqlStore::open(dir, || {}).unwrap();
        let loaded = loaded.blocking_recv().unwrap();
        assert_eq!(loaded[0].size, head + 4 * MIB + 10);
        let opened = store.open_entry(1, None).blocking_recv().unwrap().unwrap();
        assert_eq!(opened.pieces, known);
        assert_eq!(opened.length, 100 * MIB);
    }

    #[test]
    fn its_head_counts_in_what_an_entry_may_take() {
        let (_temp, mut disk, _thread) = backend("head-counts", 20 * MIB);
        disk.begin(1, "k", &resumable(), Some(10 * MIB));
        disk.keep("k", 1, 10 * MIB, NOW);
        for at in 0..5 {
            disk.write("k", 1, at * MIB, &bytes(at * MIB, MIB), NOW);
        }
        assert_eq!(disk.size(), resumable().size() + 4 * MIB);
        assert!(disk.has_all(1, &(MIB..5 * MIB)));
    }

    #[test]
    fn a_part_that_grows_an_entry_evicts() {
        let (_temp, mut disk, _thread) = backend("grows", 1000);
        keep(&mut disk, 1, "old", 500, Time::UNIX_EPOCH);
        disk.begin(2, "k", &resumable(), Some(10_000));
        disk.keep("k", 2, 10_000, NOW);
        disk.write("k", 2, 0, &bytes(0, 300), NOW);
        assert!(disk.has("old"));
        disk.write("k", 2, 300, &bytes(300, 200), NOW);
        assert!(!disk.has("old"));
        assert_eq!(disk.size(), resumable().size() + 500);
    }

    #[test]
    fn what_an_entry_has_is_known_while_it_is_used() {
        let (_temp, mut disk, _thread) = backend("known", 1_000_000);
        disk.begin(1, "k", &resumable(), Some(10));
        disk.write("k", 1, 0, &bytes(0, 4), NOW);
        disk.keep("k", 1, 10, NOW);
        assert_eq!(disk.step(1, &(2..4)), Step::Stored(2..4));
        disk.use_entry(1, Use::Read);
        disk.use_over("k", 1, Use::Write);
        assert!(disk.has_all(1, &(0..4)));
        disk.use_over("k", 1, Use::Read);
        assert!(!disk.has_all(1, &(0..4)));
        // Nor is it written, until the store has said what is there.
        disk.use_entry(1, Use::Write);
        disk.write("k", 1, 4, &bytes(4, 2), NOW);
        let before = open_now(&disk, 1);
        assert!(!before.pieces.has_all(&(4..5)));
        disk.opened(1, &before);
        disk.write("k", 1, 4, &bytes(4, 2), NOW);
        // One opened before that is no news.
        disk.opened(1, &before);
        assert!(disk.has_all(1, &(0..6)));
        assert!(open_now(&disk, 1).pieces.has_all(&(0..6)));
    }

    #[test]
    fn one_that_nothing_came_of_goes_once_it_isnt_used() {
        let (_temp, mut disk, _thread) = backend("nothing-came", 1000);
        disk.begin(1, "k", &resumable(), Some(10));
        disk.keep("k", 1, 10, NOW);
        disk.use_entry(1, Use::Read);
        disk.use_over("k", 1, Use::Write);
        assert!(disk.has("k"));
        disk.use_over("k", 1, Use::Read);
        assert!(!disk.has("k") && !has_rows(&disk, 1));
        assert_eq!(disk.size(), 0);
        // One that has no body is all there.
        keep(&mut disk, 2, "k", 0, NOW);
        assert!(disk.has("k"));
        // The last of another's uses doesn't take it.
        disk.begin(3, "k", &resumable(), Some(10));
        disk.use_over("k", 3, Use::Write);
        assert!(disk.has("k"));
    }

    #[test]
    fn one_no_longer_the_keys_is_written_no_more() {
        let (_temp, mut disk, _thread) = backend("not-the-keys", 1000);
        disk.begin(1, "k", &resumable(), Some(10));
        disk.write("k", 1, 0, &bytes(0, 4), NOW);
        disk.keep("k", 1, 10, NOW);
        disk.use_entry(1, Use::Read);
        keep(&mut disk, 2, "k", 5, NOW);
        disk.write("k", 1, 4, &bytes(4, 2), NOW);
        assert_eq!(disk.size(), resumable().size() + 4 + 5);
        // What it had is read still.
        assert!(disk.has_all(1, &(0..4)) && !disk.has_all(1, &(4..5)));
        assert!(!open_now(&disk, 1).pieces.has_all(&(4..5)));
        disk.use_over("k", 1, Use::Read);
        assert!(!has_rows(&disk, 1));
        assert_eq!(disk.size(), 5);
    }

    #[test]
    fn what_cant_be_read_is_no_longer_there() {
        let (_temp, mut disk, _thread) = backend("not-there", 1000);
        disk.begin(1, "k", &resumable(), Some(10));
        disk.write("k", 1, 0, &bytes(0, 4), NOW);
        disk.keep("k", 1, 10, NOW);
        // It went meanwhile, or never was: known already.
        disk.unreadable("k", 1, 4);
        assert!(disk.has("k") && disk.has_all(1, &(0..4)));
        disk.unreadable("k", 1, 3);
        assert!(!disk.has("k") && !disk.has_all(1, &(0..1)));
    }

    #[test]
    fn a_read_is_a_use_and_is_written() {
        let temp = scratch("used");
        let dir = temp.path();
        let (store, thread, _) = SqlStore::open(dir, || {}).unwrap();
        let mut disk = DiskBackend::new(store, 1000);
        for (id, key) in [(1, "a"), (2, "b")] {
            keep(&mut disk, id, key, 400, Time::UNIX_EPOCH);
        }
        // Read, `a` is newer than `b`: `b` goes for `c`.
        disk.open("a", None, NOW).unwrap();
        disk.use_over("a", 1, Use::Read);
        disk.load(vec![entry("c", 200, 1_000_000)], NOW);
        assert!(disk.has("a"));
        assert!(!disk.has("b"));
        assert!(disk.open("b", None, NOW).is_none());
        drop(thread);
        // And kept so.
        let (_store, _thread, loaded) = SqlStore::open(dir, || {}).unwrap();
        let used: Vec<_> = loaded
            .blocking_recv()
            .unwrap()
            .into_iter()
            .map(|entry| (entry.key, entry.last_used))
            .collect();
        assert_eq!(used, [("a".to_owned(), NOW)]);
    }

    #[test]
    fn an_entry_takes_an_eighth_or_5_mib() {
        let (_temp, disk, _thread) = backend("entry-size", 80 * 1024 * 1024);
        assert_eq!(disk.max_entry_size(), 10 * 1024 * 1024);
        let (_temp, disk, _thread) = backend("entry-size-small", 1000);
        assert_eq!(disk.max_entry_size(), 5 * 1024 * 1024);
    }

    #[test]
    fn its_size_follows_its_entries() {
        let (_temp, mut disk, _thread) = backend("sizes", 1_000_000);
        disk.load(vec![entry("a", 100, 0), entry("b", 200, 0)], NOW);
        assert_eq!(disk.size(), 300);
        // Replaced, the old size goes.
        keep(&mut disk, 1, "a", 50, NOW);
        assert_eq!(disk.size(), 250);
        disk.remove("b");
        assert_eq!(disk.size(), 50);
        disk.remove("b");
        disk.remove("a");
        assert_eq!(disk.size(), 0);
        disk.load(vec![entry("c", 1, 0)], NOW);
        disk.razed();
        assert_eq!((disk.size(), disk.has("c")), (0, false));
    }

    /// An entry of `size` bytes, being read as many times as told.
    fn read_entry(disk: &mut DiskBackend, id: EntryId, key: &str, size: u64, readers: usize) {
        keep(disk, id, key, size, NOW);
        for _ in 0..readers {
            assert_eq!(disk.open(key, None, NOW).unwrap().0, id);
        }
    }

    /// Whether entry `id` still has its rows.
    fn has_rows(disk: &DiskBackend, id: EntryId) -> bool {
        let opened = disk.store.open_entry(id, None);
        opened.blocking_recv().unwrap().is_some()
    }

    #[test]
    fn one_being_read_goes_once_it_isnt() {
        let (_temp, mut disk, _thread) = backend("doomed", 1000);
        read_entry(&mut disk, 1, "k", 100, 2);
        disk.remove("k");
        // Not found, but there, and it takes what it took.
        assert!(!disk.has("k"));
        assert!(disk.open("k", None, NOW).is_none());
        assert!(has_rows(&disk, 1));
        assert_eq!(disk.size(), 100);
        disk.use_over("k", 1, Use::Read);
        assert!(has_rows(&disk, 1));
        disk.use_over("k", 1, Use::Read);
        assert!(!has_rows(&disk, 1));
        assert_eq!(disk.size(), 0);
        // One nobody reads goes at once; one read before too.
        read_entry(&mut disk, 2, "k", 100, 1);
        disk.use_over("k", 2, Use::Read);
        assert!(has_rows(&disk, 2));
        disk.remove("k");
        assert!(!has_rows(&disk, 2));
        assert_eq!(disk.size(), 0);
    }

    #[test]
    fn replaced_and_cleared_ones_being_read_stay_too() {
        let (_temp, mut disk, _thread) = backend("replaced", 1000);
        read_entry(&mut disk, 1, "k", 100, 1);
        read_entry(&mut disk, 2, "k", 30, 1);
        read_entry(&mut disk, 3, "other", 5, 0);
        assert_eq!(disk.size(), 135);
        disk.clear(|| {});
        assert_eq!(disk.size(), 130);
        assert!(!disk.has("k") && !disk.has("other"));
        assert!(has_rows(&disk, 1) && has_rows(&disk, 2) && !has_rows(&disk, 3));
        // Of some keys: the same, with what is being written of them.
        read_entry(&mut disk, 4, "k", 10, 1);
        read_entry(&mut disk, 5, "other", 10, 1);
        disk.begin(6, "k", &head(), None);
        disk.remove_matching(|key| key == "k", vec![6], || {});
        assert!(!disk.has("k") && disk.has("other"));
        assert!(has_rows(&disk, 4) && !has_rows(&disk, 6));
        assert_eq!(disk.size(), 150);
        for (id, key) in [(1, "k"), (2, "k"), (4, "k"), (5, "other")] {
            disk.use_over(key, id, Use::Read);
        }
        assert!([1, 2, 4].iter().all(|id| !has_rows(&disk, *id)));
        assert!(has_rows(&disk, 5));
        assert_eq!(disk.size(), 10);
    }

    #[test]
    fn one_that_cant_be_read_goes_not_the_one_after_it() {
        let (_temp, mut disk, _thread) = backend("unreadable", 1000);
        read_entry(&mut disk, 1, "k", 100, 1);
        // Replaced by the time the store says it can't read it.
        read_entry(&mut disk, 2, "k", 30, 0);
        disk.remove_entry("k", 1);
        assert!(disk.has("k"));
        disk.remove_entry("k", 2);
        assert!(!disk.has("k"));
    }

    #[test]
    fn those_doomed_take_a_quarter_at_most_the_oldest_going() {
        let (_temp, mut disk, _thread) = backend("quarter", 1000);
        for id in 1..=3 {
            read_entry(&mut disk, id, "k", 100, 1);
        }
        // 1 and 2 doomed: 200 of 250.
        assert!(has_rows(&disk, 1) && has_rows(&disk, 2));
        read_entry(&mut disk, 4, "k", 50, 1);
        // 3 too: 300, so the oldest went.
        assert!(!has_rows(&disk, 1) && has_rows(&disk, 2) && has_rows(&disk, 3));
        assert_eq!(disk.size(), 250);
        disk.remove("k");
        // 250: not past it.
        assert!(has_rows(&disk, 2) && has_rows(&disk, 4));
        // The one that went is no longer read: nothing changes.
        disk.use_over("k", 1, Use::Read);
        assert_eq!(disk.size(), 250);
        // One that isn't the oldest is over first.
        disk.use_over("k", 3, Use::Read);
        assert_eq!(disk.size(), 150);
        assert!(has_rows(&disk, 2) && !has_rows(&disk, 3) && has_rows(&disk, 4));
        // Read again in full, the room is there again.
        read_entry(&mut disk, 5, "k", 100, 1);
        disk.remove("k");
        assert!([2, 4, 5].iter().all(|id| has_rows(&disk, *id)));
    }

    #[test]
    fn a_store_that_started_over_has_none_of_those_read_either() {
        let (_temp, mut disk, _thread) = backend("razed", 1000);
        read_entry(&mut disk, 1, "k", 100, 1);
        disk.remove("k");
        disk.razed();
        assert_eq!(disk.size(), 0);
        read_entry(&mut disk, 2, "k", 30, 0);
        // Its reader hears of it only as it goes on.
        disk.use_over("k", 1, Use::Read);
        assert_eq!(disk.size(), 30);
    }

    #[test]
    fn those_being_read_are_evicted_last() {
        let (_temp, mut disk, _thread) = backend("evict-read", 1000);
        // By score `playing` would go first: older and bigger.
        read_entry(&mut disk, 1, "playing", 500, 0);
        disk.open("playing", None, Time::UNIX_EPOCH).unwrap();
        disk.load(
            vec![entry("a", 200, 500_000), entry("b", 300, 900_000)],
            NOW,
        );
        assert!(disk.has("playing"));
        assert!(!disk.has("a") && disk.has("b"));
        // All of them being read: they go all the same, by score, and past a
        // quarter for good, so it keeps to its size.
        disk.open("b", None, NOW).unwrap();
        read_entry(&mut disk, 2, "c", 160, 0);
        disk.use_entry(2, Use::Read);
        assert!(!disk.has("playing") && disk.has("b") && disk.has("c"));
        assert!(!has_rows(&disk, 1));
        assert_eq!(disk.size(), 460);
    }

    #[test]
    fn of_two_entries_of_a_key_the_last_is_kept() {
        let (_temp, mut disk, _thread) = backend("twice", 1000);
        for id in [1, 2] {
            disk.begin(id, "k", &head(), None);
            disk.store.keep(id, 0, NOW, Gone::default());
        }
        let loaded = [1, 2].map(|id| IndexEntry {
            id,
            ..entry("k", 10, 0)
        });
        disk.load(loaded.into(), NOW);
        assert_eq!(disk.size(), 10);
        assert!(!has_rows(&disk, 1) && has_rows(&disk, 2));
    }

    #[test]
    fn a_clock_gone_back_counts_as_just_used() {
        let future = Indexed {
            id: 1,
            size: 10,
            last_used: Time::from_unix_micros(2_000_000),
        };
        assert_eq!(score(&future, NOW), 0);
        let past = Indexed {
            id: 1,
            size: 10,
            last_used: Time::from_unix_micros(0),
        };
        assert_eq!(score(&past, NOW), 1_000_000 * 310);
    }
}

#[cfg(test)]
mod preferred_size_tests {
    use super::*;

    const MIB: u64 = 1024 * 1024;

    #[test]
    fn as_chromium_has_it_outside_windows() {
        let size = |available_mib: u64| preferred_size(Some(available_mib * MIB), 400);
        assert_eq!(size(50), 40 * MIB);
        assert_eq!(size(100), 80 * MIB);
        assert_eq!(size(400), 80 * MIB);
        assert_eq!(size(600), 120 * MIB);
        assert_eq!(size(1000), 200 * MIB);
        assert_eq!(size(3000), 600 * MIB);
        assert_eq!(size(4000), 800 * MIB);
        assert_eq!(size(19_000), 800 * MIB);
        assert_eq!(size(25_000), 1000 * MIB);
        assert_eq!(size(500_000), 1280 * MIB);
        assert_eq!(preferred_size(None, 400), 320 * MIB);
    }

    #[test]
    fn as_chromium_has_it_on_windows() {
        let size = |available_mib: u64| preferred_size(Some(available_mib * MIB), 100);
        assert_eq!(size(50), 40 * MIB);
        assert_eq!(size(600), 80 * MIB);
        assert_eq!(size(1000), 100 * MIB);
        assert_eq!(size(3000), 200 * MIB);
        assert_eq!(size(25_000), 250 * MIB);
        assert_eq!(size(500_000), 320 * MIB);
        assert_eq!(preferred_size(None, 100), 80 * MIB);
    }

    #[test]
    fn a_folders_size_goes_by_its_disk() {
        let temp = base::ScopedTempDir::new("http-cache-size").unwrap();
        let dir = temp.path().join("made");
        let size = preferred_size_for(&dir);
        assert!(dir.is_dir());
        let available = ipc::platform::available_disk_space(&dir).unwrap();
        // Fourfold, but on Windows.
        let percent = if cfg!(windows) { 100 } else { 400 };
        // The other tests write to the same disk meanwhile, far less than
        // this; with plenty free, the size moves with every byte of it.
        const MEANWHILE: u64 = 1024 * MIB;
        let least = preferred_size(Some(available.saturating_sub(MEANWHILE)), percent);
        let most = preferred_size(Some(available.saturating_add(MEANWHILE)), percent);
        assert!(
            (least..=most).contains(&size),
            "{size} for {available} free, not in {least}..={most}"
        );
    }
}
