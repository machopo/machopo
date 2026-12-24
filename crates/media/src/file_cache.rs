//! What is kept of a file that is downloaded (Chromium's `media::MultiBuffer`,
//! and the limits of its `MultiBufferDataSource`).

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

use base::budget::{Budget, Charge};
use ipc::data_pipe::{Consumer, Read, ReadInto};

/// A file is kept in parts as long as this, each from its start on.
pub(crate) const BLOCK: u64 = 64 * 1024;

/// A file no longer than this is kept as a whole, if there is room for it: who
/// plays it again, or goes back, doesn't download it again. (Chromium's
/// `kDefaultPinSize`: 27 minutes at 128 kbit/s.)
pub(crate) const WHOLE: u64 = 25 * 1024 * 1024;

/// How much is kept of all files together that are kept as a whole. When that is
/// full, others are kept around the places where they are read, however short.
pub const MAX_KEPT: u64 = 128 * 1024 * 1024;

pub(crate) struct FileCache {
    /// By their numbers: none is empty, and what isn't there of one is its end.
    blocks: BTreeMap<u64, Vec<u8>>,
    /// How many bytes they have.
    kept: u64,
    /// As many, while the file is kept as a whole.
    charge: Charge,
    budget: Arc<Budget>,
    /// How long the file is at least, as far as is known.
    reach: u64,
}

/// What became of what a pipe has next.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Filled {
    /// So many bytes of it were taken.
    With(u64),
    /// It has nothing for now.
    Empty,
    /// It has nothing any more.
    Done,
    /// There is no memory for it.
    NoMemory,
}

/// The block that has `position`, and where in it that is.
fn place(position: u64) -> (u64, usize) {
    let within = position % BLOCK;
    (position / BLOCK, base::numerics::saturated_cast(within))
}

/// How many bytes there are.
fn len(bytes: &[u8]) -> u64 {
    base::numerics::saturated_cast(bytes.len())
}

impl FileCache {
    pub(crate) fn new(budget: &Arc<Budget>) -> Self {
        Self {
            blocks: BTreeMap::new(),
            kept: 0,
            charge: budget.empty_charge(),
            budget: Arc::clone(budget),
            reach: 0,
        }
    }

    /// What there is at `position`: copies as much as `buffer` takes, or as is
    /// in one block, and says how much.
    pub(crate) fn read(&self, position: u64, buffer: &mut [u8]) -> usize {
        let (block, within) = place(position);
        let there = self.blocks.get(&block).and_then(|has| has.get(within..));
        let there = there.unwrap_or_default();
        let count = there.len().min(buffer.len());
        if let (Some(to), Some(from)) = (buffer.get_mut(..count), there.get(..count)) {
            to.copy_from_slice(from);
        }
        count
    }

    /// Where the first byte is that has to come for there to be all from
    /// `position` on: before it, if its block has nothing yet. It is looked for
    /// up to `enough` bytes after `position`.
    pub(crate) fn missing(&self, position: u64, enough: u64) -> u64 {
        let (block, _) = place(position);
        let mut end = block.saturating_mul(BLOCK);
        let enough = position.saturating_add(enough);
        for (block, has) in self.blocks.range(block..) {
            // The one before has less than all of it, or there is none.
            if block.saturating_mul(BLOCK) != end {
                break;
            }
            end = end.saturating_add(len(has));
            if end >= enough {
                break;
            }
        }
        end
    }

    /// Takes some of what `pipe` has next, which is the file's from `at` on.
    /// What is there already, or can't be kept without what is before it, is
    /// left out. The file is `file_len` long, if that is known, and `at` before
    /// its end.
    pub(crate) fn fill(&mut self, at: u64, file_len: Option<u64>, pipe: &mut Consumer) -> Filled {
        let (block, within) = place(at);
        let start = at.saturating_sub(at % BLOCK);
        let has = self.blocks.get(&block).map_or(0, Vec::len);
        let block_len: usize = base::numerics::saturated_cast(BLOCK);
        if has != within {
            let to = if has > within { has } else { block_len };
            return match pipe.read(to.saturating_sub(within)) {
                Read::Data(left_out) => Filled::With(len(&left_out)),
                Read::Empty => Filled::Empty,
                Read::Done => Filled::Done,
            };
        }
        let has = self.blocks.entry(block).or_default();
        let room = file_len.map_or(BLOCK, |len| len.saturating_sub(start).min(BLOCK));
        let room = base::numerics::saturated_cast::<usize, _>(room).saturating_sub(within);
        // All of it at once: it doesn't grow to more than it will have.
        let reserved = has.try_reserve_exact(room);
        let read = reserved.and_then(|()| pipe.read_into(has, room));
        if has.is_empty() {
            self.blocks.remove(&block);
        }
        match read {
            Ok(ReadInto::Data(count)) => {
                let count = base::numerics::saturated_cast(count);
                self.kept = self.kept.saturating_add(count);
                self.reach = self.reach.max(at.saturating_add(count));
                Filled::With(count)
            }
            Ok(ReadInto::Empty) => Filled::Empty,
            Ok(ReadInto::Done) => Filled::Done,
            Err(_) => Filled::NoMemory,
        }
    }

    /// Lets go of what is too much, if the file isn't kept as a whole: that is
    /// more than what is `ahead` of each place where it is read, `position` and
    /// maybe another, as much before it, and the block where it is. What is the
    /// furthest from them goes first. `ahead` is of whole blocks, and the file
    /// `file_len` long, if that is known.
    pub(crate) fn trim(
        &mut self,
        position: u64,
        other: Option<u64>,
        ahead: u64,
        file_len: Option<u64>,
    ) {
        let uncharged = self.kept.saturating_sub(self.charge.amount());
        let short = file_len.unwrap_or(self.reach) <= WHOLE;
        if short && self.charge.grow(uncharged).is_ok() {
            return;
        }
        self.charge = self.budget.empty_charge();
        let around = ahead.saturating_mul(2).saturating_add(BLOCK);
        let most = around.saturating_mul(if other.is_some() { 2 } else { 1 });
        let distance = |block: &u64| {
            let from = |at| place(at).0.abs_diff(*block);
            from(position).min(other.map_or(u64::MAX, from))
        };
        while self.kept > most {
            // There are some hundreds, and one goes as another comes.
            let furthest = self.blocks.keys().copied().max_by_key(distance);
            let Some(gone) = furthest.and_then(|furthest| self.blocks.remove(&furthest)) else {
                break;
            };
            self.kept = self.kept.saturating_sub(len(&gone));
        }
    }

    /// Where the first part of the file starts that is there.
    pub(crate) fn first(&self) -> u64 {
        let block = self.blocks.keys().next();
        block.map_or(0, |block| block.saturating_mul(BLOCK))
    }

    /// The parts of the file that are there, in order.
    pub(crate) fn parts(&self) -> Vec<Range<u64>> {
        let mut parts: Vec<Range<u64>> = Vec::new();
        for (block, has) in &self.blocks {
            let start = block.saturating_mul(BLOCK);
            let end = start.saturating_add(len(has));
            match parts.last_mut() {
                Some(last) if last.end == start => last.end = end,
                _ => parts.push(start..end),
            }
        }
        parts
    }
}
