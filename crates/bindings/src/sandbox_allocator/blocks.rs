//! Which parts of a shard are free, kept outside of V8's sandbox: no address
//! or length of it is read back from the memory it hands out. Finding a part,
//! giving it back and joining it with its neighbours take a bounded number of
//! steps, however many there are (TLSF: "A New Dynamic Memory Allocator for
//! Real-Time Systems"). It knows no address and touches no memory: `start`
//! and `len` count granules of the shard.

use rustc_hash::FxHashMap;

/// The unit of a block's place and length: as wide as a cache line, and what
/// a buffer is aligned to.
pub(super) const GRANULE: usize = 64;
/// What memory is committed and given back in, in granules: 64 KiB, a
/// multiple of every system's page (Linux on Arm's largest). Every `Clean`
/// block starts and ends at one.
pub(super) const PAGE: u32 = 1 << 10;
/// The least that is committed at once, in granules: 1 MiB, as V8's own
/// allocator; also the least block worth giving back.
pub(super) const CHUNK: u32 = 1 << 14;

/// No block.
const NONE: u32 = u32::MAX;
/// A power of two is divided into this many bins.
const STEPS: u32 = 1 << STEP_BITS;
const STEP_BITS: u32 = 4;
/// The bins' words: a bin for each length below `STEPS`, then `STEPS` for each
/// power of two up to 2^31, the longest a `u32` holds.
const WORDS: usize = 8;
const BINS: usize = WORDS * 64;
/// The blocks looked at in the bin a length is itself in, where some are
/// shorter than it. The last given back is first, so a page that makes
/// buffers of one length finds them.
const LOOKS: usize = 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    /// V8 has it.
    Used,
    /// Free, committed, and any bytes may be in it.
    Dirty,
    /// Free and not committed: zeros, once it is.
    Clean,
}

#[derive(Clone, Copy, Debug)]
struct Block {
    start: u32,
    len: u32,
    kind: Kind,
    /// The blocks before and after it in the shard.
    before: u32,
    after: u32,
    /// Its bin's list, while it is free. `next` is the next spare place in
    /// `blocks` when this is none.
    previous: u32,
    next: u32,
}

/// The free blocks of a kind, by length.
struct Bins {
    heads: [u32; BINS],
    /// A bit for each bin that has a block.
    occupied: [u64; WORDS],
}

/// The bin of the blocks `len` long (`floor`), and the first all of whose
/// blocks are at least that long (`ceil`).
#[expect(
    clippy::arithmetic_side_effects,
    reason = "len >= STEPS has power >= STEP_BITS, and power <= 31, so a bin is below BINS"
)]
fn bin(len: u32) -> (usize, usize) {
    if len < STEPS {
        return (len as usize, len as usize);
    }
    let power = len.ilog2();
    let shift = power - STEP_BITS;
    let step = (len >> shift) & (STEPS - 1);
    let floor = ((shift + 1) * STEPS + step) as usize;
    let exact = len & ((1 << shift) - 1) == 0;
    (floor, floor + usize::from(!exact))
}

impl Bins {
    const fn new() -> Self {
        Self {
            heads: [NONE; BINS],
            occupied: [0; WORDS],
        }
    }

    /// The first bin from `from` on that has a block.
    fn first_from(&self, from: usize) -> Option<usize> {
        let word = from / 64;
        let mut bits = self.occupied.get(word)? & (u64::MAX << (from % 64));
        for (index, &next) in self.occupied.iter().enumerate().skip(word) {
            if index > word {
                bits = next;
            }
            if bits != 0 {
                return Some(at_bit(index, bits.trailing_zeros()));
            }
        }
        None
    }

    /// The last bin that has a block: the longest ones'.
    fn last(&self) -> Option<usize> {
        let (index, bits) = self
            .occupied
            .iter()
            .enumerate()
            .rfind(|(_, bits)| **bits != 0)?;
        Some(at_bit(index, bits.ilog2()))
    }
}

/// The bin of a bit of the word `index` of `Bins::occupied`.
#[expect(
    clippy::arithmetic_side_effects,
    reason = "index < WORDS and bit < 64, so it is below BINS"
)]
fn at_bit(index: usize, bit: u32) -> usize {
    index * 64 + bit as usize
}

/// A shard's blocks: they cover all of it, each free one next to none of its
/// own kind.
pub(super) struct Blocks {
    blocks: Vec<Block>,
    /// The first of the places in `blocks` that are spare.
    spare: u32,
    dirty: Bins,
    clean: Bins,
    /// The used blocks by where they start.
    used: FxHashMap<u32, u32>,
    /// How much is `Dirty`, and how much `Clean`.
    dirty_len: u32,
    clean_len: u32,
    /// The shard's.
    len: u32,
}

impl Blocks {
    /// A shard of `len`, whole pages, none of it committed.
    pub(super) fn new(len: u32) -> Self {
        assert!(len > 0 && len.is_multiple_of(PAGE), "whole pages");
        let mut all = Self {
            blocks: Vec::new(),
            spare: NONE,
            dirty: Bins::new(),
            clean: Bins::new(),
            used: FxHashMap::default(),
            dirty_len: 0,
            clean_len: 0,
            len,
        };
        let whole = all.new_block(Block {
            start: 0,
            len,
            kind: Kind::Used,
            before: NONE,
            after: NONE,
            previous: NONE,
            next: NONE,
        });
        all.list(whole, Kind::Clean);
        all
    }

    /// How much is free and committed.
    pub(super) fn dirty_len(&self) -> u32 {
        self.dirty_len
    }

    /// How much is used.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "the free blocks are apart, and parts of the shard"
    )]
    pub(super) fn used_len(&self) -> u32 {
        self.len - self.dirty_len - self.clean_len
    }

    /// Takes `len` that is committed: where it starts.
    pub(super) fn take_dirty(&mut self, len: u32) -> Option<u32> {
        let block = self.find(Kind::Dirty, len)?;
        self.take(block);
        self.split(block, len, Kind::Dirty);
        Some(self.hand_out(block))
    }

    /// Takes at least `len` that isn't committed, whole pages: where it starts
    /// and how long it is. The caller commits it and then says what it uses of
    /// it (`trim`), or gives it back (`release_clean`).
    pub(super) fn take_clean(&mut self, len: u32) -> Option<(u32, u32)> {
        let whole = len.checked_next_multiple_of(CHUNK)?;
        let block = self.find(Kind::Clean, len)?;
        self.take(block);
        // Or all of a block that ends before the chunk does, whole pages too.
        self.split(block, whole, Kind::Clean);
        let len = self.blocks[block as usize].len;
        Some((self.hand_out(block), len))
    }

    /// Leaves the used block at `start` its first `len`, the rest free and
    /// committed.
    pub(super) fn trim(&mut self, start: u32, len: u32) {
        let block = self.used[&start];
        self.split(block, len, Kind::Dirty);
    }

    /// Gives the used block at `start` back, still committed; `false` when
    /// there is none.
    #[must_use]
    pub(super) fn release_dirty(&mut self, start: u32) -> bool {
        self.release(start, Kind::Dirty)
    }

    /// Gives the used block at `start`, whole pages, back, no longer
    /// committed; `false` when there is none.
    #[must_use]
    pub(super) fn release_clean(&mut self, start: u32) -> bool {
        self.release(start, Kind::Clean)
    }

    /// Takes pages of the longest free block that is committed, `most` at
    /// most, for the caller to give back to the system (`release_clean`
    /// then): where they start and how long they are. `None` when the block
    /// is shorter than a chunk, or `most` than a page.
    pub(super) fn take_pages(&mut self, most: u32) -> Option<(u32, u32)> {
        let most = most / PAGE;
        let block = self.dirty.heads[self.dirty.last()?];
        let Block { start, len, .. } = self.blocks[block as usize];
        if len < CHUNK || most == 0 {
            return None;
        }
        self.take(block);
        #[expect(
            clippy::arithmetic_side_effects,
            reason = "the block is in the shard, whose end is whole pages, and longer than two of them; most * PAGE is no more than a u32"
        )]
        let (head, pages) = {
            let from = start.next_multiple_of(PAGE);
            let pages = (start + len) / PAGE - from / PAGE;
            (from - start, pages.min(most) * PAGE)
        };
        let block = if head == 0 {
            block
        } else {
            let rest = self.divide(block, head);
            self.list(block, Kind::Dirty);
            rest
        };
        self.split(block, pages, Kind::Dirty);
        Some((self.hand_out(block), pages))
    }

    /// A free block of `kind` at least `len` long.
    fn find(&self, kind: Kind, len: u32) -> Option<u32> {
        let bins = self.bins(kind);
        let (own, enough) = bin(len);
        let mut block = *bins.heads.get(own)?;
        for _ in 0..LOOKS {
            let Some(found) = self.blocks.get(block as usize) else {
                break;
            };
            if found.len >= len {
                return Some(block);
            }
            block = found.next;
        }
        Some(bins.heads[bins.first_from(enough)?])
    }

    /// Writes a block taken down as used: where it starts.
    fn hand_out(&mut self, block: u32) -> u32 {
        let start = self.blocks[block as usize].start;
        self.used.insert(start, block);
        start
    }

    fn release(&mut self, start: u32, kind: Kind) -> bool {
        let Some(mut block) = self.used.remove(&start) else {
            return false;
        };
        let Block { before, after, .. } = self.blocks[block as usize];
        if self.is(after, kind) {
            self.take(after);
            self.join(block, after);
        }
        if self.is(before, kind) {
            self.take(before);
            self.join(before, block);
            block = before;
        }
        self.list(block, kind);
        true
    }

    fn is(&self, block: u32, kind: Kind) -> bool {
        self.blocks
            .get(block as usize)
            .is_some_and(|block| block.kind == kind)
    }

    /// Leaves a block taken its first `len`; the rest, if any, is free.
    fn split(&mut self, block: u32, len: u32, rest: Kind) {
        if self.blocks[block as usize].len <= len {
            return;
        }
        let tail = self.divide(block, len);
        let after = self.blocks[tail as usize].after;
        if self.is(after, rest) {
            self.take(after);
            self.join(tail, after);
        }
        self.list(tail, rest);
    }

    /// Divides a block taken after its first `len`, less than all of it: the
    /// second one.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "len is less than the block's, which ends in the shard"
    )]
    fn divide(&mut self, block: u32, len: u32) -> u32 {
        let first = self.blocks[block as usize];
        debug_assert!(first.kind == Kind::Used && len > 0 && len < first.len);
        let second = self.new_block(Block {
            start: first.start + len,
            len: first.len - len,
            kind: Kind::Used,
            before: block,
            after: first.after,
            previous: NONE,
            next: NONE,
        });
        if let Some(after) = self.blocks.get_mut(first.after as usize) {
            after.before = second;
        }
        let first = &mut self.blocks[block as usize];
        first.len = len;
        first.after = second;
        second
    }

    /// Joins `second`, taken, to the block taken before it.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "they are next to each other, so together they are a part of the shard"
    )]
    fn join(&mut self, first: u32, second: u32) {
        let Block { len, after, .. } = self.blocks[second as usize];
        let joined = &mut self.blocks[first as usize];
        joined.len += len;
        joined.after = after;
        if let Some(after) = self.blocks.get_mut(after as usize) {
            after.before = first;
        }
        self.blocks[second as usize].next = std::mem::replace(&mut self.spare, second);
    }

    fn new_block(&mut self, block: Block) -> u32 {
        if let Some(place) = self.blocks.get_mut(self.spare as usize) {
            let index = self.spare;
            self.spare = place.next;
            *place = block;
            return index;
        }
        let index = u32::try_from(self.blocks.len()).expect("no more blocks than granules");
        self.blocks.push(block);
        index
    }

    fn bins(&self, kind: Kind) -> &Bins {
        match kind {
            Kind::Dirty => &self.dirty,
            Kind::Clean => &self.clean,
            Kind::Used => unreachable!("a used block is in no bin"),
        }
    }

    fn bins_mut(&mut self, kind: Kind) -> &mut Bins {
        match kind {
            Kind::Dirty => &mut self.dirty,
            Kind::Clean => &mut self.clean,
            Kind::Used => unreachable!("a used block is in no bin"),
        }
    }

    /// Makes a block taken a free one, first in its bin.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "the free blocks are parts of the shard, which is no longer than a u32 says"
    )]
    fn list(&mut self, block: u32, kind: Kind) {
        let len = self.blocks[block as usize].len;
        let (own, _) = bin(len);
        let bins = self.bins_mut(kind);
        let next = std::mem::replace(&mut bins.heads[own], block);
        bins.occupied[own / 64] |= 1 << (own % 64);
        if let Some(next) = self.blocks.get_mut(next as usize) {
            next.previous = block;
        }
        let listed = &mut self.blocks[block as usize];
        listed.kind = kind;
        listed.previous = NONE;
        listed.next = next;
        *self.free_len(kind) += len;
    }

    /// Takes a free block out of its bin.
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "a free block's length was added when it was listed"
    )]
    fn take(&mut self, block: u32) {
        let Block {
            len,
            kind,
            previous,
            next,
            ..
        } = self.blocks[block as usize];
        if let Some(next) = self.blocks.get_mut(next as usize) {
            next.previous = previous;
        }
        if let Some(previous) = self.blocks.get_mut(previous as usize) {
            previous.next = next;
        } else {
            let (own, _) = bin(len);
            let bins = self.bins_mut(kind);
            bins.heads[own] = next;
            if next == NONE {
                bins.occupied[own / 64] &= !(1 << (own % 64));
            }
        }
        self.blocks[block as usize].kind = Kind::Used;
        *self.free_len(kind) -= len;
    }

    /// How much is of `kind`.
    fn free_len(&mut self, kind: Kind) -> &mut u32 {
        match kind {
            Kind::Dirty => &mut self.dirty_len,
            Kind::Clean => &mut self.clean_len,
            Kind::Used => unreachable!("a used block is in no bin"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    impl Blocks {
        /// That the blocks cover the shard, and every list and count says what
        /// they are.
        fn check(&self, len: u32) {
            let mut block = (0..self.blocks.len() as u32)
                .find(|&block| {
                    let found = &self.blocks[block as usize];
                    found.start == 0 && !self.spares().contains(&block)
                })
                .expect("one starts the shard");
            let (mut at, mut before, mut dirty, mut used) = (0, NONE, 0, 0);
            let mut used_len = 0;
            let mut free = [Vec::new(), Vec::new()];
            let mut last = Kind::Used;
            while let Some(found) = self.blocks.get(block as usize) {
                assert_eq!((found.start, found.before), (at, before));
                assert!(found.len > 0);
                match found.kind {
                    Kind::Used => {
                        used += 1;
                        used_len += found.len;
                        assert_eq!(self.used.get(&found.start), Some(&block));
                    }
                    kind => {
                        assert_ne!(kind, last, "two free ones are joined");
                        free[usize::from(kind == Kind::Clean)].push(block);
                        if kind == Kind::Dirty {
                            dirty += found.len;
                        } else {
                            assert!(found.start.is_multiple_of(PAGE));
                            assert!(found.len.is_multiple_of(PAGE));
                        }
                    }
                }
                last = found.kind;
                at += found.len;
                before = block;
                block = found.after;
            }
            assert_eq!((at, dirty, used), (len, self.dirty_len, self.used.len()));
            assert_eq!(used_len, self.used_len());
            for (bins, mut free) in [&self.dirty, &self.clean].into_iter().zip(free) {
                let mut listed = Vec::new();
                for (index, &head) in bins.heads.iter().enumerate() {
                    assert_eq!(
                        bins.occupied[index / 64] >> (index % 64) & 1 == 1,
                        head != NONE
                    );
                    let (mut block, mut previous) = (head, NONE);
                    while let Some(found) = self.blocks.get(block as usize) {
                        assert_eq!((bin(found.len).0, found.previous), (index, previous));
                        listed.push(block);
                        previous = block;
                        block = found.next;
                    }
                }
                listed.sort_unstable();
                free.sort_unstable();
                assert_eq!(listed, free);
            }
        }

        fn spares(&self) -> Vec<u32> {
            std::iter::successors(Some(self.spare), |&spare| {
                Some(self.blocks.get(spare as usize)?.next)
            })
            .take_while(|&spare| spare != NONE)
            .collect()
        }
    }

    /// Small, reproducible: xorshift.
    struct Random(u64);
    impl Random {
        fn below(&mut self, end: u32) -> u32 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            (self.0 >> 32) as u32 % end
        }
    }

    #[test]
    fn a_bin_holds_lengths_that_are_enough() {
        let lengths = (1..5000).chain((13..32).flat_map(|power| {
            let at = 1u32 << power;
            [at - 1, at, at + 1, at + at / 3, at + (at - 1)]
        }));
        let mut last = 0;
        for len in lengths {
            let (own, enough) = bin(len);
            assert!(own >= last && enough < BINS + 1, "{len}");
            assert!(enough == own || enough == own + 1, "{len}");
            // The bin after a length's own has only longer ones, and its own
            // only if it is the shortest there.
            assert_eq!(enough == own, bin(len - 1).0 < own || len < STEPS, "{len}");
            last = own;
        }
    }

    #[test]
    fn what_is_taken_is_apart_and_all_comes_back() {
        const LEN: u32 = 64 * CHUNK;
        for seed in 1..40 {
            let mut random = Random(0x9e37_79b9_7f4a_7c15u64.wrapping_mul(seed));
            let mut blocks = Blocks::new(LEN);
            let mut live: Vec<(u32, u32)> = Vec::new();
            // Which granules are committed: `dirty` is only ever of these.
            let mut committed = vec![false; LEN as usize];
            for step in 0..1500 {
                if random.below(20) == 0 {
                    let most = 1 + random.below(3 * CHUNK);
                    if let Some((start, len)) = blocks.take_pages(most) {
                        assert!(start.is_multiple_of(PAGE) && len.is_multiple_of(PAGE));
                        assert!(len > 0 && len <= most);
                        let pages = start as usize..(start + len) as usize;
                        assert!(
                            live.iter()
                                .all(|&(at, of)| at + of <= start || start + len <= at)
                        );
                        assert!(committed[pages.clone()].iter().all(|&is| is));
                        committed[pages].fill(false);
                        assert!(blocks.release_clean(start));
                    }
                } else if random.below(100) < 55 {
                    let len = 1 + match random.below(4) {
                        0 => random.below(8),
                        1 => random.below(300),
                        2 => random.below(PAGE * 3),
                        _ => random.below(CHUNK * 3),
                    };
                    let start = blocks.take_dirty(len).or_else(|| {
                        let (start, taken) = blocks.take_clean(len)?;
                        assert!(taken >= len && taken.is_multiple_of(PAGE));
                        if random.below(10) == 0 {
                            // The system had no memory for it.
                            assert!(blocks.release_clean(start));
                            return None;
                        }
                        let pages = start as usize..(start + taken) as usize;
                        assert!(committed[pages.clone()].iter().all(|&is| !is));
                        committed[pages].fill(true);
                        blocks.trim(start, len);
                        Some(start)
                    });
                    if let Some(start) = start {
                        assert!(start + len <= LEN);
                        assert!(
                            live.iter()
                                .all(|&(at, of)| at + of <= start || start + len <= at)
                        );
                        assert!(
                            committed[start as usize..(start + len) as usize]
                                .iter()
                                .all(|&is| is)
                        );
                        live.push((start, len));
                    }
                } else if !live.is_empty() {
                    let (start, len) = live.swap_remove(random.below(live.len() as u32) as usize);
                    // Not of its middle, nor twice.
                    assert!(len == 1 || !blocks.release_dirty(start + 1));
                    assert!(blocks.release_dirty(start));
                    assert!(!blocks.release_dirty(start));
                }
                if step % 16 == 0 {
                    blocks.check(LEN);
                }
            }
            for (start, _) in live {
                assert!(blocks.release_dirty(start));
            }
            blocks.check(LEN);
            while let Some((start, _)) = blocks.take_pages(u32::MAX) {
                assert!(blocks.release_clean(start));
            }
            blocks.check(LEN);
            // Nothing a page can do leaves more than bits of chunks behind.
            assert!(blocks.dirty_len() < LEN / 4, "{}", blocks.dirty_len());
        }
    }

    #[test]
    fn a_length_given_back_is_taken_again() {
        let mut blocks = Blocks::new(64 * CHUNK);
        // Between two bins' lengths, as an image's pixels are.
        let len = CHUNK * 2 + 1234;
        let (start, taken) = blocks.take_clean(len).unwrap();
        assert_eq!(taken, CHUNK * 3);
        blocks.trim(start, len);
        // Between others: it isn't joined to what is free after it.
        assert_eq!(blocks.take_dirty(taken - len), Some(start + len));
        for _ in 0..3 {
            assert!(blocks.release_dirty(start));
            assert_eq!(blocks.take_dirty(len), Some(start));
        }
    }

    #[test]
    fn all_of_a_shard_can_be_one() {
        let len = 4 * CHUNK;
        let mut blocks = Blocks::new(len);
        // No less than a chunk is committed.
        assert_eq!(blocks.take_clean(1), Some((0, CHUNK)));
        assert!(blocks.release_clean(0));
        assert_eq!(blocks.take_clean(len), Some((0, len)));
        assert_eq!((blocks.take_clean(1), blocks.take_dirty(1)), (None, None));
        assert!(blocks.release_dirty(0));
        assert_eq!(blocks.take_dirty(len + 1), None);
        assert_eq!(blocks.take_dirty(len), Some(0));
        assert!(blocks.release_dirty(0));
        assert_eq!(blocks.take_pages(PAGE - 1), None);
        assert_eq!(blocks.take_pages(u32::MAX), Some((0, len)));
        assert_eq!((blocks.dirty_len(), blocks.take_pages(u32::MAX)), (0, None));
        assert!(blocks.release_clean(0));
        assert_eq!(blocks.take_clean(len), Some((0, len)));
    }
}
