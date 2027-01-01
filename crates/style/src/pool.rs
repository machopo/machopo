//! Per-renderer lazy style worker pool (mirrors `compositor::RasterPool` and
//! Stylo's worker pool sizing): owned by each renderer instance rather than a
//! process-wide static so `--single-process` renderers stay isolated and
//! reclaim their workers on shutdown.

use std::sync::OnceLock;

use base::memory::{self, Part};

/// Stack size for each style worker thread (8 MiB, matching the default main
/// thread stack size on macOS/Linux so deep DOM / selector recursion never
/// overflows a worker's stack).
const STYLE_WORKER_STACK_BYTES: usize = 8 * 1024 * 1024;

/// Maximum automatic total style threads (1 main thread + 3 `StyleWorker`
/// threads): fits within typical desktop/Apple Silicon performance cores
/// without E-core stragglers or excess per-thread allocator arenas.
const MAX_AUTO_STYLE_THREADS: usize = 4;

/// Instance-owned lazy rayon worker pool for parallel style recalc.
///
/// Built lazily on the first parallel recalc when `num_threads > 1`. Values
/// `<= 1` run inline on the renderer main thread without spawning any workers.
pub struct StylePool {
    num_threads: usize,
    pool: OnceLock<Option<rayon::ThreadPool>>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<StylePool>();
};

impl StylePool {
    /// Default total style thread count (main thread + background workers) for
    /// a machine with `available_cores` logical cores: `(cores / 2).clamp(1, 4)`.
    #[inline]
    pub const fn default_num_threads_for(available_cores: usize) -> usize {
        let scaled = available_cores / 2;
        if scaled < 1 {
            1
        } else if scaled > MAX_AUTO_STYLE_THREADS {
            MAX_AUTO_STYLE_THREADS
        } else {
            scaled
        }
    }

    /// Default worker count for the current host.
    pub fn default_num_threads() -> usize {
        let cores = std::thread::available_parallelism().map_or(1, usize::from);
        Self::default_num_threads_for(cores)
    }

    /// Creates a lazy pool configured for `num_threads` workers. Values
    /// `<= 1` run inline on the main thread without spawning workers.
    pub fn new(num_threads: usize) -> Self {
        Self {
            num_threads,
            pool: OnceLock::new(),
        }
    }

    /// The configured worker count.
    #[inline]
    pub fn num_threads(&self) -> usize {
        self.num_threads
    }

    /// Whether the underlying worker pool has been initialized.
    #[inline]
    pub fn is_initialized(&self) -> bool {
        self.pool.get().is_some()
    }

    /// Returns the rayon background worker pool, building it lazily on first
    /// call when `num_threads > 1`. Spawns `num_threads - 1` background
    /// `StyleWorker` threads because the renderer main thread participates
    /// directly via `ThreadPool::in_place_scope`. Returns `None` when
    /// `num_threads <= 1` or if OS thread creation fails.
    pub(crate) fn get_or_init(&self) -> Option<&rayon::ThreadPool> {
        if self.num_threads <= 1 {
            return None;
        }
        let workers = self.num_threads.saturating_sub(1);
        self.pool
            .get_or_init(|| {
                #[expect(
                    clippy::arithmetic_side_effects,
                    reason = "worker index is below workers"
                )]
                let built = rayon::ThreadPoolBuilder::new()
                    .num_threads(workers)
                    .stack_size(STYLE_WORKER_STACK_BYTES)
                    .thread_name(|i| format!("StyleWorker{}", i + 1))
                    .start_handler(|_| memory::thread_is(Part::Style))
                    .build();
                match built {
                    Ok(pool) => Some(pool),
                    Err(error) => {
                        tracing::warn!(
                            "no style worker threads, styling on the main thread: {error}"
                        );
                        None
                    }
                }
            })
            .as_ref()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::StyleEngine;

    #[test]
    fn default_thread_count_scales_and_clamps() {
        assert_eq!(StylePool::default_num_threads_for(0), 1);
        assert_eq!(StylePool::default_num_threads_for(1), 1);
        assert_eq!(StylePool::default_num_threads_for(2), 1);
        assert_eq!(StylePool::default_num_threads_for(3), 1);
        assert_eq!(StylePool::default_num_threads_for(4), 2);
        assert_eq!(StylePool::default_num_threads_for(6), 3);
        assert_eq!(StylePool::default_num_threads_for(8), 4);
        assert_eq!(StylePool::default_num_threads_for(10), 4);
        assert_eq!(StylePool::default_num_threads_for(64), 4);
        assert!(StylePool::default_num_threads() >= 1);
        assert!(StylePool::default_num_threads() <= MAX_AUTO_STYLE_THREADS);
    }

    #[test]
    fn pool_is_lazy_and_spawns_named_workers_only_above_one_thread() {
        let single = StylePool::new(1);
        assert_eq!(single.num_threads(), 1);
        assert!(!single.is_initialized());
        assert!(single.get_or_init().is_none());
        assert!(!single.is_initialized());

        let zero = StylePool::new(0);
        assert!(zero.get_or_init().is_none());
        assert!(!zero.is_initialized());

        let pool = Arc::new(StylePool::new(2));
        assert_eq!(pool.num_threads(), 2);
        assert!(!pool.is_initialized());

        // `StyleEngine::new()` defaults to `None`; attaching `StylePool` keeps it lazy.
        let mut engine = StyleEngine::new();
        assert!(engine.pool().is_none());
        engine.set_pool(Some(Arc::clone(&pool)));
        assert!(engine.pool().is_some_and(|p| Arc::ptr_eq(p, &pool)));
        assert!(!pool.is_initialized());

        let worker_name = pool
            .get_or_init()
            .expect("2-thread pool initializes")
            .install(|| std::thread::current().name().unwrap_or("").to_owned());
        assert!(pool.is_initialized());
        assert!(
            worker_name.starts_with("StyleWorker"),
            "unexpected worker name {worker_name:?}"
        );
    }
}
