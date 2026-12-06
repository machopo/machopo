//! Where a shaped text's glyphs end along a line, and what breaking a line
//! reads off that in place of each cluster (Blink's `ShapeResult` keeps a
//! position for each character once a line is broken in it, and
//! `ShapingLineBreaker` searches those for where a line's room ends).

use std::ops::Range;

use base::numerics::f32_from_f64;

use super::ShapedText;
use super::read::{ClusterPosition, Clusters, PlainEnd};

/// What a text's advances come to up to each glyph.
///
/// In twice the precision an advance has: what a stretch comes to is one of
/// these less another, and that is its advances added up exactly, however
/// far into the text it is. In an advance's own precision, a line far into
/// a long text would be off by what each glyph before it was rounded by.
#[derive(Debug, Clone, Default)]
pub(crate) struct Positions {
    /// For each record, what the advances of the text's records up to it
    /// and its own come to.
    ends: Vec<f64>,
    /// For each run, the first run from it on that isn't simple.
    simple_until: Vec<u32>,
    /// For each run, the first run from it on that is.
    simple_from: Vec<u32>,
}

impl Positions {
    fn of(shaped: &ShapedText) -> Self {
        let mut ends = vec![0.0_f64; shaped.glyphs.len()];
        let mut simple = Vec::with_capacity(shaped.runs.len());
        let mut sum = 0.0_f64;
        // Where the run before ends, in the records and in the text.
        let (mut glyph, mut byte) = (0, None);
        for run in &shaped.runs {
            // A simple run has a glyph for each cluster, none of an advance
            // below zero (where a line's room ends is searched for), no
            // character a line takes on its own, and comes right after the
            // run before it, so that a stretch can go on into it: only
            // where the glyphs of such runs end is ever read.
            let mut is_simple = !run.is_inline_object
                && !run.glyph_range.is_empty()
                && run.glyph_range.start == glyph
                && byte.is_none_or(|byte| byte == run.text_range.start);
            glyph = run.glyph_range.end;
            byte = Some(run.text_range.end);
            match (
                shaped.glyphs.get(run.glyph_range.clone()),
                ends.get_mut(run.glyph_range.clone()),
            ) {
                (Some(records), Some(ends)) => {
                    for (record, end) in records.iter().zip(ends) {
                        // An advance that is no number is in no simple
                        // run, and is kept out of where the glyphs of the
                        // runs after it end.
                        let advance = record.advance();
                        let counts = advance.is_finite();
                        is_simple &= record.is_glyph() & (advance >= 0.0) & counts;
                        if counts {
                            sum += f64::from(advance);
                        }
                        *end = sum;
                    }
                }
                _ => is_simple = false,
            }
            simple.push(is_simple && shaped.analysis.none_on_its_own(run.text_range.clone()));
        }

        let count = u32::try_from(simple.len()).unwrap_or(u32::MAX);
        let mut simple_until = vec![count; simple.len()];
        let mut simple_from = vec![count; simple.len()];
        let (mut until, mut from) = (count, count);
        for (number, &simple) in simple.iter().enumerate().rev() {
            let own = u32::try_from(number).unwrap_or(u32::MAX);
            if simple {
                from = own;
            } else {
                until = own;
            }
            if let (Some(of_until), Some(of_from)) =
                (simple_until.get_mut(number), simple_from.get_mut(number))
            {
                (*of_until, *of_from) = (until, from);
            }
        }
        Self {
            ends,
            simple_until,
            simple_from,
        }
    }

    /// Whether run `number` is simple.
    #[inline]
    fn is_simple(&self, number: usize) -> bool {
        self.simple_until
            .get(number)
            .is_some_and(|&until| until as usize > number)
    }
}

impl ShapedText {
    /// Where its glyphs end, made the first time it is asked for.
    #[inline]
    pub(super) fn positions(&self) -> &Positions {
        self.positions.get_or_init(|| Positions::of(self))
    }

    /// What the advances of records `from..to` of simple run `number` come
    /// to, read off where they end; `None` when that isn't kept or the run
    /// isn't simple.
    #[inline]
    #[expect(
        clippy::arithmetic_side_effects,
        reason = "advances, which are floats, and numbers of records, the second after the first"
    )]
    pub(super) fn advance_between(&self, number: usize, from: usize, to: usize) -> Option<f32> {
        let positions = self.positions.get()?;
        if !positions.is_simple(number) || to <= from {
            return None;
        }
        let end = *positions.ends.get(to - 1)?;
        let start = if from > 0 {
            *positions.ends.get(from - 1)?
        } else {
            0.0
        };
        Some(f32_from_f64(end - start))
    }
}

/// The line a stretch of plain clusters is taken into.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LineRoom {
    /// What the line comes to before the stretch.
    pub advance: f32,
    /// What it may come to.
    pub max_advance: f32,
    /// Whether a space `break-spaces` keeps is before the stretch.
    pub after_space: bool,
    /// Whether a space takes room and can be broken after (`break-spaces`).
    pub break_spaces: bool,
    /// Whether the line may end inside a word (`overflow-wrap`).
    pub breaks_words: bool,
}

/// A cluster of a stretch a line may end before.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct StretchPlace {
    pub at: ClusterPosition,
    /// Which of the text's runs the cluster is in.
    pub run: usize,
    /// What the line comes to before it.
    pub advance: f32,
}

/// What [`Clusters::plain_stretch`] took, and found on the way.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlainStretch {
    /// Why it went no further.
    pub end: PlainEnd,
    /// The first cluster left and its run; `None` when none is.
    pub stop: Option<(ClusterPosition, usize)>,
    /// What the line comes to with the clusters taken.
    pub advance: f32,
    /// Whether the last cluster taken is a space `break-spaces` keeps.
    pub after_space: bool,
    /// The last cluster gone over that the line may break before, where
    /// the line isn't empty. The cluster it stopped at is gone over.
    pub last_break: Option<StretchPlace>,
    /// The last one after that which starts a grapheme cluster inside a
    /// word, when the line may end inside words.
    pub last_in_word: Option<StretchPlace>,
    /// Whether a cluster ends about where the line's room does: added up
    /// in another order, it might be on the other side of it.
    #[cfg(debug_assertions)]
    pub near_room: bool,
}

/// How far apart `count` advances that come to `advance` may be, added up
/// one after another and read off where the glyphs end: each addition is
/// off by half the last bit of what it comes to, at most. What compares
/// the two in a debug build allows this much.
pub fn sums_apart(advance: f32, count: usize) -> f32 {
    let count = f64::from(u32::try_from(count).unwrap_or(u32::MAX));
    f32_from_f64(f64::from(advance.abs().max(1.0)) * (count + 8.0) * f64::from(f32::EPSILON))
}

/// Where a line may end in a stretch of plain clusters read a word at a
/// time.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WordRules {
    /// Whether a space `break-spaces` keeps is before the stretch.
    pub after_space: bool,
    /// Whether a line may end after each space (`break-spaces`).
    pub break_spaces: bool,
    /// Whether a line may end before each grapheme cluster
    /// (`overflow-wrap: anywhere`).
    pub anywhere: bool,
}

/// The clusters of a stretch between two places a line may end: a word and
/// the spaces after it, mostly.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlainWord {
    /// Whether a line may end before it. Every word after a stretch's first
    /// is one a line may.
    pub breaks_before: bool,
    /// What its clusters come to, without spacing.
    pub advance: f32,
    /// How much of that is the spaces it ends with (U+0020 or U+3000),
    /// which hang at a line's end.
    pub trailing_spaces: f32,
    /// Whether it ends with such a space.
    pub ends_with_space: bool,
    /// Whether it is nothing but such spaces.
    pub all_spaces: bool,
    /// Whether any of its clusters isn't default-ignorable.
    pub has_content: bool,
}

/// What [`Clusters::plain_words`] took.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlainWords {
    /// Why it went no further.
    pub end: PlainEnd,
    /// What a line that doesn't end comes to with the clusters taken: read
    /// off where the glyphs end, or each cluster's advance added to it in
    /// turn, as [`Clusters::plain_stretch`] comes to it either way.
    pub unbroken: f32,
}

const IDEOGRAPHIC_SPACE: &[u8] = b"\xE3\x80\x80";

/// The records a stretch is read off: those from `g0` to `g1`, in simple
/// runs `k0` to `k1` one after another.
struct Span<'a> {
    shaped: &'a ShapedText,
    positions: &'a Positions,
    text: &'a [u8],
    k0: usize,
    k1: usize,
    g0: usize,
    g1: usize,
    /// The byte its first cluster starts at.
    byte0: usize,
    /// What the text's advances come to before it.
    base: f64,
    /// What the line comes to before it.
    advance: f32,
}

#[expect(
    clippy::arithmetic_side_effects,
    clippy::indexing_slicing,
    reason = "numbers of the stretch's records and runs, which the text has, a later one less an \
              earlier; bytes of the text, a run's start added to a place in the run; and sums \
              of advances, which are floats"
)]
impl<'a> Span<'a> {
    /// The stretch from the first cluster left of `clusters` that
    /// [`Positions`] can be read for: the clusters that start before
    /// `byte_end`, through simple runs. `None` when the first cluster's run
    /// isn't simple, or no cluster is left before `byte_end`.
    fn of(clusters: &Clusters<'a>, text: &'a str, byte_end: usize, advance: f32) -> Option<Self> {
        let shaped = clusters.shaped;
        if clusters.front >= clusters.back {
            return None;
        }
        let first_run = clusters.run?;
        let positions = shaped.positions();
        let runs = shaped.runs.as_slice();
        let k0 = first_run.number;
        let k_limit = *positions.simple_until.get(k0)? as usize;
        if k_limit <= k0 || k_limit > runs.len() {
            return None;
        }
        let g0 = clusters.front;
        let byte0 = first_run.byte_start + shaped.glyphs.get(g0)?.at();
        let g1 = clusters.back.min(runs[k_limit - 1].glyph_range.end);
        if byte0 >= byte_end || g1 <= g0 || g1 > positions.ends.len() {
            return None;
        }
        let mut span = Self {
            shaped,
            positions,
            text: text.as_bytes(),
            k0,
            k1: k_limit - 1,
            g0,
            g1,
            byte0,
            base: 0.0,
            advance,
        };
        span.k1 = span.run_of(g1 - 1);
        if byte_end < runs[span.k1].text_range.end {
            // The records of the clusters that start before `byte_end`:
            // the run that byte is in, and how far into it.
            let k = k0 + runs[k0..=span.k1].partition_point(|run| run.text_range.end <= byte_end);
            let run = &runs[k];
            let lo = run.glyph_range.start.max(g0);
            let hi = run.glyph_range.end.min(g1);
            let limit = byte_end.saturating_sub(run.text_range.start);
            span.g1 = lo + shaped.glyphs[lo..hi].partition_point(|record| record.at() < limit);
            span.k1 = span.run_of(span.g1 - 1);
        }
        span.base = span.before(g0);
        Some(span)
    }

    /// The run record `index` of the stretch is in.
    #[inline]
    fn run_of(&self, index: usize) -> usize {
        let runs = &self.shaped.runs;
        if index < runs[self.k0].glyph_range.end {
            self.k0
        } else {
            self.k0 + runs[self.k0..=self.k1].partition_point(|run| run.glyph_range.end <= index)
        }
    }

    /// What the text's advances come to before record `index`.
    #[inline]
    fn before(&self, index: usize) -> f64 {
        if index > 0 {
            self.positions.ends[index - 1]
        } else {
            0.0
        }
    }

    /// What the line comes to with a place in the text that far along.
    #[inline]
    fn line_to(&self, place: f64) -> f32 {
        self.advance + f32_from_f64(place - self.base)
    }

    /// What the line comes to before record `index`, or with all of the
    /// stretch when it is its end.
    #[inline]
    fn line_at(&self, index: usize) -> f32 {
        self.line_to(self.before(index))
    }

    /// The byte the cluster of record `index` starts at, which is in run
    /// `k` or is the run's end.
    #[inline]
    fn byte_of(&self, k: usize, index: usize) -> usize {
        let run = &self.shaped.runs[k];
        if index < run.glyph_range.end {
            run.text_range.start + self.shaped.glyphs[index].at()
        } else {
            run.text_range.end
        }
    }

    /// The first record of the cluster record `index` of run `k` is in.
    #[inline]
    fn cluster_start(&self, k: usize, index: usize) -> usize {
        let glyphs = &self.shaped.glyphs;
        let at = glyphs[index].at();
        let lo = self.shaped.runs[k].glyph_range.start.max(self.g0);
        let mut first = index;
        while first > lo && glyphs[first - 1].at() == at {
            first -= 1;
        }
        first
    }

    /// The record after the last of the cluster that starts with record
    /// `index` of run `k`.
    #[inline]
    fn cluster_end(&self, k: usize, index: usize) -> usize {
        let glyphs = &self.shaped.glyphs;
        let at = glyphs[index].at();
        let hi = self.shaped.runs[k].glyph_range.end.min(self.g1);
        let mut next = index + 1;
        while next < hi && glyphs[next].at() == at {
            next += 1;
        }
        next
    }

    /// Whether the cluster of bytes `start..end` is a space that hangs at
    /// a line's end: U+0020 or U+3000.
    #[inline]
    fn is_space(&self, start: usize, end: usize) -> bool {
        match end.wrapping_sub(start) {
            1 => self
                .shaped
                .analysis
                .flags_of_bytes()
                .get(start)
                .is_some_and(|of| of.is_space()),
            3 => self.text.get(start..end) == Some(IDEOGRAPHIC_SPACE),
            _ => false,
        }
    }

    /// Whether the cluster before record `index` of run `k`, which isn't
    /// the stretch's first, is such a space.
    #[inline]
    fn space_before(&self, k: usize, index: usize) -> bool {
        let before = if index > self.shaped.runs[k].glyph_range.start {
            k
        } else {
            self.run_of(index - 1)
        };
        let first = self.cluster_start(before, index - 1);
        self.is_space(self.byte_of(before, first), self.byte_of(before, index))
    }

    /// Where the stretch stops in `room`: the first cluster that ends past
    /// it and isn't a space that hangs, and the run that is in; or the
    /// stretch's end and its last run, when all of it fits.
    fn stop(&self, room: &LineRoom) -> (usize, usize, PlainEnd) {
        let (g0, g1, k1) = (self.g0, self.g1, self.k1);
        if self.line_at(g1) <= room.max_advance {
            return (g1, k1, PlainEnd::End);
        }
        // Advances aren't below zero, so the line only grows along the
        // stretch: the first record that ends past the room, which one
        // does.
        let ends = &self.positions.ends[g0..g1];
        let over = g0 + ends.partition_point(|&end| self.line_to(end) <= room.max_advance);
        let over = over.min(g1 - 1);
        let mut k = self.run_of(over);
        let mut at = self.cluster_start(k, over);
        loop {
            if at >= g1 {
                return (g1, k1, PlainEnd::End);
            }
            while at >= self.shaped.runs[k].glyph_range.end {
                k += 1;
            }
            let next = self.cluster_end(k, at);
            // A space past the end hangs, unless `break-spaces` keeps it.
            if room.break_spaces || !self.is_space(self.byte_of(k, at), self.byte_of(k, next)) {
                return (at, k, PlainEnd::Stopped);
            }
            at = next;
        }
    }

    /// The record of the stretch before `hi` whose cluster starts at
    /// `byte`, which is in run `k`, if one does.
    #[inline]
    fn record_at(&self, k: usize, byte: usize, hi: usize) -> Option<usize> {
        if byte == self.byte0 {
            return Some(self.g0);
        }
        let run = &self.shaped.runs[k];
        let glyphs = &self.shaped.glyphs;
        let lo = run.glyph_range.start.max(self.g0);
        let hi = run.glyph_range.end.min(hi);
        let place = byte - run.text_range.start;
        // A run's first cluster starts where the run does.
        let index = if place == 0 {
            lo
        } else {
            // A text of a glyph for each byte has it this far in.
            let guess = lo + (byte - self.byte_of(k, lo));
            if guess < hi && glyphs[guess].at() == place && glyphs[guess - 1].at() != place {
                guess
            } else {
                lo + glyphs[lo..hi].partition_point(|record| record.at() < place)
            }
        };
        (index < hi && glyphs[index].at() == place).then_some(index)
    }

    /// The record the spaces a stretch's records `start..end` end with start
    /// at: `end` when it ends with none.
    #[inline]
    fn trailing_spaces(&self, start: usize, end: usize) -> usize {
        let mut from = end;
        while from > start {
            let k = self.run_of(from - 1);
            let first = self.cluster_start(k, from - 1);
            if !self.is_space(self.byte_of(k, first), self.byte_of(k, from)) {
                break;
            }
            from = first;
        }
        from
    }

    /// The stretch's records `start..end`, of bytes `bytes` of the text, as
    /// a word.
    #[inline]
    fn word(
        &self,
        start: usize,
        end: usize,
        bytes: Range<usize>,
        breaks_before: bool,
    ) -> PlainWord {
        // Most words end with one space or none: told by the byte before
        // the word's end, without a look at the records.
        let may_end_with_space = bytes
            .end
            .checked_sub(1)
            .and_then(|last| self.text.get(last))
            .is_some_and(|&last| last == b' ' || last == 0x80);
        let spaces = if may_end_with_space {
            self.trailing_spaces(start, end)
        } else {
            end
        };
        PlainWord {
            breaks_before,
            advance: f32_from_f64(self.before(end) - self.before(start)),
            trailing_spaces: f32_from_f64(self.before(end) - self.before(spaces)),
            ends_with_space: spaces < end,
            all_spaces: spaces == start,
            has_content: !self.shaped.analysis.all_default_ignorable(bytes),
        }
    }

    /// Gives `visit` the stretch a word at a time: the clusters between two
    /// places `rules` lets a line end, found among the flags of the text's
    /// bytes, each word what its glyphs end at less where they start
    /// (Blink's `LineBreaker::HandleTextForFastMinContent`).
    fn words(&self, rules: &WordRules, mut visit: impl FnMut(PlainWord)) {
        let flags = self.shaped.analysis.flags_of_bytes();
        let runs = &self.shaped.runs;
        let end_byte = self.byte_of(self.k1, self.g1).min(flags.len());
        let first = flags.get(self.byte0).copied().unwrap_or_default();
        // The word being gone over: its first record and byte, and whether
        // a line may end before it.
        let (mut start, mut start_byte) = (self.g0, self.byte0);
        let mut breaks_before = first.is_grapheme_start()
            && (first.is_line_break_opportunity() || rules.after_space || rules.anywhere);
        let mut k = self.k0;
        let after_first = flags.iter().enumerate().take(end_byte).skip(self.byte0 + 1);
        for (byte, &of) in after_first {
            if !of.is_grapheme_start() {
                continue;
            }
            let breaks = of.is_line_break_opportunity() || rules.anywhere;
            // After a space `break-spaces` keeps is one too.
            let may_follow_space = rules.break_spaces
                && (self.text.get(byte - 1) == Some(&b' ')
                    || byte.checked_sub(3).is_some_and(|start| {
                        self.text.get(start..byte) == Some(IDEOGRAPHIC_SPACE)
                    }));
            if !(breaks || may_follow_space) {
                continue;
            }
            while k < self.k1 && byte >= runs[k].text_range.end {
                k += 1;
            }
            // A line ends before a cluster: a grapheme cluster inside one
            // is no place for it.
            let Some(index) = self.record_at(k, byte, self.g1) else {
                continue;
            };
            if !(breaks || self.space_before(k, index)) {
                continue;
            }
            visit(self.word(start, index, start_byte..byte, breaks_before));
            (start, start_byte, breaks_before) = (index, byte, true);
        }
        visit(self.word(start, self.g1, start_byte..end_byte, breaks_before));
    }

    /// The last cluster a line may break before among those gone over when
    /// the stretch stopped at record `stop` of run `k_stop`, and the last
    /// place inside a word after it: looked for from the end, among the
    /// bytes that start a grapheme cluster.
    fn last_places(
        &self,
        (stop, k_stop, end): (usize, usize, PlainEnd),
        room: &LineRoom,
    ) -> (Option<StretchPlace>, Option<StretchPlace>) {
        let flags = self.shaped.analysis.flags_of_bytes();
        let runs = &self.shaped.runs;
        // The cluster it stopped at is looked at before it is found not
        // to fit.
        let (hi, hi_byte) = if end == PlainEnd::Stopped {
            (stop + 1, self.byte_of(k_stop, stop) + 1)
        } else {
            (self.g1, self.byte_of(self.k1, self.g1))
        };
        let (mut last_break, mut last_in_word) = (None, None);
        // The run the byte looked at is in.
        let mut k = k_stop;
        let mut byte = hi_byte.min(flags.len());
        while byte > self.byte0 {
            byte -= 1;
            let of = flags[byte];
            if !of.is_grapheme_start() {
                continue;
            }
            let breaks = of.is_line_break_opportunity();
            // After a space `break-spaces` keeps is one too.
            let may_follow_space = if byte == self.byte0 {
                room.after_space
            } else {
                room.break_spaces
                    && (self.text.get(byte - 1) == Some(&b' ')
                        || byte.checked_sub(3).is_some_and(|start| {
                            self.text.get(start..byte) == Some(IDEOGRAPHIC_SPACE)
                        }))
            };
            // Inside a word only the last place is kept: once it is, a
            // byte that is no opportunity isn't looked for.
            let in_word = room.breaks_words && last_in_word.is_none();
            if !(breaks || may_follow_space || in_word) {
                continue;
            }
            while k > self.k0 && byte < runs[k].text_range.start {
                k -= 1;
            }
            let Some(index) = self.record_at(k, byte, hi) else {
                continue;
            };
            let place = StretchPlace {
                at: ClusterPosition::new(byte, k, index - runs[k].glyph_range.start),
                run: k,
                advance: self.line_at(index),
            };
            let opportunity =
                breaks || (may_follow_space && (index == self.g0 || self.space_before(k, index)));
            if opportunity {
                // A line with nothing on it doesn't end.
                if place.advance != 0.0 {
                    last_break = Some(place);
                    break;
                }
            } else if in_word && place.advance != 0.0 {
                last_in_word = Some(place);
            }
        }
        (last_break, last_in_word)
    }
}

#[expect(
    clippy::arithmetic_side_effects,
    reason = "numbers of runs below a `Vec`'s length, and sums of advances, which are floats"
)]
impl<'a> Clusters<'a> {
    /// Takes the plain clusters left that start before `byte_end` of
    /// `text` (the text these were shaped from) and fit the line `room` is
    /// of, as breaking a line does: it stops at a cluster that isn't plain,
    /// or at one that ends past the room and isn't a space that hangs
    /// there. That one is the first left then.
    ///
    /// Through simple runs no cluster is gone over (Blink's
    /// `ShapingLineBreaker::ShapeLine`): a stretch that fits is one compare
    /// with where its last glyph ends, however many runs it is of (Blink
    /// breaks an inline item, of however many runs); where one stops
    /// fitting is searched for among where the glyphs end, and the last
    /// place to break before that among the flags of the text's bytes. It
    /// goes no further than those runs then. The clusters of other runs
    /// are gone over one at a time, up to the next simple run.
    pub fn plain_stretch(
        &mut self,
        text: &'a str,
        byte_end: usize,
        room: LineRoom,
    ) -> PlainStretch {
        let shaped = self.shaped;
        let Some(span) = Span::of(self, text, byte_end, room.advance) else {
            // Up to the next simple run: from there it is read as above,
            // whatever is before it, as what measures the text reads it.
            let limit = self
                .run
                .and_then(|run| shaped.positions().simple_from.get(run.number))
                .and_then(|&from| shaped.runs.get(from as usize))
                .map_or(self.back, |run| run.glyph_range.start);
            return self.plain_stretch_walked(text, byte_end, room, limit);
        };
        let found = span.stop(&room);
        let (stop, k_stop, end) = found;
        let (last_break, last_in_word) = span.last_places(found, &room);
        let mut stretch = PlainStretch {
            end,
            stop: None,
            advance: span.line_at(stop),
            after_space: if stop == span.g0 {
                room.after_space
            } else {
                room.break_spaces && span.space_before(k_stop, stop)
            },
            last_break,
            last_in_word,
            #[cfg(debug_assertions)]
            near_room: false,
        };
        #[cfg(debug_assertions)]
        {
            let mut clusters = self.clone();
            let walked = clusters.plain_stretch_walked(text, byte_end, room, span.g1);
            stretch.near_room = walked.near_room;
            let count = span.g1 - span.g0;
            let same = |a: Option<StretchPlace>, b: Option<StretchPlace>| match (a, b) {
                (Some(a), Some(b)) => {
                    (a.at, a.run) == (b.at, b.run)
                        && (a.advance - b.advance).abs() <= sums_apart(a.advance, count)
                }
                (None, None) => true,
                _ => false,
            };
            assert!(
                walked.near_room
                    || (walked.end == stretch.end
                        && clusters.front == stop
                        && (walked.advance - stretch.advance).abs()
                            <= sums_apart(walked.advance, count)
                        && walked.after_space == stretch.after_space
                        && same(walked.last_break, stretch.last_break)
                        && same(walked.last_in_word, stretch.last_in_word)),
                "a stretch of {text:?} before byte {byte_end} in {room:?}: {stretch:?} to record \
                 {stop} off where its glyphs end, and {walked:?} a cluster at a time"
            );
        }
        self.front = stop;
        if stop < self.back {
            self.run = shaped.run_records_from(k_stop, stop);
            stretch.stop = Clusters::position(self).zip(self.run.map(|run| run.number));
        }
        stretch
    }

    /// [`Self::plain_stretch`] of the clusters before record `limit`, each
    /// gone over.
    fn plain_stretch_walked(
        &mut self,
        text: &str,
        byte_end: usize,
        room: LineRoom,
        limit: usize,
    ) -> PlainStretch {
        let back = self.back;
        self.back = back.min(limit);
        let mut advance = room.advance;
        let mut after_space = room.after_space;
        let (mut last_break, mut last_in_word) = (None, None);
        // Whether a cluster ends about where the room does, of those gone
        // over so far.
        #[cfg(debug_assertions)]
        let (mut near_room, mut gone_over) = (false, 0_usize);
        let end = self.plain(text, byte_end, |cluster| {
            let place = || StretchPlace {
                at: cluster.position(),
                run: cluster.run(),
                advance,
            };
            if cluster.breaks_before || (cluster.is_grapheme_start && after_space) {
                if advance != 0.0 {
                    last_break = Some(place());
                    // A place inside a word before the last opportunity is
                    // never where the line ends.
                    last_in_word = None;
                }
            } else if room.breaks_words && advance != 0.0 && cluster.is_grapheme_start {
                last_in_word = Some(place());
            }
            let next = advance + cluster.advance;
            #[cfg(debug_assertions)]
            {
                gone_over += 1;
                near_room |= (next - room.max_advance).abs() <= sums_apart(next, gone_over);
            }
            // A space past the end hangs, unless `break-spaces` keeps it:
            // then it takes room, and a line may start after it.
            if next > room.max_advance && (!cluster.is_space || room.break_spaces) {
                return false;
            }
            after_space = cluster.is_space && room.break_spaces;
            advance = next;
            true
        });
        // The clusters past the limit are left, in the run they are in.
        self.back = back;
        if self.front < self.back
            && let Some(run) = self.run
            && self.front >= run.end
        {
            self.run = self.shaped.run_records_from(run.number + 1, self.front);
        }
        PlainStretch {
            end,
            stop: Clusters::position(self).zip(self.run.map(|run| run.number)),
            advance,
            after_space,
            last_break,
            last_in_word,
            #[cfg(debug_assertions)]
            near_room,
        }
    }

    /// What a line at `advance` comes to with the stretch
    /// [`Self::plain_stretch`] takes of these in a room for all of it, and
    /// the byte of the text that stretch ends before; `None` when it is of
    /// clusters gone over one at a time. What measures a text reads this,
    /// to come to what breaking its line does.
    pub fn plain_advance(
        &self,
        text: &'a str,
        byte_end: usize,
        advance: f32,
    ) -> Option<(usize, f32)> {
        let span = Span::of(self, text, byte_end, advance)?;
        Some((span.byte_of(span.k1, span.g1), span.line_at(span.g1)))
    }

    /// Takes the plain clusters left that start before `byte_end` of
    /// `text` (the text these were shaped from), giving `visit` each
    /// stretch of them between two places `rules` lets a line end, as a
    /// word: what measures how narrow a text can be reads, the line ending
    /// wherever it may. `advance` is what a line that doesn't end comes to
    /// before them.
    ///
    /// Through simple runs no cluster is gone over (Blink's
    /// `LineBreaker::HandleTextForFastMinContent`): where a line may end
    /// is found among the flags of the text's bytes, and a word is where
    /// its glyphs end less where they start. It goes no further than those
    /// runs then. The clusters of other runs are gone over one at a time,
    /// up to one that isn't plain.
    pub fn plain_words(
        &mut self,
        text: &'a str,
        byte_end: usize,
        rules: WordRules,
        advance: f32,
        mut visit: impl FnMut(PlainWord),
    ) -> PlainWords {
        let Some(span) = Span::of(self, text, byte_end, advance) else {
            return self.plain_words_walked(text, byte_end, rules, advance, self.back, visit);
        };
        #[cfg(debug_assertions)]
        {
            let (mut read, mut walked) = (Vec::new(), Vec::new());
            span.words(&rules, |word| read.push(word));
            let mut clusters = self.clone();
            let _ = clusters.plain_words_walked(text, byte_end, rules, advance, span.g1, |word| {
                walked.push(word);
            });
            let count = span.g1 - span.g0;
            let about = |a: f32, b: f32| (a - b).abs() <= sums_apart(a.abs().max(b.abs()), count);
            assert!(
                clusters.front == span.g1
                    && read.len() == walked.len()
                    && std::iter::zip(&read, &walked).all(|(a, b)| {
                        (
                            a.breaks_before,
                            a.ends_with_space,
                            a.all_spaces,
                            a.has_content,
                        ) == (
                            b.breaks_before,
                            b.ends_with_space,
                            b.all_spaces,
                            b.has_content,
                        ) && about(a.advance, b.advance)
                            && about(a.trailing_spaces, b.trailing_spaces)
                    }),
                "the words of {text:?} before byte {byte_end} under {rules:?}: {read:?} off \
                 where its glyphs end, and {walked:?} a cluster at a time"
            );
        }
        span.words(&rules, &mut visit);
        let (stop, k_stop) = (span.g1, span.k1);
        let unbroken = span.line_at(stop);
        self.front = stop;
        if stop < self.back {
            self.run = self.shaped.run_records_from(k_stop, stop);
        }
        PlainWords {
            end: PlainEnd::End,
            unbroken,
        }
    }

    /// [`Self::plain_words`] of the clusters before record `limit`, each
    /// gone over.
    fn plain_words_walked(
        &mut self,
        text: &str,
        byte_end: usize,
        rules: WordRules,
        advance: f32,
        limit: usize,
        mut visit: impl FnMut(PlainWord),
    ) -> PlainWords {
        let back = self.back;
        self.back = back.min(limit);
        let mut unbroken = advance;
        let mut after_space = rules.after_space;
        // The word being put together, once it has a cluster.
        let mut word: Option<PlainWord> = None;
        let end = self.plain(text, byte_end, |cluster| {
            let breaks_before = cluster.breaks_before
                || (cluster.is_grapheme_start && (after_space || rules.anywhere));
            if breaks_before && let Some(before) = word.take() {
                visit(before);
            }
            let word = word.get_or_insert(PlainWord {
                breaks_before,
                advance: 0.0,
                trailing_spaces: 0.0,
                ends_with_space: false,
                all_spaces: true,
                has_content: false,
            });
            word.advance += cluster.advance;
            if cluster.is_space {
                word.trailing_spaces += cluster.advance;
            } else {
                word.trailing_spaces = 0.0;
                word.all_spaces = false;
            }
            word.ends_with_space = cluster.is_space;
            word.has_content |= !cluster.is_default_ignorable;
            after_space = cluster.is_space && rules.break_spaces;
            unbroken += cluster.advance;
            true
        });
        if let Some(last) = word {
            visit(last);
        }
        // The clusters past the limit are left, in the run they are in.
        self.back = back;
        if self.front < self.back
            && let Some(run) = self.run
            && self.front >= run.end
        {
            self.run = self.shaped.run_records_from(run.number + 1, self.front);
        }
        PlainWords { end, unbroken }
    }
}
