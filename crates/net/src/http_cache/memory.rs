//! The cache's entries in memory (Chromium's `disk_cache::MemBackendImpl`):
//! what a profile in memory has.
//!
//! Its size is bounded: Chromium's is 2% of the machine's memory, 50 MiB at
//! 2.5 GiB and more, which is what this one always is (reading the
//! machine's memory is a system call, and every machine machopo runs on has
//! more). One entry may take an eighth of it; a bigger one isn't kept, and
//! one that parts are added to loses those farthest from the last.
//! Past the bound, the least recently used go until it is down to 90%, as
//! Chromium evicts 10% more than it has to so as not to evict at every
//! write. What is read of an entry is a copy of its pieces (`Bytes` share
//! them), so one going doesn't take a read's body away; Chromium skips the
//! entries in use instead.

use std::collections::{BTreeMap, HashMap};
use std::ops::Range;

use base::memory::{self, Part};
use bytes::Bytes;

use super::body::StoredBody;
use super::entry::{EntryId, StoredResponse};
use super::length_of;
use super::pieces::{Pieces, Step};
use super::range::ByteRange;

/// The cache's bound (`kMaxMemoryCacheSize`).
pub(crate) const MAX_SIZE: u64 = 50 * 1024 * 1024;

pub(crate) struct MemoryBackend {
    max_size: u64,
    size: u64,
    entries: HashMap<String, Stored>,
    /// The entries being written that aren't their keys' yet, which don't
    /// count in the size.
    begun: HashMap<EntryId, Begun>,
    /// The keys by when they were last used, oldest first.
    by_use: BTreeMap<u64, String>,
    /// What the next use is numbered: one a load, so 64 bits never run out.
    next_use: u64,
}

struct Begun {
    response: StoredResponse,
    pieces: Pieces<Bytes>,
}

struct Stored {
    id: EntryId,
    response: StoredResponse,
    /// What there is of its body.
    pieces: Pieces<Bytes>,
    /// How long all of its body is.
    length: u64,
    used: u64,
    /// How many read or write it.
    users: usize,
}

impl Stored {
    /// What it takes as `key`'s: the key counts too, as Chromium's
    /// entries' do.
    fn size(&self, key: &str) -> u64 {
        self.pieces.size().saturating_add(self.size_of_head(key))
    }

    fn size_of_head(&self, key: &str) -> u64 {
        self.response
            .size()
            .saturating_add(u64::try_from(key.len()).unwrap_or(u64::MAX))
    }
}

/// An entry's head, as it is opened.
pub(crate) struct Opened {
    pub(crate) id: EntryId,
    pub(crate) response: StoredResponse,
    pub(crate) length: u64,
    pub(crate) part: Option<Range<u64>>,
}

impl Default for MemoryBackend {
    fn default() -> Self {
        Self::with_max_size(MAX_SIZE)
    }
}

impl MemoryBackend {
    /// One bounded at `max_size` bytes.
    pub(crate) fn with_max_size(max_size: u64) -> Self {
        Self {
            max_size,
            size: 0,
            entries: HashMap::new(),
            begun: HashMap::new(),
            by_use: BTreeMap::new(),
            next_use: 0,
        }
    }

    /// The most one entry may take (`MaxFileSize`): an eighth of the bound.
    pub(crate) fn max_entry_size(&self) -> u64 {
        self.max_size / 8
    }

    /// `key`'s entry, now the most recently used, and the part of it `range`
    /// asks for. It counts as used until [`Self::use_over`] says it isn't.
    pub(crate) fn open(&mut self, key: &str, range: Option<ByteRange>) -> Option<Opened> {
        let used = self.take_use();
        let stored = self.entries.get_mut(key)?;
        self.by_use.remove(&stored.used);
        self.by_use.insert(used, key.to_owned());
        stored.used = used;
        stored.users = stored.users.saturating_add(1);
        Some(Opened {
            id: stored.id,
            response: stored.response.clone(),
            length: stored.length,
            part: stored.response.part(range, stored.length),
        })
    }

    /// `key`'s entry, if it is still entry `id`.
    fn entry(&self, key: &str, id: EntryId) -> Option<&Stored> {
        self.entries.get(key).filter(|stored| stored.id == id)
    }

    fn entry_mut(&mut self, key: &str, id: EntryId) -> Option<&mut Stored> {
        self.entries.get_mut(key).filter(|stored| stored.id == id)
    }

    /// One more uses `key`'s entry, if it is still entry `id`.
    pub(crate) fn use_entry(&mut self, key: &str, id: EntryId) {
        if let Some(stored) = self.entry_mut(key, id) {
            stored.users = stored.users.saturating_add(1);
        }
    }

    /// One of those using `key`'s entry, if it is still entry `id`, no
    /// longer does. One that nothing came of goes with the last of them.
    pub(crate) fn use_over(&mut self, key: &str, id: EntryId) {
        let Some(stored) = self.entry_mut(key, id) else {
            return;
        };
        stored.users = stored.users.saturating_sub(1);
        if stored.users == 0 && stored.pieces.size() == 0 && stored.length > 0 {
            self.remove(key);
        }
    }

    /// What there is of `key`'s entry, if it is still entry `id`.
    pub(crate) fn pieces(&self, key: &str, id: EntryId) -> Option<&Pieces<Bytes>> {
        self.entry(key, id).map(|stored| &stored.pieces)
    }

    /// What comes next of the bytes `wanted` of `key`'s entry: nothing is
    /// there if it is no longer entry `id`.
    pub(crate) fn step(&self, key: &str, id: EntryId, wanted: &Range<u64>) -> Step {
        self.pieces(key, id)
            .map_or_else(|| Step::Missing(wanted.clone()), |p| p.step(wanted))
    }

    /// The bytes `run` of `key`'s entry `id`, which are there.
    pub(crate) fn body(&self, key: &str, id: EntryId, run: &Range<u64>) -> StoredBody {
        self.pieces(key, id)
            .map_or_else(Vec::new, |pieces| pieces.bytes(run))
            .into()
    }

    /// A new entry, `id`, begins: `response`, its body to come.
    pub(crate) fn begin(&mut self, id: EntryId, response: StoredResponse) {
        let _part = memory::part(Part::HttpCache);
        self.begun.insert(
            id,
            Begun {
                response,
                pieces: Pieces::default(),
            },
        );
    }

    /// `bytes` are entry `id`'s body from `start` on; nothing if it is
    /// neither `key`'s nor to be. One that takes too much loses the pieces
    /// farthest from them; then evicts what it has to.
    pub(crate) fn write(&mut self, key: &str, id: EntryId, start: u64, bytes: &Bytes) {
        let _part = memory::part(Part::HttpCache);
        let fill = |pieces: &mut Pieces<Bytes>| {
            for (at, piece) in pieces.missing_of(start, bytes) {
                pieces.insert(at, piece);
            }
        };
        if let Some(begun) = self.begun.get_mut(&id) {
            fill(&mut begun.pieces);
            return;
        }
        let most = self.max_entry_size();
        let Some(stored) = self.entry_mut(key, id) else {
            return;
        };
        let before = stored.size(key);
        fill(&mut stored.pieces);
        let around = start..start.saturating_add(length_of(bytes));
        let most = most.saturating_sub(stored.size_of_head(key));
        stored.pieces.trim(&around, most);
        let after = stored.size(key);
        self.size = self.size.saturating_sub(before).saturating_add(after);
        self.evict_if_needed();
    }

    /// Entry `id`, what was written of a body `length` bytes long in all, is
    /// `key`'s, in place of the one it had, if it isn't bigger than
    /// [`max_entry_size`](Self::max_entry_size); then evicts what it has to.
    /// What wrote it uses it still.
    pub(crate) fn keep(&mut self, key: &str, id: EntryId, length: u64) {
        let Some(begun) = self.begun.remove(&id) else {
            return;
        };
        self.put(
            key,
            Stored {
                id,
                response: begun.response,
                pieces: begun.pieces,
                length,
                used: 0,
                users: 1,
            },
        );
    }

    /// `key`'s entry is `stored`, unless that is too big.
    fn put(&mut self, key: &str, mut stored: Stored) {
        self.remove(key);
        let size = stored.size(key);
        if size > self.max_entry_size() {
            return;
        }
        stored.used = self.take_use();
        self.size = self.size.saturating_add(size);
        self.by_use.insert(stored.used, key.to_owned());
        self.entries.insert(key.to_owned(), stored);
        self.evict_if_needed();
    }

    /// Entry `id`, not its key's yet, won't be.
    pub(crate) fn abandon(&mut self, id: EntryId) {
        self.begun.remove(&id);
    }

    /// `key`'s entry has `response`'s head (a `304`'s), its body as it was,
    /// if it is still entry `id`.
    pub(crate) fn update(&mut self, key: &str, id: EntryId, response: StoredResponse) {
        if self.entry(key, id).is_some()
            && let Some(stored) = self.take(key)
        {
            self.put(key, Stored { response, ..stored });
        }
    }

    /// Drops `key`'s entry (`DoomEntry`), if it has one.
    pub(crate) fn remove(&mut self, key: &str) {
        self.take(key);
    }

    fn take(&mut self, key: &str) -> Option<Stored> {
        let stored = self.entries.remove(key)?;
        self.by_use.remove(&stored.used);
        self.size = self.size.saturating_sub(stored.size(key));
        Some(stored)
    }

    /// Drops every entry whose key matches `predicate`.
    pub(crate) fn remove_matching(&mut self, mut predicate: impl FnMut(&str) -> bool) {
        let matching: Vec<String> = self
            .entries
            .keys()
            .filter(|key| predicate(key))
            .cloned()
            .collect();
        for key in matching {
            self.remove(&key);
        }
    }

    /// Drops every entry (`DoomAllEntries`).
    pub(crate) fn clear(&mut self) {
        self.entries.clear();
        self.begun.clear();
        self.by_use.clear();
        self.size = 0;
    }

    /// The bytes its entries take.
    #[cfg(test)]
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    fn take_use(&mut self) -> u64 {
        let used = self.next_use;
        self.next_use = self.next_use.saturating_add(1);
        used
    }

    /// Past its bound, the least recently used entries go until it is down
    /// to 90% of it (`EvictIfNeeded`, `EvictTill`).
    fn evict_if_needed(&mut self) {
        if self.size <= self.max_size {
            return;
        }
        let target = self.max_size.saturating_sub(self.max_size / 10);
        while self.size > target {
            let Some((_, key)) = self.by_use.pop_first() else {
                break;
            };
            self.take(&key);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cookies::Time;

    /// A response that takes nothing but its body.
    fn response() -> StoredResponse {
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

    /// Keeps `body` as all of `key`'s, its entry `id`.
    fn keep(backend: &mut MemoryBackend, id: EntryId, key: &str, body: Vec<u8>) {
        let body = Bytes::from(body);
        backend.begin(id, response());
        backend.write(key, id, 0, &body);
        backend.keep(key, id, length_of(&body));
        backend.use_over(key, id);
    }

    /// Whether `key` is kept with a body of `length` bytes.
    fn put(backend: &mut MemoryBackend, key: &str, length: usize) -> bool {
        keep(backend, 0, key, vec![b'x'; length]);
        backend.entries.contains_key(key)
    }

    /// How long the body of `key`'s entry is, which is used now.
    fn length(backend: &mut MemoryBackend, key: &str) -> Option<u64> {
        let opened = backend.open(key, None)?;
        backend.use_over(key, opened.id);
        Some(backend.body(key, opened.id, &(0..opened.length)).length())
    }

    #[test]
    fn the_bound_is_chromiums_for_a_big_machine() {
        let backend = MemoryBackend::default();
        assert_eq!(MAX_SIZE, 50 * 1024 * 1024);
        assert_eq!(backend.max_entry_size(), MAX_SIZE / 8);
    }

    #[test]
    fn an_entry_takes_its_key_and_response() {
        let mut backend = MemoryBackend::with_max_size(1000);
        assert!(put(&mut backend, "k", 9));
        assert_eq!(backend.size(), 10);
        assert_eq!(length(&mut backend, "k"), Some(9));
        assert_eq!(length(&mut backend, "other"), None);
        // A new one in its place.
        assert!(put(&mut backend, "k", 19));
        assert_eq!(backend.size(), 20);
        backend.remove("k");
        assert_eq!(backend.size(), 0);
        assert_eq!(length(&mut backend, "k"), None);
    }

    #[test]
    fn an_entry_bigger_than_an_eighth_isnt_kept() {
        let mut backend = MemoryBackend::with_max_size(800);
        assert!(put(&mut backend, "a", 99));
        // 100 is an eighth; one byte more isn't, and drops the one it was
        // to replace too.
        assert!(!put(&mut backend, "a", 100));
        assert_eq!(length(&mut backend, "a"), None);
        assert_eq!(backend.size(), 0);
    }

    #[test]
    fn past_the_bound_the_least_recently_used_go_to_90_percent() {
        let mut backend = MemoryBackend::with_max_size(1000);
        for key in ["a", "b", "c", "d", "e", "f", "g", "h", "i", "j"] {
            assert!(put(&mut backend, key, 99));
        }
        assert_eq!(backend.size(), 1000);
        // Used, so not the oldest any more.
        assert!(length(&mut backend, "a").is_some());
        // 1100 is past 1000: down to 900, the oldest (`b`, `c`) going.
        assert!(put(&mut backend, "k", 99));
        assert_eq!(backend.size(), 900);
        assert!(length(&mut backend, "a").is_some());
        assert_eq!(length(&mut backend, "b"), None);
        assert_eq!(length(&mut backend, "c"), None);
        assert!(length(&mut backend, "d").is_some());
        assert!(length(&mut backend, "k").is_some());
    }

    #[test]
    fn clearing_drops_everything() {
        let mut backend = MemoryBackend::with_max_size(1000);
        assert!(put(&mut backend, "a", 5));
        assert!(put(&mut backend, "b", 5));
        backend.clear();
        assert_eq!(backend.size(), 0);
        assert_eq!(length(&mut backend, "a"), None);
        assert!(put(&mut backend, "c", 5));
        assert_eq!(backend.size(), 6);
    }

    #[test]
    fn a_304_updates_the_entry_it_was_for_alone() {
        let mut backend = MemoryBackend::with_max_size(1000);
        keep(&mut backend, 7, "k", b"abc".to_vec());
        let head = |etag: &str| StoredResponse {
            headers: vec![("etag".to_owned(), etag.to_owned())],
            ..response()
        };
        backend.update("k", 7, head("new"));
        let entry = backend.open("k", None).unwrap();
        assert_eq!((entry.id, entry.length), (7, 3));
        assert_eq!(entry.response, head("new"));
        assert_eq!(backend.body("k", 7, &(0..3)).length(), 3);
        // Its key, its headers, its body.
        assert_eq!(backend.size(), 1 + 7 + 3);
        // Another by now, and none.
        backend.update("k", 6, head("another's"));
        assert_eq!(backend.open("k", None).unwrap().response, head("new"));
        backend.update("none", 7, head("new"));
        assert!(backend.open("none", None).is_none());
        assert_eq!(backend.size(), 11);
    }

    /// `key`'s new entry `id`, of a body of `length` bytes, nothing there
    /// yet, still written.
    fn begin(backend: &mut MemoryBackend, id: EntryId, key: &str, length: u64) {
        backend.begin(id, response());
        backend.keep(key, id, length);
    }

    #[test]
    fn parts_are_added_until_it_takes_too_much_then_those_farthest_go() {
        // 1000 an entry.
        let mut backend = MemoryBackend::with_max_size(8000);
        begin(&mut backend, 1, "k", 5000);
        let part = |start: u64| Bytes::from(vec![(start / 100) as u8; 300]);
        for start in [0, 300, 4000] {
            backend.write("k", 1, start, &part(start));
        }
        assert_eq!(backend.size(), 901);
        // What is there stays as it was, and counts once.
        backend.write("k", 1, 100, &part(100));
        assert_eq!(backend.size(), 901);
        backend.write("k", 1, 4299, &part(4200));
        // The start is farthest.
        assert_eq!(backend.size(), 900);
        assert_eq!(backend.step("k", 1, &(0..300)), Step::Missing(0..300));
        assert_eq!(backend.step("k", 1, &(300..600)), Step::Stored(300..600));
        let pieces = backend.pieces("k", 1).unwrap();
        assert!(pieces.has_all(&(4000..4599)));
        assert_eq!(pieces.bytes(&(4299..4301)).concat(), [40, 42]);
        // Another's than the one it has, and none's.
        assert_eq!(backend.step("k", 2, &(300..600)), Step::Missing(300..600));
        backend.write("k", 2, 0, &part(0));
        backend.write("none", 1, 0, &part(0));
        assert_eq!(backend.size(), 900);
        // 1000 of its body, and its key: one byte too many.
        backend.write("k", 1, 4599, &Bytes::from(vec![0; 101]));
        assert_eq!(backend.size(), 701);
    }

    #[test]
    fn one_that_nothing_came_of_goes_once_it_isnt_used() {
        let mut backend = MemoryBackend::with_max_size(1000);
        begin(&mut backend, 1, "k", 10);
        backend.use_entry("k", 1);
        backend.use_over("k", 1);
        assert_eq!(backend.size(), 1);
        // Another's use is none of its.
        backend.use_over("k", 2);
        assert!(backend.open("k", None).is_some());
        backend.use_over("k", 1);
        assert_eq!(backend.size(), 1);
        backend.use_over("k", 1);
        assert!(backend.open("k", None).is_none());
        assert_eq!(backend.size(), 0);
        // One that has no body is all there.
        assert!(put(&mut backend, "k", 0));
        begin(&mut backend, 3, "l", 10);
        backend.write("l", 3, 5, &Bytes::from_static(b"x"));
        backend.use_over("l", 3);
        assert!(backend.open("l", None).is_some());
    }

    #[test]
    fn one_not_its_keys_yet_doesnt_count_and_goes_as_told() {
        let mut backend = MemoryBackend::with_max_size(1000);
        for id in [1, 2] {
            backend.begin(id, response());
            backend.write("k", id, 0, &Bytes::from(vec![id as u8; 9]));
        }
        assert_eq!(backend.size(), 0);
        assert!(backend.open("k", None).is_none());
        backend.abandon(1);
        backend.keep("k", 1, 9);
        assert!(backend.open("k", None).is_none());
        backend.keep("k", 2, 9);
        assert_eq!(backend.size(), 10);
        assert_eq!(backend.pieces("k", 2).unwrap().bytes(&(0..1))[0][0], 2);
    }

    #[test]
    fn a_part_that_grows_it_evicts() {
        let mut backend = MemoryBackend::with_max_size(1000);
        for key in ["a", "b", "c", "d", "e", "f", "g", "h", "i"] {
            assert!(put(&mut backend, key, 99));
        }
        begin(&mut backend, 1, "j", 5000);
        assert_eq!(backend.size(), 901);
        backend.write("j", 1, 0, &Bytes::from(vec![0; 99]));
        assert_eq!(backend.size(), 1000);
        backend.write("j", 1, 200, &Bytes::from(vec![0; 10]));
        // 1010: down to 900 at most, the two oldest going.
        assert_eq!(backend.size(), 1010 - 200);
        assert!(backend.open("b", None).is_none());
        assert!(backend.open("j", None).is_some());
    }
}
