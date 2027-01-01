//! Shared memory as the core sees it (Chromium's `BigBuffer` over
//! `base::*SharedMemoryRegion`, kept and used again where Chromium makes
//! one a time): a region is a number its maker gave it and a length of
//! memory, whatever platform mapped it. A [`Pool`] is the regions this end
//! writes large data into, one piece of data to a region; a [`Table`] is
//! the regions the peer writes into, read by number and checked. What says
//! a region may be written again is a message
//! ([`Control`](super::control::Control)), so nothing in the shared memory
//! itself is state both ends write.
//!
//! Memory the peer may be writing is never a `&[u8]`: bytes come out of
//! it through pointers, into memory of this end's own ([`copy_out`]). A
//! region this end writes is a slice only for whoever took it out of the
//! pool, and only until it is sent ([`bytes_mut`]): the peer reads it, and
//! writes nothing. A pipe's region ([`Rings`]) is never a slice: this end
//! copies into the part of it the peer has read while the peer reads the
//! rest.

use std::marker::PhantomData;
use std::sync::Arc;

use base::memory_dump::Kind;

pub use super::fit::{MAX_REGION_LEN, MIN_REGION_LEN, class_len};
use super::fit::{Slot, admits, best_fit};
use super::frame::BadMessage;
use super::ring;

/// A length of memory another process may see too.
///
/// # Safety
///
/// For as long as the value lives, `ptr()` is valid for reads of `len()`
/// bytes, and for writes of them when the value is put in a [`Pool`] (or
/// [`Rings`]); neither changes. Nothing else in this process holds a
/// reference into the memory.
#[expect(clippy::len_without_is_empty, reason = "a region is never empty")]
pub unsafe trait Memory {
    fn ptr(&self) -> *mut u8;
    fn len(&self) -> usize;

    /// It is for `kind` from now on, wherever it is counted.
    fn is_now(&self, kind: Kind);
}

// SAFETY: the `Arc` keeps the memory it shares alive and unmoved; the
// promises are the inner value's.
unsafe impl<M: Memory> Memory for Arc<M> {
    fn ptr(&self) -> *mut u8 {
        (**self).ptr()
    }

    fn len(&self) -> usize {
        (**self).len()
    }

    fn is_now(&self, kind: Kind) {
        (**self).is_now(kind);
    }
}

/// Memory of this process's own heap standing in for a mapping: what the
/// two ends of a channel within one process share, and what the core's
/// tests run on (under Miri too).
pub struct HeapMemory {
    ptr: *mut [u8],
}

impl HeapMemory {
    pub fn new(len: usize) -> Self {
        Self {
            ptr: Box::into_raw(vec![0; len].into_boxed_slice()),
        }
    }
}

impl Drop for HeapMemory {
    fn drop(&mut self) {
        // SAFETY: `ptr` came from `Box::into_raw` in `new` and is given
        // back only here.
        drop(unsafe { Box::from_raw(self.ptr) });
    }
}

// SAFETY: the allocation is this value's own; what is read and written
// through `Memory` are bytes, copied whole.
unsafe impl Send for HeapMemory {}
// SAFETY: as above; two ends copying at once is the race a mapping shared
// with another process has, and both copy bytes.
unsafe impl Sync for HeapMemory {}

// SAFETY: the box lives until `drop`, is `len()` bytes, and is reached
// only through `ptr`.
unsafe impl Memory for HeapMemory {
    fn ptr(&self) -> *mut u8 {
        self.ptr.cast()
    }

    fn len(&self) -> usize {
        self.ptr.len()
    }

    // The heap's, which shares none.
    fn is_now(&self, _kind: Kind) {}
}

/// Why a region didn't join a [`Pool`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddError {
    /// The pool has a region of that number.
    Duplicate,
    /// Not a length regions are made at ([`class_len`]).
    NotAClass,
    /// More than the pool may hold in all.
    OverLimit,
}

/// The first `into.len()` bytes from `offset` of `memory`, copied out.
/// `false`, and nothing copied, when they aren't all in it. What the peer
/// writes meanwhile comes out as whatever bytes were there: the copy is
/// this end's own from then on.
pub fn copy_out<M: Memory + ?Sized>(memory: &M, offset: usize, into: &mut [u8]) -> bool {
    let within = offset
        .checked_add(into.len())
        .is_some_and(|end| end <= memory.len());
    if !within {
        return false;
    }
    // SAFETY: `offset + into.len()` is no more than the memory's length,
    // which is readable; `into` is this process's own, apart from it.
    unsafe {
        std::ptr::copy_nonoverlapping(memory.ptr().add(offset), into.as_mut_ptr(), into.len());
    }
    true
}

/// A pipe's `count` bytes from `from` on, in the ring `memory` is (where
/// [`ring::runs`] says), copied out onto the end of `into`, into room it
/// has already (its spare capacity: the caller reserves it). `false`, and
/// nothing copied, when the ring doesn't hold that many or `into` has no
/// room for them. As [`copy_out`]: what the peer writes meanwhile comes
/// out as whatever bytes were there.
pub fn copy_out_of_ring<M: Memory + ?Sized>(
    memory: &M,
    from: u64,
    count: usize,
    into: &mut Vec<u8>,
) -> bool {
    let len = memory.len();
    let Some(runs) = u64::try_from(len)
        .ok()
        .zip(u64::try_from(count).ok())
        .and_then(|(len, count)| ring::runs(len, from, count))
    else {
        return false;
    };
    // Both no more than the ring's length, a `usize` (proved, and checked
    // again here, where the copies rest on it).
    let (Ok(at), Ok(first)) = (usize::try_from(runs.at), usize::try_from(runs.first)) else {
        return false;
    };
    let Some(second) = count.checked_sub(first) else {
        return false;
    };
    let within = at.checked_add(first).is_some_and(|end| end <= len) && second <= len;
    if !within || into.spare_capacity_mut().len() < count {
        return false;
    }
    let _copy = crate::trace::copy_span!("ipc::CopyFromRing", count);
    let spare = into.spare_capacity_mut().as_mut_ptr().cast::<u8>();
    // SAFETY: the first run is `first` bytes from `at` and the second
    // `second` from the start, both within the memory's length (checked
    // above), which is readable; `into`'s spare capacity is at least
    // `count` bytes, `first + second` (checked above), this process's own
    // and apart from the memory.
    unsafe {
        std::ptr::copy_nonoverlapping(memory.ptr().add(at), spare, first);
        std::ptr::copy_nonoverlapping(memory.ptr(), spare.add(first), second);
    }
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "`count` is no more than `into`'s spare capacity: the sum is at most its capacity, a `usize`"
    )]
    let filled = into.len() + count;
    // SAFETY: the `count` bytes of capacity after its length were just
    // written.
    unsafe { into.set_len(filled) };
    true
}

/// Runs of `N` bytes of a memory one after another, each copied out as
/// it is asked for ([`chunks_out`]): for whoever takes bytes by value
/// (a destination that is only written to, and so gives no slice to copy
/// into).
pub struct ChunksOut<'a, const N: usize> {
    /// The next run: with the `left` runs from it, all in the memory.
    next: *const u8,
    left: usize,
    memory: PhantomData<&'a ()>,
}

/// The `count` runs of `N` bytes from `offset` of `memory`. `None` when
/// they aren't all in it.
pub fn chunks_out<M: Memory + ?Sized, const N: usize>(
    memory: &M,
    offset: usize,
    count: usize,
) -> Option<ChunksOut<'_, N>> {
    let end = count.checked_mul(N)?.checked_add(offset)?;
    if end > memory.len() {
        return None;
    }
    Some(ChunksOut {
        // SAFETY: `offset` is no more than the memory's length.
        next: unsafe { memory.ptr().add(offset) },
        left: count,
        memory: PhantomData,
    })
}

impl<const N: usize> Iterator for ChunksOut<'_, N> {
    type Item = [u8; N];

    #[inline]
    fn next(&mut self) -> Option<[u8; N]> {
        self.left = self.left.checked_sub(1)?;
        // SAFETY: `chunks_out` checked that the runs counted from `next`
        // are in the memory, which lives and stays readable for `'a`;
        // one was left, so `N` bytes are there to read, and the pointer
        // after them is in the memory or at its end. Bytes need no
        // alignment and any are valid.
        let chunk = unsafe {
            let chunk = self.next.cast::<[u8; N]>().read_unaligned();
            self.next = self.next.add(N);
            chunk
        };
        Some(chunk)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.left, Some(self.left))
    }
}

impl<const N: usize> ExactSizeIterator for ChunksOut<'_, N> {}

/// The first `len` bytes of `memory`, to write and to read back.
///
/// # Safety
///
/// `memory` is writable and `len` is no more than its length. For as
/// long as the slice lives nothing else in this process reads or writes
/// the memory, and nothing outside it writes there: the region is out of
/// its [`Pool`] to the caller alone ([`Pool::take`]) and not yet sent
/// ([`Pool::lend`]), and the peer's mapping is one it only reads by.
#[expect(
    clippy::mut_from_ref,
    reason = "the memory is behind a pointer; what makes the slice the only way to it is the caller's promise"
)]
pub unsafe fn bytes_mut<M: Memory + ?Sized>(memory: &M, len: usize) -> &mut [u8] {
    debug_assert!(len <= memory.len());
    // SAFETY: the caller's promises: `len` bytes that are valid to read
    // and write, reached by nothing else while the slice lives. The bytes
    // are initialized: a mapping's are zero or what was written.
    unsafe { std::slice::from_raw_parts_mut(memory.ptr(), len) }
}

/// The first `len` bytes of `memory`, to read.
///
/// # Safety
///
/// As [`bytes_mut`], but for other slices this one made: for as long as
/// the slice lives nothing writes the memory at all.
pub unsafe fn bytes<M: Memory + ?Sized>(memory: &M, len: usize) -> &[u8] {
    debug_assert!(len <= memory.len());
    // SAFETY: the caller's promises: `len` bytes that are valid to read
    // and that nothing writes while the slice lives.
    unsafe { std::slice::from_raw_parts(memory.ptr(), len) }
}

/// Regions for data too long to have its regions from the same bytes as
/// the rest (a video's pictures, beside a page's tiles): of one length,
/// and so many of them, counted apart. A region is never taken back, so
/// out of one limit whoever asked first could leave the other waiting for
/// good; and regions of several lengths would add up, where one of these
/// is as good as another for whatever goes in them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LargeRegions {
    /// How long each is: a length regions are made at ([`class_len`]).
    pub len: usize,
    /// The most of them there are.
    pub count: usize,
}

/// What limits the regions of a length: see [`Limits::of`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LimitOf {
    /// The bytes of all but the large ones together.
    Bytes,
    /// How many large ones there are.
    Large { count: usize },
}

/// How many regions there may be: so many bytes, and the large ones apart
/// from those.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub bytes: usize,
    pub large: Option<LargeRegions>,
}

impl Limits {
    /// What a region of `class` bytes (a length they are made at) is
    /// limited by. `None` for one longer than the large ones, of which
    /// there are none: whatever is that long and no large region is a
    /// large region's to hold, so the shortest free region being a large
    /// one says that no other is free.
    pub const fn of(&self, class: usize) -> Option<LimitOf> {
        match self.large {
            Some(large) if class > large.len => None,
            Some(large) if class == large.len => Some(LimitOf::Large { count: large.count }),
            _ => Some(LimitOf::Bytes),
        }
    }

    /// Whether a region of `class` bytes could be, with no other there.
    pub const fn could_have(&self, class: usize) -> bool {
        match self.of(class) {
            Some(LimitOf::Bytes) => class <= self.bytes,
            Some(LimitOf::Large { count }) => count > 0,
            None => false,
        }
    }
}

/// How much has been given out of [`Limits`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Given {
    pub bytes: usize,
    pub large: usize,
}

impl Given {
    /// This and a region of `class` bytes more, `None` when that is past
    /// `limits`.
    pub fn and(self, class: usize, limits: &Limits) -> Option<Self> {
        match limits.of(class)? {
            LimitOf::Bytes => admits(self.bytes, limits.bytes, class).then(|| Self {
                bytes: self.bytes.saturating_add(class),
                ..self
            }),
            LimitOf::Large { count } => (self.large < count).then(|| Self {
                large: self.large.saturating_add(1),
                ..self
            }),
        }
    }
}

/// The regions this end writes large data into (the sending half of
/// Chromium's `BigBuffer`, with the regions kept): each holds one piece of
/// data at a time, and is written again only once the peer said it had
/// read it, or whoever took it gave it back. What would fit a shorter
/// region never goes in a large one ([`LargeRegions`]): those are for what
/// fits no other.
pub struct Pool<M> {
    /// What the search reads; `regions[i]` is slot `i`'s.
    slots: Vec<Slot>,
    regions: Vec<(u32, M)>,
    /// `held[i]`: slot `i` is out to a taker that hasn't sent it
    /// ([`Pool::take`]). The peer hasn't heard of what is in it, so it
    /// isn't the peer's to say it was read.
    held: Vec<bool>,
    given: Given,
    limits: Limits,
}

impl<M: Memory> Pool<M> {
    /// A pool that holds `limit` bytes of regions at most, none of them
    /// large.
    pub const fn new(limit: usize) -> Self {
        Self::with_limits(Limits {
            bytes: limit,
            large: None,
        })
    }

    /// A pool that holds what `limits` lets it.
    pub const fn with_limits(limits: Limits) -> Self {
        Self {
            slots: Vec::new(),
            regions: Vec::new(),
            held: Vec::new(),
            given: Given { bytes: 0, large: 0 },
            limits,
        }
    }

    fn index(&self, number: u32) -> Option<usize> {
        self.regions.iter().position(|(n, _)| *n == number)
    }

    /// A region joins, free. `memory` is writable.
    pub fn add(&mut self, number: u32, memory: M) -> Result<(), AddError> {
        let len = memory.len();
        if self.index(number).is_some() {
            return Err(AddError::Duplicate);
        }
        if class_len(len) != Some(len) {
            return Err(AddError::NotAClass);
        }
        let Some(given) = self.given.and(len, &self.limits) else {
            return Err(AddError::OverLimit);
        };
        self.given = given;
        self.slots.push(Slot { len, out: false });
        self.regions.push((number, memory));
        self.held.push(false);
        Ok(())
    }

    /// The bytes of regions held, the large ones' too.
    pub const fn total(&self) -> usize {
        match self.limits.large {
            Some(large) => self
                .given
                .bytes
                .saturating_add(self.given.large.saturating_mul(large.len)),
            None => self.given.bytes,
        }
    }

    /// [`add`](Self::add), of a region that joins as one sent and not yet
    /// read: free once the peer says it was ([`Pool::released`]).
    pub fn add_out(&mut self, number: u32, memory: M) -> Result<(), AddError> {
        self.add(number, memory)?;
        if let Some(slot) = self.slots.last_mut() {
            slot.out = true;
        }
        Ok(())
    }

    /// The slot `len` bytes go in: the shortest free one that holds them,
    /// but not a large one that is for longer data than that.
    fn fit(&self, len: usize) -> Option<usize> {
        let i = best_fit(&self.slots, len)?;
        self.is_for(self.slots.get(i)?.len, len).then_some(i)
    }

    /// Whether a region of `region` bytes, no shorter than `len`, is one
    /// that `len` bytes go in.
    fn is_for(&self, region: usize, len: usize) -> bool {
        match self.limits.of(region) {
            Some(LimitOf::Large { .. }) => class_len(len) == Some(region),
            Some(LimitOf::Bytes) => true,
            None => false,
        }
    }

    /// Whether `len` bytes would go in a region here once it is free, if
    /// it isn't: whoever waits for one has one to wait for.
    pub fn has(&self, len: usize) -> bool {
        self.slots
            .iter()
            .any(|slot| slot.len >= len && self.is_for(slot.len, len))
    }

    /// A free region of `len` bytes or more, the shortest there is, now
    /// out to the caller, to write as it likes: its number. `None` when
    /// no free one is long enough. It is the caller's until it is lent
    /// ([`Pool::lend`]) or given back; the peer saying it read it frees
    /// nothing.
    pub fn take(&mut self, len: usize) -> Option<u32> {
        self.take_with_len(len).map(|(number, _)| number)
    }

    /// `take`, with the region's length.
    fn take_with_len(&mut self, len: usize) -> Option<(u32, usize)> {
        let i = self.fit(len)?;
        let slot = self.slots.get_mut(i)?;
        slot.out = true;
        let len = slot.len;
        *self.held.get_mut(i)? = true;
        Some((self.regions.get(i)?.0, len))
    }

    /// The free region `number`, now out to the caller: its length.
    /// `None` when it isn't this pool's or isn't free. Not held, as
    /// `take`'s are: only [`Rings`] take by number, and a ring is never
    /// lent nor released by the peer, which is all holding guards.
    fn take_number(&mut self, number: u32) -> Option<usize> {
        let i = self.index(number)?;
        let slot = self.slots.get_mut(i)?;
        if slot.out {
            return None;
        }
        slot.out = true;
        Some(slot.len)
    }

    /// The memory of region `number` while it is out.
    fn out(&self, number: u32) -> Option<&M> {
        let i = self.index(number)?;
        self.slots.get(i)?.out.then_some(&self.regions.get(i)?.1)
    }

    /// A message is about to name the region `number`, which its taker
    /// wrote: from now it is out as one bytes were put in, the peer's to
    /// say it read. `false` when no taker holds it (it was lent already,
    /// or never taken).
    pub fn lend(&mut self, number: u32) -> bool {
        let held = self.index(number).and_then(|i| self.held.get_mut(i));
        match held {
            Some(held) if *held => {
                *held = false;
                true
            }
            _ => false,
        }
    }

    /// `bytes` copied into a free region, now out: its number. `None` when
    /// no free one is long enough.
    pub fn put(&mut self, bytes: &[u8]) -> Option<u32> {
        let i = self.fit(bytes.len())?;
        let _copy = crate::trace::copy_span!("ipc::CopyToRegion", bytes.len());
        let (number, memory) = self.regions.get(i)?;
        debug_assert!(bytes.len() <= memory.len());
        // SAFETY: `fit` returns what `best_fit` does or nothing: a slot
        // whose length, the region's, is at least `bytes.len()` (proved),
        // and the region is writable for
        // its length; `bytes` is this process's own memory, apart from it.
        unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), memory.ptr(), bytes.len()) };
        self.slots.get_mut(i)?.out = true;
        Some(*number)
    }

    /// `put`, of the first `len` bytes of `source`, a region the peer of
    /// another channel writes: copied from the one mapping to the other,
    /// with no stop in memory of this process's own between. `None` when
    /// no free region is that long, or `source` isn't.
    pub fn put_from<S: Memory + ?Sized>(&mut self, source: &S, len: usize) -> Option<u32> {
        if len > source.len() {
            return None;
        }
        let i = self.fit(len)?;
        let _copy = crate::trace::copy_span!("ipc::CopyToRegion", len);
        let (number, memory) = self.regions.get(i)?;
        debug_assert!(len <= memory.len());
        // SAFETY: `fit` returns what `best_fit` does or nothing: a slot
        // whose length, the region's, is at least `len` (proved), and the
        // region is writable for its
        // length; `len` was checked against `source`'s, which is readable
        // for its length. They are two mappings of two objects (one this
        // end made for itself to write, one a peer writes), so they don't
        // overlap. The peer may be writing `source` meanwhile: what is
        // read is bytes, of no type with an invariant, as in `copy_out`.
        unsafe { std::ptr::copy_nonoverlapping(source.ptr().cast_const(), memory.ptr(), len) };
        self.slots.get_mut(i)?.out = true;
        Some(*number)
    }

    /// The memory of a region of this pool.
    pub fn memory(&self, number: u32) -> Option<&M> {
        Some(&self.regions.get(self.index(number)?)?.1)
    }

    /// Whoever took the region is done with it: free again. `false` when
    /// it wasn't out.
    pub fn give_back(&mut self, number: u32) -> bool {
        let Some(i) = self.index(number) else {
            return false;
        };
        match (self.slots.get_mut(i), self.held.get_mut(i)) {
            (Some(slot), Some(held)) if slot.out => {
                slot.out = false;
                *held = false;
                true
            }
            _ => false,
        }
    }

    /// The peer said it had read what was in the region: free again. A
    /// region that isn't this pool's, that nothing is out in, or that its
    /// taker still writes (no message named it: freed, the next taker
    /// would write the same memory) is the peer's mistake.
    pub fn released(&mut self, number: u32) -> Result<(), BadMessage> {
        let Some(i) = self.index(number) else {
            return Err(BadMessage::UnknownRegion { number });
        };
        if self.held.get(i).copied().unwrap_or(false) {
            return Err(BadMessage::RegionNotOut { number });
        }
        if self.give_back(number) {
            Ok(())
        } else {
            Err(BadMessage::RegionNotOut { number })
        }
    }

    /// The free regions, as (number, length): what there is to let go of.
    pub fn free(&self) -> impl Iterator<Item = (u32, usize)> {
        self.slots
            .iter()
            .zip(&self.regions)
            .filter(|(slot, _)| !slot.out)
            .map(|(slot, (number, _))| (*number, slot.len))
    }

    /// A free region leaves the pool. `None` when it isn't there or is
    /// out: what the peer has yet to read isn't taken from under it.
    pub fn remove(&mut self, number: u32) -> Option<M> {
        let i = self.index(number)?;
        if self.slots.get(i)?.out {
            return None;
        }
        let slot = self.slots.swap_remove(i);
        self.held.swap_remove(i);
        match self.limits.of(slot.len) {
            Some(LimitOf::Large { .. }) => {
                self.given.large = self.given.large.saturating_sub(1);
            }
            _ => self.given.bytes = self.given.bytes.saturating_sub(slot.len),
        }
        Some(self.regions.swap_remove(i).1)
    }

    /// Free regions leave the pool, the longest first, until those left
    /// free hold `keep` bytes or fewer: the ones that left, for the peer
    /// to be told to let go of and their mappings to be dropped. The
    /// longest first, for the fewest to tell. What is out stays.
    pub fn trim(&mut self, keep: usize) -> Vec<(u32, M)> {
        let mut free: Vec<(u32, usize)> = self.free().collect();
        // No more than `total`, a `usize`.
        let mut kept = free
            .iter()
            .fold(0usize, |sum, (_, len)| sum.saturating_add(*len));
        free.sort_by_key(|&(_, len)| std::cmp::Reverse(len));
        let mut gone = Vec::new();
        for (number, len) in free {
            if kept <= keep {
                break;
            }
            if let Some(memory) = self.remove(number) {
                kept = kept.saturating_sub(len);
                gone.push((number, memory));
            }
        }
        gone
    }
}

/// The regions this end writes pipes' bytes into, a pipe to a region
/// (Chromium's data pipe has a region of its own, made with it and gone
/// with its ends; these are kept for the pipes that come after, up to a
/// spare amount). From when a pipe opens until its reader says it let the
/// pipe go, its region is the pipe's: this end writes the bytes it sends
/// where the reader has read ([`Rings::write`]), as the reader reads the
/// rest. So the region is never a slice of this end's, only copied into.
/// What chooses a region and what bounds them all is [`Pool`]'s; nothing
/// else of it applies (a region here is never lent to a message, and the
/// peer gives none back with [`Pool::released`]).
///
/// The rings the peer writes the bytes of what this end pulls from it
/// into are kept the same way, at both ends: the end that made them takes
/// one for each pull and reads it ([`Rings::memory`], for the pull's
/// reader, which only copies out of it), the other writes it
/// ([`Rings::take_number`], [`Rings::write`]).
pub struct Rings<M> {
    pool: Pool<M>,
    /// The bytes of free rings kept for the pipes to come: past it, they
    /// are let go ([`Rings::trim`]).
    spare: usize,
}

impl<M: Memory> Rings<M> {
    /// Rings of `limit` bytes at most in all, of which `spare` are kept
    /// free.
    pub const fn new(limit: usize, spare: usize) -> Self {
        Self {
            pool: Pool::new(limit),
            spare,
        }
    }

    /// A ring joins, free. `memory` is writable.
    pub fn add(&mut self, number: u32, memory: M) -> Result<(), AddError> {
        self.pool.add(number, memory)
    }

    /// The bytes of rings held, free or a pipe's.
    pub const fn total(&self) -> usize {
        self.pool.total()
    }

    /// Whether one more ring of `len` bytes is within the limit: what to
    /// ask before making one.
    pub fn admits(&self, len: usize) -> bool {
        self.pool.given.and(len, &self.pool.limits).is_some()
    }

    /// The free rings, as (number, length).
    pub fn free(&self) -> impl Iterator<Item = (u32, usize)> {
        self.pool.free()
    }

    /// A free ring of `len` bytes or more, the shortest there is, now a
    /// pipe's: its number and its length, which is the most the pipe
    /// holds unread. `None` when no free one is long enough.
    pub fn take(&mut self, len: usize) -> Option<(u32, usize)> {
        self.pool.take_with_len(len)
    }

    /// The free ring `number`, now a pipe's: its length. `None` when it
    /// isn't one of these or isn't free. For the end that writes the rings
    /// of the pipes the peer pulls, which says whose ring each is.
    pub fn take_number(&mut self, number: u32) -> Option<usize> {
        self.pool.take_number(number)
    }

    /// The memory of ring `number`, free or a pipe's.
    pub fn memory(&self, number: u32) -> Option<&M> {
        self.pool.memory(number)
    }

    /// Whether ring `number` is one of these.
    pub fn holds(&self, number: u32) -> bool {
        self.pool.memory(number).is_some()
    }

    /// A free ring leaves. `None` when it isn't one of these or is a
    /// pipe's.
    pub fn remove(&mut self, number: u32) -> Option<M> {
        self.pool.remove(number)
    }

    /// `bytes` written into ring `number`, a pipe's, as the bytes after
    /// the `sent` it sent before, of which its reader has yet to read the
    /// last `unread`: where [`ring::write_runs`] says, on none of those.
    /// `false`, and nothing written, when the ring isn't a pipe's or the
    /// bytes don't fit beside the unread ones.
    pub fn write(&mut self, number: u32, sent: u64, unread: u64, bytes: &[u8]) -> bool {
        // Out is a pipe's: a ring is never put or lent.
        let Some(memory) = self.pool.out(number) else {
            return false;
        };
        let (Ok(len), Ok(count)) = (u64::try_from(memory.len()), u64::try_from(bytes.len())) else {
            return false;
        };
        let Some(runs) = ring::write_runs(len, sent, unread, count) else {
            return false;
        };
        // Both no more than the ring's length, a `usize`.
        let (Ok(at), Ok(first)) = (usize::try_from(runs.at), usize::try_from(runs.first)) else {
            return false;
        };
        let Some((head, tail)) = bytes.split_at_checked(first) else {
            return false;
        };
        debug_assert!(
            at.checked_add(head.len())
                .is_some_and(|end| end <= memory.len())
                && tail.len() <= memory.len()
        );
        let _copy = crate::trace::copy_span!("ipc::CopyToRing", bytes.len());
        // SAFETY: `write_runs` puts the first run at `at`, `first` bytes
        // up to the ring's end at most, and the rest (`tail`, its `second`
        // bytes) from its start, no more than its length (proved); the
        // ring is in the pool, so writable for its length. It is a pipe's
        // (out): never a slice, so nothing else in this process
        // reaches the bytes, and only `&mut self` writes them. `bytes` is
        // this process's own memory, apart from the ring. The peer reads
        // the ring meanwhile: what it reads are bytes. A ring this end
        // made the peer maps only to read; one the peer made for this end
        // to write what it pulls, the peer could write too, and doesn't
        // (it is the end this one trusts).
        unsafe {
            let ring = memory.ptr();
            std::ptr::copy_nonoverlapping(head.as_ptr(), ring.add(at), head.len());
            std::ptr::copy_nonoverlapping(tail.as_ptr(), ring, tail.len());
        }
        true
    }

    /// Ring `number`'s pipe is over and its reader let it go: free again,
    /// for the next pipe. `false` when it wasn't a pipe's.
    pub fn give_back(&mut self, number: u32) -> bool {
        self.pool.give_back(number)
    }

    /// The free rings past the spare amount leave ([`Pool::trim`]).
    pub fn trim(&mut self) -> Vec<(u32, M)> {
        self.pool.trim(self.spare)
    }
}

/// The regions the peer writes into, by the numbers they were made with
/// (the receiving half): the check of what a message names. The peer can
/// still write what it named, so the bytes are copied out before anything
/// looks at them.
pub struct Table<M> {
    regions: Vec<(u32, M)>,
    /// The regions read since [`Table::take_read`], for the message that
    /// gives them back.
    read: Vec<u32>,
}

impl<M> Default for Table<M> {
    fn default() -> Self {
        Self {
            regions: Vec::new(),
            read: Vec::new(),
        }
    }
}

impl<M: Memory> Table<M> {
    pub fn new() -> Self {
        Self::default()
    }

    /// A region the peer may name from now on. `false`, and the region
    /// isn't kept, when the number is taken.
    pub fn insert(&mut self, number: u32, memory: M) -> bool {
        if self.regions.iter().any(|(n, _)| *n == number) {
            return false;
        }
        self.regions.push((number, memory));
        true
    }

    /// The memory of region `number`, which a message says holds `len`
    /// bytes: checked, and not read. Whoever reads it says when it may be
    /// written again; [`Table::take_read`] doesn't.
    pub fn named(&self, number: u32, len: u32) -> Result<&M, BadMessage> {
        let Some((_, memory)) = self.regions.iter().find(|(n, _)| *n == number) else {
            return Err(BadMessage::UnknownRegion { number });
        };
        match usize::try_from(len) {
            Ok(count) if count <= memory.len() => Ok(memory),
            _ => Err(BadMessage::OutsideRegion { number, len }),
        }
    }

    /// The first `len` bytes of region `number`, copied to the end of
    /// `into`.
    pub fn read(&mut self, number: u32, len: u32, into: &mut Vec<u8>) -> Result<(), BadMessage> {
        let memory = self.named(number, len)?;
        // `named` checked it against the region's length, a `usize`.
        let count = usize::try_from(len).unwrap_or(0);
        let _copy = crate::trace::copy_span!("ipc::CopyFromRegion", count);
        into.reserve(count);
        let spare = into.spare_capacity_mut();
        debug_assert!(count <= spare.len());
        // SAFETY: `count` is no more than the region's length, which is
        // readable, and no more than the spare capacity just reserved;
        // the vector is this process's own, apart from the region.
        unsafe { std::ptr::copy_nonoverlapping(memory.ptr(), spare.as_mut_ptr().cast(), count) };
        let filled = into.len().saturating_add(count);
        // SAFETY: the `count` bytes after the old length were just
        // written, within the capacity.
        unsafe { into.set_len(filled) };
        self.read.push(number);
        Ok(())
    }

    /// The regions read since the last call, in the order read.
    /// How many regions there are.
    pub const fn len(&self) -> usize {
        self.regions.len()
    }

    pub const fn is_empty(&self) -> bool {
        self.regions.is_empty()
    }

    pub fn take_read(&mut self) -> Vec<u32> {
        std::mem::take(&mut self.read)
    }

    /// A region the peer may no longer name.
    pub fn remove(&mut self, number: u32) -> Option<M> {
        let i = self.regions.iter().position(|(n, _)| *n == number)?;
        Some(self.regions.swap_remove(i).1)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KIB: usize = 1 << 10;

    /// A pool and a table over the same two regions, as the two ends of a
    /// channel have them: 64 KiB is number 1, 256 KiB number 2.
    fn ends() -> (Pool<Arc<HeapMemory>>, Table<Arc<HeapMemory>>) {
        let mut pool = Pool::new(1 << 20);
        let mut table = Table::new();
        for (number, len) in [(1, 64 * KIB), (2, 256 * KIB)] {
            let memory = Arc::new(HeapMemory::new(len));
            pool.add(number, memory.clone()).unwrap();
            assert!(table.insert(number, memory));
        }
        (pool, table)
    }

    fn pattern(len: usize, salt: u8) -> Vec<u8> {
        (0..len)
            .map(|i| (i as u8).wrapping_mul(31).wrapping_add(salt))
            .collect()
    }

    #[test]
    fn a_region_that_joins_as_one_out_is_free_once_it_is_read() {
        let limits = Limits {
            bytes: 256 * KIB,
            large: Some(LargeRegions {
                len: 1 << 20,
                count: 1,
            }),
        };
        let mut pool = Pool::with_limits(limits);
        let region = |len| Arc::new(HeapMemory::new(len));
        assert!(!pool.has(1));
        assert_eq!(pool.add_out(4, region(128 * KIB)), Ok(()));
        assert_eq!(pool.total(), 128 * KIB);
        assert_eq!(pool.free().count(), 0);
        assert_eq!(pool.put(&[1]), None);
        // There is one to wait for, for what goes in it.
        assert!(pool.has(1) && pool.has(128 * KIB) && !pool.has(128 * KIB + 1));
        assert_eq!(pool.released(4), Ok(()));
        assert_eq!(pool.put(&[1]), Some(4));
        assert!(pool.has(1), "though it is out");
        // Not in a large one, but for what is as long.
        assert_eq!(pool.add_out(5, region(1 << 20)), Ok(()));
        assert!(!pool.has(128 * KIB + 1) && !pool.has(512 * KIB));
        assert!(pool.has(512 * KIB + 1) && pool.has(1 << 20));
        // Those that can't join don't, and nothing else is out for them.
        assert_eq!(pool.released(5), Ok(()));
        assert!(pool.add_out(5, region(64 * KIB)).is_err());
        assert!(pool.add_out(6, region(256 * KIB)).is_err());
        assert!(pool.free().any(|(number, _)| number == 5));
    }

    #[test]
    fn a_region_is_copied_to_one_of_another_pool_with_nothing_between() {
        // What a peer wrote, in its table here; and the pool of another
        // channel, with one region of 64 KiB.
        let (mut theirs, table) = ends();
        let written = pattern(100 * KIB, 5);
        assert_eq!(theirs.put(&written), Some(2));
        let source = table.named(2, 0).unwrap();
        let mut pool = Pool::new(1 << 20);
        let (short, long) = (
            Arc::new(HeapMemory::new(64 * KIB)),
            Arc::new(HeapMemory::new(256 * KIB)),
        );
        pool.add(7, short.clone()).unwrap();
        // None free that long.
        assert_eq!(pool.put_from(&**source, 100 * KIB), None);
        assert_eq!(pool.free().count(), 1);
        pool.add(8, long.clone()).unwrap();
        // More than the source has.
        assert_eq!(pool.put_from(&**source, 256 * KIB + 1), None);
        assert_eq!(pool.put_from(&*short, 64 * KIB + 1), None);
        assert_eq!(pool.free().count(), 2);
        // The first so many bytes of it, in the region that fits best,
        // which is out as one bytes were put in.
        assert_eq!(pool.put_from(&**source, 100 * KIB), Some(8));
        let mut read = vec![0; 100 * KIB];
        assert!(copy_out(&*long, 0, &mut read));
        assert_eq!(read, written);
        assert_eq!(
            pool.free().map(|(number, _)| number).collect::<Vec<_>>(),
            [7]
        );
        assert_eq!(pool.put_from(&**source, 10), Some(7));
        let mut read = vec![0; 10];
        assert!(copy_out(&*short, 0, &mut read));
        assert_eq!(read, written[..10]);
        assert_eq!(pool.put_from(&**source, 10), None);
        assert!(pool.give_back(8));
        assert_eq!(pool.put_from(&**source, 0), Some(8));

        // Nor in a large one, what a shorter would hold.
        let mut pool = Pool::with_limits(Limits {
            bytes: 0,
            large: Some(LargeRegions {
                len: 128 * KIB,
                count: 1,
            }),
        });
        pool.add(1, HeapMemory::new(128 * KIB)).unwrap();
        assert_eq!(pool.put_from(&**source, 64 * KIB), None);
        assert_eq!(pool.put_from(&**source, 64 * KIB + 1), Some(1));
    }

    #[test]
    fn a_region_is_made_at_the_smallest_class_that_holds_the_bytes() {
        assert_eq!(class_len(0), Some(64 * KIB));
        assert_eq!(class_len(64 * KIB), Some(64 * KIB));
        assert_eq!(class_len(64 * KIB + 1), Some(128 * KIB));
        assert_eq!(class_len(3 << 20), Some(4 << 20));
        assert_eq!(class_len(MAX_REGION_LEN), Some(MAX_REGION_LEN));
        assert_eq!(class_len(MAX_REGION_LEN + 1), None);
    }

    #[test]
    fn what_is_put_in_a_region_is_what_the_other_end_reads() {
        let (mut pool, mut table) = ends();
        let bytes = pattern(100 * KIB, 7);
        let number = pool.put(&bytes).unwrap();
        let mut read = vec![0xee];
        table.read(number, bytes.len() as u32, &mut read).unwrap();
        assert_eq!(read[0], 0xee, "what the vector had stays");
        assert_eq!(&read[1..], &bytes[..]);
    }

    #[test]
    fn bytes_go_in_the_shortest_free_region_that_holds_them() {
        let (mut pool, _) = ends();
        assert_eq!(pool.put(&pattern(10 * KIB, 0)), Some(1));
        // Number 1 is out: the next piece, however short, goes in 2.
        assert_eq!(pool.put(&pattern(KIB, 0)), Some(2));
        assert_eq!(pool.put(&pattern(KIB, 0)), None);
        let (mut pool, _) = ends();
        assert_eq!(pool.put(&pattern(64 * KIB + 1, 0)), Some(2));
        assert_eq!(pool.put(&pattern(64 * KIB + 1, 0)), None);
        assert_eq!(pool.put(&pattern(64 * KIB, 0)), Some(1));
        // Whatever order they joined in: the longest first, the shortest
        // in the middle.
        let mut pool = Pool::new(1 << 20);
        for (number, len) in [(1, 256 * KIB), (2, 64 * KIB), (3, 128 * KIB)] {
            pool.add(number, HeapMemory::new(len)).unwrap();
        }
        assert_eq!(pool.put(&pattern(KIB, 0)), Some(2));
        assert_eq!(pool.put(&pattern(KIB, 0)), Some(3));
        assert_eq!(pool.put(&pattern(KIB, 0)), Some(1));
    }

    #[test]
    fn a_region_out_isnt_written_until_the_peer_read_it() {
        let (mut pool, mut table) = ends();
        let first = pattern(200 * KIB, 1);
        assert_eq!(pool.put(&first), Some(2));
        assert_eq!(
            pool.put(&pattern(200 * KIB, 2)),
            None,
            "the one region that long is out"
        );
        let mut read = Vec::new();
        table.read(2, first.len() as u32, &mut read).unwrap();
        assert_eq!(read, first, "the refused bytes didn't touch it");
        assert_eq!(table.take_read(), [2]);
        assert_eq!(table.take_read(), [0u32; 0]);
        assert_eq!(pool.released(2), Ok(()));
        assert_eq!(pool.put(&pattern(200 * KIB, 2)), Some(2));
    }

    #[test]
    fn giving_back_what_isnt_out_is_a_bad_message() {
        let (mut pool, _) = ends();
        assert_eq!(
            pool.released(2),
            Err(BadMessage::RegionNotOut { number: 2 })
        );
        assert_eq!(
            pool.released(9),
            Err(BadMessage::UnknownRegion { number: 9 })
        );
        assert_eq!(pool.put(&pattern(KIB, 0)), Some(1));
        assert_eq!(pool.released(1), Ok(()));
        assert_eq!(
            pool.released(1),
            Err(BadMessage::RegionNotOut { number: 1 }),
            "given back twice"
        );
        // None of it freed or took anything.
        assert_eq!(
            pool.free().collect::<Vec<_>>(),
            [(1, 64 * KIB), (2, 256 * KIB)]
        );
    }

    #[test]
    fn a_taken_region_is_its_takers_until_given_back() {
        let (mut pool, mut table) = ends();
        let number = pool.take(256 * KIB).unwrap();
        assert_eq!(number, 2);
        assert_eq!(pool.take(256 * KIB), None);
        let memory = pool.memory(number).unwrap();
        assert_eq!(memory.len(), 256 * KIB);
        // SAFETY: the region is 256 KiB and writable; nothing else reads
        // or writes it during the write.
        unsafe { memory.ptr().add(256 * KIB - 1).write(0x5a) };
        let mut read = Vec::new();
        table.read(number, (256 * KIB) as u32, &mut read).unwrap();
        assert_eq!(read.last(), Some(&0x5a));
        assert!(pool.give_back(number));
        assert!(!pool.give_back(number));
        assert!(!pool.give_back(77));
        assert_eq!(pool.take(256 * KIB), Some(2));
        assert!(pool.memory(77).is_none());
    }

    #[test]
    fn a_region_its_taker_holds_is_the_takers_alone_until_it_is_lent() {
        let (mut pool, _) = ends();
        let number = pool.take(100 * KIB).unwrap();
        assert_eq!(number, 2);
        // No message named it: the peer saying it read it frees nothing
        // (the next taker would write where this one does).
        assert_eq!(
            pool.released(2),
            Err(BadMessage::RegionNotOut { number: 2 })
        );
        assert_eq!(pool.take(100 * KIB), None);
        assert!(pool.remove(2).is_none());
        // Lent to a message, once: from then the peer's to say it read.
        assert!(pool.lend(2));
        assert!(!pool.lend(2));
        assert_eq!(pool.take(100 * KIB), None, "still out");
        assert_eq!(pool.released(2), Ok(()));
        assert!(!pool.lend(2), "free");
        assert!(!pool.lend(1), "never taken");
        assert!(!pool.lend(77));
        // One bytes were put in has no taker.
        assert_eq!(pool.put(&[1]), Some(1));
        assert!(!pool.lend(1));
        assert_eq!(pool.released(1), Ok(()));
        // Given back by its taker, it is as any free one: whoever it goes
        // to next isn't held to the first taker's hold.
        assert_eq!(pool.take(1), Some(1));
        assert!(pool.give_back(1));
        assert!(!pool.lend(1));
        assert_eq!(pool.put(&[1]), Some(1));
        assert_eq!(pool.released(1), Ok(()));
    }

    #[test]
    fn a_takers_hold_stays_its_regions_when_another_leaves() {
        let mut pool = Pool::new(1 << 20);
        for number in 1..=3 {
            pool.add(number, HeapMemory::new(64 * KIB)).unwrap();
        }
        assert_eq!(pool.put(&[1]), Some(1));
        assert_eq!(pool.put(&[2]), Some(2));
        assert_eq!(pool.take(1), Some(3));
        assert_eq!(pool.released(1), Ok(()));
        // 1 leaves; 3 takes its place in the vectors, held still, and 2
        // is not.
        assert!(pool.remove(1).is_some());
        assert_eq!(
            pool.released(3),
            Err(BadMessage::RegionNotOut { number: 3 })
        );
        assert_eq!(pool.released(2), Ok(()));
        assert!(!pool.lend(2));
        assert!(pool.lend(3));
        assert_eq!(pool.released(3), Ok(()));
        // A region that joins after isn't held by what was.
        assert_eq!(pool.take(1), Some(3));
        assert!(pool.remove(2).is_some());
        pool.add(4, HeapMemory::new(64 * KIB)).unwrap();
        assert!(!pool.lend(4));
        assert!(pool.lend(3));
    }

    #[test]
    fn a_takers_slice_is_the_bytes_the_other_end_reads() {
        let (mut pool, table) = ends();
        let number = pool.take(100 * KIB).unwrap();
        let memory = pool.memory(number).unwrap();
        // SAFETY: the region is out to this test alone, writable, and
        // longer than 100 KiB; nothing reads it while the slices live.
        let written = unsafe {
            let slice = bytes_mut(memory, 100 * KIB);
            assert_eq!(slice.len(), 100 * KIB);
            slice.copy_from_slice(&pattern(100 * KIB, 4));
            bytes(memory, 100 * KIB).to_vec()
        };
        assert_eq!(written, pattern(100 * KIB, 4));

        // What a message names is checked, and not read.
        let named = table.named(number, (100 * KIB) as u32).unwrap();
        assert_eq!(named.len(), 256 * KIB);
        assert_eq!(
            table.named(number, (256 * KIB + 1) as u32).err(),
            Some(BadMessage::OutsideRegion {
                number,
                len: (256 * KIB + 1) as u32
            })
        );
        assert_eq!(
            table.named(9, 1).err(),
            Some(BadMessage::UnknownRegion { number: 9 })
        );
        // Any part of it copies out; nothing that isn't all inside does.
        let mut part = [0; 7];
        assert!(copy_out(named, 100 * KIB - 7, &mut part));
        assert_eq!(part, written[100 * KIB - 7..]);
        assert!(copy_out(named, 256 * KIB - 7, &mut part));
        assert_eq!(part, [0; 7], "never written");
        part = [5; 7];
        assert!(!copy_out(named, 256 * KIB - 6, &mut part));
        assert!(!copy_out(named, usize::MAX, &mut part));
        assert_eq!(part, [5; 7]);
        assert!(copy_out(named, 256 * KIB, &mut []));
        assert!(!copy_out(named, 256 * KIB + 1, &mut []));
        // By value, a run at a time.
        let runs: Vec<[u8; 3]> = chunks_out(named, 1, 5).unwrap().collect();
        assert_eq!(runs.as_flattened(), &written[1..16]);
        let mut last = chunks_out::<_, 4>(named, 256 * KIB - 8, 2).unwrap();
        assert_eq!((last.len(), last.next()), (2, Some([0; 4])));
        assert_eq!((last.len(), last.next()), (1, Some([0; 4])));
        assert_eq!((last.len(), last.next()), (0, None));
        assert_eq!(last.next(), None);
        assert!(chunks_out::<_, 4>(named, 256 * KIB - 7, 2).is_none());
        assert!(chunks_out::<_, 4>(named, 0, usize::MAX).is_none());
        assert!(chunks_out::<_, 4>(named, usize::MAX, 1).is_none());
        assert_eq!(chunks_out::<_, 4>(named, 256 * KIB, 0).unwrap().count(), 0);
    }

    #[test]
    fn a_region_that_isnt_the_peers_or_is_shorter_isnt_read() {
        let (_, mut table) = ends();
        let mut read = vec![1, 2, 3];
        assert_eq!(
            table.read(3, 1, &mut read),
            Err(BadMessage::UnknownRegion { number: 3 })
        );
        let over = (64 * KIB + 1) as u32;
        assert_eq!(
            table.read(1, over, &mut read),
            Err(BadMessage::OutsideRegion {
                number: 1,
                len: over
            })
        );
        assert_eq!(
            table.read(1, u32::MAX, &mut read),
            Err(BadMessage::OutsideRegion {
                number: 1,
                len: u32::MAX
            })
        );
        assert_eq!(read, [1, 2, 3]);
        assert!(
            table.take_read().is_empty(),
            "nothing was read, nothing to give back"
        );
        // All of a region, and none of it, are in it.
        assert_eq!(table.read(1, (64 * KIB) as u32, &mut read), Ok(()));
        assert_eq!(read.len(), 3 + 64 * KIB);
        assert_eq!(table.read(1, 0, &mut read), Ok(()));
        assert_eq!(table.take_read(), [1, 1]);
    }

    #[test]
    fn a_region_removed_from_the_table_cant_be_named() {
        let (_, mut table) = ends();
        assert!(table.remove(1).is_some());
        assert!(table.remove(1).is_none());
        assert_eq!(
            table.read(1, 1, &mut Vec::new()),
            Err(BadMessage::UnknownRegion { number: 1 })
        );
        assert_eq!(table.read(2, 1, &mut Vec::new()), Ok(()));
        assert!(
            !table.insert(2, Arc::new(HeapMemory::new(64 * KIB))),
            "the number is taken"
        );
        assert_eq!(
            table.read(2, (256 * KIB) as u32, &mut Vec::new()),
            Ok(()),
            "and still the first one's"
        );
        assert!(table.insert(1, Arc::new(HeapMemory::new(64 * KIB))));
    }

    #[test]
    fn a_pool_takes_only_regions_it_may() {
        let mut pool = Pool::new(200 * KIB);
        assert_eq!(pool.add(1, HeapMemory::new(64 * KIB)), Ok(()));
        assert_eq!(
            pool.add(1, HeapMemory::new(64 * KIB)),
            Err(AddError::Duplicate)
        );
        assert_eq!(
            pool.add(2, HeapMemory::new(64 * KIB + 1)),
            Err(AddError::NotAClass)
        );
        assert_eq!(
            pool.add(2, HeapMemory::new(32 * KIB)),
            Err(AddError::NotAClass)
        );
        assert_eq!(
            pool.add(2, HeapMemory::new(256 * KIB)),
            Err(AddError::OverLimit)
        );
        assert_eq!(pool.total(), 64 * KIB);
        assert_eq!(pool.add(2, HeapMemory::new(128 * KIB)), Ok(()));
        assert_eq!(pool.total(), 192 * KIB);
        assert_eq!(
            pool.add(3, HeapMemory::new(64 * KIB)),
            Err(AddError::OverLimit)
        );
        // Exactly the limit is under it.
        let mut pool = Pool::new(128 * KIB);
        assert_eq!(pool.add(1, HeapMemory::new(64 * KIB)), Ok(()));
        assert_eq!(pool.add(2, HeapMemory::new(64 * KIB)), Ok(()));
    }

    /// The large ones are so many, whatever the rest take, and the rest
    /// are so many bytes, whatever those take; and none is longer than
    /// they are, though there be bytes for it.
    #[test]
    fn large_regions_are_counted_apart() {
        let limits = Limits {
            bytes: 256 * KIB,
            large: Some(LargeRegions {
                len: 128 * KIB,
                count: 2,
            }),
        };
        assert!(limits.could_have(64 * KIB));
        assert!(limits.could_have(128 * KIB));
        assert!(!limits.could_have(256 * KIB));
        let mut pool = Pool::with_limits(limits);
        let add = |pool: &mut Pool<_>, number, len| pool.add(number, HeapMemory::new(len));
        let over = Err(AddError::OverLimit);
        assert_eq!(add(&mut pool, 9, 256 * KIB), over);
        assert_eq!(add(&mut pool, 1, 128 * KIB), Ok(()));
        assert_eq!(add(&mut pool, 2, 128 * KIB), Ok(()));
        assert_eq!(add(&mut pool, 9, 128 * KIB), over);
        for number in 3..=6 {
            assert_eq!(add(&mut pool, number, 64 * KIB), Ok(()));
        }
        assert_eq!(add(&mut pool, 9, 64 * KIB), over);
        assert_eq!(pool.total(), 512 * KIB);
        // One that leaves makes room for one of its kind.
        assert!(pool.remove(1).is_some());
        assert_eq!(pool.total(), 384 * KIB);
        assert_eq!(add(&mut pool, 9, 64 * KIB), over);
        assert_eq!(add(&mut pool, 1, 128 * KIB), Ok(()));
        assert!(pool.remove(3).is_some());
        assert_eq!(add(&mut pool, 9, 128 * KIB), over);
        assert_eq!(add(&mut pool, 3, 64 * KIB), Ok(()));
        // None of them, and nothing is as long.
        let none = Limits {
            large: limits.large.map(|large| LargeRegions { count: 0, ..large }),
            ..limits
        };
        assert!(!none.could_have(128 * KIB));
        assert!(none.could_have(64 * KIB));
        let small = Limits {
            bytes: 64 * KIB,
            large: None,
        };
        assert!(small.could_have(64 * KIB));
        assert!(!small.could_have(128 * KIB));
    }

    #[test]
    fn only_a_free_region_leaves_the_pool() {
        let (mut pool, _) = ends();
        assert_eq!(pool.put(&pattern(KIB, 0)), Some(1));
        assert!(pool.remove(1).is_none(), "the peer has yet to read it");
        assert!(pool.remove(5).is_none());
        assert_eq!(pool.free().collect::<Vec<_>>(), [(2, 256 * KIB)]);
        assert_eq!(pool.remove(2).map(|m| m.len()), Some(256 * KIB));
        assert_eq!(pool.total(), 64 * KIB);
        assert_eq!(pool.free().count(), 0);
        // What is left is still found by its number.
        assert_eq!(pool.released(1), Ok(()));
        assert_eq!(pool.remove(1).map(|m| m.len()), Some(64 * KIB));
        assert_eq!(pool.total(), 0);
        assert_eq!(pool.put(&pattern(KIB, 0)), None);
    }

    #[test]
    fn removing_a_region_keeps_the_others_numbers_and_states() {
        let mut pool = Pool::new(1 << 20);
        for number in 1..=3 {
            pool.add(number, HeapMemory::new(64 * KIB)).unwrap();
        }
        assert_eq!(pool.put(&[1]), Some(1));
        assert_eq!(pool.put(&[2]), Some(2));
        assert_eq!(pool.released(1), Ok(()));
        // 1 leaves; 3 takes its place in the vectors, 2 is still out.
        assert!(pool.remove(1).is_some());
        assert_eq!(pool.free().collect::<Vec<_>>(), [(3, 64 * KIB)]);
        assert_eq!(pool.put(&[3]), Some(3));
        assert_eq!(pool.put(&[4]), None);
        assert_eq!(pool.released(2), Ok(()));
        assert_eq!(pool.released(3), Ok(()));
    }

    #[test]
    fn free_regions_past_what_is_kept_leave_the_longest_first() {
        let mut pool = Pool::new(4 << 20);
        for (number, len) in [(1, 64 * KIB), (2, 256 * KIB), (3, 64 * KIB), (4, 128 * KIB)] {
            pool.add(number, HeapMemory::new(len)).unwrap();
        }
        // The longest is out: it stays.
        assert_eq!(pool.put(&pattern(200 * KIB, 0)), Some(2));
        // Free: 256 KiB. Keeping 100 KiB lets the 128 go, then a 64.
        let gone: Vec<_> = pool
            .trim(100 * KIB)
            .into_iter()
            .map(|(n, m)| (n, m.len()))
            .collect();
        assert_eq!(gone[0], (4, 128 * KIB));
        assert_eq!(gone.len(), 2);
        assert_eq!(gone[1].1, 64 * KIB);
        assert_eq!(pool.free().count(), 1);
        assert_eq!(pool.total(), 256 * KIB + 64 * KIB);
        // Within what is kept, none leave; nor what is out, with none.
        assert!(pool.trim(64 * KIB).is_empty());
        assert_eq!(pool.trim(0).len(), 1);
        assert!(pool.trim(0).is_empty());
        assert_eq!(pool.total(), 256 * KIB);
        assert_eq!(pool.released(2), Ok(()));
    }

    /// Rings over regions this end writes, and the table the reader has
    /// them in: 64 KiB is number 1, 256 KiB number 2.
    fn rings(spare: usize) -> (Rings<Arc<HeapMemory>>, Table<Arc<HeapMemory>>) {
        let mut rings = Rings::new(1 << 20, spare);
        let mut table = Table::new();
        for (number, len) in [(1, 64 * KIB), (2, 256 * KIB)] {
            let memory = Arc::new(HeapMemory::new(len));
            rings.add(number, memory.clone()).unwrap();
            assert!(table.insert(number, memory));
        }
        (rings, table)
    }

    /// The `count` bytes of ring `number` a reader that read `read` reads
    /// next, by `ring::runs`.
    fn read_ring(table: &Table<Arc<HeapMemory>>, number: u32, read: u64, count: u64) -> Vec<u8> {
        let memory = table.named(number, 0).unwrap();
        let runs = ring::runs(memory.len() as u64, read, count).unwrap();
        let mut out = vec![0; count as usize];
        let (head, tail) = out.split_at_mut(runs.first as usize);
        assert!(copy_out(memory.as_ref(), runs.at as usize, head));
        assert!(copy_out(memory.as_ref(), 0, tail));
        out
    }

    #[test]
    fn a_ring_is_its_pipes_until_given_back() {
        let (mut rings, _table) = rings(1 << 20);
        assert_eq!(rings.take(10), Some((1, 64 * KIB)));
        assert_eq!(rings.take(10), Some((2, 256 * KIB)));
        assert_eq!(rings.take(10), None);
        assert!(rings.give_back(1));
        assert!(!rings.give_back(1));
        assert!(!rings.give_back(9));
        assert_eq!(rings.take(64 * KIB), Some((1, 64 * KIB)));
        assert_eq!(rings.total(), 320 * KIB);
    }

    #[test]
    fn what_is_written_into_a_ring_is_what_its_reader_reads() {
        let (mut rings, table) = rings(1 << 20);
        let (number, len) = rings.take(1).unwrap();
        let len = len as u64;
        let source = pattern(5 * len as usize, 3);
        let (mut sent, mut read) = (0u64, 0u64);
        let mut out = Vec::new();
        // Written in pieces that cross the ring's end, read in others.
        while read < source.len() as u64 {
            let unread = sent - read;
            let count = (len - unread)
                .min(len / 3 + 7)
                .min(source.len() as u64 - sent);
            let bytes = &source[sent as usize..(sent + count) as usize];
            assert!(rings.write(number, sent, unread, bytes));
            sent += count;
            let take = (sent - read).min(len / 5 + 3);
            out.extend(read_ring(&table, number, read, take));
            read += take;
        }
        assert_eq!(out, source);
    }

    #[test]
    fn a_ring_isnt_written_over_what_its_reader_has_yet_to_read() {
        let (mut rings, table) = rings(1 << 20);
        let (number, len) = rings.take(1).unwrap();
        let len = len as u64;
        // Half sent and none read, from a little before the end.
        let (sent, unread) = (3 * len - 10, len / 2);
        assert!(rings.write(number, sent - unread, 0, &pattern(unread as usize, 1)));
        let before = read_ring(&table, number, 0, len);
        // One byte more than the free half is nothing written.
        assert!(!rings.write(
            number,
            sent,
            unread,
            &pattern((len - unread + 1) as usize, 2)
        ));
        // Nor counts no pipe has.
        assert!(!rings.write(number, 5, 6, &[1]));
        assert!(!rings.write(number, sent, len + 1, &[]));
        assert_eq!(read_ring(&table, number, 0, len), before);
        // The free half, exactly, leaves what is unread as it was.
        assert!(rings.write(number, sent, unread, &pattern((len - unread) as usize, 2)));
        assert_eq!(
            read_ring(&table, number, sent - unread, unread),
            pattern(unread as usize, 1)
        );
    }

    #[test]
    fn a_pipes_bytes_are_read_out_of_its_ring_where_they_were_written() {
        let (mut rings, table) = rings(1 << 20);
        let (number, len) = rings.take(1).unwrap();
        let memory = table.named(number, 0).unwrap();
        let out = |from: u64, count: usize, room: usize| {
            let mut into = b"before".to_vec();
            into.reserve_exact(room);
            copy_out_of_ring(memory.as_ref(), from, count, &mut into).then_some(into)
        };
        // Across the end: some at the end, the rest from the start, after
        // what `into` had.
        let from = 3 * len as u64 - 10;
        assert!(rings.write(number, from, 0, &pattern(30, 1)));
        assert_eq!(
            out(from, 30, 30),
            Some([&b"before"[..], &pattern(30, 1)].concat())
        );
        assert_eq!(out(from, 0, 0), Some(b"before".to_vec()));
        // The whole ring at once, from where it ends.
        assert!(rings.write(number, len as u64, 0, &pattern(len, 2)));
        assert_eq!(
            out(len as u64, len, len),
            Some([&b"before"[..], &pattern(len, 2)].concat())
        );
        // More than the ring holds is no read, and so is more than `into`
        // has room for.
        assert_eq!(out(0, len + 1, len + 1), None);
        let mut into = Vec::with_capacity(29);
        assert!(into.capacity() < 30);
        assert!(!copy_out_of_ring(memory.as_ref(), from, 30, &mut into));
        assert!(into.is_empty());
    }

    #[test]
    fn only_a_pipes_ring_is_written() {
        let (mut rings, table) = rings(1 << 20);
        // Free, and not a ring at all.
        assert!(!rings.write(1, 0, 0, &[7]));
        assert!(!rings.write(9, 0, 0, &[7]));
        let (number, _) = rings.take(1).unwrap();
        assert!(rings.write(number, 0, 0, &[7]));
        assert!(rings.give_back(number));
        assert!(!rings.write(number, 1, 0, &[8]));
        assert_eq!(read_ring(&table, number, 0, 2), [7, 0]);
    }

    #[test]
    fn free_rings_past_the_spare_leave_and_a_pipes_stays() {
        let (mut rings, _table) = rings(64 * KIB);
        assert_eq!(rings.take(64 * KIB + 1), Some((2, 256 * KIB)));
        // Free: 64 KiB, the spare.
        assert!(rings.trim().is_empty());
        assert!(rings.give_back(2));
        let gone: Vec<_> = rings.trim().into_iter().map(|(n, _)| n).collect();
        assert_eq!(gone, [2]);
        assert_eq!(rings.total(), 64 * KIB);
        assert_eq!(rings.take(64 * KIB + 1), None);
        assert_eq!(rings.take(1), Some((1, 64 * KIB)));
    }

    #[test]
    fn rings_take_no_more_than_their_limit() {
        let mut rings = Rings::new(320 * KIB, 0);
        assert_eq!(rings.add(1, HeapMemory::new(64 * KIB)), Ok(()));
        assert_eq!(rings.add(2, HeapMemory::new(256 * KIB)), Ok(()));
        assert_eq!(
            rings.add(3, HeapMemory::new(64 * KIB)),
            Err(AddError::OverLimit)
        );
        assert_eq!(
            rings.add(2, HeapMemory::new(64 * KIB)),
            Err(AddError::Duplicate)
        );
        assert_eq!(
            rings.add(4, HeapMemory::new(100 * KIB)),
            Err(AddError::NotAClass)
        );
    }
}
