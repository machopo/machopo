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
//! - [`pieces`]: which bytes of a body there are;
//! - [`entry`] and [`body`]: a stored response, and its body as it is read;
//! - [`partial`]: a body some of which is stored and the rest asked for as
//!   it is read (`PartialData`);
//! - [`recorder`]: what keeps a response as it comes (`HttpCache::Writers`);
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
pub(crate) mod partial;
pub(crate) mod pieces;
pub(crate) mod range;
pub(crate) mod recorder;
pub(crate) mod request_headers;
pub(crate) mod sql_store;
pub(crate) mod transaction;
pub(crate) mod vary;

use std::collections::HashMap;
use std::ops::Range;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use base::SequenceNumber;
use bytes::Bytes;
use tokio::sync::{OnceCell, oneshot};

use crate::cookies::Time;
use body::{StoredBody, Use, Using};
use disk::DiskBackend;
use entry::{Entry, EntryId, StoredResponse};
use memory::MemoryBackend;
use pieces::Step;
use range::ByteRange;
pub(crate) use recorder::Recorder;
use sql_store::{Loaded, SqlStore, SqlStoreThread};

/// A body longer than this keeps no other load of its URL waiting: a
/// player's connection stays open while it plays, and as long as it takes.
/// The loads of one that isn't come to the server once.
const LARGE_BODY: u64 = 2 * 1024 * 1024;

/// The most of a body held before it is written to its entry (Chromium's
/// `SqlDiskCacheMaxWriteBufferSizePerEntry`): what a load that stops
/// loses, and so the least of a body that is kept without the rest.
const WRITE_BUFFER: u64 = 512 * 1024;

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
    /// The keys a load holds: a later one waits, then looks again
    /// (Chromium's `ActiveEntry` lets one transaction write at a time).
    held: HashMap<String, Held>,
    /// The loads going to the network, or with their bodies still coming,
    /// by the entry each would make, and each one's key, whether or not they
    /// still hold it; until that entry is the key's. It is only if the load
    /// is still here: a clear takes it out, as does what makes its response
    /// an old one (Chromium dooms the active entries too).
    loads: HashMap<EntryId, String>,
    /// The next load's number, and its entry's: past those on disk.
    next_load: SequenceNumber<EntryId>,
}

/// A key a load holds.
#[derive(Default)]
struct Held {
    /// The loads waiting for that one to let go.
    waiting: Vec<oneshot::Sender<()>>,
    /// What to wake once there is one, if the load that holds it asked
    /// ([`Slot::poll_awaited`]).
    holder: Option<Waker>,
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

    fn abandon(&mut self, id: EntryId) {
        match &mut self.backend {
            Backend::Memory(memory) => memory.abandon(id),
            Backend::Disk(disk) => disk.abandon(id),
        }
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
        if let Some(held) = state.held.get_mut(key) {
            let (tell, told) = oneshot::channel();
            held.waiting.push(tell);
            if let Some(holder) = held.holder.take() {
                holder.wake();
            }
            return Err(told);
        }
        state.held.insert(key.to_owned(), Held::default());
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

    /// `key`'s entry, now the most recently used, and what there is of its
    /// body, or of the part of it `range` asks for.
    pub(crate) async fn get(&self, key: &str, range: Option<ByteRange>) -> Option<Entry> {
        let using = |id| Using::counted(self.clone(), key.into(), id, Use::Read);
        let (id, opening) = match &mut self.state().backend {
            Backend::Memory(memory) => {
                let opened = memory.open(key, range)?;
                (opened.id, Err(opened))
            }
            Backend::Disk(disk) => {
                let (id, opening) = disk.open(key, range, Time::now())?;
                (id, Ok(opening))
            }
        };
        let using = using(id);
        let (response, length, part, first) = match opening {
            Err(opened) => (opened.response, opened.length, opened.part, Bytes::new()),
            Ok(opening) => {
                let opened = opening.await.ok().flatten();
                if let Backend::Disk(disk) = &mut self.state().backend {
                    match &opened {
                        Some(opened) => disk.opened(id, opened),
                        // The store has none: its row gone, or unreadable.
                        None => disk.remove_entry(key, id),
                    }
                }
                let opened = opened?;
                (opened.response, opened.length, opened.part, opened.first)
            }
        };
        let wanted = part.clone().unwrap_or(0..length);
        let body = match self.step(&using, &wanted) {
            Step::Stored(run) => self.body(&using, run, first),
            Step::Missing(_) => StoredBody::from([]),
        };
        let is_whole = match &self.state().backend {
            Backend::Memory(memory) => memory
                .pieces(key, id)
                .is_some_and(|pieces| pieces.has_all(&(0..length))),
            Backend::Disk(disk) => disk.has_all(id, &(0..length)),
        };
        Some(Entry {
            using,
            response,
            length,
            is_whole,
            part,
            body,
        })
    }

    /// What comes next of the bytes `wanted` of `entry`'s body.
    pub(crate) fn step(&self, entry: &Using, wanted: &Range<u64>) -> Step {
        match &self.state().backend {
            Backend::Memory(memory) => memory.step(entry.key(), entry.id(), wanted),
            Backend::Disk(disk) => disk.step(entry.id(), wanted),
        }
    }

    /// The bytes `run` of `entry`'s body, all of them there; `first`, the
    /// first of them, if they are here already.
    pub(crate) fn body(&self, entry: &Using, run: Range<u64>, first: Bytes) -> StoredBody {
        let store = match &self.state().backend {
            Backend::Memory(memory) => return memory.body(entry.key(), entry.id(), &run),
            Backend::Disk(disk) => disk.store(),
        };
        StoredBody::on_disk(store, entry.also(Use::Read), run, first)
    }

    /// Whether `entry` is still its key's.
    pub(crate) fn is_keys(&self, entry: &Using) -> bool {
        match &self.state().backend {
            Backend::Memory(memory) => memory.pieces(entry.key(), entry.id()).is_some(),
            Backend::Disk(disk) => disk.is_keys(entry.key(), entry.id()),
        }
    }

    fn use_entry(&self, key: &str, id: EntryId, what: Use) {
        match &mut self.state().backend {
            Backend::Memory(memory) => memory.use_entry(key, id),
            Backend::Disk(disk) => disk.use_entry(id, what),
        }
    }

    fn use_over(&self, key: &str, id: EntryId, what: Use) {
        match &mut self.state().backend {
            Backend::Memory(memory) => memory.use_over(key, id),
            Backend::Disk(disk) => disk.use_over(key, id, what),
        }
    }

    fn unreadable(&self, key: &str, id: EntryId, at: u64) {
        if let Backend::Disk(disk) = &mut self.state().backend {
            disk.unreadable(key, id, at);
        }
    }

    /// `entry` has `response`'s head (a `304`'s), its body as it was; not if
    /// its key has another by now, which that `304` wasn't for.
    pub(crate) fn update(&self, entry: &Using, response: StoredResponse) {
        let (key, id) = (entry.key(), entry.id());
        match &mut self.state().backend {
            Backend::Memory(memory) => memory.update(key, id, response),
            Backend::Disk(disk) => disk.update(key, id, response, Time::now()),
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

    /// A new entry of `slot`'s key, `head`, its body, `length` bytes if that
    /// is known, to come: the key's only once it is [kept](Self::keep).
    fn begin_entry(&self, slot: &Slot, head: &StoredResponse, length: Option<u64>) -> Using {
        match &mut self.state().backend {
            Backend::Memory(memory) => memory.begin(slot.id, head.clone()),
            Backend::Disk(disk) => disk.begin(slot.id, &slot.key, head, length),
        }
        Using::counted(self.clone(), slot.key.as_str().into(), slot.id, Use::Write)
    }

    /// `bytes` are `entry`'s body from `start` on. What of them is there
    /// already stays, and nothing is written of an entry that is no longer
    /// its key's.
    fn write(&self, entry: &Using, start: u64, bytes: &Bytes) {
        let (key, id) = (entry.key(), entry.id());
        match &mut self.state().backend {
            Backend::Memory(memory) => memory.write(key, id, start, bytes),
            Backend::Disk(disk) => disk.write(key, id, start, bytes, Time::now()),
        }
    }

    /// `entry`, a new one, is its key's, all of its body `length` bytes long;
    /// unless its load was doomed since it began. The loads before it that
    /// are still writing theirs have an older response.
    fn keep(&self, entry: &Using, length: u64) {
        let (key, id) = (entry.key(), entry.id());
        let mut state = self.state();
        if state.loads.remove(&id).is_none() {
            state.abandon(id);
            return;
        }
        state.doom_loads(key, Some(id));
        match &mut state.backend {
            Backend::Memory(memory) => memory.keep(key, id, length),
            Backend::Disk(disk) => disk.keep(key, id, length, Time::now()),
        }
    }

    /// `entry` goes, if it is still its key's: the resource has another
    /// version now.
    pub(crate) fn drop_entry(&self, entry: &Using) {
        let (key, id) = (entry.key(), entry.id());
        match &mut self.state().backend {
            Backend::Memory(memory) if memory.pieces(key, id).is_some() => memory.remove(key),
            Backend::Memory(_) => {}
            Backend::Disk(disk) => disk.remove_entry(key, id),
        }
    }

    /// `entry`, a new one, won't be its key's: what was written of it goes.
    fn abandon(&self, entry: &Using) {
        self.state().abandon(entry.id());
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
    /// The key's entry goes: this load's response is a newer one.
    fn drop_stored(&self) {
        match &mut self.cache.state().backend {
            Backend::Memory(memory) => memory.remove(&self.key),
            Backend::Disk(disk) => disk.remove(&self.key),
        }
    }

    /// Ready while another load waits for this one to let go of its key;
    /// never once it did.
    fn poll_awaited(&self, cx: &mut Context<'_>) -> Poll<()> {
        if !self.holds {
            return Poll::Pending;
        }
        let mut state = self.cache.state();
        let Some(held) = state.held.get_mut(&self.key) else {
            return Poll::Pending;
        };
        // Those given up on wait for nothing.
        held.waiting.retain(|tell| !tell.is_closed());
        if held.waiting.is_empty() {
            held.holder = Some(cx.waker().clone());
            return Poll::Pending;
        }
        Poll::Ready(())
    }

    /// The loads after this one don't wait for its body, which may take long:
    /// it is large, or read by who asked for a part of it.
    fn release(&mut self) {
        if self.holds {
            self.holds = false;
            release(&mut self.cache.state(), &self.key);
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        self.cache.state().loads.remove(&self.id);
        self.release();
    }
}

/// `key` is no longer held: tells those waiting for it.
fn release(state: &mut State, key: &str) {
    for tell in state.held.remove(key).unwrap_or_default().waiting {
        let _ = tell.send(());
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

    /// One that can't be gone on with: kept whole or not at all.
    fn head() -> StoredResponse {
        StoredResponse {
            status: 200,
            status_text: "OK".to_owned(),
            protocol: "http/1.1",
            headers: vec![("etag".to_owned(), "W/\"v1\"".to_owned())],
            request_time: Time::UNIX_EPOCH,
            response_time: Time::UNIX_EPOCH,
            vary: None,
        }
    }

    /// One that can.
    fn resumable() -> StoredResponse {
        StoredResponse {
            headers: vec![("etag".to_owned(), "\"v1\"".to_owned())],
            ..head()
        }
    }

    /// Writes `pieces` as `key`'s body through a recorder; `finish`: whether
    /// it is all there.
    fn record(cache: &HttpCache, key: &str, pieces: &[Bytes], finish: bool) {
        let slot = cache.begin(key).ok().unwrap();
        let mut recorder = Recorder::new(slot, &head(), None, false);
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
        let mut recorder = Recorder::new(slot, &head(), None, false);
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
        cache.update(&big.using, huge);
        drop(big);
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
        Recorder::new(cache.begin(key).ok().unwrap(), &head(), length, false)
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
    fn a_load_is_awaited_while_another_waits_for_its_key() {
        struct Tell(std::sync::mpsc::Sender<()>);
        impl std::task::Wake for Tell {
            fn wake(self: Arc<Self>) {
                self.0.send(()).unwrap();
            }
        }
        let cache = HttpCache::default();
        let (tell, woken) = std::sync::mpsc::channel();
        let waker = Waker::from(Arc::new(Tell(tell)));
        let is_awaited = |load: &Recorder| {
            load.poll_awaited(&mut Context::from_waker(&waker))
                .is_ready()
        };
        // Since it was last asked.
        let wakes = || woken.try_iter().count();
        let mut load = recorder(&cache, "k", None);
        assert!(!is_awaited(&load));
        let _other_key = recorder(&cache, "other", None);
        assert_eq!(wakes(), 0);
        let waiting = cache.begin("k").err().unwrap();
        assert_eq!(wakes(), 1);
        assert!(is_awaited(&load));
        let another = cache.begin("k").err().unwrap();
        drop(waiting);
        assert!(is_awaited(&load));
        // The last of them was given up on.
        drop(another);
        assert!(!is_awaited(&load));
        let _waiting = cache.begin("k").err().unwrap();
        assert_eq!(wakes(), 1);
        // It is large: nobody waits for it, but for who has the key now.
        load.push(&Bytes::from(bytes(3 * 1024 * 1024)));
        assert!(!is_awaited(&load));
        let next = recorder(&cache, "k", None);
        let _waiting = cache.begin("k").err().unwrap();
        assert!(!is_awaited(&load));
        assert!(is_awaited(&next));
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
        bytes(rows * usize::try_from(WRITE_BUFFER).unwrap())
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
            cache.update(&old.using, head_of_old);
            let now = block_on(cache.get("k", None)).unwrap();
            assert_eq!(now.response, head());
            // The one it is for, by contrast.
            let new_head = StoredResponse {
                status_text: "New".to_owned(),
                ..head()
            };
            cache.update(&now.using, new_head.clone());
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

    /// Which bytes of `key`'s body, `length` in all, there are: where each run
    /// of them starts and ends.
    fn runs(cache: &HttpCache, key: &str, length: u64) -> Vec<(u64, u64)> {
        let entry = block_on(cache.get(key, None)).unwrap();
        let mut left = 0..length;
        let mut runs = Vec::new();
        while !left.is_empty() {
            match cache.step(&entry.using, &left) {
                Step::Stored(run) => {
                    left.start = run.end;
                    runs.push((run.start, run.end));
                }
                Step::Missing(missing) => left.start = missing.end,
            }
        }
        runs
    }

    const PIECE: u64 = WRITE_BUFFER;
    /// More than [`LARGE_BODY`], and little enough for one in memory.
    const LONG: u64 = 10 * PIECE;

    /// A recorder of a new load of `key` that can be gone on with.
    fn resumable_recorder(cache: &HttpCache, key: &str, length: u64, is_ranged: bool) -> Recorder {
        let slot = cache.begin(key).ok().unwrap();
        Recorder::new(slot, &resumable(), Some(length), is_ranged)
    }

    /// Pushes the bytes `part` of a body to `recorder`, in pieces of 64 KiB.
    fn push(recorder: &mut Recorder, part: Range<u64>) {
        let all = bytes(usize::try_from(part.end).unwrap());
        for piece in all[usize::try_from(part.start).unwrap()..].chunks(64 * 1024) {
            recorder.push(&Bytes::copy_from_slice(piece));
        }
    }

    #[test]
    fn a_long_one_that_can_go_on_is_its_keys_as_it_comes() {
        on_both("as-it-comes", |cache| {
            for (length, is_ranged) in [(LONG, false), (LARGE_BODY, true)] {
                let mut recorder = resumable_recorder(cache, "k", length, is_ranged);
                assert!(is_free(cache, "k"));
                push(&mut recorder, 0..3 * PIECE - 1);
                // What it holds yet isn't there.
                let stored = (0, 2 * PIECE);
                assert_eq!(runs(cache, "k", length), [stored]);
                let entry = block_on(cache.get("k", None)).unwrap();
                assert_eq!((entry.length, entry.is_whole), (length, false));
                // Nor once the load stops: that is too little.
                drop(recorder);
                assert_eq!(runs(cache, "k", length), [stored]);
            }
            // One that isn't long is its key's once it is over.
            let mut short = resumable_recorder(cache, "s", LARGE_BODY, false);
            assert!(!is_free(cache, "s"));
            push(&mut short, 0..PIECE);
            assert!(block_on(cache.get("s", None)).is_none());
            push(&mut short, PIECE..LARGE_BODY);
            short.finish();
            assert!(block_on(cache.get("s", None)).unwrap().is_whole);
        });
    }

    #[test]
    fn a_short_one_cut_short_is_kept_if_a_piece_of_it_came() {
        on_both("short-cut", |cache| {
            for (came, stored) in [(PIECE, Some((0, PIECE))), (PIECE - 1, None)] {
                keep(cache, "k", b"old");
                let mut recorder = resumable_recorder(cache, "k", 2 * PIECE, false);
                push(&mut recorder, 0..came);
                drop(recorder);
                assert!(is_free(cache, "k"));
                match stored {
                    Some(stored) => assert_eq!(runs(cache, "k", 2 * PIECE), [stored]),
                    None => assert_eq!(body_of(cache, "k").unwrap(), b"old"),
                }
            }
        });
    }

    #[test]
    fn a_new_long_one_takes_the_place_of_the_last_even_if_little_came() {
        on_both("little-came", |cache| {
            keep(cache, "k", b"old");
            let mut recorder = resumable_recorder(cache, "k", LONG, false);
            push(&mut recorder, 0..10);
            drop(recorder);
            // It was a new response; and what came of it is no use.
            assert!(block_on(cache.get("k", None)).is_none());
            if let Some(size) = cache.with_disk(|disk| disk.size()) {
                assert_eq!(size, 0);
            }
        });
    }

    #[test]
    fn what_is_missing_is_added_until_it_is_whole() {
        let temp = scratch("added");
        let dir = temp.path();
        let check = |cache: &HttpCache| {
            let slot = cache.begin("k").ok().unwrap();
            // Its end, with some past it that is none of it.
            let mut end = Recorder::part(slot, &resumable(), 5 * PIECE..LONG, LONG);
            push(&mut end, 5 * PIECE..LONG + 9);
            end.finish();
            assert_eq!(runs(cache, "k", LONG), [(5 * PIECE, LONG)]);
            let entry = block_on(cache.get("k", None)).unwrap();
            // Its start, up to where a second load of it stops, and a third
            // that brings some of it again.
            for part in [0..2 * PIECE + 5, PIECE..5 * PIECE] {
                let slot = cache.begin("k").ok().unwrap();
                let mut more = Recorder::more_of(slot, &entry, part.clone(), true);
                assert!(is_free(cache, "k"));
                push(&mut more, part);
            }
            assert_eq!(runs(cache, "k", LONG), [(0, LONG)]);
        };
        check(&HttpCache::default());
        let (cache, thread) = on_disk(dir);
        check(&cache);
        let whole = bytes(usize::try_from(LONG).unwrap());
        assert!(body_of(&cache, "k").unwrap() == whole);
        drop((cache, thread));
        // Nothing of it is there twice.
        assert_eq!(sql_store::rows(dir, "blobs"), 10);
        let (cache, _thread) = on_disk(dir);
        assert!(block_on(cache.get("k", None)).unwrap().is_whole);
        assert!(body_of(&cache, "k").unwrap() == whole);
    }

    #[test]
    fn one_replaced_as_more_of_it_comes_is_gone_at_once() {
        on_both("replaced-as-written", |cache| {
            let mut recorder = resumable_recorder(cache, "k", LONG, false);
            push(&mut recorder, 0..PIECE);
            drop(recorder);
            let old = block_on(cache.get("k", None)).unwrap();
            let slot = cache.begin("k").ok().unwrap();
            let mut more = Recorder::more_of(slot, &old, PIECE..LONG, false);
            keep(cache, "k", b"new");
            // Of the old one, which the key no longer has.
            cache.drop_entry(&old.using);
            assert_eq!(body_of(cache, "k").unwrap(), b"new");
            let new = cache.with_disk(|disk| disk.size());
            // It is written, but no longer read: its rows aren't needed.
            drop(old);
            push(&mut more, PIECE..3 * PIECE);
            let left = cache.with_disk(|disk| disk.size());
            assert_eq!(left, new.map(|size| size - resumable().size() - PIECE));
            drop(more);
            assert_eq!(cache.with_disk(|disk| disk.size()), left);
            assert_eq!(body_of(cache, "k").unwrap(), b"new");
        });
    }

    #[test]
    fn a_part_of_one_too_long_is_kept_if_it_was_asked_for() {
        let cache = HttpCache::default();
        let most = cache.max_entry_size();
        let length = 2 * most;
        // Loaded whole it is a download.
        let mut whole = resumable_recorder(&cache, "k", length, false);
        push(&mut whole, 0..PIECE);
        drop(whole);
        assert!(block_on(cache.get("k", None)).is_none());
        let slot = cache.begin("k").ok().unwrap();
        let mut part = Recorder::part(slot, &resumable(), 0..length, length);
        push(&mut part, 0..PIECE);
        assert_eq!(runs(&cache, "k", length), [(0, PIECE)]);
        // More of it, whole or asked for.
        let entry = block_on(cache.get("k", None)).unwrap();
        for (is_ranged, stored) in [(false, PIECE), (true, 2 * PIECE)] {
            let slot = cache.begin("k").ok().unwrap();
            let mut more = Recorder::more_of(slot, &entry, PIECE..length, is_ranged);
            assert!(is_free(&cache, "k"));
            push(&mut more, PIECE..2 * PIECE);
            assert_eq!(runs(&cache, "k", length), [(0, stored)]);
        }
    }

    #[test]
    fn a_short_one_added_to_keeps_the_next_waiting() {
        on_both("short-more", |cache| {
            let mut recorder = resumable_recorder(cache, "k", 3 * PIECE, false);
            push(&mut recorder, 0..PIECE);
            drop(recorder);
            let entry = block_on(cache.get("k", None)).unwrap();
            let slot = cache.begin("k").ok().unwrap();
            let mut more = Recorder::more_of(slot, &entry, PIECE..3 * PIECE, false);
            push(&mut more, PIECE..2 * PIECE);
            assert!(!is_free(cache, "k"));
            push(&mut more, 2 * PIECE..3 * PIECE);
            more.finish();
            assert!(is_free(cache, "k"));
            assert!(block_on(cache.get("k", None)).unwrap().is_whole);
        });
    }

    #[test]
    fn a_long_body_on_disk_is_held_a_piece_or_two_at_a_time() {
        let temp = scratch("held");
        let (cache, _thread) = on_disk(temp.path());
        let length = 100 * 1024 * 1024;
        let mut recorder = resumable_recorder(&cache, "k", length, false);
        let piece = Bytes::from(bytes(1024 * 1024));
        for _ in 0..100 {
            recorder.push(&piece);
        }
        recorder.finish();
        let mut body = block_on(cache.get("k", None)).unwrap().body;
        let mut read = 0;
        while let Some(piece) = block_on(body.next()).unwrap() {
            // This one, and the next, which is as long, on its way.
            assert!(piece.len() <= 1024 * 1024);
            read += piece.len() as u64;
        }
        assert_eq!(read, length);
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
                        recorder: Recorder::new(slot, &head(), length, false),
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
            let mut rec_a = Recorder::new(slot_a, &head(), None, false);
            let mut rec_b = Recorder::new(slot_b, &head(), None, false);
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
