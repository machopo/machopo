//! The HTTP cache (Chromium's `net::HttpCache`): between a load's hop and
//! the transport, it answers from a stored response, validates one, or
//! sends the request on and stores what comes back.
//!
//! - [`headers`]: what a response's headers say to it
//!   (`HttpResponseHeaders`), freshness, age and validation;
//! - [`vary`]: which requests a stored response answers (`HttpVaryData`);
//! - [`request_headers`]: what a request's own headers say to it
//!   (`http_cache_util`);
//! - [`key`]: what a request's entry is kept under, partitioned by the
//!   top-level frame's and the frame's sites (`GenerateCacheKey`);
//! - [`range`]: the part of a resource a request asks for
//!   (`HttpByteRange`);
//! - [`entry`] and [`body`]: a stored response, and its body as it is read;
//! - [`memory`]: the entries in memory, bounded (`MemBackendImpl`): a
//!   profile in memory's;
//! - [`disk`] and [`sql_store`]: the entries in a SQLite database on a
//!   thread of its own, its index in memory (Chromium's SQL disk cache
//!   backend): a profile in a folder's.
//!
//! The rules follow Chromium's, not only RFC 9111, where the two differ: a
//! page sees what it sees in Chrome. Dates are read by the cookie date
//! parser, which agrees with Chromium's `Time::FromUTCString` on HTTP's
//! three date formats but ignores a time zone other than GMT.

pub(crate) mod body;
pub(crate) mod disk;
pub(crate) mod entry;
pub(crate) mod headers;
pub(crate) mod key;
pub(crate) mod memory;
pub(crate) mod range;
pub(crate) mod request_headers;
pub(crate) mod sql_store;
pub(crate) mod transaction;
pub(crate) mod vary;

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use base::SequenceNumber;
use bytes::Bytes;
use tokio::sync::{OnceCell, oneshot};

use crate::cookies::Time;
use body::{Reading, StoredBody};
use disk::DiskBackend;
use entry::{Entry, EntryId, StoredResponse};
use memory::MemoryBackend;
use range::ByteRange;
use sql_store::{Loaded, SqlStore, SqlStoreThread};

/// A body longer than this keeps no other load of its URL waiting: a
/// player's connection stays open while it plays, and as long as it takes.
/// The loads of one that isn't come to the server once.
const LARGE_BODY: u64 = 2 * 1024 * 1024;

/// How long a load waits for another of its key, unless told: then it goes
/// past the cache (`HttpCache::Transaction::DoAddToEntry`'s 20 seconds).
pub(crate) const LOCK_TIMEOUT: Duration = Duration::from_secs(20);

/// How long `piece` is, in bytes.
fn length_of(piece: &Bytes) -> u64 {
    u64::try_from(piece.len()).unwrap_or(u64::MAX)
}

/// The network context's HTTP cache. Clones share it: the loads are tasks
/// of the network service's one thread, which a lock lets share it (tokio's
/// tasks are `Send`; it is never held across an `await`, so never
/// contended), as the cookie jar is.
#[derive(Clone)]
pub(crate) struct HttpCache {
    state: Arc<Mutex<State>>,
    /// Set once the store's index is in: what a load waits for first.
    loaded: Arc<OnceCell<()>>,
    /// The store's index, until it is in.
    loading: Arc<tokio::sync::Mutex<Option<Loaded>>>,
    /// How long a load waits for another of its key.
    lock_timeout: Duration,
}

/// One in memory, that waits [`LOCK_TIMEOUT`].
impl Default for HttpCache {
    fn default() -> Self {
        Self {
            state: Arc::default(),
            loaded: Arc::default(),
            loading: Arc::default(),
            lock_timeout: LOCK_TIMEOUT,
        }
    }
}

#[derive(Default)]
struct State {
    backend: Backend,
    /// The keys a load holds, each with the loads waiting for it to let go:
    /// a later one waits, then looks again (Chromium's `ActiveEntry` lets
    /// one transaction write at a time).
    held: HashMap<String, Vec<oneshot::Sender<()>>>,
    /// The loads going to the network, or with their bodies still coming,
    /// by the entry each would write, and each one's key, whether or not
    /// they still hold it. What one writes is kept only while it is here: a
    /// clear takes it out, as does what makes its response an old one
    /// (Chromium dooms the active entries too).
    loads: HashMap<EntryId, String>,
    /// The next load's number, and its entry's: past those on disk.
    next_load: SequenceNumber<EntryId>,
}

enum Backend {
    Memory(MemoryBackend),
    Disk(DiskBackend),
}

impl Default for Backend {
    fn default() -> Self {
        Self::Memory(MemoryBackend::default())
    }
}

impl State {
    /// Nothing of `key` that loads before `before` write is kept.
    fn doom_loads(&mut self, key: &str, before: Option<EntryId>) {
        self.loads
            .retain(|id, of| of != key || before.is_some_and(|before| *id >= before));
    }
}

impl HttpCache {
    /// One on disk: the `Cache` database of the cache folder `dir`, bounded
    /// at `max_size` bytes; and its thread's handle, which the network
    /// context keeps.
    pub(crate) fn on_disk(dir: &Path, max_size: u64) -> std::io::Result<(Self, SqlStoreThread)> {
        let state = Arc::new(Mutex::new(State::default()));
        // Weak: the store's thread is the state's, and outlives no handle.
        let razed = Arc::downgrade(&state);
        let (store, thread, loaded) = SqlStore::open(dir, move || {
            if let Some(state) = razed.upgrade() {
                let mut state = state.lock().unwrap_or_else(PoisonError::into_inner);
                if let Backend::Disk(disk) = &mut state.backend {
                    disk.razed();
                }
                state.loads.clear();
            }
        })?;
        state.lock().unwrap_or_else(PoisonError::into_inner).backend =
            Backend::Disk(DiskBackend::new(store, max_size));
        let cache = Self {
            state,
            loaded: Arc::default(),
            loading: Arc::new(tokio::sync::Mutex::new(Some(loaded))),
            lock_timeout: LOCK_TIMEOUT,
        };
        Ok((cache, thread))
    }

    /// This cache, a load waiting `lock_timeout` for another of its key.
    pub(crate) fn with_lock_timeout(self, lock_timeout: Duration) -> Self {
        Self {
            lock_timeout,
            ..self
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits for the store's index to be in (at once in memory, or once
    /// it is): what a load does before it looks.
    pub(crate) async fn wait_for_load(&self) {
        self.loaded
            .get_or_init(|| async {
                // The first to wait loads it, the others wait for it; one
                // cancelled as it waits leaves it to the next. Without it
                // new entries would take the numbers of those on disk.
                let mut loading = self.loading.lock().await;
                if let Some(coming) = loading.as_mut() {
                    // None if the store's thread is gone: nothing in.
                    let entries = coming.await.unwrap_or_default();
                    *loading = None;
                    let last = entries.iter().map(|entry| entry.id).max();
                    let mut state = self.state();
                    // No load has begun yet: they wait for this. The store
                    // refuses numbers near the last there is.
                    state.next_load =
                        SequenceNumber::starting_at(last.map_or(0, |id| id.saturating_add(1)));
                    if let Backend::Disk(disk) = &mut state.backend {
                        disk.load(entries, Time::now());
                    }
                }
            })
            .await;
    }

    /// `key`'s for this load, until the slot lets go; or, when another load
    /// has it, what tells once that one did.
    fn begin(&self, key: &str) -> Result<Slot, oneshot::Receiver<()>> {
        let mut state = self.state();
        if let Some(waiting) = state.held.get_mut(key) {
            let (tell, told) = oneshot::channel();
            waiting.push(tell);
            return Err(told);
        }
        state.held.insert(key.to_owned(), Vec::new());
        let id = state.next_load.get_next();
        state.loads.insert(id, key.to_owned());
        Ok(Slot {
            cache: self.clone(),
            key: key.to_owned(),
            id,
            holds: true,
        })
    }

    /// `key`'s for this load once no other has it; none if one still does
    /// after the lock's timeout (`ERR_CACHE_LOCK_TIMEOUT`).
    pub(crate) async fn begin_in_turn(&self, key: &str) -> Option<Slot> {
        let begun = async {
            loop {
                match self.begin(key) {
                    Ok(slot) => break slot,
                    // Once it lets go, look again.
                    Err(told) => {
                        let _ = told.await;
                    }
                }
            }
        };
        tokio::time::timeout(self.lock_timeout, begun).await.ok()
    }

    /// `key`'s entry, now the most recently used, its body or the part of it
    /// `range` asks for.
    pub(crate) async fn get(&self, key: &str, range: Option<ByteRange>) -> Option<Entry> {
        let (id, opened, store) = match &mut self.state().backend {
            Backend::Memory(memory) => return memory.get(key, range),
            Backend::Disk(disk) => {
                let (id, opened) = disk.open(key, range, Time::now())?;
                (id, opened, disk.store())
            }
        };
        let reading = Reading::new(self.clone(), id);
        let Some(opened) = opened.await.ok().flatten() else {
            // The store has none (its row gone, or unreadable).
            if let Backend::Disk(disk) = &mut self.state().backend {
                disk.remove_unreadable(key, id);
            }
            return None;
        };
        let part = opened.part.clone().unwrap_or(0..opened.length);
        Some(Entry {
            id,
            response: opened.response,
            length: opened.length,
            part: opened.part,
            body: StoredBody::on_disk(store, reading, part, opened.first),
        })
    }

    /// A body of entry `id` isn't read any more.
    fn read_over(&self, id: EntryId) {
        if let Backend::Disk(disk) = &mut self.state().backend {
            disk.read_over(id);
        }
    }

    /// `key`'s entry has `response`'s head (a `304`'s), its body, `length`
    /// bytes, as it was; not if it is another than `id` by now, which that
    /// `304` wasn't for.
    pub(crate) fn update(&self, key: &str, id: EntryId, response: StoredResponse, length: u64) {
        match &mut self.state().backend {
            Backend::Memory(memory) => memory.update(key, id, response),
            Backend::Disk(disk) => disk.update(key, id, response, length, Time::now()),
        }
    }

    /// Drops `key`'s entry, and what is being written of it (`DoomEntry`).
    pub(crate) fn remove(&self, key: &str) {
        let mut state = self.state();
        state.doom_loads(key, None);
        match &mut state.backend {
            Backend::Memory(memory) => memory.remove(key),
            Backend::Disk(disk) => disk.remove(key),
        }
    }

    /// Drops every entry (`DoomAllEntries`), and those being written; then
    /// `done`, once they are gone from disk too.
    pub(crate) fn clear(&self, done: impl FnOnce() + Send + 'static) {
        let mut state = self.state();
        state.loads.clear();
        match &mut state.backend {
            Backend::Memory(memory) => {
                memory.clear();
                drop(state);
                done();
            }
            Backend::Disk(disk) => disk.clear(done),
        }
    }

    /// Drops every stored and in-flight entry matching `origin` and `partition`
    /// (for `Clear-Site-Data: "cache"` / `"*"`), leaving unrelated origins and
    /// partitions (including their in-flight writes) intact; invokes `done`
    /// once disk deletions have committed.
    pub(crate) fn clear_for_origin_and_partition(
        &self,
        origin: &url::Origin,
        partition: &key::CachePartition,
        done: impl FnOnce() + Send + 'static,
    ) {
        let mut state = self.state();
        let mut doomed = Vec::new();
        state.loads.retain(|id, key| {
            let matches = key::key_matches(key, origin, partition);
            if matches {
                doomed.push(*id);
            }
            !matches
        });
        match &mut state.backend {
            Backend::Memory(memory) => {
                memory.remove_matching(|k| key::key_matches(k, origin, partition));
                drop(state);
                done();
            }
            Backend::Disk(disk) => {
                disk.remove_matching(|k| key::key_matches(k, origin, partition), doomed, done);
            }
        }
    }

    /// The most a stored response may take.
    pub(crate) fn max_entry_size(&self) -> u64 {
        match &self.state().backend {
            Backend::Memory(memory) => memory.max_entry_size(),
            Backend::Disk(disk) => disk.max_entry_size(),
        }
    }

    /// Starts writing `head`, its body to come, as `key`'s entry `id`;
    /// whether it is written as it comes (on disk), not kept whole until it
    /// is all there.
    fn begin_write(&self, id: EntryId, key: &str, head: &StoredResponse) -> bool {
        match &self.state().backend {
            Backend::Memory(_) => false,
            Backend::Disk(disk) => {
                disk.begin(id, key, head);
                true
            }
        }
    }

    fn append(&self, id: EntryId, piece: Bytes) {
        if let Backend::Disk(disk) = &self.state().backend {
            disk.append(id, piece);
        }
    }

    fn abandon(&self, id: EntryId) {
        if let Backend::Disk(disk) = &self.state().backend {
            disk.abandon(id);
        }
    }

    /// Load `id`'s response is all there: kept as `key`'s (in memory,
    /// `response` and `body`; on disk, what was written of it, `size`
    /// bytes), unless it was doomed since it began. The loads before it
    /// that are still writing have an older response.
    fn finish_write(
        &self,
        id: EntryId,
        key: &str,
        response: StoredResponse,
        body: Vec<Bytes>,
        size: u64,
    ) {
        let mut state = self.state();
        if !state.loads.contains_key(&id) {
            if let Backend::Disk(disk) = &state.backend {
                disk.abandon(id);
            }
            return;
        }
        state.doom_loads(key, Some(id));
        match &mut state.backend {
            Backend::Memory(memory) => {
                memory.put(key, id, response, body);
            }
            Backend::Disk(disk) => disk.finish(id, key, size, Time::now()),
        }
    }

    /// The disk's entries, for tests.
    #[cfg(test)]
    fn with_disk<R>(&self, f: impl FnOnce(&mut DiskBackend) -> R) -> Option<R> {
        match &mut self.state().backend {
            Backend::Memory(_) => None,
            Backend::Disk(disk) => Some(f(disk)),
        }
    }
}

/// A load's hold on a key while it goes to the network: the loads after it
/// wait until it lets go, then look again.
pub(crate) struct Slot {
    cache: HttpCache,
    key: String,
    /// Its load's number, and that of the entry it would write.
    id: EntryId,
    /// Until it lets go.
    holds: bool,
}

impl Slot {
    /// Its response is a new one whose body may take long, being large, or
    /// read by who asked for a part of it: the key's last one no longer
    /// answers, and the loads after it don't wait for this one's body.
    fn let_go(&mut self) {
        if !self.holds {
            return;
        }
        let mut state = self.cache.state();
        match &mut state.backend {
            Backend::Memory(memory) => memory.remove(&self.key),
            Backend::Disk(disk) => disk.remove(&self.key),
        }
        self.holds = false;
        release(&mut state, &self.key);
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        let mut state = self.cache.state();
        state.loads.remove(&self.id);
        if self.holds {
            release(&mut state, &self.key);
        }
    }
}

/// `key` is no longer held: tells those waiting for it.
fn release(state: &mut State, key: &str) {
    for tell in state.held.remove(key).unwrap_or_default() {
        let _ = tell.send(());
    }
}

/// What keeps a response's body as it comes from the wire, and stores the
/// response once it is all there: in memory, its pieces kept until then;
/// on disk, written as they come. Dropped before that (the load failed or
/// was cancelled), nothing is stored (what was written goes). Either way,
/// its slot goes then; it lets go before, of a body past [`LARGE_BODY`].
pub(crate) struct Recorder {
    slot: Slot,
    /// Until it is kept.
    response: Option<StoredResponse>,
    /// In memory, the pieces so far.
    body: Vec<Bytes>,
    size: u64,
    max_size: u64,
    /// How much of the body came.
    received: u64,
    /// Written to disk as it comes.
    on_disk: bool,
}

impl Recorder {
    /// For `response` (its body still to come, `length` bytes if that is
    /// known), under `slot`'s key.
    pub(crate) fn new(mut slot: Slot, response: StoredResponse, length: Option<u64>) -> Self {
        if length.is_some_and(|length| length > LARGE_BODY) {
            slot.let_go();
        }
        let max_size = slot.cache.max_entry_size();
        let size = response.size();
        let on_disk = slot.cache.begin_write(slot.id, &slot.key, &response);
        Self {
            slot,
            response: Some(response),
            body: Vec::new(),
            size,
            max_size,
            received: 0,
            on_disk,
        }
    }

    /// Keeps `piece`; past the most an entry may take, it keeps nothing
    /// more, and stores nothing.
    pub(crate) fn push(&mut self, piece: &Bytes) {
        let length = length_of(piece);
        self.received = self.received.saturating_add(length);
        if self.received > LARGE_BODY {
            self.slot.let_go();
        }
        if self.size > self.max_size {
            return;
        }
        self.size = self.size.saturating_add(length);
        if self.size > self.max_size {
            self.give_up();
        } else if self.on_disk {
            self.slot.cache.append(self.slot.id, piece.clone());
        } else {
            self.body.push(piece.clone());
        }
    }

    /// The body is all there: stores the response, if it isn't too big.
    pub(crate) fn finish(mut self) {
        if let Some(response) = self.response.take()
            && self.size <= self.max_size
        {
            let body = std::mem::take(&mut self.body);
            self.slot
                .cache
                .finish_write(self.slot.id, &self.slot.key, response, body, self.size);
        }
    }

    /// What was written of it goes (on disk, at once, not once the load
    /// is over).
    fn give_up(&mut self) {
        self.body = Vec::new();
        if self.response.take().is_some() && self.on_disk {
            self.slot.cache.abandon(self.slot.id);
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.give_up();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use body::ReadFailure;
    use sql_store::IndexEntry;

    fn scratch(name: &str) -> base::ScopedTempDir {
        base::ScopedTempDir::new(&format!("http-cache-{name}")).unwrap()
    }

    fn block_on<F: std::future::Future>(future: F) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(future)
    }

    fn on_disk(dir: &Path) -> (HttpCache, SqlStoreThread) {
        let (cache, thread) = HttpCache::on_disk(dir, 1024 * 1024 * 1024).unwrap();
        block_on(cache.wait_for_load());
        (cache, thread)
    }

    fn head() -> StoredResponse {
        StoredResponse {
            status: 200,
            status_text: "OK".to_owned(),
            protocol: "http/1.1",
            headers: vec![("etag".to_owned(), "\"v1\"".to_owned())],
            request_time: Time::UNIX_EPOCH,
            response_time: Time::UNIX_EPOCH,
            vary: None,
        }
    }

    /// Writes `pieces` as `key`'s body through a recorder; `finish`: whether
    /// it is all there.
    fn record(cache: &HttpCache, key: &str, pieces: &[Bytes], finish: bool) {
        let slot = cache.begin(key).ok().unwrap();
        let mut recorder = Recorder::new(slot, head(), None);
        for piece in pieces {
            recorder.push(piece);
        }
        if finish {
            recorder.finish();
        }
    }

    #[test]
    fn a_load_cancelled_as_it_waits_leaves_the_index_to_the_next() {
        let temp = scratch("index-cancelled");
        let dir = temp.path();
        let (cache, thread) = on_disk(dir);
        record(&cache, "k", &[Bytes::from_static(b"kept")], true);
        drop((cache, thread));
        let (cache, _thread) = HttpCache::on_disk(dir, 1024 * 1024 * 1024).unwrap();
        // The store answers only once the first load is gone.
        let (tell, told) = oneshot::channel();
        let index = cache.loading.try_lock().unwrap().replace(told).unwrap();
        let mut waiting = Box::pin(cache.wait_for_load());
        let mut context = std::task::Context::from_waker(std::task::Waker::noop());
        assert!(waiting.as_mut().poll(&mut context).is_pending());
        drop(waiting);
        tell.send(block_on(index).unwrap()).ok().unwrap();
        block_on(cache.wait_for_load());
        // A new entry takes none of those on disk's numbers.
        record(&cache, "l", &[Bytes::from_static(b"new")], true);
        assert_eq!(body_of(&cache, "k").unwrap(), b"kept");
        assert_eq!(body_of(&cache, "l").unwrap(), b"new");
    }

    #[test]
    fn a_recorder_on_disk_writes_as_it_comes() {
        let temp = scratch("record");
        let dir = temp.path();
        let (cache, thread) = on_disk(dir);
        let pieces = [Bytes::from_static(b"ab"), Bytes::from_static(b"c")];
        record(&cache, "k", &pieces, true);
        assert_eq!(cache.with_disk(|disk| disk.size()), Some(head().size() + 3));
        assert_eq!(body_of(&cache, "k").unwrap(), b"abc");
        // Dropped before it is all there: none, and nothing left, not even
        // until the next start.
        record(&cache, "cut", &pieces, false);
        assert_eq!(cache.with_disk(|disk| disk.has("cut")), Some(false));
        drop((cache, thread));
        assert_eq!(sql_store::rows(dir, "resources"), 1);
        let (cache, _thread) = on_disk(dir);
        assert_eq!(body_of(&cache, "k").unwrap(), b"abc");
        assert_eq!(body_of(&cache, "cut"), None);
    }

    #[test]
    fn one_too_big_isnt_kept_on_disk() {
        let temp = scratch("too-big");
        let dir = temp.path();
        let (cache, thread) = on_disk(dir);
        // An eighth of 1 GiB is 128 MiB: in pieces of 1 MiB.
        let piece = Bytes::from(vec![0u8; 1024 * 1024]);
        let pieces = vec![piece; 129];
        record(&cache, "k", &pieces, true);
        assert_eq!(cache.with_disk(|disk| disk.has("k")), Some(false));
        drop((cache, thread));
        // What was written of it went as it was given up on.
        assert_eq!(sql_store::rows(dir, "resources"), 0);
        assert_eq!(sql_store::rows(dir, "blobs"), 0);
        let (cache, _thread) = on_disk(dir);
        assert_eq!(body_of(&cache, "k"), None);
    }

    #[test]
    fn one_being_written_as_the_cache_clears_isnt_kept() {
        let temp = scratch("cleared");
        let dir = temp.path();
        let (cache, _thread) = on_disk(dir);
        let slot = cache.begin("k").ok().unwrap();
        let mut recorder = Recorder::new(slot, head(), None);
        recorder.push(&Bytes::from_static(b"a"));
        let (done, cleared) = oneshot::channel();
        cache.clear(move || {
            let _ = done.send(());
        });
        block_on(cleared).unwrap();
        recorder.push(&Bytes::from_static(b"b"));
        recorder.finish();
        assert_eq!(cache.with_disk(|disk| disk.has("k")), Some(false));
        assert_eq!(body_of(&cache, "k"), None);
    }

    #[test]
    fn an_entry_the_store_hasnt_is_forgotten() {
        let temp = scratch("forgotten");
        let dir = temp.path();
        let (cache, _thread) = on_disk(dir);
        cache.with_disk(|disk| {
            disk.load(
                vec![IndexEntry {
                    id: 7,
                    key: "ghost".to_owned(),
                    size: 10,
                    last_used: Time::UNIX_EPOCH,
                }],
                Time::UNIX_EPOCH,
            );
        });
        assert_eq!(body_of(&cache, "ghost"), None);
        assert_eq!(cache.with_disk(|disk| disk.has("ghost")), Some(false));
        assert_eq!(cache.with_disk(|disk| disk.size()), Some(0));
        // A 304 for none updates none.
        cache.update("none", 7, head(), 0);
        assert_eq!(cache.with_disk(|disk| disk.has("none")), Some(false));
    }

    #[test]
    fn removed_and_updated_on_disk_too() {
        let temp = scratch("removed");
        let dir = temp.path();
        let (cache, thread) = on_disk(dir);
        record(&cache, "gone", &[Bytes::from_static(b"a")], true);
        record(&cache, "big", &[Bytes::from_static(b"a")], true);
        cache.remove("gone");
        // A 304 whose headers make it more than an entry may take.
        let huge = StoredResponse {
            headers: vec![("x".to_owned(), "x".repeat(129 * 1024 * 1024))],
            ..head()
        };
        let big = block_on(cache.get("big", None)).unwrap();
        cache.update("big", big.id, huge, big.length);
        assert_eq!(cache.with_disk(|disk| disk.size()), Some(0));
        drop((cache, thread));
        let (cache, _thread) = on_disk(dir);
        assert_eq!(body_of(&cache, "gone"), None);
        assert_eq!(body_of(&cache, "big"), None);
    }

    /// `check` with a cache in memory, then with one on disk.
    fn on_both(name: &str, check: impl Fn(&HttpCache)) {
        check(&HttpCache::default());
        let temp = scratch(name);
        let (cache, _thread) = on_disk(temp.path());
        check(&cache);
    }

    /// All of `body`, which is no longer than it says: one that never ended
    /// would take all the memory there is.
    fn read(body: &mut StoredBody) -> Result<Vec<u8>, ReadFailure> {
        block_on(async {
            let mut all = Vec::new();
            while let Some(piece) = body.next().await? {
                assert!(!piece.is_empty());
                all.extend_from_slice(&piece);
                assert!(all.len() as u64 <= body.length());
            }
            Ok(all)
        })
    }

    fn body_of(cache: &HttpCache, key: &str) -> Option<Vec<u8>> {
        block_on(cache.get(key, None)).map(|mut entry| read(&mut entry.body).unwrap())
    }

    /// Whether another load may have `key` now.
    fn is_free(cache: &HttpCache, key: &str) -> bool {
        cache.begin(key).is_ok()
    }

    /// A recorder of a new load of `key`, its body `length` bytes long if
    /// that is known.
    fn recorder(cache: &HttpCache, key: &str, length: Option<u64>) -> Recorder {
        Recorder::new(cache.begin(key).ok().unwrap(), head(), length)
    }

    #[test]
    fn a_large_body_keeps_no_load_waiting_and_a_small_one_does() {
        on_both("large", |cache| {
            record(cache, "k", &[Bytes::from_static(b"old")], true);
            let mut small = recorder(cache, "k", Some(LARGE_BODY));
            assert!(!is_free(cache, "k"));
            // The last one answers until this one is all there.
            assert_eq!(body_of(cache, "k").unwrap(), b"old");
            small.push(&Bytes::from_static(b"new"));
            assert!(!is_free(cache, "k"));
            small.finish();
            assert!(is_free(cache, "k"));
            assert_eq!(body_of(cache, "k").unwrap(), b"new");
            let mut large = recorder(cache, "k", Some(LARGE_BODY + 1));
            assert!(is_free(cache, "k"));
            // It is a new response: the last one is an old one.
            assert_eq!(body_of(cache, "k"), None);
            large.push(&Bytes::from_static(b"large"));
            large.finish();
            assert_eq!(body_of(cache, "k").unwrap(), b"large");
        });
    }

    #[test]
    fn a_body_of_no_known_length_lets_go_once_it_is_large() {
        on_both("unknown-length", |cache| {
            let mut unknown = recorder(cache, "k", None);
            let half = Bytes::from(vec![1; usize::try_from(LARGE_BODY / 2).unwrap()]);
            unknown.push(&half);
            unknown.push(&half);
            assert!(!is_free(cache, "k"));
            unknown.push(&Bytes::from_static(b"1"));
            assert!(is_free(cache, "k"));
            unknown.finish();
            assert_eq!(body_of(cache, "k").unwrap().len(), 2 * half.len() + 1);
        });
    }

    #[test]
    fn a_body_too_big_to_keep_lets_go_too() {
        let cache = HttpCache::default();
        let mut huge = recorder(&cache, "k", None);
        let piece = Bytes::from(vec![0; 1024 * 1024]);
        for _ in 0..=memory::MAX_SIZE / 8 / (1024 * 1024) {
            huge.push(&piece);
        }
        assert!(is_free(&cache, "k"));
        huge.finish();
        assert_eq!(body_of(&cache, "k"), None);
    }

    #[test]
    fn of_two_written_at_once_the_later_loads_is_kept() {
        on_both("two-at-once", |cache| {
            for later_first in [false, true] {
                let mut earlier = recorder(cache, "k", Some(LARGE_BODY + 1));
                let mut later = recorder(cache, "k", Some(LARGE_BODY + 1));
                for piece in [b"1", b"2"] {
                    earlier.push(&Bytes::from_static(piece));
                    later.push(&Bytes::from_static(b"L"));
                }
                if later_first {
                    later.finish();
                    earlier.finish();
                } else {
                    earlier.finish();
                    assert_eq!(body_of(cache, "k").unwrap(), b"12");
                    later.finish();
                }
                assert_eq!(body_of(cache, "k").unwrap(), b"LL", "{later_first}");
            }
            // One that fails leaves the other's.
            let mut kept = recorder(cache, "k", Some(LARGE_BODY + 1));
            let mut failed = recorder(cache, "k", Some(LARGE_BODY + 1));
            kept.push(&Bytes::from_static(b"kept"));
            failed.push(&Bytes::from_static(b"failed"));
            drop(failed);
            kept.finish();
            assert_eq!(body_of(cache, "k").unwrap(), b"kept");
        });
    }

    #[test]
    fn one_that_let_go_leaves_the_key_to_the_next() {
        on_both("let-go", |cache| {
            let mut large = recorder(cache, "k", Some(LARGE_BODY + 1));
            let next = recorder(cache, "k", None);
            // More of it than a small one has: it let go already, and the key
            // is the next one's.
            large.push(&Bytes::from(bytes(3 * 1024 * 1024)));
            assert!(!is_free(cache, "k"));
            next.finish();
            large.push(&Bytes::from_static(b"more"));
            assert_eq!(body_of(cache, "k").unwrap(), b"");
            let _next = recorder(cache, "k", None);
            drop(large);
            assert!(!is_free(cache, "k"));
        });
    }

    #[test]
    fn a_dropped_entry_takes_what_is_being_written_of_it() {
        on_both("doomed", |cache| {
            let mut of_it = recorder(cache, "k", Some(LARGE_BODY + 1));
            let mut of_another = recorder(cache, "other", Some(LARGE_BODY + 1));
            // A `POST` that worked, say.
            cache.remove("k");
            for recorder in [&mut of_it, &mut of_another] {
                recorder.push(&Bytes::from_static(b"x"));
            }
            of_it.finish();
            of_another.finish();
            assert_eq!(body_of(cache, "k"), None);
            assert_eq!(body_of(cache, "other").unwrap(), b"x");
        });
    }

    #[test]
    fn a_load_waits_its_turn_and_no_longer_than_the_timeout() {
        let cache = HttpCache::default().with_lock_timeout(Duration::from_millis(50));
        let slot = cache.begin("k").ok().unwrap();
        // It never lets go: the wait ends.
        assert!(
            tokio::runtime::Builder::new_current_thread()
                .enable_time()
                .build()
                .unwrap()
                .block_on(cache.begin_in_turn("k"))
                .is_none()
        );
        drop(slot);
        assert!(is_free(&cache, "k"));
    }

    /// `count` bytes, no two pieces of them alike.
    fn bytes(count: usize) -> Vec<u8> {
        (0..count).map(|n| (n % 251) as u8).collect()
    }

    /// Bytes enough for `rows` rows on disk.
    fn rows_of_bytes(rows: usize) -> Vec<u8> {
        bytes(rows * sql_store::WRITE_BUFFER)
    }

    /// Keeps `body` as `key`'s, in pieces of 64 KiB.
    fn keep(cache: &HttpCache, key: &str, body: &[u8]) {
        let pieces: Vec<Bytes> = body.chunks(64 * 1024).map(Bytes::copy_from_slice).collect();
        record(cache, key, &pieces, true);
    }

    #[test]
    fn a_body_or_a_part_of_it_is_read_a_piece_at_a_time() {
        on_both("piecewise", |cache| {
            let whole = rows_of_bytes(3);
            keep(cache, "k", &whole);
            let ranges = [
                (None, 0..whole.len()),
                (Some(ByteRange::From(10, None)), 10..whole.len()),
                (
                    Some(ByteRange::From(700_000, Some(1_200_000))),
                    700_000..1_200_001,
                ),
                (Some(ByteRange::Last(5)), whole.len() - 5..whole.len()),
            ];
            for (range, wanted) in ranges {
                let mut entry = block_on(cache.get("k", range)).unwrap();
                assert_eq!(entry.length, whole.len() as u64);
                assert_eq!(
                    entry.part,
                    range.map(|_| wanted.start as u64..wanted.end as u64)
                );
                assert_eq!(entry.body.length(), wanted.len() as u64);
                assert!(read(&mut entry.body).unwrap() == whole[wanted]);
            }
        });
    }

    #[test]
    fn a_small_body_is_read_in_one_trip() {
        let temp = scratch("one-trip");
        let (cache, _thread) = on_disk(temp.path());
        keep(&cache, "small", b"small");
        keep(&cache, "long", &rows_of_bytes(2));
        let small = block_on(cache.get("small", None)).unwrap();
        assert!(!small.body.is_reading());
        // The entry is held for a long one until its last piece is here.
        let mut long = block_on(cache.get("long", None)).unwrap().body;
        assert!(long.is_reading());
        block_on(long.next()).unwrap().unwrap();
        assert!(long.is_reading());
        block_on(long.next()).unwrap().unwrap();
        assert!(!long.is_reading());
        assert_eq!(block_on(long.next()), Ok(None));
    }

    #[test]
    fn one_replaced_or_cleared_as_it_is_read_is_read_to_its_end() {
        let temp = scratch("replaced");
        let dir = temp.path();
        let (cache, thread) = on_disk(dir);
        let old = rows_of_bytes(3);
        let clear = || {
            let (done, cleared) = oneshot::channel();
            cache.clear(move || {
                let _ = done.send(());
            });
            block_on(cleared).unwrap();
        };
        let removals: [(&str, &dyn Fn()); 3] = [
            ("replaced", &|| keep(&cache, "k", b"new")),
            ("removed", &|| cache.remove("k")),
            ("cleared", &clear),
        ];
        for (how, remove) in removals {
            keep(&cache, "k", &old);
            let mut reading = block_on(cache.get("k", None)).unwrap().body;
            let first = block_on(reading.next()).unwrap().unwrap();
            remove();
            let now = body_of(&cache, "k");
            assert_eq!(now, (how == "replaced").then(|| b"new".to_vec()), "{how}");
            let mut all = first.to_vec();
            all.extend(read(&mut reading).unwrap());
            assert!(all == old, "{how}");
        }
        // Read, none of them stays.
        drop((cache, thread));
        assert_eq!(sql_store::rows(dir, "resources"), 0);
        assert_eq!(sql_store::rows(dir, "blobs"), 0);
    }

    #[test]
    fn one_given_up_on_lets_its_entry_go() {
        let temp = scratch("given-up");
        let dir = temp.path();
        let (cache, thread) = on_disk(dir);
        keep(&cache, "k", &rows_of_bytes(3));
        let mut reading = block_on(cache.get("k", None)).unwrap().body;
        block_on(reading.next()).unwrap().unwrap();
        cache.remove("k");
        drop(reading);
        // Also as it is opened, whether the store has answered or not.
        keep(&cache, "l", &rows_of_bytes(3));
        let mut opening = Box::pin(cache.get("l", None));
        let _ = opening
            .as_mut()
            .poll(&mut std::task::Context::from_waker(std::task::Waker::noop()));
        cache.remove("l");
        assert_ne!(cache.with_disk(|disk| disk.size()), Some(0));
        drop(opening);
        assert_eq!(cache.with_disk(|disk| disk.size()), Some(0));
        drop((cache, thread));
        assert_eq!(sql_store::rows(dir, "resources"), 0);
    }

    #[test]
    fn a_body_whose_rows_went_fails() {
        let temp = scratch("rows-went");
        // A quarter of it is what the doomed may take.
        let (cache, _thread) = HttpCache::on_disk(temp.path(), 8 * 1024 * 1024).unwrap();
        block_on(cache.wait_for_load());
        for taken in 0..3 {
            keep(&cache, "k", &rows_of_bytes(5));
            let mut reading = block_on(cache.get("k", None)).unwrap().body;
            for _ in 0..taken {
                assert!(block_on(reading.next()).unwrap().is_some());
            }
            cache.remove("k");
            // One piece was read ahead, and no more: each before `remove`
            // is read, the store doing one thing after another.
            assert!(block_on(reading.next()).unwrap().is_some());
            assert_eq!(block_on(reading.next()), Err(ReadFailure));
            assert_eq!(block_on(reading.next()), Ok(None));
            drop(reading);
            assert_eq!(cache.with_disk(|disk| disk.size()), Some(0));
        }
    }

    #[test]
    fn a_load_whose_stored_body_went_fails_and_isnt_cut_short() {
        let temp = scratch("load-rows-went");
        let (cache, _thread) = HttpCache::on_disk(temp.path(), 8 * 1024 * 1024).unwrap();
        block_on(cache.wait_for_load());
        keep(&cache, "k", &rows_of_bytes(5));
        let entry = block_on(cache.get("k", None)).unwrap();
        cache.remove("k");
        let url = url::Url::parse("http://a.test/").unwrap();
        let mut body = crate::http::HttpBody::stored(url, entry.body, None);
        assert!(block_on(body.next()).unwrap().is_some());
        let error = block_on(body.next()).expect_err("not all of it came");
        assert_eq!(error.code, protocol::network::NetErrorCode::Failed);
    }

    #[test]
    fn a_304_for_another_entry_changes_nothing() {
        on_both("another", |cache| {
            keep(cache, "k", b"old");
            let old = block_on(cache.get("k", None)).unwrap();
            keep(cache, "k", b"new one");
            let head_of_old = StoredResponse {
                status_text: "Old".to_owned(),
                ..head()
            };
            cache.update("k", old.id, head_of_old, old.length);
            let now = block_on(cache.get("k", None)).unwrap();
            assert_eq!(now.response, head());
            // The one it is for, by contrast.
            let new_head = StoredResponse {
                status_text: "New".to_owned(),
                ..head()
            };
            cache.update("k", now.id, new_head.clone(), now.length);
            assert_eq!(block_on(cache.get("k", None)).unwrap().response, new_head);
            assert_eq!(body_of(cache, "k").unwrap(), b"new one");
        });
    }

    #[test]
    fn the_entries_of_a_new_start_have_numbers_of_their_own() {
        let temp = scratch("numbers");
        let dir = temp.path();
        let (cache, thread) = on_disk(dir);
        keep(&cache, "a", b"a");
        keep(&cache, "b", b"b");
        drop((cache, thread));
        let (cache, _thread) = on_disk(dir);
        keep(&cache, "c", b"c");
        for (key, text) in [("a", b"a"), ("b", b"b"), ("c", b"c")] {
            assert_eq!(body_of(&cache, key).unwrap(), text);
        }
    }

    /// Numbers that look random, the same for the same seed.
    struct Random(u64);

    impl Random {
        fn below(&mut self, bound: usize) -> usize {
            self.0 = self
                .0
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (self.0 >> 33) as usize % bound
        }
    }

    /// A write that isn't over: its recorder, its key, all of its body, how
    /// much of that is written, and whether it will be kept.
    struct Write {
        recorder: Recorder,
        key: &'static str,
        whole: Vec<u8>,
        written: usize,
        kept: bool,
    }

    /// Writes, reads, removals and clears, one step of each after another in
    /// any order, on `cache`: what is read is always all of one version, the
    /// last one when it was opened.
    fn any_order(cache: &HttpCache, random: &mut Random, version: &mut usize) {
        let mut stored: HashMap<&str, Vec<u8>> = HashMap::new();
        let mut writes: Vec<Write> = Vec::new();
        let mut reads: Vec<(StoredBody, Vec<u8>, Vec<u8>)> = Vec::new();
        for _ in 0..300 {
            let key = ["a", "b"][random.below(2)];
            match random.below(20) {
                0..3 => {
                    let Ok(slot) = cache.begin(key) else {
                        continue;
                    };
                    // No two versions alike, at any place.
                    *version += 1;
                    let length = [0, 10, 70_000, 600_000, 1_300_000][random.below(5)];
                    let whole = bytes(length + *version).split_off(*version);
                    // One said to be large holds its key no longer.
                    let large = random.below(2) == 0;
                    if large {
                        stored.remove(key);
                    }
                    let length = large.then_some(LARGE_BODY + 1);
                    writes.push(Write {
                        recorder: Recorder::new(slot, head(), length),
                        key,
                        whole,
                        written: 0,
                        kept: true,
                    });
                }
                3..9 if !writes.is_empty() => {
                    let at = random.below(writes.len());
                    let write = &mut writes[at];
                    let rest = &write.whole[write.written..];
                    if !rest.is_empty() && random.below(8) > 0 {
                        let piece = &rest[..rest.len().min(400_000)];
                        write.recorder.push(&Bytes::copy_from_slice(piece));
                        write.written += piece.len();
                        continue;
                    }
                    let write = writes.remove(at);
                    if write.written < write.whole.len() {
                        // Cut short.
                        continue;
                    }
                    write.recorder.finish();
                    if write.kept {
                        stored.insert(write.key, write.whole);
                        // Those begun before it have an older response.
                        for earlier in writes[..at].iter_mut().filter(|w| w.key == write.key) {
                            earlier.kept = false;
                        }
                    }
                }
                9..12 if reads.len() < 6 => {
                    let range = [None, Some(ByteRange::From(65_000, None))][random.below(2)];
                    let entry = block_on(cache.get(key, range));
                    assert_eq!(entry.is_some(), stored.contains_key(key));
                    let Some(entry) = entry else { continue };
                    let whole = &stored[key];
                    assert_eq!(entry.length, whole.len() as u64);
                    let start = entry.part.map_or(0, |part| part.start as usize);
                    reads.push((entry.body, Vec::new(), whole[start..].to_vec()));
                }
                12..18 if !reads.is_empty() => {
                    let at = random.below(reads.len());
                    let (body, read, wanted) = &mut reads[at];
                    if let Some(piece) = block_on(body.next()).unwrap() {
                        read.extend_from_slice(&piece);
                        assert!(wanted.starts_with(read));
                    } else {
                        assert_eq!(read.len(), wanted.len());
                        reads.remove(at);
                    }
                }
                18 => {
                    if random.below(2) == 0 && !reads.is_empty() {
                        // Given up on.
                        reads.remove(random.below(reads.len()));
                        continue;
                    }
                    cache.remove(key);
                    stored.remove(key);
                    for write in writes.iter_mut().filter(|write| write.key == key) {
                        write.kept = false;
                    }
                }
                19 if random.below(3) == 0 => {
                    cache.clear(|| {});
                    stored.clear();
                    for write in &mut writes {
                        write.kept = false;
                    }
                }
                _ => {}
            }
        }
        drop((writes, reads));
        for key in ["a", "b"] {
            assert_eq!(body_of(cache, key).as_ref(), stored.get(key));
        }
        // Nothing of what went counts, once no one reads it.
        let sizes = stored
            .values()
            .map(|whole| head().size() + whole.len() as u64);
        if let Some(size) = cache.with_disk(|disk| disk.size()) {
            assert_eq!(size, sizes.sum::<u64>());
        }
    }

    #[test]
    fn in_any_order_what_is_read_is_one_version() {
        for seed in 0..12 {
            on_both(&format!("any-order-{seed}"), |cache| {
                any_order(cache, &mut Random(seed), &mut 0);
            });
        }
    }

    #[test]
    fn a_new_start_finds_what_was_stored_and_no_more() {
        let temp = scratch("any-order-restart");
        let dir = temp.path();
        let (mut random, mut version) = (Random(100), 0);
        for _ in 0..4 {
            let (cache, thread) = on_disk(dir);
            cache.clear(|| {});
            any_order(&cache, &mut random, &mut version);
            let before = ["a", "b"].map(|key| body_of(&cache, key));
            // One replaced as it is read, never read to its end.
            keep(&cache, "c", &rows_of_bytes(3));
            let reading = block_on(cache.get("c", None)).unwrap();
            cache.remove("c");
            drop((cache, thread));
            drop(reading);
            let (cache, thread) = on_disk(dir);
            assert_eq!(["a", "b"].map(|key| body_of(&cache, key)), before);
            assert_eq!(body_of(&cache, "c"), None);
            drop((cache, thread));
            let kept = before.iter().flatten().count();
            assert_eq!(sql_store::rows(dir, "resources"), kept as i64);
        }
    }

    #[test]
    fn a_cache_in_memory_keeps_the_response_whole() {
        let cache = HttpCache::default();
        assert_eq!(cache.with_disk(|_| ()), None);
        record(&cache, "k", &[Bytes::from_static(b"ab")], true);
        assert_eq!(body_of(&cache, "k").unwrap(), b"ab");
    }

    #[test]
    fn selective_clear_dooms_matching_recorder_without_affecting_unrelated_origins() {
        let key_a = "1/0/_dk_https://a.example https://a.example https://a.example/x";
        let key_b = "1/0/_dk_https://a.example https://a.example https://b.example/x";
        let origin_a = url::Url::parse("https://a.example/").unwrap().origin();
        let partition = key::CachePartition {
            top_site: "https://a.example".to_owned(),
            frame_site: "https://a.example".to_owned(),
            cross_site_ancestor: false,
        };

        for on_disk_mode in [false, true] {
            // Outlives the store's thread, which writes in it.
            let temp = on_disk_mode.then(|| scratch("selective-recorder"));
            let (cache, _thread) = if let Some(temp) = &temp {
                let (c, t) = on_disk(temp.path());
                (c, Some(t))
            } else {
                (HttpCache::default(), None)
            };

            let slot_a = cache.begin(key_a).ok().unwrap();
            let slot_b = cache.begin(key_b).ok().unwrap();
            let mut rec_a = Recorder::new(slot_a, head(), None);
            let mut rec_b = Recorder::new(slot_b, head(), None);
            rec_a.push(&Bytes::from_static(b"a1"));
            rec_b.push(&Bytes::from_static(b"b1"));

            let (done, cleared) = oneshot::channel();
            cache.clear_for_origin_and_partition(&origin_a, &partition, move || {
                let _ = done.send(());
            });
            block_on(cleared).unwrap();

            rec_a.push(&Bytes::from_static(b"a2"));
            rec_b.push(&Bytes::from_static(b"b2"));
            rec_a.finish();
            rec_b.finish();

            assert_eq!(body_of(&cache, key_a), None, "on_disk={on_disk_mode}");
            assert_eq!(
                body_of(&cache, key_b).unwrap(),
                b"b1b2",
                "on_disk={on_disk_mode}"
            );
        }
    }
}
