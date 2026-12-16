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

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use base::SequenceNumber;
use crossbeam_channel::Sender;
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

/// Default maximum pending write payload bytes buffered per renderer in
/// [`DomStorageContext`] before rejecting further distinct-key writes with
/// `StorageAreaChangeFailed` (32 MiB).
pub const DEFAULT_MAX_DOM_STORAGE_QUEUE_BYTES_PER_RENDERER: usize = 32 * 1024 * 1024;

/// Default maximum pending coalesced write operations buffered per renderer in
/// [`DomStorageContext`] before rejecting further distinct-key writes.
pub const DEFAULT_MAX_DOM_STORAGE_QUEUE_OPS_PER_RENDERER: usize = 4_096;

/// Maximum writes processed before preempting for a waiting `OpenStorageArea`
/// so cross-tab opens are never starved by sustained write churn while small
/// causal write-then-open sequences still observe prior writes.
const MAX_WRITES_BEFORE_OPEN: usize = 64;

/// Maximum permanently-closed renderer IDs remembered to ignore racing late
/// UI-thread `OpenStorageArea` requests after IO-thread channel close.
const MAX_GONE_RENDERERS: usize = 65_536;

/// Per-renderer write queue bounds enforced by [`DomStorageContext`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DomStorageLimits {
    pub max_queue_bytes_per_renderer: usize,
    pub max_queue_ops_per_renderer: usize,
}

impl Default for DomStorageLimits {
    fn default() -> Self {
        Self {
            max_queue_bytes_per_renderer: DEFAULT_MAX_DOM_STORAGE_QUEUE_BYTES_PER_RENDERER,
            max_queue_ops_per_renderer: DEFAULT_MAX_DOM_STORAGE_QUEUE_OPS_PER_RENDERER,
        }
    }
}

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
    queue: Arc<WorkQueue>,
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
        self.queue.mark_handles_dropped();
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

struct OpenTask {
    seq: u64,
    renderer: u64,
    to_renderer: ToRenderer,
    area: AreaKey,
    answer: OpenAnswer,
}

enum BarrierKind {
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

struct BarrierTask {
    seq: u64,
    kind: BarrierKind,
}

struct QueuedChange {
    seq: u64,
    area: u64,
    change: StorageChange,
    source: u64,
    url: protocol::Unverified<BoundedUrl>,
    acked_pending: u32,
    bytes: usize,
}

/// Per-renderer bounded write queue.
///
/// Under normal load every write is preserved in FIFO order so other tabs
/// observe every `storage` event. Once a renderer reaches its ops or byte cap,
/// repeated `Set`/`Remove` mutations to the same `(area, key)` (and
/// consecutive `Clear`s on the same `area`) from the same `source` coalesce
/// in-place—and redundant earlier copies are compacted if needed—never
/// coalescing across barriers or over-quota writes.
#[derive(Default)]
struct RendererWriteQueue {
    head_seq: u64,
    entries: VecDeque<QueuedChange>,
    by_key: HashMap<(u64, String), u64>,
    clear_by_area: HashMap<u64, u64>,
    queued_bytes: usize,
    has_redundant_entries: bool,
}

impl RendererWriteQueue {
    fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn front_seq(&self) -> Option<u64> {
        self.entries.front().map(|entry| entry.seq)
    }

    fn fits_as_new(&self, new_bytes: usize, limits: DomStorageLimits) -> Option<usize> {
        if self.entries.len() >= limits.max_queue_ops_per_renderer {
            return None;
        }
        let next_total = self.queued_bytes.checked_add(new_bytes)?;
        (next_total <= limits.max_queue_bytes_per_renderer).then_some(next_total)
    }

    fn push_new(&mut self, entry: QueuedChange, next_total: usize) {
        let offset = u64::try_from(self.entries.len()).unwrap_or(u64::MAX);
        let slot_seq = self.head_seq.wrapping_add(offset);
        match &entry.change {
            StorageChange::Set { key, .. } | StorageChange::Remove { key } => {
                if self
                    .by_key
                    .insert((entry.area, key.as_str().to_owned()), slot_seq)
                    .is_some()
                {
                    self.has_redundant_entries = true;
                }
                self.clear_by_area.remove(&entry.area);
            }
            StorageChange::Clear => {
                self.by_key.retain(|(a, _), _| *a != entry.area);
                if self.clear_by_area.insert(entry.area, slot_seq).is_some() {
                    self.has_redundant_entries = true;
                }
            }
        }
        self.entries.push_back(entry);
        self.queued_bytes = next_total;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "coalesces an incoming change in-place against the latest matching queued slot"
    )]
    fn try_coalesce_in_place(
        &mut self,
        last_barrier_seq: u64,
        limits: DomStorageLimits,
        area: u64,
        change: StorageChange,
        source: u64,
        url: protocol::Unverified<BoundedUrl>,
        new_bytes: usize,
    ) -> Result<(), (StorageChange, protocol::Unverified<BoundedUrl>)> {
        match &change {
            StorageChange::Set { key, value } => {
                let within_normal_quota =
                    storage_quota_for(key.as_str(), value.as_str()) <= PER_STORAGE_AREA_QUOTA;
                if within_normal_quota
                    && let Some(&slot_seq) = self.by_key.get(&(area, key.as_str().to_owned()))
                    && let Some(idx) = self.slot_index(slot_seq)
                    && let Some(existing) = self.entries.get_mut(idx)
                    && existing.seq > last_barrier_seq
                    && existing.source == source
                    && existing_change_coalescable(&existing.change)
                    && let Some(next_acked) = existing.acked_pending.checked_add(1)
                    && let Some(total) = self
                        .queued_bytes
                        .saturating_sub(existing.bytes)
                        .checked_add(new_bytes)
                    && total <= limits.max_queue_bytes_per_renderer
                {
                    existing.change = change;
                    existing.url = url;
                    existing.acked_pending = next_acked;
                    existing.bytes = new_bytes;
                    self.queued_bytes = total;
                    return Ok(());
                }
            }
            StorageChange::Remove { key } => {
                if let Some(&slot_seq) = self.by_key.get(&(area, key.as_str().to_owned()))
                    && let Some(idx) = self.slot_index(slot_seq)
                    && let Some(existing) = self.entries.get_mut(idx)
                    && existing.seq > last_barrier_seq
                    && existing.source == source
                    && existing_change_coalescable(&existing.change)
                    && let Some(next_acked) = existing.acked_pending.checked_add(1)
                    && let Some(total) = self
                        .queued_bytes
                        .saturating_sub(existing.bytes)
                        .checked_add(new_bytes)
                    && total <= limits.max_queue_bytes_per_renderer
                {
                    existing.change = change;
                    existing.url = url;
                    existing.acked_pending = next_acked;
                    existing.bytes = new_bytes;
                    self.queued_bytes = total;
                    return Ok(());
                }
            }
            StorageChange::Clear => {
                if let Some(&slot_seq) = self.clear_by_area.get(&area)
                    && let Some(idx) = self.slot_index(slot_seq)
                    && let Some(existing) = self.entries.get_mut(idx)
                    && existing.seq > last_barrier_seq
                    && existing.source == source
                    && let Some(next_acked) = existing.acked_pending.checked_add(1)
                    && let Some(total) = self
                        .queued_bytes
                        .saturating_sub(existing.bytes)
                        .checked_add(new_bytes)
                    && total <= limits.max_queue_bytes_per_renderer
                {
                    existing.url = url;
                    existing.acked_pending = next_acked;
                    existing.bytes = new_bytes;
                    self.queued_bytes = total;
                    return Ok(());
                }
            }
        }
        Err((change, url))
    }

    /// Collapses redundant earlier same-`(area, key, source)` entries (and
    /// consecutive `Clear`s) strictly after `last_barrier_seq` so a renderer
    /// churning the same key with growing payloads reclaims its own queued
    /// bytes without rejecting valid writes.
    fn compact_redundant_after(&mut self, last_barrier_seq: u64) {
        let mut out: VecDeque<QueuedChange> = VecDeque::with_capacity(self.entries.len());
        let mut seen_key: HashMap<(u64, String), usize> = HashMap::new();
        let mut seen_clear: HashMap<u64, usize> = HashMap::new();
        let mut total_bytes = 0_usize;

        while let Some(entry) = self.entries.pop_front() {
            if entry.seq <= last_barrier_seq {
                total_bytes = total_bytes.saturating_add(entry.bytes);
                out.push_back(entry);
                continue;
            }
            match &entry.change {
                StorageChange::Set { key, .. } | StorageChange::Remove { key } => {
                    let coalescable = existing_change_coalescable(&entry.change);
                    let lookup_key = (entry.area, key.as_str().to_owned());
                    if coalescable
                        && let Some(&idx) = seen_key.get(&lookup_key)
                        && let Some(existing) = out.get_mut(idx)
                        && existing.source == entry.source
                        && existing_change_coalescable(&existing.change)
                        && let Some(sum_acked) =
                            existing.acked_pending.checked_add(entry.acked_pending)
                    {
                        total_bytes = total_bytes
                            .saturating_sub(existing.bytes)
                            .saturating_add(entry.bytes);
                        existing.change = entry.change;
                        existing.url = entry.url;
                        existing.acked_pending = sum_acked;
                        existing.bytes = entry.bytes;
                        continue;
                    }
                    seen_clear.remove(&entry.area);
                    let idx = out.len();
                    total_bytes = total_bytes.saturating_add(entry.bytes);
                    out.push_back(entry);
                    if coalescable {
                        seen_key.insert(lookup_key, idx);
                    } else {
                        seen_key.remove(&lookup_key);
                    }
                }
                StorageChange::Clear => {
                    if let Some(&idx) = seen_clear.get(&entry.area)
                        && let Some(existing) = out.get_mut(idx)
                        && existing.source == entry.source
                        && let Some(sum_acked) =
                            existing.acked_pending.checked_add(entry.acked_pending)
                    {
                        total_bytes = total_bytes
                            .saturating_sub(existing.bytes)
                            .saturating_add(entry.bytes);
                        existing.url = entry.url;
                        existing.acked_pending = sum_acked;
                        existing.bytes = entry.bytes;
                        continue;
                    }
                    let area = entry.area;
                    seen_key.retain(|(a, _), _| *a != area);
                    let idx = out.len();
                    total_bytes = total_bytes.saturating_add(entry.bytes);
                    out.push_back(entry);
                    seen_clear.insert(area, idx);
                }
            }
        }

        self.head_seq = 0;
        self.queued_bytes = total_bytes;
        self.by_key.clear();
        self.clear_by_area.clear();
        for (idx, entry) in out.iter().enumerate() {
            let slot_seq = u64::try_from(idx).unwrap_or(u64::MAX);
            match &entry.change {
                StorageChange::Set { key, .. } | StorageChange::Remove { key } => {
                    self.by_key
                        .insert((entry.area, key.as_str().to_owned()), slot_seq);
                    self.clear_by_area.remove(&entry.area);
                }
                StorageChange::Clear => {
                    self.by_key.retain(|(a, _), _| *a != entry.area);
                    self.clear_by_area.insert(entry.area, slot_seq);
                }
            }
        }
        self.entries = out;
        self.has_redundant_entries = false;
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "takes the incoming change fields, sequence barrier, and queue limits directly"
    )]
    fn push_or_coalesce(
        &mut self,
        seq: u64,
        last_barrier_seq: u64,
        limits: DomStorageLimits,
        area: u64,
        change: StorageChange,
        source: u64,
        url: protocol::Unverified<BoundedUrl>,
    ) -> Result<(), StorageChange> {
        let new_bytes = change_queue_bytes(&change, &url);
        if let Some(next_total) = self.fits_as_new(new_bytes, limits) {
            self.push_new(
                QueuedChange {
                    seq,
                    area,
                    change,
                    source,
                    url,
                    acked_pending: 1,
                    bytes: new_bytes,
                },
                next_total,
            );
            return Ok(());
        }

        let (change, url) = match self.try_coalesce_in_place(
            last_barrier_seq,
            limits,
            area,
            change,
            source,
            url,
            new_bytes,
        ) {
            Ok(()) => return Ok(()),
            Err(rejected) => rejected,
        };

        if self.has_redundant_entries {
            self.compact_redundant_after(last_barrier_seq);
            if let Some(next_total) = self.fits_as_new(new_bytes, limits) {
                self.push_new(
                    QueuedChange {
                        seq,
                        area,
                        change,
                        source,
                        url,
                        acked_pending: 1,
                        bytes: new_bytes,
                    },
                    next_total,
                );
                return Ok(());
            }
            return self
                .try_coalesce_in_place(
                    last_barrier_seq,
                    limits,
                    area,
                    change,
                    source,
                    url,
                    new_bytes,
                )
                .map_err(|(change, _)| change);
        }

        Err(change)
    }

    fn pop_front(&mut self) -> Option<QueuedChange> {
        let entry = self.entries.pop_front()?;
        let popped_seq = self.head_seq;
        self.head_seq = self.head_seq.wrapping_add(1);
        self.queued_bytes = self.queued_bytes.saturating_sub(entry.bytes);
        match &entry.change {
            StorageChange::Set { key, .. } | StorageChange::Remove { key } => {
                let k = (entry.area, key.as_str().to_owned());
                if self.by_key.get(&k) == Some(&popped_seq) {
                    self.by_key.remove(&k);
                }
            }
            StorageChange::Clear => {
                if self.clear_by_area.get(&entry.area) == Some(&popped_seq) {
                    self.clear_by_area.remove(&entry.area);
                }
            }
        }
        if self.entries.is_empty() {
            self.has_redundant_entries = false;
        }
        Some(entry)
    }

    fn slot_index(&self, slot_seq: u64) -> Option<usize> {
        let offset = slot_seq.wrapping_sub(self.head_seq);
        let idx = usize::try_from(offset).ok()?;
        (idx < self.entries.len()).then_some(idx)
    }
}

fn existing_change_coalescable(change: &StorageChange) -> bool {
    match change {
        StorageChange::Set { key, value } => {
            storage_quota_for(key.as_str(), value.as_str()) <= PER_STORAGE_AREA_QUOTA
        }
        StorageChange::Remove { .. } => true,
        StorageChange::Clear => false,
    }
}

fn change_queue_bytes(change: &StorageChange, url: &protocol::Unverified<BoundedUrl>) -> usize {
    let payload = match change {
        StorageChange::Set { key, value } => key.len().saturating_add(value.len()),
        StorageChange::Remove { key } => key.len(),
        StorageChange::Clear => 0,
    };
    payload.saturating_add(url.verify_ref(BoundedUrl::len))
}

enum NextTask {
    Open(OpenTask),
    Barrier(BarrierTask),
    Write { renderer: u64, entry: QueuedChange },
}

enum RecvOutcome {
    Task(NextTask),
    Timeout,
    Disconnected,
}

struct WorkState {
    limits: DomStorageLimits,
    next_seq: u64,
    last_barrier_seq: u64,
    opens: VecDeque<OpenTask>,
    barriers: VecDeque<BarrierTask>,
    writes: HashMap<u64, RendererWriteQueue>,
    active_writers: VecDeque<u64>,
    renderer_sinks: HashMap<u64, ToRenderer>,
    gone_renderers: HashSet<u64>,
    gone_order: VecDeque<u64>,
    closed: bool,
    handles_dropped: bool,
}

impl WorkState {
    fn new(limits: DomStorageLimits) -> Self {
        Self {
            limits,
            next_seq: 1,
            last_barrier_seq: 0,
            opens: VecDeque::new(),
            barriers: VecDeque::new(),
            writes: HashMap::new(),
            active_writers: VecDeque::new(),
            renderer_sinks: HashMap::new(),
            gone_renderers: HashSet::new(),
            gone_order: VecDeque::new(),
            closed: false,
            handles_dropped: false,
        }
    }

    fn alloc_seq(&mut self) -> u64 {
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        seq
    }

    fn record_gone(&mut self, renderer: u64) {
        if self.gone_renderers.insert(renderer) {
            self.gone_order.push_back(renderer);
            while self.gone_order.len() > MAX_GONE_RENDERERS {
                if let Some(evicted) = self.gone_order.pop_front() {
                    self.gone_renderers.remove(&evicted);
                }
            }
        }
    }

    fn has_write_before(&self, limit_seq: u64) -> bool {
        self.active_writers.iter().any(|rid| {
            self.writes
                .get(rid)
                .and_then(RendererWriteQueue::front_seq)
                .is_some_and(|seq| seq < limit_seq)
        })
    }

    fn pop_write(&mut self, before_seq: Option<u64>) -> Option<(u64, QueuedChange)> {
        let len = self.active_writers.len();
        for _ in 0..len {
            let Some(rid) = self.active_writers.pop_front() else {
                break;
            };
            let matches = self
                .writes
                .get(&rid)
                .and_then(RendererWriteQueue::front_seq)
                .is_some_and(|seq| before_seq.is_none_or(|limit| seq < limit));
            if matches {
                let mut remove_queue = false;
                let popped = if let Some(queue) = self.writes.get_mut(&rid) {
                    let entry = queue.pop_front();
                    remove_queue = queue.is_empty();
                    entry
                } else {
                    None
                };
                if remove_queue {
                    self.writes.remove(&rid);
                } else {
                    self.active_writers.push_back(rid);
                }
                if let Some(entry) = popped {
                    return Some((rid, entry));
                }
            } else if self.writes.get(&rid).is_some_and(|q| !q.is_empty()) {
                self.active_writers.push_back(rid);
            }
        }
        None
    }

    fn pop_write_for(&mut self, renderer: u64, before_seq: u64) -> Option<(u64, QueuedChange)> {
        let matches = self
            .writes
            .get(&renderer)
            .and_then(RendererWriteQueue::front_seq)
            .is_some_and(|seq| seq < before_seq);
        if !matches {
            return None;
        }
        let mut remove_queue = false;
        let popped = if let Some(queue) = self.writes.get_mut(&renderer) {
            let entry = queue.pop_front();
            remove_queue = queue.is_empty();
            entry
        } else {
            None
        };
        if remove_queue {
            self.writes.remove(&renderer);
            self.active_writers.retain(|&rid| rid != renderer);
        }
        popped.map(|entry| (renderer, entry))
    }

    fn pop_next(&mut self, writes_since_open: &mut usize) -> Option<NextTask> {
        if let Some(barrier) = self.barriers.front() {
            let barrier_seq = barrier.seq;
            let forget_renderer = match barrier.kind {
                BarrierKind::Forget { renderer } => Some(renderer),
                BarrierKind::ForgetNamespace { .. }
                | BarrierKind::CloneNamespace { .. }
                | BarrierKind::ClearForStorageKey { .. }
                | BarrierKind::Close => None,
            };
            if let Some(open_seq) = self.opens.front().map(|o| o.seq)
                && open_seq < barrier_seq
            {
                if *writes_since_open >= MAX_WRITES_BEFORE_OPEN || !self.has_write_before(open_seq)
                {
                    if let Some(open) = self.opens.pop_front() {
                        *writes_since_open = 0;
                        return Some(NextTask::Open(open));
                    }
                } else if let Some((renderer, entry)) = self.pop_write(Some(open_seq)) {
                    *writes_since_open = writes_since_open.saturating_add(1);
                    return Some(NextTask::Write { renderer, entry });
                }
            }
            if let Some(renderer) = forget_renderer {
                if let Some((renderer, entry)) = self.pop_write_for(renderer, barrier_seq) {
                    return Some(NextTask::Write { renderer, entry });
                }
            } else if let Some((renderer, entry)) = self.pop_write(Some(barrier_seq)) {
                *writes_since_open = writes_since_open.saturating_add(1);
                return Some(NextTask::Write { renderer, entry });
            }
            if let Some(barrier) = self.barriers.pop_front() {
                *writes_since_open = 0;
                return Some(NextTask::Barrier(barrier));
            }
        }
        if let Some(open_seq) = self.opens.front().map(|o| o.seq) {
            if *writes_since_open >= MAX_WRITES_BEFORE_OPEN || !self.has_write_before(open_seq) {
                if let Some(open) = self.opens.pop_front() {
                    *writes_since_open = 0;
                    return Some(NextTask::Open(open));
                }
            } else if let Some((renderer, entry)) = self.pop_write(Some(open_seq)) {
                *writes_since_open = writes_since_open.saturating_add(1);
                return Some(NextTask::Write { renderer, entry });
            }
        }
        *writes_since_open = 0;
        self.pop_write(None)
            .map(|(renderer, entry)| NextTask::Write { renderer, entry })
    }

    fn drain_remaining_clear_barriers(&mut self) -> Vec<Box<dyn FnOnce() + Send>> {
        let mut callbacks = Vec::new();
        while let Some(barrier) = self.barriers.pop_front() {
            if let BarrierKind::ClearForStorageKey { done, .. } = barrier.kind {
                callbacks.push(done);
            }
        }
        callbacks
    }
}

struct WorkQueue {
    state: Mutex<WorkState>,
    cvar: Condvar,
}

impl WorkQueue {
    fn new(limits: DomStorageLimits) -> Self {
        Self {
            state: Mutex::new(WorkState::new(limits)),
            cvar: Condvar::new(),
        }
    }

    fn mark_handles_dropped(&self) {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        guard.handles_dropped = true;
        self.cvar.notify_all();
    }

    fn recv_next(&self, deadline: Option<Instant>, writes_since_open: &mut usize) -> RecvOutcome {
        let mut guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(task) = guard.pop_next(writes_since_open) {
                return RecvOutcome::Task(task);
            }
            if guard.handles_dropped {
                return RecvOutcome::Disconnected;
            }
            match deadline {
                None => {
                    guard = self
                        .cvar
                        .wait(guard)
                        .unwrap_or_else(PoisonError::into_inner);
                }
                Some(due) => {
                    let now = Instant::now();
                    if now >= due {
                        return RecvOutcome::Timeout;
                    }
                    let wait = due.saturating_duration_since(now);
                    let (next_guard, result) = self
                        .cvar
                        .wait_timeout(guard, wait)
                        .unwrap_or_else(PoisonError::into_inner);
                    guard = next_guard;
                    if result.timed_out() {
                        if let Some(task) = guard.pop_next(writes_since_open) {
                            return RecvOutcome::Task(task);
                        }
                        if guard.handles_dropped {
                            return RecvOutcome::Disconnected;
                        }
                        return RecvOutcome::Timeout;
                    }
                }
            }
        }
    }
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
        Self::with_options_and_limits(
            profile,
            CommitOptions::default(),
            DomStorageLimits::default(),
        )
    }

    /// [`new`](Self::new), its changes written to disk as `options` say.
    pub fn with_commit_options(profile: &Profile, options: CommitOptions) -> std::io::Result<Self> {
        Self::with_options_and_limits(profile, options, DomStorageLimits::default())
    }

    /// [`with_commit_options`](Self::with_commit_options), overriding the
    /// per-renderer pending write queue limits (used by tests to exercise
    /// coalescing and overflow deterministically).
    pub fn with_options_and_limits(
        profile: &Profile,
        options: CommitOptions,
        limits: DomStorageLimits,
    ) -> std::io::Result<Self> {
        let queue = Arc::new(WorkQueue::new(limits));
        let worker_queue = Arc::clone(&queue);
        let profile = profile.clone();
        let (end, ended) = crossbeam_channel::bounded(0);
        let thread = std::thread::Builder::new()
            .name("LocalStorage".into())
            .spawn(move || {
                let _end: Sender<()> = end;
                LocalStorage::new(profile, options).run(&worker_queue);
                let callbacks = worker_queue
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .drain_remaining_clear_barriers();
                for done in callbacks {
                    done();
                }
            })?;
        Ok(Self {
            shared: Arc::new(Shared {
                queue,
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
        let mut dropped_answer = None;
        {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard.closed || guard.gone_renderers.contains(&renderer) {
                dropped_answer = Some(answer);
            } else {
                guard
                    .renderer_sinks
                    .insert(renderer, Arc::clone(&to_renderer));
                let seq = guard.alloc_seq();
                guard.opens.push_back(OpenTask {
                    seq,
                    renderer,
                    to_renderer,
                    area: AreaKey { namespace, key },
                    answer,
                });
                self.shared.queue.cvar.notify_one();
            }
        }
        drop(dropped_answer);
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
        url: protocol::Unverified<BoundedUrl>,
    ) {
        let rejected = {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard.closed || guard.gone_renderers.contains(&renderer) {
                return;
            }
            let limits = guard.limits;
            let last_barrier_seq = guard.last_barrier_seq;
            let seq = guard.alloc_seq();
            let was_empty = guard
                .writes
                .get(&renderer)
                .is_none_or(RendererWriteQueue::is_empty);
            let push_res = guard.writes.entry(renderer).or_default().push_or_coalesce(
                seq,
                last_barrier_seq,
                limits,
                area,
                change,
                source,
                url,
            );
            match push_res {
                Ok(()) => {
                    if was_empty {
                        guard.active_writers.push_back(renderer);
                    }
                    self.shared.queue.cvar.notify_one();
                    None
                }
                Err(rejected_change) => {
                    if was_empty {
                        guard.writes.remove(&renderer);
                    }
                    guard
                        .renderer_sinks
                        .get(&renderer)
                        .cloned()
                        .map(|sink| (sink, rejected_change))
                }
            }
        };
        if let Some((to_renderer, rejected_change)) = rejected {
            match rejected_change {
                StorageChange::Set { key, .. } | StorageChange::Remove { key } => {
                    (to_renderer)(RendererMsg::StorageAreaChangeFailed {
                        area,
                        key,
                        value: None,
                        acked_pending: 1,
                    });
                }
                StorageChange::Clear => {
                    (to_renderer)(RendererMsg::StorageAreaChanged {
                        area,
                        change: StorageChange::Clear,
                        old_value: None,
                        changed: false,
                        url: BoundedUrl::default(),
                        source: Some(source),
                        acked_pending: 1,
                    });
                }
            }
        }
    }

    /// Renderer `renderer` has none of its areas any more (its DOM was reset,
    /// while the renderer itself remains alive and may open areas again).
    pub fn forget(&self, renderer: u64) {
        self.forget_inner(renderer, false);
    }

    /// Renderer `renderer` has permanently exited (channel closed): drops its
    /// areas and queued writes and remembers its id so a racing late UI-thread
    /// [`open`](Self::open) never re-creates a dead renderer entry.
    pub fn renderer_gone(&self, renderer: u64) {
        self.forget_inner(renderer, true);
    }

    fn forget_inner(&self, renderer: u64, permanent: bool) {
        let mut dropped_opens = Vec::new();
        {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if permanent {
                guard.record_gone(renderer);
                guard.renderer_sinks.remove(&renderer);
                let (gone, kept): (VecDeque<_>, VecDeque<_>) = guard
                    .opens
                    .drain(..)
                    .partition(|open| open.renderer == renderer);
                guard.opens = kept;
                dropped_opens.extend(gone);
            }
            if !guard.closed {
                let seq = guard.alloc_seq();
                guard.last_barrier_seq = seq;
                guard.barriers.push_back(BarrierTask {
                    seq,
                    kind: BarrierKind::Forget { renderer },
                });
                self.shared.queue.cvar.notify_one();
            }
        }
        drop(dropped_opens);
    }

    /// Tab `tab` has closed: its `sessionStorage` goes.
    pub fn forget_namespace(&self, tab: TabId) {
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return;
        }
        let seq = guard.alloc_seq();
        guard.last_barrier_seq = seq;
        guard.barriers.push_back(BarrierTask {
            seq,
            kind: BarrierKind::ForgetNamespace { namespace: tab },
        });
        self.shared.queue.cvar.notify_one();
    }

    /// Tab `to` was opened by a page of tab `from` (`window.open`, not
    /// noopener): its `sessionStorage` starts as a copy of `from`'s, as it
    /// is now (Chromium's `SessionStorageNamespaceImpl::CloneFrom` as the
    /// window is made; the changes `from`'s renderer sent before it asked
    /// for the window were sent here before this).
    pub fn clone_namespace(&self, from: TabId, to: TabId) {
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if guard.closed {
            return;
        }
        let seq = guard.alloc_seq();
        guard.last_barrier_seq = seq;
        guard.barriers.push_back(BarrierTask {
            seq,
            kind: BarrierKind::CloneNamespace { from, to },
        });
        self.shared.queue.cvar.notify_one();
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
        let mut immediate_done = None;
        {
            let mut guard = self
                .shared
                .queue
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if guard.closed {
                immediate_done = Some(done);
            } else {
                let seq = guard.alloc_seq();
                guard.last_barrier_seq = seq;
                guard.barriers.push_back(BarrierTask {
                    seq,
                    kind: BarrierKind::ClearForStorageKey { key, done },
                });
                self.shared.queue.cvar.notify_one();
            }
        }
        if let Some(done) = immediate_done {
            done();
        }
    }

    /// Closes the database as machopo ends, whichever handles are still
    /// about: the thread writes what is left and ends (what renderers tell
    /// it after is not written), without waiting;
    /// [`closed_by`](Self::closed_by) waits.
    pub fn close(&self) {
        self.shared.closed.store(true, Ordering::Relaxed);
        let mut guard = self
            .shared
            .queue
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if !guard.closed {
            guard.closed = true;
            let seq = guard.alloc_seq();
            guard.last_barrier_seq = seq;
            guard.barriers.push_back(BarrierTask {
                seq,
                kind: BarrierKind::Close,
            });
            self.shared.queue.cvar.notify_all();
        }
    }

    /// Whether the thread [`close`](Self::close) ends has by `deadline`.
    pub fn closed_by(&self, deadline: Instant) -> bool {
        matches!(
            self.shared.ended.recv_deadline(deadline),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        )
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

    fn run(mut self, queue: &WorkQueue) {
        let mut writes_since_open = 0_usize;
        loop {
            let next_due = self.batches.values().map(|batch| batch.due).min();
            let task = match queue.recv_next(next_due, &mut writes_since_open) {
                RecvOutcome::Task(task) => task,
                RecvOutcome::Timeout => {
                    self.commit_due(Instant::now());
                    continue;
                }
                // Every handle gone (machopo closing): what is left is
                // written now (`ScheduleImmediateCommit`).
                RecvOutcome::Disconnected => {
                    self.commit_all();
                    return;
                }
            };
            match task {
                NextTask::Open(OpenTask {
                    renderer,
                    to_renderer,
                    area,
                    answer,
                    ..
                }) => {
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
                NextTask::Write { renderer, entry } => {
                    self.change(
                        renderer,
                        entry.area,
                        entry.change,
                        entry.source,
                        entry.url,
                        entry.acked_pending,
                    );
                }
                NextTask::Barrier(BarrierTask { kind, .. }) => match kind {
                    BarrierKind::Forget { renderer } => {
                        self.renderers.remove(&renderer);
                    }
                    BarrierKind::ForgetNamespace { namespace } => {
                        self.forget_namespace(namespace);
                    }
                    BarrierKind::CloneNamespace { from, to } => self.clone_namespace(from, to),
                    BarrierKind::ClearForStorageKey { key, done } => {
                        self.clear_for_storage_key(&key);
                        done();
                    }
                    // Closed as machopo ends, the handles still about: the same.
                    BarrierKind::Close => {
                        self.commit_all();
                        return;
                    }
                },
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
        let empty = if let Some(areas) = self.renderers.get_mut(&renderer) {
            areas.by_key.remove(place);
            areas.keys.remove(&area);
            areas.by_key.is_empty()
        } else {
            false
        };
        if empty {
            self.renderers.remove(&renderer);
        }
    }

    fn change(
        &mut self,
        renderer: u64,
        area: u64,
        change: StorageChange,
        source: u64,
        url: protocol::Unverified<BoundedUrl>,
        acked_pending: u32,
    ) {
        let Some(place) = self
            .renderers
            .get(&renderer)
            .and_then(|areas| areas.keys.get(&area))
            .cloned()
        else {
            return;
        };
        let Some(url) = crate::renderer_claim::verify_storage_url(url, place.key.origin()) else {
            tracing::warn!(
                renderer,
                area,
                expected_origin = %place.key.origin().ascii_serialization(),
                "dropping ChangeStorage with unauthorized URL claim"
            );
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
                            acked_pending,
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
                acked_pending: if other == renderer { acked_pending } else { 1 },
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
                        acked_pending: 1,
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
        let queue = Arc::new(WorkQueue::new(DomStorageLimits::default()));
        let (end, ended) = crossbeam_channel::bounded::<()>(0);
        let thread = std::thread::spawn(move || {
            let _end = end;
            let _ = held.recv();
        });
        let context = DomStorageContext {
            shared: Arc::new(Shared {
                queue,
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
        let url =
            protocol::Unverified::new(BoundedUrl::try_new("https://coalesce.example/").unwrap());
        let set = |k: &str, v: &str| StorageChange::Set {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
            value: protocol::BoundedStorageString::try_new(v).unwrap(),
        };
        let remove = |k: &str| StorageChange::Remove {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
        };

        // 1. Unchanged operations on an empty area queue no batch at all.
        storage.change(1, area, remove("missing"), 1, url.clone(), 1);
        storage.change(1, area, StorageChange::Clear, 1, url.clone(), 1);
        assert!(storage.batches.is_empty());

        // 2. 100 overwrites of the same key coalesce to 1 entry and 1× rate.bytes.
        for i in 0..100u32 {
            storage.change(1, area, set("k", &format!("val-{i:03}")), 1, url.clone(), 1);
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
        storage.change(1, area, set("k", "val-099"), 1, url.clone(), 1);
        assert!(storage.batches.is_empty());

        // 4. `Set` then `Remove` on a key without `Clear` keeps a `None` tombstone
        //    so `commit` deletes the previously committed row from SQLite.
        storage.change(1, area, set("k", "temp"), 1, url.clone(), 1);
        storage.change(1, area, remove("k"), 1, url.clone(), 1);
        storage.change(1, area, set("stay", "yes"), 1, url.clone(), 1);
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
        storage.change(1, area, set("before", "gone"), 1, url.clone(), 1);
        storage.change(1, area, StorageChange::Clear, 1, url.clone(), 1);
        storage.change(1, area, set("ephemeral", "1"), 1, url.clone(), 1);
        storage.change(1, area, remove("ephemeral"), 1, url.clone(), 1);
        storage.change(1, area, set("after", "kept"), 1, url, 1);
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
            let url = protocol::Unverified::new(BoundedUrl::try_new("https://a.example/").unwrap());
            let url_b =
                protocol::Unverified::new(BoundedUrl::try_new("https://b.example/").unwrap());
            let set = |k: &str, v: &str| StorageChange::Set {
                key: protocol::BoundedStorageString::try_new(k).unwrap(),
                value: protocol::BoundedStorageString::try_new(v).unwrap(),
            };

            storage.change(1, a_local, set("k1", "v1"), 1, url.clone(), 1);
            storage.change(1, b_local, set("kb", "vb"), 1, url_b.clone(), 1);
            storage.commit(&sk_a.serialize().unwrap());
            storage.commit(&sk_b.serialize().unwrap());
            // Queue an uncommitted batch on `sk_a` as well.
            storage.change(1, a_local, set("k2", "pending"), 1, url.clone(), 1);
            storage.change(1, a_s1, set("s1", "tab1"), 1, url.clone(), 1);
            storage.change(1, a_s2, set("s2", "tab2"), 1, url.clone(), 1);
            storage.change(1, b_s1, set("sb", "keep"), 1, url_b, 1);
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

    #[test]
    fn renderer_write_queue_coalesces_same_key_respects_clear_and_enforces_caps() {
        let url = protocol::Unverified::new(BoundedUrl::try_new("https://a.example/").unwrap());
        let set = |k: &str, v: &str| StorageChange::Set {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
            value: protocol::BoundedStorageString::try_new(v).unwrap(),
        };
        let remove = |k: &str| StorageChange::Remove {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
        };
        let limits = DomStorageLimits {
            max_queue_bytes_per_renderer: 512,
            max_queue_ops_per_renderer: 3,
        };
        let mut q = RendererWriteQueue::default();

        // Under capacity (`<= 3` ops), distinct writes stay uncoalesced so other tabs
        // receive every `storage` event. Once pressure hits, 5,000 repeated writes to
        // `(area=1, key="a")` stay bounded with total `acked_pending == 5000`.
        for i in 0..5_000_u32 {
            assert!(
                q.push_or_coalesce(
                    u64::from(i) + 1,
                    0,
                    limits,
                    1,
                    set("a", &format!("v{i}")),
                    7,
                    url.clone(),
                )
                .is_ok()
            );
        }
        assert!(q.entries.len() <= limits.max_queue_ops_per_renderer);
        let total_a_acks: u32 = q.entries.iter().map(|e| e.acked_pending).sum();
        assert_eq!(total_a_acks, 5_000);

        // Interleaved key `b` compacts redundant earlier `a` slots into 1 entry so `b`
        // occupies slot 2, and a following `remove("a")` fits in slot 3 (or coalesces
        // under pressure) while keeping total `a` acks at 5,001.
        assert!(
            q.push_or_coalesce(5_001, 0, limits, 1, set("b", "1"), 7, url.clone())
                .is_ok()
        );
        assert_eq!(q.entries.len(), 2);
        assert_eq!(q.entries[0].acked_pending, 5_000);
        assert!(
            q.push_or_coalesce(5_002, 0, limits, 1, remove("a"), 7, url.clone())
                .is_ok()
        );
        // `Clear` compacts the two `a` entries (slot 0 + slot 2) into 1 entry so `Clear`
        // fits in slot 3 and prevents subsequent writes from coalescing across it.
        assert!(
            q.push_or_coalesce(5_003, 0, limits, 1, StorageChange::Clear, 7, url.clone())
                .is_ok()
        );
        // Consecutive `Clear` at ops cap coalesces into slot 3.
        assert!(
            q.push_or_coalesce(5_004, 0, limits, 1, StorageChange::Clear, 7, url.clone())
                .is_ok()
        );
        assert_eq!(q.entries.len(), 3);
        assert_eq!(q.entries[0].acked_pending, 5_001);
        assert!(matches!(q.entries[0].change, StorageChange::Remove { .. }));
        assert_eq!(q.entries[2].acked_pending, 2);

        // Queue is now at `max_queue_ops_per_renderer = 3` with no redundant entries:
        // a post-Clear write to `b` cannot coalesce backward across `Clear` and is rejected cleanly.
        assert!(
            q.push_or_coalesce(5_005, 0, limits, 1, set("b", "after-clear"), 7, url.clone())
                .is_err()
        );

        // Pop all 3 and verify exact FIFO order and ack counts.
        let e0 = q.pop_front().unwrap();
        let e1 = q.pop_front().unwrap();
        let e2 = q.pop_front().unwrap();
        assert_eq!(e0.acked_pending, 5_001);
        assert_eq!(e1.acked_pending, 1);
        assert_eq!(e2.acked_pending, 2);
        assert!(q.is_empty());
        assert_eq!(q.queued_bytes, 0);

        // Byte cap rejection leaves queue intact and accounts accurately, while growing
        // writes to the same key compact earlier copies to reclaim bytes.
        let med = "x".repeat(200);
        assert!(
            q.push_or_coalesce(10, 0, limits, 1, set("k1", &med), 7, url.clone())
                .is_ok()
        );
        assert!(
            q.push_or_coalesce(11, 0, limits, 1, set("k1", &med), 7, url.clone())
                .is_ok()
        );
        // Growing value for the same key compacts the 2 prior copies (400B -> 350B) and succeeds.
        let bigger = "y".repeat(350);
        assert!(
            q.push_or_coalesce(12, 0, limits, 1, set("k1", &bigger), 7, url.clone())
                .is_ok()
        );
        assert_eq!(q.entries.len(), 1);
        assert_eq!(q.entries[0].acked_pending, 3);
        // Distinct key exceeding remaining bytes is rejected cleanly.
        assert!(
            q.push_or_coalesce(13, 0, limits, 1, set("k2", &med), 7, url.clone())
                .is_err()
        );
        assert_eq!(q.entries.len(), 1);

        // Coalescing under pressure does not cross a barrier sequence (`last_barrier_seq`).
        let tight = DomStorageLimits {
            max_queue_bytes_per_renderer: 512,
            max_queue_ops_per_renderer: 1,
        };
        let mut q2 = RendererWriteQueue::default();
        assert!(
            q2.push_or_coalesce(1, 0, tight, 1, set("k", "before"), 7, url.clone())
                .is_ok()
        );
        assert!(
            q2.push_or_coalesce(3, 2, tight, 1, set("k", "after"), 7, url)
                .is_err()
        );
        assert_eq!(q2.entries.len(), 1);
        assert_eq!(q2.entries[0].acked_pending, 1);
    }

    #[test]
    fn work_state_preempts_heavy_write_churn_for_open_and_blocks_gone_renderer_open() {
        let url = protocol::Unverified::new(BoundedUrl::try_new("https://a.example/").unwrap());
        let key = StorageKey::first_party(&url::Url::parse("https://a.example/").unwrap().origin());
        let set = |k: &str, v: &str| StorageChange::Set {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
            value: protocol::BoundedStorageString::try_new(v).unwrap(),
        };
        let mut state = WorkState::new(DomStorageLimits::default());

        // Queue 200 distinct-key writes from renderer 1 before renderer 2 sends Open.
        for i in 0..200_u32 {
            let seq = state.alloc_seq();
            state
                .writes
                .entry(1)
                .or_default()
                .push_or_coalesce(
                    seq,
                    state.last_barrier_seq,
                    state.limits,
                    1,
                    set(&format!("k{i}"), "v"),
                    1,
                    url.clone(),
                )
                .unwrap();
        }
        state.active_writers.push_back(1);

        let open_seq = state.alloc_seq();
        state.opens.push_back(OpenTask {
            seq: open_seq,
            renderer: 2,
            to_renderer: Arc::new(|_| {}),
            area: AreaKey {
                namespace: None,
                key: key.clone(),
            },
            answer: Box::new(|_| Ok(())),
        });

        let mut writes_since_open = 0;
        let mut writes_before_open = 0;
        let mut saw_open = false;
        while let Some(task) = state.pop_next(&mut writes_since_open) {
            match task {
                NextTask::Write { .. } => {
                    if !saw_open {
                        writes_before_open += 1;
                    }
                }
                NextTask::Open(open) => {
                    assert_eq!(open.renderer, 2);
                    saw_open = true;
                    break;
                }
                _ => {}
            }
        }
        assert!(saw_open);
        assert_eq!(writes_before_open, MAX_WRITES_BEFORE_OPEN);

        // Finding 11: after `renderer_gone(42)`, a late `open(42)` is rejected immediately
        // and never leaves a dead entry in `LocalStorage::renderers`.
        let ctx = DomStorageContext::new(&Profile::in_memory()).unwrap();
        ctx.renderer_gone(42);
        let (tx, rx) = crossbeam_channel::bounded::<Option<OpenedStorageArea>>(1);
        let sink_msgs: Arc<Mutex<Vec<RendererMsg>>> = Arc::default();
        let sink_capture = Arc::clone(&sink_msgs);
        ctx.open(
            42,
            Arc::new(move |msg| sink_capture.lock().unwrap().push(msg)),
            StorageKind::Local,
            TabId(0),
            key.clone(),
            Box::new(move |opened| {
                let _ = tx.send(opened);
                Ok(())
            }),
        );
        // Dropped unanswered (sender disconnected) instead of opening the area.
        assert!(matches!(
            rx.recv_timeout(Duration::from_secs(2)),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected)
        ));

        // Another live renderer writes to the same origin; gone renderer 42 receives nothing.
        let (tx2, rx2) = crossbeam_channel::bounded::<Option<OpenedStorageArea>>(1);
        ctx.open(
            43,
            Arc::new(|_| {}),
            StorageKind::Local,
            TabId(0),
            key,
            Box::new(move |opened| {
                let _ = tx2.send(opened);
                Ok(())
            }),
        );
        let opened = rx2
            .recv_timeout(Duration::from_secs(2))
            .unwrap()
            .expect("live renderer opens");
        ctx.change(43, opened.area, set("live", "yes"), 1, url);
        ctx.close();
        assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
        assert!(sink_msgs.lock().unwrap().is_empty());
    }

    #[test]
    fn change_rejects_cross_origin_and_invalid_urls_without_mutating_or_broadcasting() {
        let ctx = DomStorageContext::new(&Profile::in_memory()).unwrap();
        let origin = url::Url::parse("https://a.example/").unwrap().origin();
        let key = StorageKey::of_frame(&origin, std::iter::empty());

        let open_for = |renderer: u64, sink: Arc<Mutex<Vec<RendererMsg>>>| {
            let (tx, rx) = crossbeam_channel::bounded::<Option<OpenedStorageArea>>(1);
            ctx.open(
                renderer,
                Arc::new(move |msg| sink.lock().unwrap().push(msg)),
                StorageKind::Local,
                TabId(0),
                key.clone(),
                Box::new(move |opened| {
                    let _ = tx.send(opened);
                    Ok(())
                }),
            );
            rx.recv_timeout(Duration::from_secs(2))
                .unwrap()
                .expect("storage area opens")
        };

        let sink1 = Arc::new(Mutex::new(Vec::new()));
        let sink2 = Arc::new(Mutex::new(Vec::new()));
        let opened1 = open_for(1, Arc::clone(&sink1));
        let _opened2 = open_for(2, Arc::clone(&sink2));

        let set_entry = |k: &str, v: &str| StorageChange::Set {
            key: protocol::BoundedStorageString::try_new(k).unwrap(),
            value: protocol::BoundedStorageString::try_new(v).unwrap(),
        };

        // Cross-origin, scheme-mismatch, javascript:, and unparseable URLs are refused.
        for bad in [
            "https://evil.example/page",
            "http://a.example/page",
            "javascript:alert(1)",
            "about:crash",
            "not-a-url",
        ] {
            let url = protocol::Unverified::new(BoundedUrl::try_new(bad).unwrap());
            ctx.change(1, opened1.area, set_entry("spoof", bad), 1, url);
        }

        // Valid same-origin HTTP(S), same-origin blob:, about:blank, and about:srcdoc pass.
        let valid_urls = [
            "https://a.example/page",
            "blob:https://a.example/11111111-2222-3333-4444-555555555555",
            "about:blank",
            "about:srcdoc",
        ];
        for (idx, valid) in valid_urls.iter().enumerate() {
            let url = protocol::Unverified::new(BoundedUrl::try_new(*valid).unwrap());
            ctx.change(
                1,
                opened1.area,
                set_entry(&format!("k{idx}"), valid),
                1,
                url,
            );
        }

        // Reopen on a third renderer to flush the storage thread and inspect persisted state.
        let opened3 = open_for(3, Arc::new(Mutex::new(Vec::new())));
        let items: Vec<(String, String)> = opened3
            .items
            .map(|wire| wire.decode().expect("decode opened storage items"))
            .unwrap_or_default();
        assert!(!items.iter().any(|(k, _)| k == "spoof"));
        for (idx, valid) in valid_urls.iter().enumerate() {
            let expected_key = format!("k{idx}");
            assert!(
                items.iter().any(|(k, v)| k == &expected_key && v == valid),
                "expected {expected_key}={valid} to persist: {items:?}"
            );
        }

        // Peer renderer received StorageAreaChanged broadcasts ONLY for the 4 valid URLs.
        let broadcast_urls: Vec<String> = sink2
            .lock()
            .unwrap()
            .iter()
            .filter_map(|msg| match msg {
                RendererMsg::StorageAreaChanged { url, .. } => Some(url.as_str().to_owned()),
                _ => None,
            })
            .collect();
        assert_eq!(broadcast_urls, valid_urls);

        ctx.close();
        assert!(ctx.closed_by(Instant::now() + Duration::from_secs(2)));
    }
}
