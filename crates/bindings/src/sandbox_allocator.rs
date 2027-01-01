//! The memory V8 needs inside its sandbox: every `ArrayBuffer`'s bytes, and a
//! few arrays of its own (Chromium's `gin::ArrayBufferAllocator`, over
//! PartitionAlloc). V8's default says itself that production should replace
//! it: one lock for the process, held while a buffer is zeroed, and a freed
//! chunk's pages always go back to the system, to be asked for again.
//!
//! This one reserves a part of the sandbox and divides it in shards, each
//! with a lock of its own. A thread takes from its own shard first, so
//! workers don't wait for each other; a buffer goes back to the shard it is
//! of, whichever thread frees it. The lock is held for the bookkeeping only
//! (`blocks`), never for zeroing or a system call.
//!
//! V8 frees many buffers at once, after a GC, and a page that makes them goes
//! on: what is freed is kept, and a thread gives back what no one used for a
//! while (`reclaim`; PartitionAlloc's `MemoryReclaimer`, libpas's scavenger).
//!
//! V8's sandbox assumes that a page may write anything in it at any time. The
//! bookkeeping is outside, and nothing of it is read back from the memory.
//! What V8 gives back is checked: V8 keeps a few of these addresses in its
//! heap, where a page that broke V8 may write others. All it gets by that is
//! two buffers in the same place, both in the sandbox.

mod blocks;

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use base::memory_dump::{self, Amount, Answer, MemoryDumpProvider, Source};
use blocks::{Blocks, CHUNK, GRANULE};

/// More than the threads that usually make buffers at the same time.
const SHARDS: usize = 16;
/// A shard's bytes, and so the longest buffer's (Chromium's is 2 GiB). All of
/// them take a sixteenth of the sandbox: WebAssembly's memories, 8 GiB of it
/// each, need the rest.
const SHARD: usize = 4 << 30;
/// The least a shard is worth reserving for, where the sandbox has less room
/// than usual (a system with few addresses).
const LEAST_SHARD: usize = 64 << 20;
/// The free bytes that are kept however long, all shards together.
const KEEP: usize = 64 << 20;
/// How often more than that is looked through: what no one used from one time
/// to the next goes back to the system. A busy page's GCs are closer together
/// (PartitionAlloc's shortest interval).
const RECLAIM_EVERY: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 4000 });
/// The most given back in one system call, 4 MiB: no thread gets new memory
/// for the process meanwhile.
const GIVE_BACK: u32 = CHUNK * 4;
/// How far a shard's count of its free bytes may be from what it told `kept`:
/// threads that make small buffers don't share a cache line for it.
const TELL: usize = 1 << 20;

static ALLOCATOR: OnceLock<SandboxAllocator> = OnceLock::new();

/// Makes it V8's, once V8 is initialized and before the first isolate. V8
/// keeps its own where the sandbox has no room for it.
pub(crate) fn install() {
    let Some(allocator) = SandboxAllocator::reserve() else {
        tracing::warn!("no room in V8's sandbox for its buffers' allocator: V8 uses its own");
        return;
    };
    if ALLOCATOR.set(allocator).is_err() {
        return;
    }
    // Never dropped: it is asked for as long as the process runs, as the
    // allocator is there.
    std::mem::forget(memory_dump::register(Arc::new(Buffers)));
    // SAFETY: the functions are what `InSandboxAllocator` asks for: `allocate`
    // gives memory in the sandbox that is no one else's until it is freed,
    // zeroed when asked (`Shard::allocate`); all may be called on any thread,
    // for as long as the process runs (`ALLOCATOR` is a static). V8 is
    // initialized and has no isolate yet, as the caller promises.
    unsafe {
        v8::machopo::set_in_sandbox_allocator(v8::machopo::InSandboxAllocator {
            allocate,
            free,
            out_of_memory: crate::oom::out_of_sandbox_memory,
        });
    }
}

extern "C" fn allocate(length: usize, zeroed: bool) -> *mut c_void {
    ALLOCATOR
        .get()
        .and_then(|allocator| allocator.allocate(length, zeroed))
        .map_or(std::ptr::null_mut(), |data| data.cast().as_ptr())
}

extern "C" fn free(data: *mut c_void) {
    if let (Some(allocator), Some(data)) = (ALLOCATOR.get(), NonNull::new(data)) {
        allocator.free(data.addr().get());
    }
}

/// The buffers' bytes in the process's memory dumps, all isolates' together:
/// `ALLOCATOR`'s.
struct Buffers;

impl MemoryDumpProvider for Buffers {
    fn on_memory_dump(&self, answer: Answer) {
        if let Some(allocator) = ALLOCATOR.get() {
            answer.give(&[(Source::ArrayBuffers, allocator.amount())]);
        }
    }
}

struct SandboxAllocator {
    /// Where the first shard starts; the others follow it.
    base: NonNull<u8>,
    /// Each shard's bytes.
    shard: usize,
    shards: [Shard; SHARDS],
    /// The free bytes that are committed, as the shards told.
    kept: AtomicUsize,
    /// Whether a thread runs `reclaim`.
    reclaiming: AtomicBool,
}

// SAFETY: `base` is only where the reservation starts: memory in it is reached
// through the block that `Blocks` handed out, one owner each.
unsafe impl Send for SandboxAllocator {}
// SAFETY: as above; the shards are behind their locks.
unsafe impl Sync for SandboxAllocator {}

struct Shard(Mutex<State>);

struct State {
    blocks: Blocks,
    /// The bytes of its that `SandboxAllocator::kept` has.
    told: usize,
    /// The least that was free and committed since `reclaim` last looked: so
    /// much no one needed.
    unused: u32,
}

impl SandboxAllocator {
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "SHARD * SHARDS is 64 GiB, and shard is no more than SHARD"
    )]
    fn reserve() -> Option<Self> {
        let chunk = CHUNK as usize * GRANULE;
        let mut shard = SHARD;
        let base = loop {
            if let Some(base) = v8::machopo::reserve_sandbox_pages(shard * SHARDS, chunk) {
                break base;
            }
            shard /= 2;
            if shard < LEAST_SHARD {
                return None;
            }
        };
        let granules = u32::try_from(shard / GRANULE).ok()?;
        Some(Self {
            base: base.cast(),
            shard,
            shards: std::array::from_fn(|_| {
                Shard(Mutex::new(State {
                    blocks: Blocks::new(granules),
                    told: 0,
                    unused: 0,
                }))
            }),
            kept: AtomicUsize::new(0),
            reclaiming: AtomicBool::new(false),
        })
    }

    /// What V8 has of it, and that with what is committed and free.
    fn amount(&self) -> Amount {
        let (mut in_use, mut held) = (0_u64, 0_u64);
        for shard in &self.shards {
            let state = shard.lock();
            let used = bytes(state.blocks.used_len()) as u64;
            in_use = in_use.saturating_add(used);
            held = held
                .saturating_add(used)
                .saturating_add(bytes(state.blocks.dirty_len()) as u64);
        }
        Amount::new(in_use, held)
    }

    /// `length` bytes, in this thread's shard if it has them.
    fn allocate(&self, length: usize, zeroed: bool) -> Option<NonNull<u8>> {
        if length > self.shard {
            return None;
        }
        let len = u32::try_from(length.div_ceil(GRANULE)).ok()?.max(1);
        let mine = thread_shard();
        (mine..SHARDS)
            .chain(0..mine)
            .find_map(|shard| self.allocate_in(shard, len, zeroed))
    }

    fn allocate_in(&self, shard: usize, len: u32, zeroed: bool) -> Option<NonNull<u8>> {
        let state = self.shards.get(shard)?;
        // (A `let` of its own: the lock isn't held while it is zeroed.)
        let start = state.lock().take_dirty(len);
        if let Some(start) = start {
            let data = self.at(shard, start);
            if zeroed {
                // SAFETY: the block is `len` granules of the shard, committed,
                // and this call's alone until V8 has it.
                unsafe { data.write_bytes(0, bytes(len)) };
            }
            return Some(data);
        }
        let (start, taken) = state.lock().blocks.take_clean(len)?;
        let data = self.at(shard, start);
        let (pages, size) = (data.cast(), bytes(taken));
        // SAFETY: whole pages of the reservation, this call's alone, which no
        // one uses yet.
        let commit = || unsafe { v8::machopo::commit_sandbox_pages(pages, size) };
        // (The system may have some without what is kept here.)
        if !commit() && !(self.give_back_all() && commit()) {
            // V8 collects its garbage and tries again, then throws or ends
            // the process.
            let back = state.lock().blocks.release_clean(start);
            debug_assert!(back, "taken above");
            return None;
        }
        // Just committed, it is zeros.
        state.lock().blocks.trim(start, len);
        Some(data)
    }

    /// Takes the block at `address` back.
    fn free(&'static self, address: usize) {
        let place = address
            .checked_sub(self.base.addr().get())
            .and_then(|offset| {
                let start = offset.checked_rem(self.shard)?;
                let start = start.is_multiple_of(GRANULE).then_some(start / GRANULE)?;
                Some((offset.checked_div(self.shard)?, u32::try_from(start).ok()?))
            });
        let released = place.is_some_and(|(shard, start)| {
            let Some(shard) = self.shards.get(shard) else {
                return false;
            };
            let mut state = shard.lock();
            let released = state.blocks.release_dirty(start);
            state.tell(&self.kept);
            released
        });
        // V8's heap is broken, or V8 or this has a bug. (It is called through
        // `free`, where a panic ends the process.)
        assert!(released, "V8 frees what it was given, once");
        if self.should_reclaim() {
            let thread = std::thread::Builder::new().name("BufferReclaimer".into());
            if thread.spawn(|| self.reclaim()).is_err() {
                self.give_back_all();
                self.reclaiming.store(false, Ordering::SeqCst);
            }
        }
    }

    /// Whether the caller is to `reclaim`: there is more than is kept, and no
    /// thread does yet.
    fn should_reclaim(&self) -> bool {
        // (`SeqCst`, as in `reclaim` and `tell`: a thread that stops sees what
        // was freed before it said so, or who freed it sees that it stopped.)
        self.kept.load(Ordering::SeqCst) > KEEP
            && !self.reclaiming.load(Ordering::SeqCst)
            && !self.reclaiming.swap(true, Ordering::SeqCst)
    }

    /// Gives back to the system what no one uses, until no more than is kept
    /// is left, or the rest isn't worth it and no one touches it.
    fn reclaim(&self) {
        loop {
            std::thread::sleep(RECLAIM_EVERY);
            let goes_on = self.give_back_unused();
            if goes_on && self.kept.load(Ordering::SeqCst) > KEEP {
                continue;
            }
            self.reclaiming.store(false, Ordering::SeqCst);
            if !goes_on || !self.should_reclaim() {
                return;
            }
        }
    }

    /// Gives back what wasn't used since the last time, but for what is kept;
    /// whether the next time may find more.
    fn give_back_unused(&self) -> bool {
        let mut more = false;
        for (index, shard) in self.shards.iter().enumerate() {
            let mut unused = {
                let state = shard.lock();
                // Some was freed since the least there was.
                more |= state.blocks.dirty_len() > state.unused;
                state.unused
            };
            while let Some(over) = self.kept.load(Ordering::Relaxed).checked_sub(KEEP)
                && let over = u32::try_from(over / GRANULE).unwrap_or(u32::MAX)
                && let Some(given) = self.give_back(index, unused.min(over))
            {
                unused = unused.saturating_sub(given);
                more = true;
            }
            let mut state = shard.lock();
            state.unused = state.blocks.dirty_len();
        }
        more
    }

    /// Gives back all that is free; whether there was any.
    fn give_back_all(&self) -> bool {
        let mut any = false;
        for index in 0..SHARDS {
            while self.give_back(index, u32::MAX).is_some() {
                any = true;
            }
        }
        any
    }

    /// Gives pages of a shard's longest free block back to the system, `most`
    /// at most: how much. `None` when the shard has none that is worth it, or
    /// the system won't.
    fn give_back(&self, index: usize, most: u32) -> Option<u32> {
        let shard = self.shards.get(index)?;
        let (start, len) = shard.lock().blocks.take_pages(most.min(GIVE_BACK))?;
        let data = self.at(index, start);
        // SAFETY: whole pages of the reservation, committed, and this call's
        // alone: V8 gave back all of the blocks they were.
        let given = unsafe { v8::machopo::decommit_sandbox_pages(data.cast(), bytes(len)) };
        let mut state = shard.lock();
        let back = if given {
            state.blocks.release_clean(start)
        } else {
            // Linux has a limit of mappings, for one: they stay ours.
            state.blocks.release_dirty(start)
        };
        debug_assert!(back, "taken for this");
        state.tell(&self.kept);
        given.then_some(len)
    }

    /// The address of a shard's granule.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "shard < SHARDS and start is in the shard, so it is in the reservation"
    )]
    fn at(&self, shard: usize, start: u32) -> NonNull<u8> {
        // SAFETY: a place in the reservation, as above, which no object spans
        // the end of.
        unsafe { self.base.add(shard * self.shard + bytes(start)) }
    }
}

impl Shard {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl State {
    fn take_dirty(&mut self, len: u32) -> Option<u32> {
        let start = self.blocks.take_dirty(len)?;
        self.unused = self.unused.min(self.blocks.dirty_len());
        Some(start)
    }

    /// Tells `kept` how much is free here, once it changed enough.
    fn tell(&mut self, kept: &AtomicUsize) {
        let free = bytes(self.blocks.dirty_len());
        if free.abs_diff(self.told) < TELL {
            return;
        }
        // (Two shards' changes may cross: the sum is right after both.)
        #[expect(
            clippy::disallowed_methods,
            reason = "the sum of what the shards have, no more than the reservation"
        )]
        kept.fetch_add(free.wrapping_sub(self.told), Ordering::SeqCst);
        self.told = free;
    }
}

/// `len` granules in bytes.
fn bytes(len: u32) -> usize {
    // Less than 2^32 granules of 2^6 bytes, on 64 bits.
    len as usize * GRANULE
}

/// This thread's shard: each new thread's is the next.
fn thread_shard() -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    thread_local!(static MINE: Cell<Option<usize>> = const { Cell::new(None) });
    MINE.get().unwrap_or_else(|| {
        #[expect(
            clippy::disallowed_methods,
            reason = "wrapping is fine: it only spreads the threads"
        )]
        let mine = NEXT.fetch_add(1, Ordering::Relaxed) % SHARDS;
        MINE.set(Some(mine));
        mine
    })
}

#[cfg(test)]
mod tests {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::time::Instant;

    use super::*;

    /// One of the test's own, beside V8's.
    fn own() -> &'static SandboxAllocator {
        crate::initialize();
        let own = SandboxAllocator::reserve().expect("V8's sandbox has room");
        Box::leak(Box::new(own))
    }

    impl SandboxAllocator {
        /// So many bytes in so many buffers, written.
        fn fill(&self, all: usize, each: usize) -> Vec<usize> {
            (0..all / each)
                .map(|_| {
                    let data = self.allocate(each, false).unwrap();
                    // SAFETY: ours, `each` long.
                    unsafe { data.write_bytes(1, each) };
                    data.addr().get()
                })
                .collect()
        }

        fn kept_exactly(&self) -> usize {
            let shards = self.shards.iter();
            shards
                .map(|shard| bytes(shard.lock().blocks.dirty_len()))
                .sum()
        }
    }

    #[test]
    fn v8_has_it() {
        crate::initialize();
        let allocator = ALLOCATOR.get().expect("V8's sandbox has room");
        let mut data = crate::V8PerIsolateData::new();
        let store = v8::ArrayBuffer::new_backing_store(data.isolate(), 1000);
        let at = store.data().unwrap().addr().get() - allocator.base.addr().get();
        assert!(at < allocator.shard * SHARDS);
    }

    /// A buffer is in use while V8 has it, and held for a while after.
    #[test]
    fn what_v8_has_of_it_is_told() {
        const LEN: usize = 8 << 20;
        let allocator = own();
        assert_eq!(allocator.amount(), Amount::new(0, 0));
        let data = allocator.allocate(LEN, true).unwrap().addr().get();
        let small = allocator.allocate(1, true).unwrap().addr().get();
        let used = (LEN + GRANULE) as u64;
        let whole = (LEN + CHUNK as usize * GRANULE) as u64;
        assert_eq!(allocator.amount(), Amount::new(used, whole));
        allocator.free(data);
        assert_eq!(allocator.amount(), Amount::new(GRANULE as u64, whole));
        allocator.free(small);
        assert!(allocator.give_back_all());
        assert_eq!(allocator.amount(), Amount::new(0, 0));
    }

    /// The process's dumps have V8's own, other tests' buffers with it.
    #[test]
    fn a_dump_has_the_buffers() {
        const LEN: usize = 32 << 20;
        let mut data = crate::V8PerIsolateData::new();
        let store = v8::ArrayBuffer::new_backing_store(data.isolate(), LEN);
        let dump = memory_dump::ask(&[Arc::new(Buffers)], Duration::from_secs(60));
        let in_use = dump.of(Source::ArrayBuffers).in_use.unwrap();
        assert!(in_use >= LEN as u64, "{in_use}");
        drop(store);
    }

    #[test]
    fn what_was_not_given_is_not_taken_back() {
        let allocator = own();
        let data = allocator.allocate(1000, true).unwrap().addr().get();
        let end = allocator.base.addr().get() + allocator.shard * SHARDS;
        for wrong in [
            data + 1,
            data + GRANULE,
            data - GRANULE,
            0,
            1 << 20,
            end,
            usize::MAX,
        ] {
            let freed = catch_unwind(AssertUnwindSafe(|| allocator.free(wrong)));
            assert!(freed.is_err(), "{wrong:x} of {data:x}");
        }
        allocator.free(data);
        let twice = catch_unwind(AssertUnwindSafe(|| allocator.free(data)));
        assert!(twice.is_err());
        // None of it broke anything.
        let again = allocator.allocate(1000, false).unwrap();
        allocator.free(again.addr().get());
    }

    #[test]
    fn a_threads_buffers_are_of_its_shard() {
        let allocator = own();
        let of = || {
            let data = allocator.allocate(100, true).unwrap().addr().get();
            allocator.free(data);
            (data - allocator.base.addr().get()) / allocator.shard
        };
        let mine = of();
        assert_eq!((of(), mine), (mine, thread_shard()));
        // The next thread's isn't the same (nor one of the tests that start
        // meanwhile, unless there are as many as shards).
        assert_ne!(std::thread::spawn(of).join().unwrap(), mine);
    }

    #[test]
    fn small_buffers_share_what_is_committed() {
        let allocator = own();
        let at: Vec<_> = [100, 1, 64, 5000]
            .map(|length| allocator.allocate(length, true).unwrap().addr().get())
            .into();
        let next: Vec<_> = at.iter().map(|next| next - at[0]).collect();
        assert_eq!(next, [0, 128, 192, 256]);
        assert!(allocator.kept_exactly() < CHUNK as usize * GRANULE);
    }

    #[test]
    fn a_full_shard_leaves_the_rest_to_the_others() {
        let allocator = own();
        let all: Vec<_> = (0..SHARDS)
            .map(|_| {
                allocator
                    .allocate(allocator.shard, true)
                    .unwrap()
                    .addr()
                    .get()
            })
            .collect();
        assert_eq!(allocator.allocate(1, true), None);
        assert_eq!(allocator.allocate(allocator.shard + 1, true), None);
        allocator.free(all[3]);
        assert_eq!(allocator.allocate(1, true).unwrap().addr().get(), all[3]);
    }

    #[test]
    fn only_what_no_one_used_is_given_back() {
        const MIB: usize = 1 << 20;
        let allocator = own();
        // No thread of its own: the times are the test's.
        allocator.reclaiming.store(true, Ordering::SeqCst);
        let mut buffers = allocator.fill(400 * MIB, 3 * MIB);
        buffers.drain(..).for_each(|data| allocator.free(data));
        let freed = allocator.kept_exactly();
        assert!(freed >= 390 * MIB);
        // Just freed: someone used it a moment ago.
        assert!(allocator.give_back_unused());
        assert_eq!(allocator.kept_exactly(), freed);
        // Half of it is used again and freed.
        let buffers = allocator.fill(200 * MIB, 3 * MIB);
        buffers.into_iter().for_each(|data| allocator.free(data));
        assert_eq!(allocator.kept_exactly(), freed);
        assert!(allocator.give_back_unused());
        let half = allocator.kept_exactly();
        assert!((195 * MIB..=210 * MIB).contains(&half), "{}", half / MIB);
        // Then none is, down to what is always kept, and there is no more.
        assert!(allocator.give_back_unused());
        let least = allocator.kept_exactly();
        assert!(
            (KEEP - 2 * TELL..=KEEP + 2 * TELL).contains(&least),
            "{}",
            least / MIB
        );
        assert!(!allocator.give_back_unused());
        assert_eq!(allocator.kept_exactly(), least);
        assert!(allocator.give_back_all());
        assert_eq!(allocator.kept_exactly(), 0);
    }

    #[test]
    fn much_free_memory_is_the_systems_again() {
        let allocator = own();
        // Twice: a thread stops, and another starts.
        for _ in 0..2 {
            let mut buffers = allocator.fill(300 << 20, 5 << 20);
            // Every other first: none is next to another.
            for left in [1, 0] {
                let half: Vec<_> = (0..buffers.len() / (left + 1)).collect();
                for index in half.into_iter().rev() {
                    allocator.free(buffers.remove(index * (left + 1)));
                }
            }
            assert!(buffers.is_empty());
            // (Only a thread that never does fails.)
            let since = Instant::now();
            while allocator.kept_exactly() > KEEP + TELL * SHARDS
                || allocator.reclaiming.load(Ordering::SeqCst)
            {
                assert!(since.elapsed() < Duration::from_secs(60), "still kept");
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        // Zeros again, wherever they are.
        let data = allocator.allocate(250 << 20, true).unwrap();
        // SAFETY: ours, and as long.
        let zeroed = unsafe { std::slice::from_raw_parts(data.as_ptr(), 250 << 20) };
        assert!(zeroed.iter().all(|&byte| byte == 0));
        allocator.free(data.addr().get());
    }

    /// The system has the memory then, not only the bookkeeping.
    #[cfg(target_os = "linux")]
    #[test]
    fn what_is_given_back_is_no_longer_in_ram() {
        let allocator = own();
        allocator.reclaiming.store(true, Ordering::SeqCst);
        let buffers = allocator.fill(256 << 20, 8 << 20);
        let (first, last) = (buffers[0], buffers[buffers.len() - 1] + (8 << 20));
        let resident = || {
            let smaps = std::fs::read_to_string("/proc/self/smaps").unwrap();
            let mut of_ours = false;
            let mut all = 0;
            for line in smaps.lines() {
                let mut words = line.split_whitespace();
                let word = words.next().unwrap();
                if let Some((from, to)) = word.split_once('-')
                    && let Ok(from) = usize::from_str_radix(from, 16)
                    && let Ok(to) = usize::from_str_radix(to, 16)
                {
                    of_ours = from < last && to > first;
                } else if of_ours && word == "Rss:" {
                    all += words.next().unwrap().parse::<usize>().unwrap() << 10;
                }
            }
            all
        };
        assert!(resident() >= 256 << 20);
        buffers.into_iter().for_each(|data| allocator.free(data));
        assert!(allocator.give_back_all());
        assert!(resident() < 16 << 20, "{}", resident());
    }
}
