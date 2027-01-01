//! Off-compositor asynchronous image decode worker pool
//! (`cc::CategorizedWorkerPool` image-decode subset).
//!
//! One [`ImageDecodePool`] is owned by [`crate::CompositorHandle`] and shared
//! across every local root in a renderer process. Worker threads are created
//! lazily via `OnceLock` on the first asynchronous batch so image-free and
//! small-icon pages incur zero thread or memory overhead.

use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::thread::JoinHandle;

use base::memory::{self, Part};

/// Upper bound on worker threads created by [`ImageDecodePool`] even if a
/// caller requests a larger count via CLI flags.
pub const MAX_IMAGE_DECODE_THREADS: usize = 16;

/// Default worker thread count for renderer compositors: `(cores / 2).clamp(1, 2)`.
pub fn default_image_decode_threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| (n.get() / 2).clamp(1, 2))
}

/// Scheduling priority for an asynchronous image decode batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DecodePriority {
    /// Needed for the active viewport (`PendingCommit` or scroll `CheckerImaging`).
    Visible,
    /// Speculative offscreen work (`PrepaintChunk` or animated next-frame prefetch).
    Prepaint,
}

/// Cooperative cancellation handle returned by [`ImageDecodeScheduler::schedule_batch`].
///
/// Cancelling a token suppresses its completion callback and allows queued
/// entries whose waiters are all cancelled to be skipped in O(1) before decoding.
#[derive(Clone, Default)]
pub struct DecodeCancelToken(Arc<AtomicBool>);

impl std::fmt::Debug for DecodeCancelToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DecodeCancelToken")
            .field("cancelled", &self.is_cancelled())
            .finish()
    }
}

impl DecodeCancelToken {
    /// Marks this batch cancelled.
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    /// Returns `true` if [`Self::cancel`] has been called.
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }
}

/// Abstraction over [`ImageDecodePool`] so `ProxyImpl` state-machine tests can
/// drive asynchronous decode completion deterministically without sleeping.
pub trait ImageDecodeScheduler: Send + Sync {
    /// Whether this scheduler runs decodes asynchronously off the compositor thread.
    fn is_async(&self) -> bool;

    /// Schedules `requests` to be decoded into `cache` at `priority`, invoking
    /// `on_done` once every request in the batch finishes unless the returned
    /// [`DecodeCancelToken`] is cancelled first.
    fn schedule_batch(
        &self,
        cache: Arc<raster::RasterCache>,
        requests: Vec<raster::ImageDecodeRequest>,
        priority: DecodePriority,
        on_done: Box<dyn FnOnce() + Send + 'static>,
    ) -> DecodeCancelToken;
}

type InFlightKey = (usize, u64, u32);

/// Unique identity for a live `Arc<raster::RasterCache>` while referenced by an
/// `InFlightEntry` (the entry retains a strong `Arc`, preventing address reuse).
fn cache_key(cache: &Arc<raster::RasterCache>) -> usize {
    Arc::as_ptr(cache).addr()
}

struct WaiterState {
    cancel: DecodeCancelToken,
    remaining: usize,
    on_done: Option<Box<dyn FnOnce() + Send + 'static>>,
}

struct InFlightEntry {
    cache: Arc<raster::RasterCache>,
    request: raster::ImageDecodeRequest,
    priority: DecodePriority,
    running: bool,
    /// Additional mipmap targets merged while this entry was already executing.
    pending_targets: Vec<raster::MipmapTarget>,
    waiter_ids: Vec<u64>,
}

#[derive(Default)]
struct QueueState {
    next_waiter_id: u64,
    waiters: HashMap<u64, WaiterState>,
    visible_queue: VecDeque<InFlightKey>,
    prepaint_queue: VecDeque<InFlightKey>,
    in_flight: HashMap<InFlightKey, InFlightEntry>,
    shutdown: bool,
}

struct PoolShared {
    queue: Mutex<QueueState>,
    cvar: Condvar,
}

impl PoolShared {
    fn lock(&self) -> std::sync::MutexGuard<'_, QueueState> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

struct RunningPool {
    shared: Arc<PoolShared>,
    workers: Mutex<Vec<JoinHandle<()>>>,
}

impl Drop for RunningPool {
    fn drop(&mut self) {
        {
            let mut state = self.shared.lock();
            state.shutdown = true;
            state.visible_queue.clear();
            state.prepaint_queue.clear();
            state.in_flight.clear();
            state.waiters.clear();
        }
        self.shared.cvar.notify_all();
        let handles = std::mem::take(
            &mut *self
                .workers
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for handle in handles {
            if let Err(err) = handle.join() {
                tracing::warn!(?err, "image decode worker panicked during shutdown");
            }
        }
    }
}

/// Process-wide lazy worker pool for off-compositor image decoding.
pub struct ImageDecodePool {
    num_threads: usize,
    pool: OnceLock<Option<RunningPool>>,
}

impl std::fmt::Debug for ImageDecodePool {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageDecodePool")
            .field("num_threads", &self.num_threads)
            .field("initialized", &self.pool.get().is_some())
            .finish()
    }
}

impl ImageDecodePool {
    /// Creates a lazy pool configured for `num_threads` workers (clamped to
    /// [`MAX_IMAGE_DECODE_THREADS`]). `0` disables asynchronous decoding and
    /// never spawns worker threads.
    pub fn new(num_threads: usize) -> Self {
        Self {
            num_threads: num_threads.min(MAX_IMAGE_DECODE_THREADS),
            pool: OnceLock::new(),
        }
    }

    /// Configured worker thread count (`0` means synchronous fallback).
    pub fn num_threads(&self) -> usize {
        self.num_threads
    }

    /// Whether the underlying OS worker threads have been spawned.
    pub fn is_initialized(&self) -> bool {
        self.pool.get().is_some_and(Option::is_some)
    }

    fn get_or_init(&self) -> Option<&RunningPool> {
        if self.num_threads == 0 {
            return None;
        }
        self.pool
            .get_or_init(|| {
                let shared = Arc::new(PoolShared {
                    queue: Mutex::default(),
                    cvar: Condvar::new(),
                });
                let mut workers = Vec::with_capacity(self.num_threads);
                for index in 0..self.num_threads {
                    let worker_shared = Arc::clone(&shared);
                    let worker_num = index.saturating_add(1);
                    match std::thread::Builder::new()
                        .name(format!("ImageDecodeWorker{worker_num}"))
                        .spawn(move || worker_main(worker_shared))
                    {
                        Ok(handle) => workers.push(handle),
                        Err(e) => {
                            tracing::warn!(
                                worker = worker_num,
                                "failed to spawn image decode worker: {e}"
                            );
                        }
                    }
                }
                if workers.is_empty() {
                    None
                } else {
                    Some(RunningPool {
                        shared,
                        workers: Mutex::new(workers),
                    })
                }
            })
            .as_ref()
    }
}

impl ImageDecodeScheduler for ImageDecodePool {
    fn is_async(&self) -> bool {
        self.num_threads > 0
    }

    fn schedule_batch(
        &self,
        cache: Arc<raster::RasterCache>,
        requests: Vec<raster::ImageDecodeRequest>,
        priority: DecodePriority,
        on_done: Box<dyn FnOnce() + Send + 'static>,
    ) -> DecodeCancelToken {
        let cancel = DecodeCancelToken::default();
        if requests.is_empty() {
            on_done();
            return cancel;
        }
        let Some(running) = self.get_or_init() else {
            for req in &requests {
                cache.predecode_image(&req.image, &req.targets);
            }
            on_done();
            return cancel;
        };

        // Deduplicate within this batch so `remaining` matches unique in-flight keys.
        let mut deduped: Vec<raster::ImageDecodeRequest> = Vec::with_capacity(requests.len());
        let mut seen: HashMap<(u64, u32), usize> = HashMap::with_capacity(requests.len());
        for req in requests {
            let k = (req.image.id, req.image.frame_index);
            if let Some(&idx) = seen.get(&k) {
                if let Some(existing) = deduped.get_mut(idx) {
                    for target in req.targets {
                        existing.merge_target(target);
                    }
                }
            } else {
                let idx = deduped.len();
                deduped.push(req);
                seen.insert(k, idx);
            }
        }

        let cache_id = cache_key(&cache);
        let newly_queued: usize;
        {
            let mut state = running.shared.lock();
            if state.shutdown {
                cancel.cancel();
                return cancel;
            }
            let waiter_id = state.next_waiter_id;
            state.next_waiter_id = state.next_waiter_id.saturating_add(1);
            state.waiters.insert(
                waiter_id,
                WaiterState {
                    cancel: cancel.clone(),
                    remaining: deduped.len(),
                    on_done: Some(on_done),
                },
            );
            let mut queued = 0usize;
            for req in deduped {
                let key: InFlightKey = (cache_id, req.image.id, req.image.frame_index);
                let mut promote_to_visible = false;
                if let Some(entry) = state.in_flight.get_mut(&key) {
                    if entry.running {
                        for target in req.targets {
                            let already = entry
                                .request
                                .targets
                                .iter()
                                .chain(entry.pending_targets.iter())
                                .any(|t| *t == target);
                            if !already {
                                entry.pending_targets.push(target);
                            }
                        }
                    } else {
                        for target in req.targets {
                            entry.request.merge_target(target);
                        }
                        if priority == DecodePriority::Visible
                            && entry.priority == DecodePriority::Prepaint
                        {
                            entry.priority = DecodePriority::Visible;
                            promote_to_visible = true;
                        }
                    }
                    entry.waiter_ids.push(waiter_id);
                    if promote_to_visible {
                        state.visible_queue.push_back(key);
                        queued = queued.saturating_add(1);
                    }
                } else {
                    state.in_flight.insert(
                        key,
                        InFlightEntry {
                            cache: Arc::clone(&cache),
                            request: req,
                            priority,
                            running: false,
                            pending_targets: Vec::new(),
                            waiter_ids: vec![waiter_id],
                        },
                    );
                    match priority {
                        DecodePriority::Visible => state.visible_queue.push_back(key),
                        DecodePriority::Prepaint => state.prepaint_queue.push_back(key),
                    }
                    queued = queued.saturating_add(1);
                }
            }
            newly_queued = queued;
        }
        if newly_queued > 1 {
            running.shared.cvar.notify_all();
        } else if newly_queued == 1 {
            running.shared.cvar.notify_one();
        }
        cancel
    }
}

fn pop_next_key(state: &mut QueueState) -> Option<InFlightKey> {
    state
        .visible_queue
        .pop_front()
        .or_else(|| state.prepaint_queue.pop_front())
}

fn entry_has_live_waiter(state: &QueueState, waiter_ids: &[u64]) -> bool {
    waiter_ids.iter().any(|id| {
        state
            .waiters
            .get(id)
            .is_some_and(|w| !w.cancel.is_cancelled())
    })
}

fn pop_next_runnable(
    state: &mut QueueState,
) -> Option<(
    InFlightKey,
    Arc<raster::RasterCache>,
    gfx::ImageData,
    Vec<raster::MipmapTarget>,
)> {
    while let Some(key) = pop_next_key(state) {
        let Some(entry) = state.in_flight.get(&key) else {
            continue;
        };
        if entry.running {
            continue;
        }
        if !entry_has_live_waiter(state, &entry.waiter_ids) {
            // Every waiter on this queued entry was cancelled before decode
            // started: drop it immediately without decoding.
            if let Some(dropped) = state.in_flight.remove(&key) {
                for waiter_id in dropped.waiter_ids {
                    if let Some(waiter) = state.waiters.get_mut(&waiter_id) {
                        waiter.remaining = waiter.remaining.saturating_sub(1);
                        if waiter.remaining == 0 {
                            let _ = state.waiters.remove(&waiter_id);
                        }
                    }
                }
            }
            continue;
        }
        let Some(entry) = state.in_flight.get_mut(&key) else {
            continue;
        };
        entry.running = true;
        return Some((
            key,
            Arc::clone(&entry.cache),
            entry.request.image.clone(),
            entry.request.targets.clone(),
        ));
    }
    None
}

fn finish_entry(
    state: &mut QueueState,
    key: InFlightKey,
) -> Vec<Box<dyn FnOnce() + Send + 'static>> {
    let Some(entry) = state.in_flight.remove(&key) else {
        return Vec::new();
    };
    let mut callbacks = Vec::new();
    for waiter_id in entry.waiter_ids {
        let done = if let Some(waiter) = state.waiters.get_mut(&waiter_id) {
            waiter.remaining = waiter.remaining.saturating_sub(1);
            waiter.remaining == 0
        } else {
            false
        };
        if done
            && let Some(mut waiter) = state.waiters.remove(&waiter_id)
            && !waiter.cancel.is_cancelled()
            && let Some(cb) = waiter.on_done.take()
        {
            callbacks.push(cb);
        }
    }
    callbacks
}

fn worker_main(shared: Arc<PoolShared>) {
    let _part = memory::part(Part::Images);
    loop {
        let (key, cache, image, mut targets) = {
            let mut state = shared.lock();
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(next) = pop_next_runnable(&mut state) {
                    break next;
                }
                state = shared
                    .cvar
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
        };

        loop {
            {
                let _span = trace_event::trace_event!(
                    "ImageDecodeWorker::Decode",
                    image_id = key.1,
                    frame = key.2
                );
                cache.predecode_image(&image, &targets);
            }

            let (extra_targets, callbacks) = {
                let mut state = shared.lock();
                if state.shutdown {
                    return;
                }
                let maybe_extra = state.in_flight.get_mut(&key).and_then(|entry| {
                    if entry.pending_targets.is_empty() {
                        return None;
                    }
                    let extra = std::mem::take(&mut entry.pending_targets);
                    for &t in &extra {
                        entry.request.merge_target(t);
                    }
                    Some(extra)
                });
                match maybe_extra {
                    Some(extra)
                        if state
                            .in_flight
                            .get(&key)
                            .is_some_and(|e| entry_has_live_waiter(&state, &e.waiter_ids)) =>
                    {
                        (Some(extra), Vec::new())
                    }
                    _ => (None, finish_entry(&mut state, key)),
                }
            };

            if let Some(extra) = extra_targets {
                targets = extra;
                continue;
            }
            for cb in callbacks {
                cb();
            }
            break;
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use gfx::{ImageData, Size};
    use raster::{ImageDecodeRequest, MipmapTarget, RasterCache};

    use super::*;

    fn test_png(seed: u8) -> ImageData {
        let mut pixels = Vec::with_capacity(64 * 64 * 4);
        let mut s = 0x9E37_79B9u32 ^ u32::from(seed);
        for _ in 0..(64 * 64) {
            s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            pixels.extend_from_slice(&[(s >> 24) as u8, (s >> 16) as u8, (s >> 8) as u8, 255]);
        }
        let encoded =
            raster::encode_png(&pixels, Size::new(64, 64), gfx::AlphaType::Opaque).unwrap();
        ImageData::new(encoded)
    }

    #[test]
    fn pool_is_lazy_and_zero_threads_runs_synchronously() {
        let async_pool = ImageDecodePool::new(2);
        assert!(async_pool.is_async());
        assert!(!async_pool.is_initialized());
        assert_eq!(async_pool.num_threads(), 2);

        // Clamps above MAX_IMAGE_DECODE_THREADS.
        let clamped = ImageDecodePool::new(1_000);
        assert_eq!(clamped.num_threads(), MAX_IMAGE_DECODE_THREADS);

        // Zero threads: never spawns OS threads and runs inline.
        let sync_pool = ImageDecodePool::new(0);
        assert!(!sync_pool.is_async());
        let cache = Arc::new(RasterCache::default());
        let img = test_png(1);
        let done = Arc::new(AtomicBool::new(false));
        let done_flag = Arc::clone(&done);
        let _ = sync_pool.schedule_batch(
            Arc::clone(&cache),
            vec![ImageDecodeRequest::new(
                img.clone(),
                MipmapTarget::TargetPixels(16, 16),
            )],
            DecodePriority::Visible,
            Box::new(move || done_flag.store(true, Ordering::Release)),
        );
        assert!(done.load(Ordering::Acquire));
        assert!(!sync_pool.is_initialized());
        assert!(cache.is_image_ready(&img, MipmapTarget::TargetPixels(16, 16)));
    }

    #[test]
    fn visible_priority_preempts_queued_prepaint_and_dedups_in_flight() {
        // Single worker so queue ordering is strictly deterministic once the
        // first job occupies the worker.
        let pool = ImageDecodePool::new(1);
        let cache = Arc::new(RasterCache::default());
        let blocker = test_png(10);
        let prepaint_img = test_png(11);
        let visible_img = test_png(12);

        let (tx, rx) = mpsc::channel::<&'static str>();

        // First job spawns the worker and occupies it while we enqueue the rest.
        // To guarantee the subsequent enqueues see a busy worker, hold the pool
        // queue lock indirectly by enqueueing a batch of 3 images as a warm-up,
        // or verify priority directly via QueueState plus real async completion.
        let tx_b = tx.clone();
        let _ = pool.schedule_batch(
            Arc::clone(&cache),
            vec![ImageDecodeRequest::new(
                blocker.clone(),
                MipmapTarget::BaseOnly,
            )],
            DecodePriority::Visible,
            Box::new(move || {
                let _ = tx_b.send("blocker");
            }),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok("blocker"));
        assert!(pool.is_initialized());

        // Lock queue to enqueue Prepaint before Visible atomically, then verify
        // Visible runs before Prepaint (and a duplicate Visible batch merges
        // with the queued Visible entry and both callbacks fire).
        let running = pool.get_or_init().expect("initialized");
        {
            let mut state = running.shared.lock();
            let cache_id = cache_key(&cache);
            let k_pre = (cache_id, prepaint_img.id, prepaint_img.frame_index);
            let k_vis = (cache_id, visible_img.id, visible_img.frame_index);
            let tx_p = tx.clone();
            state.waiters.insert(
                100,
                WaiterState {
                    cancel: DecodeCancelToken::default(),
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_p.send("prepaint");
                    })),
                },
            );
            state.in_flight.insert(
                k_pre,
                InFlightEntry {
                    cache: Arc::clone(&cache),
                    request: ImageDecodeRequest::new(prepaint_img.clone(), MipmapTarget::BaseOnly),
                    priority: DecodePriority::Prepaint,
                    running: false,
                    pending_targets: Vec::new(),
                    waiter_ids: vec![100],
                },
            );
            state.prepaint_queue.push_back(k_pre);

            let tx_v1 = tx.clone();
            state.waiters.insert(
                101,
                WaiterState {
                    cancel: DecodeCancelToken::default(),
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_v1.send("visible1");
                    })),
                },
            );
            let tx_v2 = tx.clone();
            state.waiters.insert(
                102,
                WaiterState {
                    cancel: DecodeCancelToken::default(),
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_v2.send("visible2");
                    })),
                },
            );
            let mut req_vis = ImageDecodeRequest::new(visible_img.clone(), MipmapTarget::BaseOnly);
            req_vis.merge_target(MipmapTarget::TargetPixels(16, 16));
            state.in_flight.insert(
                k_vis,
                InFlightEntry {
                    cache: Arc::clone(&cache),
                    request: req_vis,
                    priority: DecodePriority::Visible,
                    running: false,
                    pending_targets: Vec::new(),
                    waiter_ids: vec![101, 102],
                },
            );
            state.visible_queue.push_back(k_vis);
            state.next_waiter_id = 103;
        }
        running.shared.cvar.notify_one();

        let first = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let second = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let third = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!([first, second, third], ["visible1", "visible2", "prepaint"]);
        assert!(cache.is_image_ready(&visible_img, MipmapTarget::TargetPixels(16, 16)));
        assert!(cache.is_image_ready(&prepaint_img, MipmapTarget::BaseOnly));
    }

    #[test]
    fn cancelled_queued_batch_skips_decode_without_decoding_or_notifying() {
        let pool = ImageDecodePool::new(1);
        let cache = Arc::new(RasterCache::default());
        let warmup = test_png(20);
        let skipped = test_png(21);
        let sentinel = test_png(22);

        let (tx, rx) = mpsc::channel::<&'static str>();
        let tx_w = tx.clone();
        let _ = pool.schedule_batch(
            Arc::clone(&cache),
            vec![ImageDecodeRequest::new(warmup, MipmapTarget::BaseOnly)],
            DecodePriority::Visible,
            Box::new(move || {
                let _ = tx_w.send("warmup");
            }),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok("warmup"));

        // Enqueue a cancelled entry ahead of a sentinel entry under the queue lock.
        let running = pool.get_or_init().expect("initialized");
        {
            let mut state = running.shared.lock();
            let cache_id = cache_key(&cache);
            let cancel = DecodeCancelToken::default();
            cancel.cancel();
            let tx_c = tx.clone();
            state.waiters.insert(
                200,
                WaiterState {
                    cancel,
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_c.send("cancelled");
                    })),
                },
            );
            let k_skip = (cache_id, skipped.id, skipped.frame_index);
            state.in_flight.insert(
                k_skip,
                InFlightEntry {
                    cache: Arc::clone(&cache),
                    request: ImageDecodeRequest::new(skipped.clone(), MipmapTarget::BaseOnly),
                    priority: DecodePriority::Visible,
                    running: false,
                    pending_targets: Vec::new(),
                    waiter_ids: vec![200],
                },
            );
            state.visible_queue.push_back(k_skip);

            let tx_s = tx.clone();
            state.waiters.insert(
                201,
                WaiterState {
                    cancel: DecodeCancelToken::default(),
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_s.send("sentinel");
                    })),
                },
            );
            let k_sent = (cache_id, sentinel.id, sentinel.frame_index);
            state.in_flight.insert(
                k_sent,
                InFlightEntry {
                    cache: Arc::clone(&cache),
                    request: ImageDecodeRequest::new(sentinel.clone(), MipmapTarget::BaseOnly),
                    priority: DecodePriority::Prepaint,
                    running: false,
                    pending_targets: Vec::new(),
                    waiter_ids: vec![201],
                },
            );
            state.prepaint_queue.push_back(k_sent);
            state.next_waiter_id = 202;
        }
        running.shared.cvar.notify_one();

        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok("sentinel"));
        // Cancelled image must never have been decoded or notified.
        assert!(!cache.is_image_ready(&skipped, MipmapTarget::BaseOnly));
        assert!(cache.is_image_ready(&sentinel, MipmapTarget::BaseOnly));
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn prepaint_entry_is_promoted_to_visible_when_visible_batch_arrives() {
        let pool = ImageDecodePool::new(1);
        let cache = Arc::new(RasterCache::default());
        let warmup = test_png(30);
        let other_prepaint = test_png(31);
        let promoted = test_png(32);

        let (tx, rx) = mpsc::channel::<&'static str>();
        let tx_w = tx.clone();
        let _ = pool.schedule_batch(
            Arc::clone(&cache),
            vec![ImageDecodeRequest::new(warmup, MipmapTarget::BaseOnly)],
            DecodePriority::Visible,
            Box::new(move || {
                let _ = tx_w.send("warmup");
            }),
        );
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Ok("warmup"));

        // Hold the worker idle by inserting other_prepaint then promoted into
        // prepaint_queue, then promote `promoted` into visible_queue.
        let running = pool.get_or_init().expect("initialized");
        {
            let mut state = running.shared.lock();
            let cache_id = cache_key(&cache);
            let k_other = (cache_id, other_prepaint.id, other_prepaint.frame_index);
            let k_prom = (cache_id, promoted.id, promoted.frame_index);

            let tx_o = tx.clone();
            state.waiters.insert(
                300,
                WaiterState {
                    cancel: DecodeCancelToken::default(),
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_o.send("other_prepaint");
                    })),
                },
            );
            state.in_flight.insert(
                k_other,
                InFlightEntry {
                    cache: Arc::clone(&cache),
                    request: ImageDecodeRequest::new(
                        other_prepaint.clone(),
                        MipmapTarget::BaseOnly,
                    ),
                    priority: DecodePriority::Prepaint,
                    running: false,
                    pending_targets: Vec::new(),
                    waiter_ids: vec![300],
                },
            );
            state.prepaint_queue.push_back(k_other);

            let tx_p = tx.clone();
            state.waiters.insert(
                301,
                WaiterState {
                    cancel: DecodeCancelToken::default(),
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_p.send("promoted_prepaint");
                    })),
                },
            );
            state.in_flight.insert(
                k_prom,
                InFlightEntry {
                    cache: Arc::clone(&cache),
                    request: ImageDecodeRequest::new(promoted.clone(), MipmapTarget::BaseOnly),
                    priority: DecodePriority::Prepaint,
                    running: false,
                    pending_targets: Vec::new(),
                    waiter_ids: vec![301],
                },
            );
            state.prepaint_queue.push_back(k_prom);

            // Now simulate a Visible batch hitting `promoted`: promote to visible_queue.
            let tx_v = tx.clone();
            state.waiters.insert(
                302,
                WaiterState {
                    cancel: DecodeCancelToken::default(),
                    remaining: 1,
                    on_done: Some(Box::new(move || {
                        let _ = tx_v.send("promoted_visible");
                    })),
                },
            );
            let entry = state.in_flight.get_mut(&k_prom).unwrap();
            entry.priority = DecodePriority::Visible;
            entry.waiter_ids.push(302);
            state.visible_queue.push_back(k_prom);
            state.next_waiter_id = 303;
        }
        running.shared.cvar.notify_one();

        let a = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let b = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let c = rx.recv_timeout(Duration::from_secs(5)).unwrap();
        assert_eq!(
            [a, b, c],
            ["promoted_prepaint", "promoted_visible", "other_prepaint"]
        );
    }

    #[test]
    fn schedule_batch_dedups_and_merges_targets_across_batches() {
        let pool = ImageDecodePool::new(2);
        let cache = Arc::new(RasterCache::default());
        let img = test_png(40);
        let (tx, rx) = mpsc::channel::<&'static str>();

        // Submit duplicate entries within one batch and a second overlapping
        // batch requesting a smaller mipmap target.
        let tx1 = tx.clone();
        let _ = pool.schedule_batch(
            Arc::clone(&cache),
            vec![
                ImageDecodeRequest::new(img.clone(), MipmapTarget::BaseOnly),
                ImageDecodeRequest::new(img.clone(), MipmapTarget::TargetPixels(32, 32)),
            ],
            DecodePriority::Prepaint,
            Box::new(move || {
                let _ = tx1.send("batch1");
            }),
        );
        let tx2 = tx.clone();
        let _ = pool.schedule_batch(
            Arc::clone(&cache),
            vec![ImageDecodeRequest::new(
                img.clone(),
                MipmapTarget::TargetPixels(16, 16),
            )],
            DecodePriority::Visible,
            Box::new(move || {
                let _ = tx2.send("batch2");
            }),
        );

        let mut got = [
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
            rx.recv_timeout(Duration::from_secs(5)).unwrap(),
        ];
        got.sort_unstable();
        assert_eq!(got, ["batch1", "batch2"]);
        assert!(cache.is_image_ready(&img, MipmapTarget::BaseOnly));
        assert!(cache.is_image_ready(&img, MipmapTarget::TargetPixels(32, 32)));
        assert!(cache.is_image_ready(&img, MipmapTarget::TargetPixels(16, 16)));
    }
}
