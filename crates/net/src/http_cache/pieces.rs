//! Which bytes of a stored body there are: its pieces, by where they start
//! in it, none empty and none over another. In memory a piece is its bytes;
//! of an entry on disk only their lengths are here. What there is of a
//! range, and what isn't, is told the same way for both (Chromium's
//! `GetAvailableRange`, which each of its backends has its own of).

use std::collections::BTreeMap;
use std::ops::Range;

use bytes::Bytes;

use super::{WRITE_BUFFER, length_of};

/// The most pieces an entry has. Written [`WRITE_BUFFER`] at a time, the
/// biggest has some hundreds; a page that asks for one byte here and one
/// there would make one for each.
const MAX_PIECES: usize = 4096;

pub(crate) trait Piece {
    /// How many bytes it is.
    fn length(&self) -> u64;
}

impl Piece for Bytes {
    fn length(&self) -> u64 {
        length_of(self)
    }
}

/// One on disk.
impl Piece for u64 {
    fn length(&self) -> u64 {
        *self
    }
}

/// What comes next of a body that is read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    /// These are there.
    Stored(Range<u64>),
    /// These aren't, or are too few to be worth it.
    Missing(Range<u64>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Pieces<T> {
    by_start: BTreeMap<u64, T>,
    /// What they are together.
    size: u64,
}

impl<T> Default for Pieces<T> {
    fn default() -> Self {
        Self {
            by_start: BTreeMap::new(),
            size: 0,
        }
    }
}

impl<T: Piece> Pieces<T> {
    /// How many bytes there are.
    pub(crate) fn size(&self) -> u64 {
        self.size
    }

    /// Whether every one of the bytes `wanted` is there.
    pub(crate) fn has_all(&self, wanted: &Range<u64>) -> bool {
        self.run(wanted).end >= wanted.end
    }

    /// `piece`, whose bytes, from `start` on, weren't there
    /// ([`Self::missing`]).
    pub(crate) fn insert(&mut self, start: u64, piece: T) {
        self.size = self.size.saturating_add(piece.length());
        self.by_start.insert(start, piece);
    }

    /// The bytes there are from the first of `wanted` on, as far as the
    /// first that isn't: none if that is the first.
    fn run(&self, wanted: &Range<u64>) -> Range<u64> {
        let mut end = wanted.start;
        if !wanted.is_empty() {
            // The piece that has the first, if one does, and those after it.
            let first = self.by_start.range(..=wanted.start).next_back();
            let from = first.map_or(wanted.start, |(start, _)| *start);
            for (start, piece) in self.by_start.range(from..wanted.end) {
                if *start > end {
                    break;
                }
                end = end.max(start.saturating_add(piece.length()));
            }
        }
        wanted.start..end.min(wanted.end)
    }

    /// Where the first piece of those that start in `within` does.
    fn next_start(&self, within: Range<u64>) -> Option<u64> {
        self.by_start.range(within).next().map(|(start, _)| *start)
    }

    /// What comes next of the bytes `wanted`: those there from the first
    /// on, or those missing before the next that are. Bytes after which
    /// more are missing count as there only if they are [`WRITE_BUFFER`] at
    /// least: they cost another request for those after them, which takes
    /// longer than having them again.
    pub(crate) fn step(&self, wanted: &Range<u64>) -> Step {
        let is_worth_it = |run: &Range<u64>| {
            !run.is_empty()
                && (run.end == wanted.end || run.end.saturating_sub(run.start) >= WRITE_BUFFER)
        };
        let run = self.run(wanted);
        if is_worth_it(&run) {
            return Step::Stored(run);
        }
        let mut at = run.end;
        while let Some(start) = self.next_start(at..wanted.end) {
            let run = self.run(&(start..wanted.end));
            if is_worth_it(&run) {
                return Step::Missing(wanted.start..run.start);
            }
            // Past `start`: no piece is empty.
            at = run.end;
        }
        Step::Missing(wanted.clone())
    }

    /// Those of the bytes `wanted` that aren't there, in order.
    pub(crate) fn missing(&self, wanted: Range<u64>) -> Vec<Range<u64>> {
        let mut missing = Vec::new();
        let mut at = wanted.start;
        while at < wanted.end {
            at = self.run(&(at..wanted.end)).end;
            let next = self.next_start(at..wanted.end).unwrap_or(wanted.end);
            if at < next {
                missing.push(at..next);
            }
            at = next;
        }
        missing
    }

    /// Those parts of `bytes`, the body's from `start` on, that aren't there:
    /// where each starts, and it. What is there stays as it was: the same
    /// bytes, as they are of the same version.
    pub(crate) fn missing_of(&self, start: u64, bytes: &Bytes) -> Vec<(u64, Bytes)> {
        let end = start.saturating_add(length_of(bytes));
        // Within `bytes`, whose length is a `usize`.
        let within = |at: u64| {
            usize::try_from(at.saturating_sub(start))
                .unwrap_or(usize::MAX)
                .min(bytes.len())
        };
        self.missing(start..end)
            .into_iter()
            .map(|part| {
                (
                    part.start,
                    bytes.slice(within(part.start)..within(part.end)),
                )
            })
            .collect()
    }

    /// Drops the pieces that reach farthest from the bytes `around`, until
    /// those left are `most` bytes at most, and not too many: where each of
    /// those dropped started. So what was read last stays, and playing back
    /// a little needs no network.
    pub(crate) fn trim(&mut self, around: &Range<u64>, most: u64) -> Vec<u64> {
        let mut dropped = Vec::new();
        while self.size > most || self.by_start.len() > MAX_PIECES {
            let before = self.by_start.first_key_value();
            let before = before.map(|(start, _)| around.start.saturating_sub(*start));
            let after = self.by_start.last_key_value().map(|(start, piece)| {
                start
                    .saturating_add(piece.length())
                    .saturating_sub(around.end)
            });
            let farthest = if before >= after {
                self.by_start.pop_first()
            } else {
                self.by_start.pop_last()
            };
            let Some((start, piece)) = farthest else {
                break;
            };
            self.size = self.size.saturating_sub(piece.length());
            dropped.push(start);
        }
        dropped
    }
}

impl Pieces<u64> {
    /// Those of a body of `length` bytes that start and are as long as
    /// `rows` say; none if one is empty, or over another, or past the end.
    pub(crate) fn from_rows(
        rows: impl IntoIterator<Item = (i64, i64)>,
        length: u64,
    ) -> Option<Self> {
        let mut pieces = Self::default();
        let mut end = 0;
        for (start, size) in rows {
            let (start, size) = (u64::try_from(start).ok()?, u64::try_from(size).ok()?);
            if start < end || size == 0 {
                return None;
            }
            end = start.checked_add(size).filter(|end| *end <= length)?;
            pieces.insert(start, size);
        }
        Some(pieces)
    }
}

impl Pieces<Bytes> {
    /// The bytes `run`, all of them there, in order.
    pub(crate) fn bytes(&self, run: &Range<u64>) -> Vec<Bytes> {
        let mut bytes = Vec::new();
        let first = self.by_start.range(..=run.start).next_back();
        let from = first.map_or(run.start, |(start, _)| *start);
        for (start, piece) in self.by_start.range(from..run.end.max(from)) {
            // Within a piece, whose length is a `usize`.
            let within = |at: u64| {
                usize::try_from(at.saturating_sub(*start))
                    .unwrap_or(usize::MAX)
                    .min(piece.len())
            };
            let piece = piece.slice(within(run.start)..within(run.end));
            if !piece.is_empty() {
                bytes.push(piece);
            }
        }
        bytes
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn pieces(rows: &[(i64, i64)]) -> Pieces<u64> {
        Pieces::from_rows(rows.iter().copied(), u64::MAX).unwrap()
    }

    const K: i64 = 1024;
    /// What is worth stopping a request for.
    const W: i64 = 512 * K;

    fn range(start: i64, end: i64) -> Range<u64> {
        start.try_into().unwrap()..end.try_into().unwrap()
    }

    #[test]
    fn rows_that_dont_fit_are_none() {
        let from = |rows: &[(i64, i64)]| Pieces::from_rows(rows.iter().copied(), 10);
        assert_eq!(from(&[(0, 4), (4, 2), (8, 2)]).unwrap().size(), 8);
        assert_eq!(from(&[]).unwrap().size(), 0);
        for rows in [
            &[(0, 4), (3, 2)][..],
            &[(0, 0)],
            &[(-1, 4)],
            &[(0, -4)],
            &[(8, 3)],
            &[(4, i64::MAX)],
        ] {
            assert_eq!(from(rows), None, "{rows:?}");
        }
    }

    #[test]
    fn a_step_is_what_there_is_or_what_there_isnt() {
        let there = pieces(&[(0, W), (W, 10), (3 * W, W), (5 * W, 10)]);
        let step = |start, end| there.step(&range(start, end));
        // As far as it goes without a hole, over the pieces' ends.
        assert_eq!(step(0, 9 * W), Step::Stored(range(0, W + 10)));
        assert_eq!(step(5, 9 * W), Step::Stored(range(5, W + 10)));
        // And no farther than wanted.
        assert_eq!(step(5, 20), Step::Stored(range(5, 20)));
        // What is missing, up to the next that is there.
        assert_eq!(step(2 * W, 9 * W), Step::Missing(range(2 * W, 3 * W)));
        assert_eq!(step(2 * W, 3 * W), Step::Missing(range(2 * W, 3 * W)));
        // Past the last: all of it.
        assert_eq!(step(6 * W, 9 * W), Step::Missing(range(6 * W, 9 * W)));
        assert_eq!(step(7, 7), Step::Missing(range(7, 7)));
    }

    #[test]
    fn a_few_bytes_are_worth_it_only_at_the_end() {
        // Fewer than 512 KiB from there on, more missing after them.
        let there = pieces(&[(0, W), (2 * W, W - 1), (4 * W, W)]);
        let step = |start, end| there.step(&range(start, end));
        assert_eq!(step(0, 9 * W), Step::Stored(range(0, W)));
        assert_eq!(step(1, 9 * W), Step::Missing(range(1, 4 * W)));
        assert_eq!(step(W, 9 * W), Step::Missing(range(W, 4 * W)));
        // Nothing is wanted after them: they save bytes, and cost nothing.
        assert_eq!(step(1, W), Step::Stored(range(1, W)));
        assert_eq!(step(W, 3 * W - 1), Step::Missing(range(W, 2 * W)));
        assert_eq!(step(W, 2 * W + 1), Step::Missing(range(W, 2 * W)));
        // Of more than that, enough of it is wanted or not.
        assert_eq!(step(W, 5 * W - 1), Step::Missing(range(W, 4 * W)));
        assert_eq!(
            step(4 * W + 1, 9 * W),
            Step::Missing(range(4 * W + 1, 9 * W))
        );
    }

    #[test]
    fn those_farthest_from_what_is_written_go_first() {
        let trimmed = |around: Range<u64>, most| {
            let mut there = pieces(&[(0, 10), (10, 10), (50, 10), (90, 10)]);
            let mut dropped = there.trim(&around, most);
            assert_eq!(there.size(), 40 - 10 * dropped.len() as u64);
            dropped.sort_unstable();
            dropped
        };
        assert!(trimmed(50..60, 40).is_empty());
        // 50 before it, 40 after.
        assert_eq!(trimmed(50..60, 39), [0]);
        assert_eq!(trimmed(50..60, 30), [0]);
        assert_eq!(trimmed(50..60, 20), [0, 10]);
        assert_eq!(trimmed(50..60, 10), [0, 10, 90]);
        assert_eq!(trimmed(10..20, 30), [90]);
        assert_eq!(trimmed(10..20, 10), [0, 50, 90]);
        // Even that, if there is room for none.
        assert_eq!(trimmed(50..60, 9), [0, 10, 50, 90]);
    }

    #[test]
    fn there_are_only_so_many() {
        let rows = (0..4096).map(|at| (2 * at, 1));
        let mut there = Pieces::from_rows(rows, u64::MAX).unwrap();
        assert!(there.trim(&(8190..8191), u64::MAX).is_empty());
        there.insert(9000, 1);
        assert_eq!(there.trim(&(9000..9001), u64::MAX), [0]);
        assert_eq!(there.size(), 4096);
    }

    /// Every operation, against which of the first 40 bytes are there one by
    /// one.
    #[test]
    fn it_agrees_with_a_set_of_bytes() {
        let mut random = 1u64;
        let mut below = |bound: u64| {
            random = random
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            (random >> 33) % bound
        };
        // Each stands for this many, so that a run may be worth it or not.
        const EACH: u64 = WRITE_BUFFER / 4;
        for _ in 0..300 {
            let mut there: Pieces<u64> = Pieces::default();
            let mut set: BTreeSet<u64> = BTreeSet::new();
            for _ in 0..12 {
                let start = below(40);
                let end = start + below(41 - start);
                let missing = there.missing(start * EACH..end * EACH);
                let by_set: Vec<u64> = (start..end).filter(|n| !set.contains(n)).collect();
                let listed: Vec<u64> = missing
                    .iter()
                    .flat_map(|range| range.start / EACH..range.end / EACH)
                    .collect();
                assert_eq!(listed, by_set);
                // No two next to each other: one request for both.
                assert!(missing.windows(2).all(|two| two[0].end < two[1].start));
                for range in missing {
                    there.insert(range.start, range.end - range.start);
                }
                set.extend(start..end);
                assert_eq!(there.size(), set.len() as u64 * EACH);
                if below(4) == 0 {
                    let most = below(41) * EACH;
                    there.trim(&(start * EACH..end * EACH), most);
                    assert!(there.size() <= most);
                    set.retain(|n| there.has_all(&(n * EACH..(n + 1) * EACH)));
                    assert_eq!(there.size(), set.len() as u64 * EACH);
                }
                // Read step by step, it is every byte wanted once, stored
                // only where it is there.
                let mut at = start;
                while at < 40 {
                    let (stored, range) = match there.step(&(at * EACH..40 * EACH)) {
                        Step::Stored(range) => (true, range),
                        Step::Missing(range) => (false, range),
                    };
                    assert_eq!(range.start, at * EACH);
                    assert!(range.end > range.start);
                    let end = range.end / EACH;
                    if stored {
                        assert!((at..end).all(|n| set.contains(&n)));
                        assert!(end == 40 || (end - at >= 4 && !set.contains(&end)));
                    } else {
                        // What is there after it is worth it.
                        let run = (end..40).take_while(|n| set.contains(n)).count() as u64;
                        assert!(end == 40 || run >= 4 || end + run == 40);
                    }
                    at = end;
                }
            }
        }
    }
}
