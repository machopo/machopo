//! What this process's Rust memory is used for: a ledger by what each thread
//! was doing as it asked for it ([`part`]). A block belongs to one part,
//! whatever thread frees it, so the parts add up to all of it. The `allocator`
//! crate keeps the ledger, when the process is asked to
//! (`MACHOPO_MEMORY_PARTS=1`); here are what a thread says it does, and the
//! sums.

use std::cell::Cell;
use std::marker::PhantomData;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
use std::time::Duration;

/// What memory is for, by what a page is made of rather than by which crate
/// makes it: another implementation of layout is still layout.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum Part {
    /// What no one said.
    Other,
    Ipc,
    /// The DOM and its API, what script has them make too.
    Dom,
    /// What it takes to run script. What script itself makes isn't Rust's: V8
    /// has it, and says how much.
    Script,
    StyleSheets,
    Style,
    Layout,
    Paint,
    Text,
    Fonts,
    Images,
    Compositing,
    Raster,
    Canvas,
    Media,
    Network,
    HttpCache,
    Decompression,
    /// What pages and the browser keep between visits, but for the cache.
    Storage,
    Viz,
    Ui,
    /// Kept for DevTools, or whatever else drives the browser as it does: not
    /// there when nothing does.
    DevTools,
}

impl Part {
    /// Every part, each at its own number.
    pub const ALL: [Part; 22] = [
        Part::Other,
        Part::Ipc,
        Part::Dom,
        Part::Script,
        Part::StyleSheets,
        Part::Style,
        Part::Layout,
        Part::Paint,
        Part::Text,
        Part::Fonts,
        Part::Images,
        Part::Compositing,
        Part::Raster,
        Part::Canvas,
        Part::Media,
        Part::Network,
        Part::HttpCache,
        Part::Decompression,
        Part::Storage,
        Part::Viz,
        Part::Ui,
        Part::DevTools,
    ];

    /// For a person to read.
    pub fn name(self) -> &'static str {
        match self {
            Part::Other => "Other",
            Part::Ipc => "IPC",
            Part::Dom => "DOM",
            Part::Script => "Script",
            Part::StyleSheets => "Style sheets",
            Part::Style => "Style",
            Part::Layout => "Layout",
            Part::Paint => "Paint",
            Part::Text => "Text",
            Part::Fonts => "Fonts",
            Part::Images => "Images",
            Part::Compositing => "Compositing",
            Part::Raster => "Raster",
            Part::Canvas => "Canvas",
            Part::Media => "Media",
            Part::Network => "Network",
            Part::HttpCache => "HTTP cache",
            Part::Decompression => "Decompression",
            Part::Storage => "Storage",
            Part::Viz => "Viz",
            Part::Ui => "UI",
            Part::DevTools => "DevTools",
        }
    }
}

const PARTS: usize = Part::ALL.len();

/// What a thread keeps: what it is doing, and which [`Shard`] is its own.
struct Local {
    part: Cell<Part>,
    shard: Cell<usize>,
}

thread_local! {
    // Made without running anything, and nothing to drop: the allocator reads
    // it in a thread's first allocation and in its last.
    static LOCAL: Local = const {
        Local {
            part: Cell::new(Part::Other),
            shard: Cell::new(NO_SHARD),
        }
    };
}

/// One thread's sums, which only it writes: threads that allocate at the same
/// time don't wait for each other's cache line. One that frees what another
/// asked for goes below zero; the sum over all the shards is right.
#[repr(align(128))]
struct Shard([AtomicIsize; PARTS]);

/// The last is shared by every thread after the first 127. Those add to it
/// atomically: slower, and as exact.
const SHARDS: usize = 128;
const SHARED: usize = SHARDS - 1;
const NO_SHARD: usize = usize::MAX;

static LEDGER: [Shard; SHARDS] = [const { Shard([const { AtomicIsize::new(0) }; PARTS]) }; SHARDS];
static THREADS: AtomicUsize = AtomicUsize::new(0);
static KEPT: AtomicBool = AtomicBool::new(false);

/// Until this is dropped, what its thread asks for is a [`part`]'s. Drop the
/// inner of two first, as scopes do. Not `Send`, and not to be held over an
/// `.await`, where the thread runs other tasks: a runtime whose tasks are all
/// one part's says so with [`thread_is`], for each of its threads.
#[must_use = "the part ends as this is dropped"]
pub struct InPart {
    before: Part,
    _of_this_thread: PhantomData<*const ()>,
}

/// From here until what it gives is dropped, this thread does `part`; then
/// again what it did before.
#[inline]
pub fn part(part: Part) -> InPart {
    InPart {
        before: LOCAL.with(|local| local.part.replace(part)),
        _of_this_thread: PhantomData,
    }
}

impl Drop for InPart {
    #[inline]
    fn drop(&mut self) {
        LOCAL.with(|local| local.part.set(self.before));
    }
}

/// All this thread does is `part`, but where something says otherwise: for a
/// pool's threads, which have no scope around their work.
pub fn thread_is(part: Part) {
    LOCAL.with(|local| local.part.set(part));
}

/// How long a thread has nothing to do before it gives back what its allocator
/// keeps for it ([`collect_thread`]): a shorter sleep would have it ask for the
/// same again (Chromium's `kPurgeThreadCacheIdleDelay`).
pub const IDLE: Duration = Duration::from_secs(1);

static COLLECTOR: OnceLock<fn()> = OnceLock::new();

/// What [`collect_thread`] does, from now on: the executable's allocator's. The
/// first is kept.
pub fn set_collector(collect: fn()) {
    let _ = COLLECTOR.set(collect);
}

/// Gives the system back what the allocator keeps for this thread and has no use
/// for (Chromium's `ThreadCache::PurgeCurrentThread`). Only the thread itself
/// can: what others freed of it stays until it next allocates, which a thread
/// that sleeps doesn't. For one that has slept for [`IDLE`], once.
pub fn collect_thread() {
    if let Some(collect) = COLLECTOR.get() {
        collect();
    }
}

/// The allocator keeps the ledger from now on. For the allocator, before it
/// gives out its first block.
pub fn keep() {
    KEPT.store(true, Ordering::Relaxed);
}

/// This thread got a block of `bytes`. For the allocator, as the two below.
/// Gives the number of the part it is charged to, to be given back with it.
#[inline]
pub fn allocated(bytes: usize) -> u8 {
    LOCAL.with(|local| {
        let part = local.part.get() as u8;
        charge(local, part, bytes.cast_signed());
        part
    })
}

/// A block of `bytes` charged to `part` is freed, by whatever thread.
#[inline]
pub fn freed(part: u8, bytes: usize) {
    LOCAL.with(|local| charge(local, part, bytes.cast_signed().wrapping_neg()));
}

/// A block charged to `part` went from one size to another. It stays that
/// part's, whatever this thread does now.
#[inline]
pub fn resized(part: u8, from: usize, to: usize) {
    LOCAL.with(|local| {
        let change = to.cast_signed().wrapping_sub(from.cast_signed());
        charge(local, part, change);
    });
}

/// The sums wrap rather than panic, in the allocator; they can't get there, as
/// no more is ever in use than there are addresses. A number that is no part's
/// is a block someone wrote past the end of, and isn't counted.
#[inline]
fn charge(local: &Local, part: u8, bytes: isize) {
    let mut shard = local.shard.get();
    if shard == NO_SHARD {
        shard = next_shard();
        local.shard.set(shard);
    }
    let Some(sum) = LEDGER
        .get(shard)
        .and_then(|shard| shard.0.get(usize::from(part)))
    else {
        return;
    };
    if shard == SHARED {
        #[expect(clippy::disallowed_methods, reason = "wraps, as said above")]
        sum.fetch_add(bytes, Ordering::Relaxed);
    } else {
        let now = sum.load(Ordering::Relaxed).wrapping_add(bytes);
        sum.store(now, Ordering::Relaxed);
    }
}

#[cold]
fn next_shard() -> usize {
    #[expect(
        clippy::disallowed_methods,
        reason = "one for each thread ever started, which won't be 2^64"
    )]
    THREADS.fetch_add(1, Ordering::Relaxed).min(SHARED)
}

/// What the parts have, in bytes as they were asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Usage([isize; PARTS]);

impl Usage {
    /// Each part's at its number, as another process says it.
    pub fn new(parts: [isize; PARTS]) -> Self {
        Self(parts)
    }

    pub fn of(&self, part: Part) -> isize {
        self.0.get(usize::from(part as u8)).copied().unwrap_or(0)
    }

    pub fn total(&self) -> isize {
        self.0.iter().fold(0, |sum, part| sum.wrapping_add(*part))
    }
}

/// What each part has now, or `None` where no ledger is kept. The threads
/// don't stop for it: what they ask for and free meanwhile may be in it in
/// part, and a part may be a little below zero.
pub fn usage() -> Option<Usage> {
    if !KEPT.load(Ordering::Relaxed) {
        return None;
    }
    let mut parts = [0_isize; PARTS];
    for shard in &LEDGER {
        for (sum, of_thread) in parts.iter_mut().zip(&shard.0) {
            *sum = sum.wrapping_add(of_thread.load(Ordering::Relaxed));
        }
    }
    Some(Usage(parts))
}

#[cfg(test)]
mod tests {
    use super::*;

    // The ledger is the process's and the tests run at once: each has parts of
    // its own, which no other test names.

    fn now(part: Part) -> isize {
        keep();
        usage().expect("kept").of(part)
    }

    fn current() -> Part {
        LOCAL.with(|local| local.part.get())
    }

    #[test]
    fn each_part_is_at_its_number() {
        for (number, part) in Part::ALL.into_iter().enumerate() {
            assert_eq!(usize::from(part as u8), number, "{part:?}");
        }
    }

    #[test]
    fn the_innermost_part_is_charged_and_the_outer_one_comes_back() {
        let of_layout = allocated_in(Part::Layout, || {
            let inner = allocated_in(Part::Images, || allocated(3));
            assert_eq!(inner, Part::Images as u8);
            allocated(10)
        });
        assert_eq!(of_layout, Part::Layout as u8);
        assert_eq!(current(), Part::Other);
        assert_eq!(now(Part::Layout), 10);
        assert_eq!(now(Part::Images), 3);
    }

    fn allocated_in<R>(of: Part, work: impl FnOnce() -> R) -> R {
        let _part = part(of);
        work()
    }

    #[test]
    fn a_thread_does_its_part_but_for_what_has_one_of_its_own() {
        std::thread::spawn(|| {
            thread_is(Part::Media);
            assert_eq!(
                allocated_in(Part::Canvas, || allocated(5)),
                Part::Canvas as u8
            );
            assert_eq!(allocated(7), Part::Media as u8);
        })
        .join()
        .expect("joined");
        assert_eq!(now(Part::Media), 7);
        assert_eq!(now(Part::Canvas), 5);
        // No other thread's.
        assert_eq!(current(), Part::Other);
    }

    #[test]
    fn a_panic_ends_the_part() {
        let panicked = std::panic::catch_unwind(|| {
            let _part = part(Part::Dom);
            assert_eq!(current(), Part::Dom);
            panic!("in a part");
        });
        assert!(panicked.is_err());
        assert_eq!(current(), Part::Other);
    }

    #[test]
    fn what_another_thread_frees_or_resizes_is_still_the_parts() {
        let of = allocated_in(Part::Fonts, || allocated(100));
        std::thread::spawn(move || {
            let _part = part(Part::Text);
            resized(of, 100, 250);
            assert_eq!(now(Part::Fonts), 250);
            resized(of, 250, 40);
            assert_eq!(now(Part::Fonts), 40);
            freed(of, 40);
        })
        .join()
        .expect("joined");
        assert_eq!(now(Part::Fonts), 0);
        assert_eq!(now(Part::Text), 0);
    }

    #[test]
    fn it_is_exact_with_more_threads_than_shards() {
        const THREADS: usize = SHARDS + 32;
        // All of them at once, so that those that share a shard meet there.
        let start = std::sync::Barrier::new(THREADS);
        std::thread::scope(|scope| {
            for thread in 0..THREADS {
                let start = &start;
                scope.spawn(move || {
                    let _part = part(Part::Raster);
                    start.wait();
                    for _ in 0..1_000 {
                        let of = allocated(thread + 1);
                        allocated(1);
                        freed(of, thread + 1);
                    }
                });
            }
        });
        assert_eq!(now(Part::Raster), THREADS.cast_signed() * 1_000);
    }

    #[test]
    fn a_number_that_is_no_parts_is_not_counted() {
        keep();
        // The same way, so that they don't make up for each other.
        resized(u8::MAX, 0, 1 << 40);
        resized(PARTS as u8, 0, 1 << 40);
        let total = usage().expect("kept").total();
        assert!(total.unsigned_abs() < 1 << 30, "{total}");
    }

    #[test]
    fn the_total_is_every_parts() {
        let mut parts = [0; PARTS];
        for (number, part) in parts.iter_mut().enumerate() {
            *part = number.cast_signed() + 1;
        }
        assert_eq!(Usage(parts).total(), 253);
    }
}
