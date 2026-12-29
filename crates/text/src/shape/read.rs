//! How a shaped text is read from outside shaping: by a cluster's position,
//! one cluster or a range of them at a time, each answered with a value.
//! Nothing here hands out the tables the answers come from, so what a text
//! keeps can change without its readers (Blink reads a `ShapeResult` through
//! `ShapeResultView` and its glyph iterators in the same way).

use std::ops::Range;

use crate::analysis::CharFlags;

use super::record::{AT_PEN, GlyphRecord};
use super::{
    CLUSTER_DEFAULT_IGNORABLE, CLUSTER_INLINE_OBJECT, CLUSTER_MANDATORY_BREAK,
    CLUSTER_SAFE_TO_BREAK, CLUSTER_SOFT_HYPHEN, CLUSTER_TAB, CLUSTER_WHITESPACE,
    CLUSTER_WORD_SEPARATOR, RunSpacing, ShapedCluster, ShapedGlyph, ShapedRun, ShapedText,
};

/// Where a cluster is in a [`ShapedText`]: what a line, a break token and a
/// [`super::GlyphSpan`] keep of a place in it. Positions of one text compare
/// in logical order; what is at one, which comes next and how many are
/// between two are for the text to say.
///
/// It is a byte offset in the text the clusters were shaped from (Blink's
/// `ShapeResult` is read by text offsets too): the place belongs to the
/// text, whatever the shaping keeps of it. The cluster at one is the first
/// that starts there or after; a cluster's own is where it starts, and the
/// one after a cluster or a run is where its bytes end.
///
/// With the byte goes where the text that gave the position kept that
/// cluster: which of its runs, and which of the run's records the cluster
/// starts with, so that giving it back is not a search (Blink's
/// `ShapeResultView` resolves its offsets to glyphs once, when it is
/// made). It is only a hint: a text checks it, and searches when it is of
/// another shaping.
///
/// The three are one word, the byte in its low half: a position is
/// written and read back whole wherever it is kept, never a field at a
/// time and then all at once, which a processor waits for.
#[derive(Clone, Copy, Default)]
pub struct ClusterPosition(u64);

impl ClusterPosition {
    /// Byte `byte` of the text, where the cluster that starts with record
    /// `glyph` of run `run` is.
    #[inline]
    pub(super) fn new(byte: usize, run: usize, glyph: usize) -> Self {
        // A text's bytes are counted in a u32; a position past them is the
        // text's end, and a hint that doesn't fit is checked as any.
        let byte = u64::from(u32::try_from(byte).unwrap_or(u32::MAX));
        let run = u64::from(u16::try_from(run).unwrap_or(u16::MAX));
        let glyph = u64::from(u16::try_from(glyph).unwrap_or(u16::MAX));
        Self(byte | (run << 32) | (glyph << 48))
    }

    /// The byte of the text it is: where its cluster starts, when it is a
    /// cluster's.
    #[inline]
    pub fn byte(self) -> usize {
        // 32 bits, which a usize has.
        usize::try_from(self.0 & 0xFFFF_FFFF).unwrap_or(usize::MAX)
    }

    /// Which run its cluster was in, for the text that gave it.
    #[inline]
    fn run(self) -> usize {
        usize::try_from((self.0 >> 32) & 0xFFFF).unwrap_or(usize::MAX)
    }

    /// Which of that run's records its cluster started with.
    #[inline]
    fn glyph(self) -> usize {
        usize::try_from(self.0 >> 48).unwrap_or(usize::MAX)
    }
}

impl std::fmt::Debug for ClusterPosition {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClusterPosition")
            .field("byte", &self.byte())
            .field("run", &self.run())
            .field("glyph", &self.glyph())
            .finish()
    }
}

/// By the byte alone: the hint is where to look, not where it is.
impl PartialEq for ClusterPosition {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.byte() == other.byte()
    }
}

impl Eq for ClusterPosition {}

impl PartialOrd for ClusterPosition {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for ClusterPosition {
    #[inline]
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.byte().cmp(&other.byte())
    }
}

impl std::hash::Hash for ClusterPosition {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.byte().hash(state);
    }
}

/// A range of a text's clusters a run at a time ([`ShapedText::run_parts`]):
/// each run's number and its clusters in the range, from either end.
#[derive(Debug, Clone)]
pub struct RunParts<'a> {
    shaped: &'a ShapedText,
    range: Range<ClusterPosition>,
    /// The range's records, and the runs not given yet.
    glyphs: Range<usize>,
    runs: Range<usize>,
}

impl RunParts<'_> {
    /// Run `number`'s clusters in the range, when it has any: from the
    /// range's start or the run's, to the range's end or the run's.
    #[inline]
    fn part(&self, number: usize) -> Option<(usize, Range<ClusterPosition>)> {
        let run = self.shaped.run_records(number)?;
        let first = self.glyphs.start.max(run.first);
        let end = self.glyphs.end.min(run.end);
        if first >= end {
            return None;
        }
        let start = if first == self.glyphs.start {
            self.range.start
        } else {
            ClusterPosition::new(run.byte_start, number, 0)
        };
        let end = if end == self.glyphs.end {
            self.range.end
        } else {
            ClusterPosition::new(run.byte_end, number.saturating_add(1), 0)
        };
        Some((number, start..end))
    }
}

impl Iterator for RunParts<'_> {
    type Item = (usize, Range<ClusterPosition>);

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        while let Some(number) = self.runs.next() {
            if let Some(part) = self.part(number) {
                return Some(part);
            }
        }
        None
    }
}

impl DoubleEndedIterator for RunParts<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        while let Some(number) = self.runs.next_back() {
            if let Some(part) = self.part(number) {
                return Some(part);
            }
        }
        None
    }
}

/// Where a cluster is kept: the first of its records, among all the
/// text's, and the run that record is in. Past the last cluster, the count
/// of the records and of the runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Place {
    pub(super) run: usize,
    pub(super) glyph: usize,
}

/// A run's records and bytes: what its clusters are read off.
#[derive(Debug, Clone, Copy)]
pub(super) struct RunRecords {
    /// Which of the text's runs it is.
    pub(super) number: usize,
    /// Its records, among the text's.
    pub(super) first: usize,
    pub(super) end: usize,
    /// Its bytes in the text.
    pub(super) byte_start: usize,
    pub(super) byte_end: usize,
}

impl ShapedRun {
    /// Its clusters, in logical order.
    #[inline]
    pub fn clusters(&self) -> Range<ClusterPosition> {
        let number = self.number as usize;
        ClusterPosition::new(self.text_range.start, number, 0)
            ..ClusterPosition::new(self.text_range.end, number.saturating_add(1), 0)
    }
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "numbers of records and of runs, each below a `Vec`'s length, and bytes of a \
              text, a run's start added to a place in the run"
)]
impl ShapedText {
    /// Every cluster, in logical order.
    #[inline]
    pub fn all_clusters(&self) -> Range<ClusterPosition> {
        let end = self
            .runs
            .iter()
            .rev()
            .find(|run| !run.glyph_range.is_empty())
            .map_or(0, |run| run.text_range.end);
        ClusterPosition::new(0, 0, 0)..ClusterPosition::new(end, self.runs.len(), 0)
    }

    /// Record `glyph`, with the run it is in: `run`, or the first after it
    /// that has records.
    #[inline]
    fn settled(&self, mut run: usize, glyph: usize) -> Place {
        while self
            .runs
            .get(run)
            .is_some_and(|of| glyph >= of.glyph_range.end)
        {
            run += 1;
        }
        Place { run, glyph }
    }

    /// Where the cluster at `at` is kept: the first that starts there or
    /// after.
    #[inline]
    pub(super) fn place_of(&self, at: ClusterPosition) -> Place {
        // Nearly every position is one this text gave: only the search
        // for the others is a call.
        let place = match self.hinted(at) {
            Some(place) => place,
            None => self.place_and_searched(at.byte()).0,
        };
        debug_assert_eq!(
            place,
            self.place_and_searched(at.byte()).0,
            "the cluster at byte {} of the text",
            at.byte()
        );
        place
    }

    /// [`Self::place_of`], and how many records were searched for it:
    /// `None` when it is where the position says.
    pub(super) fn place_and_searched_of(&self, at: ClusterPosition) -> (Place, Option<usize>) {
        match self.hinted(at) {
            Some(place) => (place, None),
            None => {
                let (place, searched) = self.place_and_searched(at.byte());
                (place, Some(searched))
            }
        }
    }

    /// Where the text that gave `at` kept its cluster, when this one keeps
    /// it there too (it does unless it is another shaping): a cluster that
    /// starts at the byte, or the first to start after it (a run's, past
    /// what no font was found for), or nothing past the last run.
    #[inline]
    fn hinted(&self, at: ClusterPosition) -> Option<Place> {
        let byte = at.byte();
        let (run, glyph) = (at.run(), at.glyph());
        // The runs before `run` end at or before the byte: their clusters
        // start before it.
        let none_before = || {
            run == 0
                || self
                    .runs
                    .get(run - 1)
                    .is_some_and(|before| before.text_range.end <= byte)
        };
        match self.runs.get(run) {
            // A run's first cluster starts where the run does: most
            // positions are a run's ends, told by the run alone.
            Some(of) if glyph == 0 => {
                let start = of.text_range.start;
                (!of.glyph_range.is_empty() && (start == byte || (start > byte && none_before())))
                    .then_some(Place {
                        run,
                        glyph: of.glyph_range.start,
                    })
            }
            Some(of) => byte
                .checked_sub(of.text_range.start)
                .and_then(|start| self.hinted_in(of, at, start))
                .map(|glyph| Place { run, glyph }),
            None => (run == self.runs.len() && glyph == 0 && none_before()).then_some(Place {
                run,
                glyph: self.glyphs.len(),
            }),
        }
    }

    /// Where the cluster at byte `byte` is kept, and how many records were
    /// searched for it: for a position this text didn't give.
    #[inline(never)]
    pub(super) fn place_and_searched(&self, byte: usize) -> (Place, usize) {
        // The runs are in the order of their bytes, none over another.
        let run = self.runs.partition_point(|run| run.text_range.end <= byte);
        let Some(of) = self.runs.get(run) else {
            return (
                Place {
                    run,
                    glyph: self.glyphs.len(),
                },
                0,
            );
        };
        // Its first cluster starts where it does.
        let Some(at) = byte.checked_sub(of.text_range.start).filter(|&at| at > 0) else {
            return (self.settled(run, of.glyph_range.start), 0);
        };
        // A cluster's records are next to each other, and the clusters in
        // the order of where they start.
        let records = &self.glyphs[of.glyph_range.clone()];
        let glyph = of.glyph_range.start + records.partition_point(|record| record.at() < at);
        (self.settled(run, glyph), records.len())
    }

    /// Where `range` starts and ends. The end's run is the one the range's
    /// last record is in, or one after it; the start's is the one its
    /// first record is in, when it has any.
    //
    // What reads a run's clusters asks this for each run, and it is a few
    // compares when the range is the run's: inlined wherever it is asked,
    // with the searches left out of line.
    #[inline(always)]
    pub(super) fn places(&self, range: &Range<ClusterPosition>) -> Range<Place> {
        // Nearly every range is of one run's clusters, the run its start
        // says: both ends are found in that run, with no other looked at.
        let run = range.start.run();
        match self.runs.get(run) {
            Some(of)
                if !of.glyph_range.is_empty()
                    && of.text_range.start <= range.start.byte()
                    && range.end.byte() <= of.text_range.end =>
            {
                let places = Place {
                    run,
                    glyph: self.glyph_in(of, range.start),
                }..Place {
                    run,
                    glyph: self.glyph_in(of, range.end),
                };
                // A range that ends before it starts has no cluster, found
                // either way; where its end is said to be doesn't matter.
                debug_assert!(
                    range.end < range.start
                        || (places.start.glyph, places.end.glyph)
                            == (
                                self.place_of(range.start).glyph,
                                self.place_of(range.end).glyph
                            ),
                    "the ends of {range:?}, found in run {run} as {places:?} and elsewhere in \
                     the text"
                );
                places
            }
            _ => self.places_anywhere(range.start, range.end),
        }
    }

    /// [`Self::places`] of a range that isn't of one run's clusters: few
    /// are, and what reads the others is the smaller without it.
    #[inline(never)]
    fn places_anywhere(&self, start: ClusterPosition, end: ClusterPosition) -> Range<Place> {
        self.place_of(start)..self.place_of(end)
    }

    /// The first record of run `of` whose cluster starts at or after `at`,
    /// or the end of the run's records: `at` is a byte of the run, or its
    /// end.
    #[inline(always)]
    fn glyph_in(&self, of: &ShapedRun, at: ClusterPosition) -> usize {
        let byte = at.byte();
        let (first, end) = (of.glyph_range.start, of.glyph_range.end);
        if byte >= of.text_range.end {
            return end;
        }
        // The run's first cluster starts where the run does.
        let Some(start) = byte
            .checked_sub(of.text_range.start)
            .filter(|&start| start > 0)
        else {
            return first;
        };
        match self.hinted_in(of, at, start) {
            Some(hinted) => hinted,
            None => self.glyph_searched_in(of, start),
        }
    }

    /// The record of run `of` that `at` says its cluster starts with, when
    /// the first cluster to start at byte `start` of the run or after does
    /// start with it: one after the run's first, with the record before it
    /// of a cluster that starts before the byte. Whatever gave the
    /// position, that is the place then.
    ///
    /// This is the one place a position's record is taken for where its
    /// cluster is.
    #[inline(always)]
    fn hinted_in(&self, of: &ShapedRun, at: ClusterPosition, start: usize) -> Option<usize> {
        let (first, end) = (of.glyph_range.start, of.glyph_range.end);
        let hinted = first + at.glyph();
        (hinted > first
            && hinted < end
            && self
                .glyphs
                .get(hinted - 1)
                .is_some_and(|before| before.at() < start)
            && self
                .glyphs
                .get(hinted)
                .is_some_and(|here| here.at() >= start))
        .then_some(hinted)
    }

    /// [`Self::glyph_in`] for a position another shaping gave: the first
    /// record of `of` whose cluster starts at byte `start` of the run or
    /// after.
    #[inline(never)]
    fn glyph_searched_in(&self, of: &ShapedRun, start: usize) -> usize {
        let Some(records) = self.glyphs.get(of.glyph_range.clone()) else {
            return of.glyph_range.end;
        };
        of.glyph_range.start + records.partition_point(|record| record.at() < start)
    }

    /// Run `number`'s records and bytes; `None` past the last run.
    #[inline]
    fn run_records(&self, number: usize) -> Option<RunRecords> {
        let run = self.runs.get(number)?;
        Some(RunRecords {
            number,
            first: run.glyph_range.start,
            end: run.glyph_range.end,
            byte_start: run.text_range.start,
            byte_end: run.text_range.end,
        })
    }

    /// The first run from `number` on that has records past record `glyph`.
    #[inline]
    pub(super) fn run_records_from(&self, mut number: usize, glyph: usize) -> Option<RunRecords> {
        loop {
            let run = self.run_records(number)?;
            if glyph < run.end {
                return Some(run);
            }
            number += 1;
        }
    }

    /// The cluster of `run` that starts with record `first`, which is one
    /// of the run's.
    #[inline]
    fn cluster_in(&self, run: RunRecords, first: usize) -> Cluster<'_> {
        let records = &self.glyphs[first..run.end];
        let record = records[0];
        // Its records, and what they come to.
        let mut advance = 0.0 + record.advance();
        let mut count = 1;
        while let Some(more) = records.get(count)
            && more.at() == record.at()
        {
            advance += more.advance();
            count += 1;
        }
        Cluster {
            shaped: self,
            run: run.number,
            in_run: first - run.first,
            first,
            end: first + count,
            byte_start: run.byte_start + record.at(),
            // To the next one's start, or the run's end.
            byte_end: records
                .get(count)
                .map_or(run.byte_end, |next| run.byte_start + next.at()),
            ends_run: count == records.len(),
            advance,
            record,
        }
    }

    /// The cluster kept at `place`, which is one's.
    #[inline]
    fn cluster_at(&self, place: Place) -> Cluster<'_> {
        let run = self.run_records(place.run).expect("a cluster's run");
        self.cluster_in(run, place.glyph)
    }

    /// The cluster whose last record is the one before `end`, which is in
    /// `run` or a run before it.
    #[inline]
    fn cluster_before(&self, mut run: usize, end: usize) -> Option<Cluster<'_>> {
        while self
            .runs
            .get(run)
            .is_none_or(|of| of.glyph_range.start >= end)
        {
            run = run.checked_sub(1)?;
        }
        let of = self.run_records(run)?;
        let at = self.glyphs.get(end.checked_sub(1)?)?.at();
        let mut first = end - 1;
        while first > of.first
            && self
                .glyphs
                .get(first - 1)
                .is_some_and(|record| record.at() == at)
        {
            first -= 1;
        }
        Some(self.cluster_in(of, first))
    }

    /// Byte `byte` of the text as a position: where the first cluster that
    /// starts there or after is, with where this text keeps it. What cuts
    /// a text where no run ends (a style's end, inside a run of two styles
    /// shaped alike) asks this once, and keeps the answer.
    pub fn position_at(&self, byte: usize) -> ClusterPosition {
        let end = self.all_clusters().end;
        self.clusters(ClusterPosition::new(byte, usize::MAX, usize::MAX)..end)
            .position()
            .unwrap_or(end)
    }

    /// The cluster at `at`, which is one of this text's.
    #[inline]
    pub fn cluster(&self, at: ClusterPosition) -> Cluster<'_> {
        self.cluster_at(self.place_of(at))
    }

    /// The clusters of `range`, in logical order.
    #[inline]
    pub fn clusters(&self, range: Range<ClusterPosition>) -> Clusters<'_> {
        let range = self.places(&range);
        Clusters {
            shaped: self,
            front: range.start.glyph,
            back: range.end.glyph,
            run: self.run_records(range.start.run),
            back_run: range.end.run,
        }
    }

    /// `range` a run at a time, in logical order: each run that has some
    /// of its clusters, with those. A range's glyphs are drawn a font at a
    /// time, and a run is in one (Blink's `ShapeResultView` keeps a part
    /// for each run it is of).
    #[inline]
    pub fn run_parts(&self, range: &Range<ClusterPosition>) -> RunParts<'_> {
        let places = self.places(range);
        let glyphs = places.start.glyph..places.end.glyph;
        RunParts {
            shaped: self,
            range: range.clone(),
            // None of a range with no cluster. The end's run is the last
            // that may have a record of it.
            runs: if glyphs.is_empty() {
                0..0
            } else {
                places.start.run..places.end.run.saturating_add(1)
            },
            glyphs,
        }
    }

    /// The bytes of the text `range`'s clusters are of, from where the
    /// first starts to where the last ends; `None` when it has none.
    #[inline]
    pub fn byte_range(&self, range: &Range<ClusterPosition>) -> Option<Range<usize>> {
        let places = self.places(range);
        let bytes = self.byte_range_of(&places);
        debug_assert_eq!(bytes, {
            let mut clusters = self.clusters(range.clone());
            clusters.next().map(|first| {
                let last = clusters.next_back().unwrap_or(first);
                first.byte_start..last.byte_end
            })
        });
        bytes
    }

    /// [`Self::byte_range`], read off the records at the range's ends.
    #[inline]
    fn byte_range_of(&self, places: &Range<Place>) -> Option<Range<usize>> {
        let (first, end) = (places.start.glyph, places.end.glyph);
        if first >= end {
            return None;
        }
        let start =
            self.runs.get(places.start.run)?.text_range.start + self.glyphs.get(first)?.at();
        // The run the last record is in: the end's, or one before it.
        let mut run = places.end.run;
        while self
            .runs
            .get(run)
            .is_none_or(|of| of.glyph_range.start >= end)
        {
            run = run.checked_sub(1)?;
        }
        let of = self.runs.get(run)?;
        // The last cluster goes to the next one's start, or its run's end.
        Some(
            start..match self.glyphs.get(end) {
                Some(next) if end < of.glyph_range.end => of.text_range.start + next.at(),
                _ => of.text_range.end,
            },
        )
    }

    /// How many clusters `range` has.
    #[inline]
    pub fn cluster_count(&self, range: &Range<ClusterPosition>) -> usize {
        self.clusters(range.clone()).count()
    }

    /// The most clusters `range` has: the records they are kept as.
    #[inline]
    pub fn cluster_count_at_most(&self, range: &Range<ClusterPosition>) -> usize {
        let range = self.places(range);
        range.end.glyph.saturating_sub(range.start.glyph)
    }

    /// Record `index` as a glyph, with where it is drawn from the pen.
    #[inline]
    pub(super) fn glyph(&self, index: usize, record: GlyphRecord) -> ShapedGlyph {
        let (x_offset, y_offset) = if self.offsets.is_empty() {
            AT_PEN
        } else {
            self.offsets
                .binary_search_by_key(&index, |offset| offset.glyph as usize)
                .ok()
                .and_then(|found| self.offsets.get(found))
                .map_or(AT_PEN, |offset| (offset.x, offset.y))
        };
        ShapedGlyph {
            id: u32::from(record.id()),
            x_offset,
            y_offset,
            advance: record.advance(),
        }
    }

    /// Gives `f` each glyph of `range` as it is kept, in logical order or
    /// from the last to the first: what a span with no spacing draws.
    #[inline]
    pub(super) fn for_each_glyph_kept(
        &self,
        range: &Range<ClusterPosition>,
        backwards: bool,
        mut f: impl FnMut(ShapedGlyph),
    ) {
        let range = self.places(range);
        let (start, end) = (range.start.glyph, range.end.glyph);
        let Some(records) = self.glyphs.get(start..end) else {
            return;
        };
        let mut give = |record: &GlyphRecord, (x_offset, y_offset): (f32, f32)| {
            // A record of no glyph is its cluster's, with nothing to draw.
            if record.is_glyph() {
                f(ShapedGlyph {
                    id: u32::from(record.id()),
                    x_offset,
                    y_offset,
                    advance: record.advance(),
                });
            }
        };
        if self.offsets.is_empty() {
            if backwards {
                records.iter().rev().for_each(|record| give(record, AT_PEN));
            } else {
                records.iter().for_each(|record| give(record, AT_PEN));
            }
            return;
        }
        // The offsets are in the glyphs' order: gone through alongside.
        let offsets = self.offsets.as_slice();
        if backwards {
            let mut left = offsets.partition_point(|offset| (offset.glyph as usize) < end);
            for (index, record) in (start..end).zip(records).rev() {
                let offset = left
                    .checked_sub(1)
                    .and_then(|last| offsets.get(last))
                    .filter(|offset| offset.glyph as usize == index);
                if offset.is_some() {
                    left -= 1;
                }
                give(record, offset.map_or(AT_PEN, |offset| (offset.x, offset.y)));
            }
        } else {
            let mut next = offsets.partition_point(|offset| (offset.glyph as usize) < start);
            for (index, record) in (start..end).zip(records) {
                let offset = offsets
                    .get(next)
                    .filter(|offset| offset.glyph as usize == index);
                if offset.is_some() {
                    next += 1;
                }
                give(record, offset.map_or(AT_PEN, |offset| (offset.x, offset.y)));
            }
        }
    }

    /// The clusters from `range`'s first that start before a byte of the
    /// text, as one: `until` is given the byte the first starts at, and
    /// says which. The first is always one of them, and they are of one
    /// run: the stretch ends with the run's last cluster when the byte is
    /// past it. `None` when `range` has no cluster.
    ///
    /// The advance is what a line gets by adding, to nothing, each
    /// cluster's advance with `spacing` in logical order, or from the last
    /// when `backwards`; a cluster of no glyph adds nothing. It is read off
    /// the glyphs kept, with nothing made of each cluster (Blink's
    /// `ShapeResultView` adds up a range's glyph data for its width in the
    /// same way).
    #[inline]
    pub fn stretch(
        &self,
        range: Range<ClusterPosition>,
        until: impl FnOnce(usize) -> usize,
        spacing: RunSpacing,
        backwards: bool,
    ) -> Option<Stretch> {
        let places = self.places(&range);
        if places.start.glyph >= places.end.glyph {
            return None;
        }
        let run = self.run_records(places.start.run)?;
        let from = places.start.glyph;
        let records = self.glyphs.get(from..places.end.glyph.min(run.end))?;
        let first = *records.first()?;
        let byte_start = run.byte_start + first.at();
        // Where the clusters stop, as a place in the run: a cluster's
        // records are all before it, or none is.
        let limit = until(byte_start)
            .saturating_sub(run.byte_start)
            .max(first.at() + 1);
        // Nearly every range is in one style: all of it, with no search.
        let count = if records.last().is_some_and(|last| last.at() < limit) {
            records.len()
        } else {
            records.partition_point(|record| record.at() < limit)
        };
        let (advance, has_glyphs) = self.advance_of(run, from, from + count, spacing, backwards);
        let end = from + count;
        Some(Stretch {
            start: ClusterPosition::new(byte_start, run.number, from - run.first),
            end: match self.glyphs.get(end) {
                Some(next) if end < run.end => {
                    ClusterPosition::new(run.byte_start + next.at(), run.number, end - run.first)
                }
                _ => ClusterPosition::new(run.byte_end, run.number + 1, 0),
            },
            advance,
            has_glyphs,
        })
    }

    /// What the clusters of `run` in its records `front..back` come to
    /// with `spacing`, added to nothing in logical order or from the last
    /// when `backwards`, and whether any has a glyph. A cluster of no glyph
    /// adds nothing.
    ///
    /// This is where it is said how a range's advance is read: off where
    /// the glyphs end when that is kept for the run, as a line of them was
    /// broken, and which order they are added in then shows only in the
    /// last bits; else a cluster at a time, as it is for a spacing, which
    /// depends on what each cluster is. Few ranges are read so: a line is
    /// broken before it is built, and where its glyphs end is kept then.
    #[inline]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "numbers of records, the second after the first"
    )]
    fn advance_of(
        &self,
        run: RunRecords,
        front: usize,
        back: usize,
        spacing: RunSpacing,
        backwards: bool,
    ) -> (f32, bool) {
        if spacing.is_none()
            && let Some(advance) = self.advance_between(run.number, front, back)
        {
            #[cfg(debug_assertions)]
            {
                let read = self.advance_by_cluster(run, front, back, spacing, backwards);
                assert!(
                    read.1
                        && (advance - read.0).abs()
                            <= super::positions::sums_apart(read.0, back - front),
                    "a range's advance off where its glyphs end, {advance}, and a cluster at a \
                     time, {read:?}"
                );
            }
            return (advance, true);
        }
        self.advance_by_cluster(run, front, back, spacing, backwards)
    }

    /// What the clusters of `run` in records `front..back` come to with
    /// `spacing`, a cluster at a time, and whether any has a glyph.
    fn advance_by_cluster(
        &self,
        run: RunRecords,
        front: usize,
        back: usize,
        spacing: RunSpacing,
        backwards: bool,
    ) -> (f32, bool) {
        let clusters = Clusters {
            shaped: self,
            front,
            back,
            run: Some(run),
            back_run: run.number,
        };
        let mut sum: Option<f32> = None;
        let mut has_glyphs = false;
        let mut add = |cluster: Cluster<'_>| {
            let advance = if cluster.glyph_count() == 0 {
                0.0
            } else {
                has_glyphs = true;
                cluster.spaced_advance(spacing)
            };
            sum = Some(sum.map_or(advance, |sum| sum + advance));
        };
        if backwards {
            clusters.rev().for_each(&mut add);
        } else {
            clusters.for_each(&mut add);
        }
        (sum.unwrap_or(0.0), has_glyphs)
    }

    /// Overrides a cluster's advance (used for tab-stop expansion in CSS line
    /// breaking): its first record's is what makes up the difference.
    pub fn set_cluster_advance(&mut self, at: ClusterPosition, advance: f32) {
        // Where the glyphs end is of the advances there were.
        self.positions.take();
        let place = self.place_of(at);
        if place.run >= self.runs.len() {
            return;
        }
        let cluster = self.cluster_at(place);
        let (first, others) = (cluster.first, cluster.end - cluster.first - 1);
        let was = cluster.advance;
        if let Some(record) = self.glyphs.get_mut(first) {
            // A tab is one glyph, or none: its advance is the cluster's.
            record.set_advance(if others == 0 {
                advance
            } else {
                record.advance() + (advance - was)
            });
        }
    }

    /// What `run`'s first character is, or `None` for a run of none.
    #[inline]
    pub fn run_start(&self, run: &ShapedRun) -> Option<RunStart> {
        if run.text_range.start >= self.analysis.len() {
            return None;
        }
        let first = self.analysis.flags(run.text_range.start);
        Some(RunStart {
            is_grapheme_start: first.is_grapheme_start(),
            breaks_before: first.is_line_break_opportunity(),
        })
    }

    /// The paragraph's embedding level (even is left to right).
    #[inline]
    pub fn paragraph_level(&self) -> u8 {
        self.analysis.paragraph_level
    }

    /// The embedding level of the character at byte `offset` of the text;
    /// the paragraph's at the text's end.
    pub fn bidi_level_at(&self, offset: usize) -> u8 {
        self.analysis
            .run_at(offset)
            .map_or(self.analysis.paragraph_level, |run| run.bidi_level)
    }
}

/// What a run of clusters comes to as one: [`ShapedText::stretch`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stretch {
    /// Its first cluster, and the one after its last.
    pub start: ClusterPosition,
    pub end: ClusterPosition,
    /// What the advances of its clusters that have glyphs come to.
    pub advance: f32,
    /// Whether any of its clusters has a glyph.
    pub has_glyphs: bool,
}

/// A cluster a line treats as any other: not a forced break, a tab, a soft
/// hyphen or an inline object. What breaking a line and measuring a text
/// need of one, and no more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlainCluster {
    /// The byte it starts at, its run and which of the run's records it
    /// starts with: its position, which few of them are asked for.
    place: (usize, usize, usize),
    /// Its advance in px without spacing.
    pub advance: f32,
    /// Whether a grapheme cluster starts with it: a line can only end
    /// before one that does.
    pub is_grapheme_start: bool,
    /// Whether a line may break before it: a grapheme cluster starts with
    /// it, at a line break opportunity.
    pub breaks_before: bool,
    /// Whether it is a space that hangs at a line's end: U+0020 or U+3000.
    pub is_space: bool,
    pub is_default_ignorable: bool,
}

impl PlainCluster {
    /// Where it is.
    #[inline]
    pub fn position(&self) -> ClusterPosition {
        let (byte, run, glyph) = self.place;
        ClusterPosition::new(byte, run, glyph)
    }

    /// The byte of the text it starts at.
    #[inline]
    pub fn byte(&self) -> usize {
        self.place.0
    }

    /// Which of the text's runs it is in.
    #[inline]
    pub(super) fn run(&self) -> usize {
        self.place.1
    }
}

/// Why [`Clusters::plain`] went no further.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlainEnd {
    /// The range, or the bytes asked for, ended.
    End,
    /// The next cluster isn't a plain one.
    NotPlain,
    /// The visitor said to stop at the next cluster.
    Stopped,
}

/// A run's first character.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct RunStart {
    /// Whether a grapheme cluster starts with it.
    pub is_grapheme_start: bool,
    /// Whether a line may break before it.
    pub breaks_before: bool,
}

/// What a text keeps, for the tests of shaping: nothing else reads these.
impl ShapedText {
    /// Every cluster, as it is read.
    #[doc(hidden)]
    pub fn clusters_for_testing(&self) -> Vec<ShapedCluster> {
        self.clusters(self.all_clusters())
            .map(|cluster| cluster.record())
            .collect()
    }

    /// Every glyph, in logical order.
    #[doc(hidden)]
    pub fn glyphs_for_testing(&self) -> Vec<ShapedGlyph> {
        self.clusters(self.all_clusters())
            .flat_map(|cluster| cluster.glyphs())
            .collect()
    }

    /// How many glyphs it has room for.
    #[doc(hidden)]
    pub fn glyph_capacity_for_testing(&self) -> usize {
        self.glyphs.capacity()
    }

    /// How many glyphs it keeps an offset from the pen for.
    #[doc(hidden)]
    pub fn glyph_offsets_for_testing(&self) -> usize {
        self.offsets.len()
    }

    #[doc(hidden)]
    pub fn analysis_for_testing(&self) -> &crate::analysis::TextAnalysis {
        &self.analysis
    }

    /// The position of the cluster numbered `index` in logical order.
    #[doc(hidden)]
    pub fn position_for_testing(&self, index: usize) -> ClusterPosition {
        let all = self.all_clusters();
        self.clusters(all.clone())
            .nth(index)
            .map_or(all.end, |cluster| cluster.position())
    }

    /// The number, in logical order, of the cluster at `at`.
    #[doc(hidden)]
    pub fn index_for_testing(&self, at: ClusterPosition) -> usize {
        self.cluster_count(&(self.all_clusters().start..at))
    }

    /// The number of the cluster at `at`, and how many glyphs were searched
    /// for it: `None` when it is where the position says.
    #[doc(hidden)]
    pub fn index_and_searched_for_testing(&self, at: ClusterPosition) -> (usize, Option<usize>) {
        (self.index_for_testing(at), self.place_and_searched_of(at).1)
    }

    /// Byte `offset` of the text as a position that says nothing of where
    /// its cluster is kept.
    #[doc(hidden)]
    pub fn unhinted_position_for_testing(&self, offset: usize) -> ClusterPosition {
        ClusterPosition::new(offset, usize::MAX, usize::MAX)
    }

    /// The numbers, in logical order, of the clusters of run `run`.
    #[doc(hidden)]
    pub fn cluster_range_for_testing(&self, run: usize) -> Range<usize> {
        let clusters = self.runs[run].clusters();
        self.index_for_testing(clusters.start)..self.index_for_testing(clusters.end)
    }
}

/// One cluster of a [`ShapedText`]: one or more characters, as zero or more
/// glyphs.
#[derive(Clone, Copy)]
pub struct Cluster<'a> {
    shaped: &'a ShapedText,
    /// The run it is in, and which of the run's records its first is.
    run: usize,
    in_run: usize,
    /// Its records, among the text's.
    first: usize,
    end: usize,
    /// Its bytes in the text.
    byte_start: usize,
    byte_end: usize,
    /// Whether it is the last of its run.
    ends_run: bool,
    /// What its records' advances come to.
    advance: f32,
    /// Its first record, which says what the text is before it.
    record: GlyphRecord,
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "numbers of records and of runs, each below a `Vec`'s length"
)]
impl<'a> Cluster<'a> {
    #[inline]
    pub fn position(&self) -> ClusterPosition {
        ClusterPosition::new(self.byte_start, self.run, self.in_run)
    }

    /// Which of the text's runs it is in.
    #[inline]
    pub fn run(&self) -> usize {
        self.run
    }

    /// Where the cluster after this one is, or the end of the text's.
    #[inline]
    pub fn next_position(&self) -> ClusterPosition {
        if self.ends_run {
            ClusterPosition::new(self.byte_end, self.run + 1, 0)
        } else {
            let records = self.end - self.first;
            ClusterPosition::new(self.byte_end, self.run, self.in_run + records)
        }
    }

    /// Its bytes in the text.
    #[inline]
    pub fn byte_range(&self) -> Range<usize> {
        self.byte_start..self.byte_end
    }

    /// What its first character is.
    #[inline]
    fn first_flags(&self) -> CharFlags {
        self.shaped.analysis.flags(self.byte_start)
    }

    /// Whether an under- or overline is whole at it under an `auto`
    /// `text-decoration-skip-ink`: its first character says, as in Blink.
    #[inline]
    pub(super) fn keeps_decoration_line(&self) -> bool {
        self.first_flags().keeps_decoration_line()
    }

    /// Its advance in px without spacing: its glyphs', or what a tab or an
    /// inline object was given.
    #[inline]
    pub fn advance(&self) -> f32 {
        self.advance
    }

    /// Its advance with `spacing`.
    #[inline]
    pub fn spaced_advance(&self, spacing: RunSpacing) -> f32 {
        self.advance + self.spacing_delta(spacing)
    }

    /// What `spacing` adds to its advance.
    #[inline]
    pub fn spacing_delta(&self, spacing: RunSpacing) -> f32 {
        // Most text has none: nothing of the cluster is read for it.
        if spacing.is_none()
            || self.first_flags().is_break_or_object()
            || self.is_default_ignorable()
        {
            return 0.0;
        }
        let mut delta = if self.ends_grapheme() {
            spacing.letter_spacing
        } else {
            0.0
        };
        if self.is_word_separator() {
            delta += spacing.word_spacing + spacing.extra_word_spacing;
        }
        delta
    }

    /// Whether its characters are all whitespace.
    #[inline]
    pub fn is_whitespace(&self) -> bool {
        self.shaped.analysis.all_whitespace(self.byte_range())
    }

    /// Whether it is a space or a no-break space, alone.
    #[inline]
    pub fn is_word_separator(&self) -> bool {
        let first = self.first_flags();
        // U+0020 is one byte, U+00A0 two.
        match self.byte_end - self.byte_start {
            1 => first.is_space(),
            2 => first.is_no_break_space(),
            _ => false,
        }
    }

    /// Whether it is a tab, alone.
    #[inline]
    pub fn is_tab(&self) -> bool {
        self.byte_end - self.byte_start == 1 && self.first_flags().is_tab()
    }

    #[inline]
    pub fn is_mandatory_break(&self) -> bool {
        self.first_flags().is_mandatory_break()
    }

    /// Whether its last character is a soft hyphen.
    #[inline]
    pub fn is_soft_hyphen(&self) -> bool {
        // A character's last byte says what it is, as its first does.
        self.shaped
            .analysis
            .flags(self.byte_end - 1)
            .is_soft_hyphen()
    }

    #[inline]
    pub fn is_inline_object(&self) -> bool {
        self.first_flags().is_inline_object()
    }

    /// Whether its characters are all default ignorable.
    #[inline]
    pub fn is_default_ignorable(&self) -> bool {
        self.shaped
            .analysis
            .all_default_ignorable(self.byte_range())
    }

    #[inline]
    pub fn safe_to_break_before(&self) -> bool {
        self.record.safe_to_break_before()
    }

    #[inline]
    pub fn safe_to_concat_before(&self) -> bool {
        self.record.safe_to_concat_before()
    }

    /// Whether a grapheme cluster ends with it (`letter-spacing` goes
    /// between grapheme clusters, never inside one, and not before a
    /// format control that extends one).
    #[inline]
    pub fn ends_grapheme(&self) -> bool {
        self.shaped.analysis.ends_grapheme(self.byte_end)
    }

    /// Whether a grapheme cluster starts with it.
    #[inline]
    pub fn is_grapheme_start(&self) -> bool {
        self.first_flags().is_grapheme_start()
    }

    /// Whether a line may break before it (UAX #14, under the rule the text
    /// was analyzed with).
    #[inline]
    pub fn breaks_before(&self) -> bool {
        self.first_flags().is_line_break_opportunity()
    }

    /// The numbers of its glyphs' records: none of a cluster of no glyph.
    #[inline]
    pub(super) fn glyph_indices(&self) -> Range<usize> {
        if self.record.is_glyph() {
            self.first..self.end
        } else {
            self.first..self.first
        }
    }

    #[inline]
    pub fn glyph_count(&self) -> usize {
        self.glyph_indices().len()
    }

    /// Its glyphs, in logical order.
    #[inline]
    pub fn glyphs(
        &self,
    ) -> impl DoubleEndedIterator<Item = ShapedGlyph> + ExactSizeIterator + use<'a> {
        let shaped = self.shaped;
        self.glyph_indices()
            .map(move |index| shaped.glyph(index, shaped.glyphs[index]))
    }

    /// What it is, as one value: for the tests of shaping, and to compare
    /// two by.
    #[doc(hidden)]
    pub fn record(&self) -> ShapedCluster {
        let mut flags: u8 = 0;
        for (flag, set) in [
            (CLUSTER_WHITESPACE, self.is_whitespace()),
            (CLUSTER_WORD_SEPARATOR, self.is_word_separator()),
            (CLUSTER_TAB, self.is_tab()),
            (CLUSTER_MANDATORY_BREAK, self.is_mandatory_break()),
            (CLUSTER_SOFT_HYPHEN, self.is_soft_hyphen()),
            (CLUSTER_INLINE_OBJECT, self.is_inline_object()),
            (CLUSTER_DEFAULT_IGNORABLE, self.is_default_ignorable()),
            (CLUSTER_SAFE_TO_BREAK, self.safe_to_break_before()),
        ] {
            if set {
                flags |= flag;
            }
        }
        let glyphs = self.glyph_indices();
        // Bytes of a text and numbers of its records are counted in u32s.
        let narrow = |at: usize| u32::try_from(at).unwrap_or(u32::MAX);
        ShapedCluster {
            text_range: narrow(self.byte_start)..narrow(self.byte_end),
            glyph_range: narrow(glyphs.start)..narrow(glyphs.end),
            advance: self.advance,
            flags,
            safe_to_concat_before: self.safe_to_concat_before(),
            ends_grapheme: self.ends_grapheme(),
        }
    }
}

/// By what a cluster is, with where it is: two texts shaped alike have equal
/// clusters.
impl PartialEq for Cluster<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.record() == other.record()
            && self.is_grapheme_start() == other.is_grapheme_start()
            && self.breaks_before() == other.breaks_before()
            && self.glyphs().eq(other.glyphs())
    }
}

impl std::fmt::Debug for Cluster<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cluster")
            .field("record", &self.record())
            .field("is_grapheme_start", &self.is_grapheme_start())
            .field("breaks_before", &self.breaks_before())
            .field("glyphs", &self.glyphs().collect::<Vec<_>>())
            .finish()
    }
}

/// The clusters of a range of a [`ShapedText`], in logical order.
#[derive(Clone)]
pub struct Clusters<'a> {
    pub(super) shaped: &'a ShapedText,
    /// The first record of the first one left.
    pub(super) front: usize,
    /// The record after the last of the last one left.
    pub(super) back: usize,
    /// The run `front` is in, while there are clusters left.
    pub(super) run: Option<RunRecords>,
    /// The run `back` is in, or one after it.
    back_run: usize,
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "numbers of records and of runs, each below a `Vec`'s length, and bytes of a \
              text, a run's start added to a place in the run"
)]
impl<'a> Clusters<'a> {
    /// The first one left, not taken: [`Self::pass`] goes on from it.
    #[inline]
    pub fn first(&self) -> Option<Cluster<'a>> {
        if self.front >= self.back {
            return None;
        }
        Some(self.shaped.cluster_in(self.run?, self.front))
    }

    /// Goes past `cluster`, which is the first one left.
    #[inline]
    pub fn pass(&mut self, cluster: &Cluster<'a>) {
        debug_assert_eq!(cluster.first, self.front, "not the first cluster left");
        self.front = cluster.end;
        if cluster.ends_run && self.front < self.back {
            self.run = self.shaped.run_records_from(cluster.run + 1, self.front);
        }
    }

    /// Which of the text's runs the first one left is in; `None` when none
    /// is.
    #[inline]
    pub fn run(&self) -> Option<usize> {
        if self.front >= self.back {
            return None;
        }
        Some(self.run?.number)
    }

    /// Where the first one left is; `None` when none is.
    #[inline]
    pub fn position(&self) -> Option<ClusterPosition> {
        if self.front >= self.back {
            return None;
        }
        let run = self.run?;
        let record = self.shaped.glyphs.get(self.front)?;
        Some(ClusterPosition::new(
            run.byte_start + record.at(),
            run.number,
            self.front - run.first,
        ))
    }

    /// Takes the plain clusters left that start before `byte_end` of
    /// `text` (the text these were shaped from), giving `visit` each,
    /// until one isn't plain or `visit` returns `false`: that one is the
    /// first left then. Returns why it went no further.
    ///
    /// This is the loop a line of ordinary text is broken and measured
    /// with: it reads the least a text keeps of each cluster, and is the
    /// text's to write for however it keeps them (Blink's
    /// `ShapingLineBreaker` walks a `ShapeResult` for `LineBreaker` in the
    /// same way).
    #[inline]
    pub fn plain(
        &mut self,
        text: &str,
        byte_end: usize,
        mut visit: impl FnMut(PlainCluster) -> bool,
    ) -> PlainEnd {
        let shaped = self.shaped;
        let bytes = text.as_bytes();
        let flags = shaped.analysis.flags_of_bytes();
        while self.front < self.back
            && let Some(run) = self.run
        {
            let records = &shaped.glyphs[..run.end.min(self.back)];
            let mut index = self.front;
            while let Some(&record) = records.get(index) {
                // Where it stops is the first one left.
                self.front = index;
                let cluster_start = run.byte_start + record.at();
                if cluster_start >= byte_end {
                    return PlainEnd::End;
                }
                // Its records, and what they come to.
                let mut advance = 0.0 + record.advance();
                let mut next = index + 1;
                while let Some(more) = records.get(next)
                    && more.at() == record.at()
                {
                    advance += more.advance();
                    next += 1;
                }
                // To the next one's start, or the run's end.
                let cluster_end = match shaped.glyphs.get(next) {
                    Some(after) if next < run.end => run.byte_start + after.at(),
                    _ => run.byte_end,
                };
                let (Some(&first), Some(&last)) = (
                    flags.get(cluster_start),
                    flags.get(cluster_end.wrapping_sub(1)),
                ) else {
                    // A cluster is of bytes of the text.
                    return PlainEnd::NotPlain;
                };
                // Few characters are any of these: told by one test of
                // what the first and the last are.
                if first.or(last).may_be_on_its_own()
                    && (first.is_break_or_object()
                        || last.is_soft_hyphen()
                        || (first.is_tab() && cluster_end - cluster_start == 1))
                {
                    return PlainEnd::NotPlain;
                }
                let plain = PlainCluster {
                    place: (cluster_start, run.number, index - run.first),
                    advance,
                    is_grapheme_start: first.is_grapheme_start(),
                    breaks_before: first.is_grapheme_start() && first.is_line_break_opportunity(),
                    // U+0020 is told by what it is; U+3000 is three bytes.
                    is_space: match cluster_end - cluster_start {
                        1 => first.is_space(),
                        3 => bytes.get(cluster_start..cluster_end) == Some(b"\xE3\x80\x80"),
                        _ => false,
                    },
                    // Few characters are: most clusters are told by their
                    // first byte.
                    is_default_ignorable: first.is_default_ignorable()
                        && shaped
                            .analysis
                            .all_default_ignorable(cluster_start..cluster_end),
                };
                if !visit(plain) {
                    return PlainEnd::Stopped;
                }
                index = next;
            }
            // The run's are taken: on to the next that has any.
            self.front = index;
            if index < self.back {
                self.run = shaped.run_records_from(run.number + 1, index);
            }
        }
        PlainEnd::End
    }
}

impl<'a> Iterator for Clusters<'a> {
    type Item = Cluster<'a>;

    #[inline]
    fn next(&mut self) -> Option<Cluster<'a>> {
        let cluster = self.first()?;
        self.pass(&cluster);
        Some(cluster)
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        // A cluster is a record at least.
        let records = self.back.saturating_sub(self.front);
        (usize::from(records != 0), Some(records))
    }
}

impl DoubleEndedIterator for Clusters<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        if self.back <= self.front {
            return None;
        }
        let cluster = self.shaped.cluster_before(self.back_run, self.back)?;
        self.back = cluster.first;
        self.back_run = cluster.run;
        Some(cluster)
    }
}
