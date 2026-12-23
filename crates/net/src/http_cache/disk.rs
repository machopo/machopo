//! The cache's entries on disk (Chromium's SQL disk cache backend,
//! `SqlBackendImpl`): what a profile in a folder has. The entries are the
//! store's, on its thread; what is known of them here is its index in
//! memory (`SqlPersistentStoreInMemoryIndex`): each complete entry's size
//! and when it was last used, read in as the store opens. A key the index
//! doesn't have is a miss at once; one it has is read on the store's
//! thread.
//!
//! Its size is bounded by what it was opened with: unless told, what
//! Chromium's `PreferredCacheSize` makes of what the disk has free
//! ([`preferred_size_for`]). One entry may take an eighth of it, or 5 MiB if
//! that is more. Past 95% of the bound, entries
//! go until it is down to 90%, those longest unused and biggest first: by
//! how long since each was used times its size and 300 bytes (Chromium's
//! `CalculateSortValue`, Simple Cache's alike), so of two as old the bigger
//! goes, of two as big the older. Those being read go last.
//!
//! An entry whose body is being read as it goes (replaced, evicted,
//! cleared) is no longer found, but its rows stay until it is read
//! (Chromium's `doomed_entries_`). They count in the cache's size, and take
//! at most a quarter of it, which Chromium doesn't bound: a page that keeps
//! replacing what it doesn't finish reading would fill the disk. Past that
//! the oldest go, and their reads fail.

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use std::path::Path;

use bytes::Bytes;
use tokio::sync::oneshot;

use super::entry::{EntryId, StoredResponse};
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
    /// How many are reading each entry's body, of those any is.
    readers: HashMap<EntryId, usize>,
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

impl DiskBackend {
    /// The entries of `store` (none until [`Self::load`]), bounded at
    /// `max_size` bytes.
    pub(crate) fn new(store: SqlStore, max_size: u64) -> Self {
        Self {
            store,
            max_size,
            size: 0,
            index: HashMap::new(),
            readers: HashMap::new(),
            doomed: BTreeMap::new(),
            doomed_size: 0,
        }
    }

    /// The complete entries the store read as it opened, past the bound's
    /// evicted.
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
    /// until [`Self::read_over`] says it isn't.
    pub(crate) fn open(
        &mut self,
        key: &str,
        range: Option<ByteRange>,
        now: Time,
    ) -> Option<(EntryId, oneshot::Receiver<Option<Opened>>)> {
        let indexed = self.index.get_mut(key)?;
        indexed.last_used = now;
        let id = indexed.id;
        let readers = self.readers.entry(id).or_default();
        *readers = readers.saturating_add(1);
        self.store.touch(id, now);
        Some((id, self.store.open_entry(id, range)))
    }

    /// One of those reading entry `id` no longer does: a doomed one goes
    /// with the last of them.
    pub(crate) fn read_over(&mut self, id: EntryId) {
        let Some(readers) = self.readers.get_mut(&id) else {
            return;
        };
        *readers = readers.saturating_sub(1);
        if *readers > 0 {
            return;
        }
        self.readers.remove(&id);
        if let Some(size) = self.doomed.remove(&id) {
            self.doomed_size = self.doomed_size.saturating_sub(size);
            self.size = self.size.saturating_sub(size);
            self.store.remove(Gone::deleted(id));
        }
    }

    /// The store, for a body to be read on from.
    pub(crate) fn store(&self) -> SqlStore {
        self.store.clone()
    }

    /// A new entry for `key` begins, `id`: `head`, its body to come.
    pub(crate) fn begin(&self, id: EntryId, key: &str, head: &StoredResponse) {
        self.store.begin(id, key, head.clone());
    }

    pub(crate) fn append(&self, id: EntryId, piece: Bytes) {
        self.store.append(id, piece);
    }

    pub(crate) fn abandon(&self, id: EntryId) {
        self.store.remove(Gone::deleted(id));
    }

    /// `key`'s new entry `id`, `size` bytes, is complete: it replaces the
    /// one before.
    pub(crate) fn finish(&mut self, id: EntryId, key: &str, size: u64, now: Time) {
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
        self.store.finish(id, now, gone);
        self.evict(now);
    }

    /// `key`'s entry has `response`'s head (a `304`'s), its body, `length`
    /// bytes, as it was, if it is still entry `id`; one grown too big goes.
    pub(crate) fn update(
        &mut self,
        key: &str,
        id: EntryId,
        response: StoredResponse,
        length: u64,
        now: Time,
    ) {
        let size = response.size().saturating_add(length);
        let max_size = self.max_entry_size();
        let Some(indexed) = self.index.get_mut(key).filter(|indexed| indexed.id == id) else {
            return;
        };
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

    /// `key`'s entry goes if it is still entry `id`, which the store
    /// couldn't read.
    pub(crate) fn remove_unreadable(&mut self, key: &str, id: EntryId) {
        if self.index.get(key).is_some_and(|indexed| indexed.id == id) {
            self.remove(key);
        }
    }

    /// `indexed` is no longer a key's entry: its rows go with `gone`, or
    /// stay while it is being read. Those that stay take a quarter of the
    /// cache at most.
    fn doom(&mut self, indexed: &Indexed, gone: &mut Gone) {
        if !self.readers.contains_key(&indexed.id) {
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
    /// `kSqlBackendEvictionHighWaterMarkPermille`); those being read (which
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
                let read = self.readers.contains_key(&indexed.id);
                (read, Reverse(score(indexed, now)), key.clone())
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

    #[test]
    fn a_304_that_grows_an_entry_evicts() {
        let (_temp, mut disk, _thread) = backend("304", 1000);
        disk.load(vec![entry("old", 100, 0), entry("b", 100, 1_000_000)], NOW);
        let grown = StoredResponse {
            headers: vec![("x".to_owned(), "x".repeat(899))],
            ..head()
        };
        let id = disk.index["b"].id;
        // Not another entry's than the one it has.
        disk.update("b", id + 1, grown.clone(), 0, NOW);
        assert_eq!(disk.size(), 200);
        disk.update("b", id, grown, 0, NOW);
        assert!(!disk.has("old"));
        assert_eq!(disk.size(), 900);
    }

    #[test]
    fn a_read_is_a_use_and_is_written() {
        let temp = scratch("used");
        let dir = temp.path();
        let (store, thread, _) = SqlStore::open(dir, || {}).unwrap();
        let mut disk = DiskBackend::new(store, 1000);
        for (id, key) in [(1, "a"), (2, "b")] {
            disk.begin(id, key, &head());
            disk.finish(id, key, 400, Time::UNIX_EPOCH);
        }
        // Read, `a` is newer than `b`: `b` goes for `c`.
        disk.open("a", None, NOW).unwrap();
        disk.read_over(1);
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
        disk.finish(1, "a", 50, NOW);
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
        disk.begin(id, key, &head());
        disk.finish(id, key, size, NOW);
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
        disk.read_over(1);
        assert!(has_rows(&disk, 1));
        disk.read_over(1);
        assert!(!has_rows(&disk, 1));
        assert_eq!(disk.size(), 0);
        // One nobody reads goes at once; one read before too.
        read_entry(&mut disk, 2, "k", 100, 1);
        disk.read_over(2);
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
        disk.begin(6, "k", &head());
        disk.remove_matching(|key| key == "k", vec![6], || {});
        assert!(!disk.has("k") && disk.has("other"));
        assert!(has_rows(&disk, 4) && !has_rows(&disk, 6));
        assert_eq!(disk.size(), 150);
        for id in [1, 2, 4, 5] {
            disk.read_over(id);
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
        disk.remove_unreadable("k", 1);
        assert!(disk.has("k"));
        disk.remove_unreadable("k", 2);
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
        disk.read_over(1);
        assert_eq!(disk.size(), 250);
        // One that isn't the oldest is over first.
        disk.read_over(3);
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
        disk.read_over(1);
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
        let (b, _) = disk.open("b", None, NOW).unwrap();
        disk.update("b", b, head(), 460, NOW);
        assert!(!disk.has("playing") && disk.has("b"));
        assert!(!has_rows(&disk, 1));
        assert_eq!(disk.size(), 460);
    }

    #[test]
    fn of_two_entries_of_a_key_the_last_is_kept() {
        let (_temp, mut disk, _thread) = backend("twice", 1000);
        for id in [1, 2] {
            disk.begin(id, "k", &head());
            disk.store.finish(id, NOW, Gone::default());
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
