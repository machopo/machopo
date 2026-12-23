//! The cache's entries in memory (Chromium's `disk_cache::MemBackendImpl`):
//! what a profile in memory has.
//!
//! Its size is bounded: Chromium's is 2% of the machine's memory, 50 MiB at
//! 2.5 GiB and more, which is what this one always is (reading the
//! machine's memory is a system call, and every machine machopo runs on has
//! more). One entry may take an eighth of it; a bigger one isn't kept.
//! Past the bound, the least recently used go until it is down to 90%, as
//! Chromium evicts 10% more than it has to so as not to evict at every
//! write. An entry being read is a copy of its pieces (`Bytes` share them),
//! so one going doesn't take a read's body away; Chromium skips the entries
//! in use instead.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::ops::Range;

use bytes::Bytes;

use super::entry::{Entry, EntryId, StoredResponse};
use super::length_of;
use super::range::ByteRange;

/// The cache's bound (`kMaxMemoryCacheSize`).
pub(crate) const MAX_SIZE: u64 = 50 * 1024 * 1024;

pub(crate) struct MemoryBackend {
    max_size: u64,
    size: u64,
    entries: HashMap<String, Stored>,
    /// The keys by when they were last used, oldest first.
    by_use: BTreeMap<u64, String>,
    /// What the next use is numbered: one a load, so 64 bits never run out.
    next_use: u64,
}

struct Stored {
    id: EntryId,
    response: StoredResponse,
    /// Its body, in the pieces it came in.
    body: Vec<Bytes>,
    /// How long the body is.
    length: u64,
    size: u64,
    used: u64,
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
            by_use: BTreeMap::new(),
            next_use: 0,
        }
    }

    /// The most one entry may take (`MaxFileSize`): an eighth of the bound.
    pub(crate) fn max_entry_size(&self) -> u64 {
        self.max_size / 8
    }

    /// The entry of `key`, now the most recently used, its body or the part
    /// of it `range` asks for.
    pub(crate) fn get(&mut self, key: &str, range: Option<ByteRange>) -> Option<Entry> {
        let used = self.take_use();
        let stored = self.entries.get_mut(key)?;
        self.by_use.remove(&stored.used);
        self.by_use.insert(used, key.to_owned());
        stored.used = used;
        let part = stored.response.part(range, stored.length);
        let body = match &part {
            Some(part) => pieces_of(&stored.body, part),
            None => stored.body.iter().cloned().collect(),
        };
        Some(Entry {
            id: stored.id,
            response: stored.response.clone(),
            length: stored.length,
            part,
            body: body.into(),
        })
    }

    /// Keeps `response` and its `body` as `key`'s entry, `id`, in place of
    /// the one it had, if it isn't bigger than
    /// [`max_entry_size`](Self::max_entry_size); then evicts what it has to.
    /// Whether it was kept.
    pub(crate) fn put(
        &mut self,
        key: &str,
        id: EntryId,
        response: StoredResponse,
        body: Vec<Bytes>,
    ) -> bool {
        let length = body
            .iter()
            .fold(0u64, |sum, piece| sum.saturating_add(length_of(piece)));
        // The key counts too, as Chromium's entries' do.
        let size = response
            .size()
            .saturating_add(length)
            .saturating_add(u64::try_from(key.len()).unwrap_or(u64::MAX));
        self.remove(key);
        if size > self.max_entry_size() {
            return false;
        }
        let used = self.take_use();
        self.size = self.size.saturating_add(size);
        self.by_use.insert(used, key.to_owned());
        self.entries.insert(
            key.to_owned(),
            Stored {
                id,
                response,
                body,
                length,
                size,
                used,
            },
        );
        self.evict_if_needed();
        true
    }

    /// `key`'s entry has `response`'s head (a `304`'s), its body as it was,
    /// if it is still entry `id`.
    pub(crate) fn update(&mut self, key: &str, id: EntryId, response: StoredResponse) {
        if self.entries.get(key).is_some_and(|stored| stored.id == id)
            && let Some(stored) = self.take(key)
        {
            self.put(key, id, response, stored.body);
        }
    }

    /// Drops `key`'s entry (`DoomEntry`), if it has one.
    pub(crate) fn remove(&mut self, key: &str) {
        self.take(key);
    }

    fn take(&mut self, key: &str) -> Option<Stored> {
        let stored = self.entries.remove(key)?;
        self.by_use.remove(&stored.used);
        self.size = self.size.saturating_sub(stored.size);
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
            if let Some(stored) = self.entries.remove(&key) {
                self.size = self.size.saturating_sub(stored.size);
            }
        }
    }
}

/// The bytes `part` of the body `pieces` are, shared with them.
fn pieces_of(pieces: &[Bytes], part: &Range<u64>) -> VecDeque<Bytes> {
    let mut start = 0u64;
    pieces
        .iter()
        .filter_map(|piece| {
            let end = start.saturating_add(length_of(piece));
            let of_it = part.start.clamp(start, end)..part.end.clamp(start, end);
            let within = usize::try_from(of_it.start.saturating_sub(start)).ok()?
                ..usize::try_from(of_it.end.saturating_sub(start)).ok()?;
            start = end;
            (!within.is_empty()).then(|| piece.slice(within))
        })
        .collect()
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

    /// Whether `key` is kept with a body of `length` bytes.
    fn put(backend: &mut MemoryBackend, key: &str, length: usize) -> bool {
        backend.put(key, 0, response(), vec![Bytes::from(vec![b'x'; length])])
    }

    /// How long the body of `key`'s entry is.
    fn length(backend: &mut MemoryBackend, key: &str) -> Option<u64> {
        backend.get(key, None).map(|entry| entry.body.length())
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
        assert!(backend.put("k", 7, response(), vec![Bytes::from_static(b"abc")]));
        let head = |etag: &str| StoredResponse {
            headers: vec![("etag".to_owned(), etag.to_owned())],
            ..response()
        };
        backend.update("k", 7, head("new"));
        let entry = backend.get("k", None).unwrap();
        assert_eq!((entry.id, entry.length), (7, 3));
        assert_eq!(entry.response, head("new"));
        // Its key, its headers, its body.
        assert_eq!(backend.size(), 1 + 7 + 3);
        // Another by now, and none.
        backend.update("k", 6, head("another's"));
        assert_eq!(backend.get("k", None).unwrap().response, head("new"));
        backend.update("none", 7, head("new"));
        assert!(backend.get("none", None).is_none());
        assert_eq!(backend.size(), 11);
    }

    #[test]
    fn a_part_is_cut_out_of_the_pieces() {
        let pieces: Vec<Bytes> = [&b"abc"[..], b"", b"d", b"efgh"]
            .into_iter()
            .map(Bytes::from_static)
            .collect();
        // Against the plain way, every part.
        let whole = pieces.concat();
        for start in 0..=whole.len() {
            for end in start..=whole.len() {
                let part = u64::try_from(start).unwrap()..u64::try_from(end).unwrap();
                let cut: Vec<Bytes> = pieces_of(&pieces, &part).into();
                assert_eq!(cut.concat(), whole[start..end], "{part:?}");
                assert!(cut.iter().all(|piece| !piece.is_empty()));
            }
        }
    }
}
