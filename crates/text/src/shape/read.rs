//! How a shaped text is read from outside shaping: by a cluster's position,
//! one cluster or a range of them at a time, each answered with a value.
//! Nothing here hands out the tables the answers come from, so what a text
//! keeps can change without its readers (Blink reads a `ShapeResult` through
//! `ShapeResultView` and its glyph iterators in the same way).

use std::ops::Range;

use super::{
    CLUSTER_DEFAULT_IGNORABLE, CLUSTER_INLINE_OBJECT, CLUSTER_MANDATORY_BREAK, CLUSTER_SOFT_HYPHEN,
    CLUSTER_TAB, RunSpacing, ShapedCluster, ShapedGlyph, ShapedRun, ShapedText,
};

/// What makes a cluster one a line treats on its own.
const CLUSTER_NOT_PLAIN: u8 =
    CLUSTER_MANDATORY_BREAK | CLUSTER_TAB | CLUSTER_SOFT_HYPHEN | CLUSTER_INLINE_OBJECT;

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
/// cluster, so that giving it back is not a search (Blink's
/// `ShapeResultView` resolves its offsets to glyphs once, when it is
/// made). It is only a hint: a text checks it, and searches when it is of
/// another shaping.
#[derive(Debug, Clone, Copy, Default)]
pub struct ClusterPosition {
    byte: u32,
    hint: u32,
}

impl ClusterPosition {
    /// Byte `byte` of the text, where the cluster numbered `index` is.
    #[inline]
    fn new(byte: usize, index: usize) -> Self {
        // A text's bytes and clusters are counted in u32s; a position past
        // them is the text's end, and a hint past them is checked as any.
        Self {
            byte: u32::try_from(byte).unwrap_or(u32::MAX),
            hint: u32::try_from(index).unwrap_or(u32::MAX),
        }
    }

    #[inline]
    fn byte(self) -> usize {
        self.byte as usize
    }
}

/// By the byte alone: the hint is where to look, not where it is.
impl PartialEq for ClusterPosition {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.byte == other.byte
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
        self.byte.cmp(&other.byte)
    }
}

impl std::hash::Hash for ClusterPosition {
    #[inline]
    fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
        self.byte.hash(state);
    }
}

impl ShapedRun {
    /// Its clusters, in logical order.
    #[inline]
    pub fn clusters(&self) -> Range<ClusterPosition> {
        ClusterPosition::new(self.text_range.start, self.cluster_range.start)
            ..ClusterPosition::new(self.text_range.end, self.cluster_range.end)
    }
}

impl ShapedText {
    /// Every cluster, in logical order.
    #[inline]
    pub fn all_clusters(&self) -> Range<ClusterPosition> {
        let end = self.clusters.last().map_or(0, |last| last.byte_range().end);
        ClusterPosition::new(0, 0)..ClusterPosition::new(end, self.clusters.len())
    }

    /// The number of the cluster at `at`: the first that starts there or
    /// after, and the count of them past the last.
    #[inline]
    pub(super) fn index_of(&self, at: ClusterPosition) -> usize {
        self.index_and_searched_of(at).0
    }

    /// [`Self::index_of`], and how many clusters were searched for it:
    /// `None` when it is where the position says.
    #[inline]
    pub(super) fn index_and_searched_of(&self, at: ClusterPosition) -> (usize, Option<usize>) {
        // Where the text that gave the position kept it, which this one
        // does too unless it is another shaping: a cluster that starts
        // there, or the first to start after it.
        let clusters = self.clusters.as_slice();
        let (byte, hint) = (at.byte(), at.hint as usize);
        let starts_before = |index: usize| {
            clusters
                .get(index)
                .is_some_and(|cluster| cluster.byte_range().start < byte)
        };
        let found = match clusters.get(hint).map(|cluster| cluster.byte_range().start) {
            Some(start) if start == byte => true,
            Some(start) if start < byte => false,
            // The first to start after it, or past the last.
            _ => hint.checked_sub(1).is_none_or(starts_before),
        };
        let (index, searched) = if found {
            (hint, None)
        } else {
            let (index, searched) = self.index_and_searched(byte);
            (index, Some(searched))
        };
        debug_assert_eq!(
            index,
            clusters.partition_point(|cluster| cluster.byte_range().start < byte),
            "the cluster at byte {byte} of the text"
        );
        (index, searched)
    }

    /// The number of the cluster at byte `byte`, and how many clusters were
    /// searched for it: for a position this text didn't give.
    #[expect(
        clippy::arithmetic_side_effects,
        clippy::cast_possible_truncation,
        reason = "byte offsets and counts of clusters are u32s widened, so their product is in \
                  a u64; the guess is below the count, its distances are within the slice"
    )]
    pub(super) fn index_and_searched(&self, byte: usize) -> (usize, usize) {
        let clusters = self.clusters.as_slice();
        let start_of = |index: usize| clusters[index].byte_range().start;
        // Past the last one: where a run or the text ends.
        let Some(last) = clusters.last().map(ShapedCluster::byte_range) else {
            return (0, 0);
        };
        if last.start < byte {
            return (clusters.len(), 0);
        }
        // As far into the clusters as into the bytes, which is where it is
        // when the clusters before it are as long as those after: text of
        // one script. A cluster starts at least a byte after the one
        // before, so it is no further from there than the guess's start is
        // from the byte.
        let guess = (byte as u64 * clusters.len() as u64 / last.end as u64) as usize;
        let found = start_of(guess);
        let within = if found < byte {
            guess + 1..(guess + (byte - found)).min(clusters.len() - 1)
        } else {
            guess.saturating_sub(found - byte)..guess
        };
        let searched = within.len();
        let index = within.start
            + clusters[within].partition_point(|cluster| cluster.byte_range().start < byte);
        (index, searched)
    }

    /// `range` as the clusters' numbers.
    #[inline]
    pub(super) fn indices(&self, range: &Range<ClusterPosition>) -> Range<usize> {
        self.index_of(range.start)..self.index_of(range.end)
    }

    /// Where the cluster numbered `index` is, or where the last one ends
    /// for the count of them.
    #[inline]
    pub(super) fn position_of(&self, index: usize) -> ClusterPosition {
        match self.clusters.get(index) {
            Some(cluster) => ClusterPosition::new(cluster.byte_range().start, index),
            None => self.all_clusters().end,
        }
    }

    /// The cluster at `at`, which is one of this text's.
    #[inline]
    pub fn cluster(&self, at: ClusterPosition) -> Cluster<'_> {
        let index = self.index_of(at);
        Cluster {
            shaped: self,
            at: index,
            record: &self.clusters[index],
        }
    }

    /// The clusters of `range`, in logical order.
    #[inline]
    pub fn clusters(&self, range: Range<ClusterPosition>) -> Clusters<'_> {
        let range = self.indices(&range);
        Clusters {
            shaped: self,
            first: range.start,
            records: self.clusters[range].iter(),
        }
    }

    /// How many clusters `range` has.
    #[inline]
    pub fn cluster_count(&self, range: &Range<ClusterPosition>) -> usize {
        self.indices(range).len()
    }

    /// What `run`'s first character is, or `None` for a run of none.
    #[inline]
    pub fn run_start(&self, run: &ShapedRun) -> Option<RunStart> {
        let first = self.analysis.chars.get(run.char_range.start)?;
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

    /// The embedding level of the character at byte `offset` of the text, or
    /// of the one after it; the paragraph's at the text's end.
    pub fn bidi_level_at(&self, offset: usize) -> u8 {
        let chars = &self.analysis.chars;
        let offset = u32::try_from(offset).unwrap_or(u32::MAX);
        let index = chars.partition_point(|c| c.byte_offset < offset);
        chars
            .get(index)
            .map_or(self.analysis.paragraph_level, |c| c.bidi_level)
    }
}

/// A cluster a line treats as any other: not a forced break, a tab, a soft
/// hyphen or an inline object. What breaking a line and measuring a text
/// need of one, and no more.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PlainCluster {
    pub position: ClusterPosition,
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

/// Why [`ShapedText::plain_clusters`] went no further.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PlainEnd {
    /// The range, or the bytes asked for, ended.
    End,
    /// The next cluster isn't a plain one.
    NotPlain,
    /// The visitor said to stop at the next cluster.
    Stopped,
}

impl ShapedText {
    /// Gives `visit` each plain cluster of `range` that starts before
    /// `byte_end` of `text` (the text this was shaped from), in logical
    /// order, until one isn't plain or `visit` returns `false`. Returns the
    /// position it went no further than (the cluster not visited, or
    /// refused), and why.
    ///
    /// This is the loop a line of ordinary text is broken and measured
    /// with: it reads the least a text keeps of each cluster, and is the
    /// text's to write for however it keeps them (Blink's
    /// `ShapingLineBreaker` walks a `ShapeResult` for `LineBreaker` in the
    /// same way).
    #[inline]
    pub fn plain_clusters(
        &self,
        text: &str,
        range: Range<ClusterPosition>,
        byte_end: usize,
        mut visit: impl FnMut(PlainCluster) -> bool,
    ) -> (ClusterPosition, PlainEnd) {
        let end = range.end;
        let range = self.indices(&range);
        let bytes = text.as_bytes();
        let chars = self.analysis.chars.as_slice();
        let byte_end = u32::try_from(byte_end).unwrap_or(u32::MAX);
        for (index, record) in (range.start..).zip(&self.clusters[range.clone()]) {
            let at = ClusterPosition::new(record.byte_range().start, index);
            if record.text_range.start >= byte_end {
                return (at, PlainEnd::End);
            }
            if record.flags & CLUSTER_NOT_PLAIN != 0 {
                return (at, PlainEnd::NotPlain);
            }
            let first = chars[record.char_range.start as usize];
            let plain = PlainCluster {
                position: at,
                advance: record.advance,
                is_grapheme_start: first.is_grapheme_start(),
                breaks_before: first.is_grapheme_start() && first.is_line_break_opportunity(),
                is_space: matches!(bytes.get(record.byte_range()), Some(b" " | b"\xE3\x80\x80")),
                is_default_ignorable: record.flags & CLUSTER_DEFAULT_IGNORABLE != 0,
            };
            if !visit(plain) {
                return (at, PlainEnd::Stopped);
            }
        }
        (end, PlainEnd::End)
    }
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
    #[doc(hidden)]
    pub fn clusters_for_testing(&self) -> &Vec<ShapedCluster> {
        &self.clusters
    }

    #[doc(hidden)]
    pub fn glyphs_for_testing(&self) -> &Vec<ShapedGlyph> {
        &self.glyphs
    }

    #[doc(hidden)]
    pub fn analysis_for_testing(&self) -> &crate::analysis::TextAnalysis {
        &self.analysis
    }

    /// The position of the cluster numbered `index` in logical order.
    #[doc(hidden)]
    pub fn position_for_testing(&self, index: usize) -> ClusterPosition {
        self.position_of(index)
    }

    /// The number, in logical order, of the cluster at `at`.
    #[doc(hidden)]
    pub fn index_for_testing(&self, at: ClusterPosition) -> usize {
        self.index_of(at)
    }

    /// The number of the cluster at `at`, and how many clusters were
    /// searched for it: `None` when it is where the position says.
    #[doc(hidden)]
    pub fn index_and_searched_for_testing(&self, at: ClusterPosition) -> (usize, Option<usize>) {
        self.index_and_searched_of(at)
    }

    /// Byte `offset` of the text as a position that says nothing of where
    /// its cluster is kept.
    #[doc(hidden)]
    pub fn unhinted_position_for_testing(&self, offset: usize) -> ClusterPosition {
        ClusterPosition::new(offset, usize::MAX)
    }
}

impl ShapedRun {
    #[doc(hidden)]
    pub fn cluster_range_for_testing(&self) -> Range<usize> {
        self.cluster_range.clone()
    }

    #[doc(hidden)]
    pub fn char_range_for_testing(&self) -> Range<usize> {
        self.char_range.clone()
    }
}

/// One cluster of a [`ShapedText`]: one or more characters, as zero or more
/// glyphs.
#[derive(Clone, Copy)]
pub struct Cluster<'a> {
    shaped: &'a ShapedText,
    at: usize,
    record: &'a ShapedCluster,
}

impl<'a> Cluster<'a> {
    #[inline]
    pub fn position(&self) -> ClusterPosition {
        ClusterPosition::new(self.record.byte_range().start, self.at)
    }

    /// Where the cluster after this one is, or the end of the text's.
    #[inline]
    pub fn next_position(&self) -> ClusterPosition {
        // A cluster's number is below the count of them, a `Vec`'s length.
        ClusterPosition::new(self.record.byte_range().end, self.at.wrapping_add(1))
    }

    /// Its bytes in the text.
    #[inline]
    pub fn byte_range(&self) -> Range<usize> {
        self.record.byte_range()
    }

    /// Its advance in px without spacing: its glyphs', or what a tab or an
    /// inline object was given.
    #[inline]
    pub fn advance(&self) -> f32 {
        self.record.advance
    }

    /// Its advance with `spacing`.
    #[inline]
    pub fn spaced_advance(&self, spacing: RunSpacing) -> f32 {
        spacing.advance_of(self.record)
    }

    /// What `spacing` adds to its advance.
    #[inline]
    pub fn spacing_delta(&self, spacing: RunSpacing) -> f32 {
        spacing.delta_of(self.record)
    }

    #[inline]
    pub fn is_whitespace(&self) -> bool {
        self.record.is_whitespace()
    }

    #[inline]
    pub fn is_word_separator(&self) -> bool {
        self.record.is_word_separator()
    }

    #[inline]
    pub fn is_tab(&self) -> bool {
        self.record.is_tab()
    }

    #[inline]
    pub fn is_mandatory_break(&self) -> bool {
        self.record.is_mandatory_break()
    }

    #[inline]
    pub fn is_soft_hyphen(&self) -> bool {
        self.record.is_soft_hyphen()
    }

    #[inline]
    pub fn is_inline_object(&self) -> bool {
        self.record.is_inline_object()
    }

    #[inline]
    pub fn is_default_ignorable(&self) -> bool {
        self.record.is_default_ignorable()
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
    /// between grapheme clusters).
    #[inline]
    pub fn ends_grapheme(&self) -> bool {
        self.record.ends_grapheme()
    }

    /// Whether a grapheme cluster starts with it.
    #[inline]
    pub fn is_grapheme_start(&self) -> bool {
        self.shaped.analysis.chars[self.record.char_range.start as usize].is_grapheme_start()
    }

    /// Whether a line may break before it (UAX #14, under the rule the text
    /// was analyzed with).
    #[inline]
    pub fn breaks_before(&self) -> bool {
        self.shaped.analysis.chars[self.record.char_range.start as usize]
            .is_line_break_opportunity()
    }

    #[inline]
    pub fn glyph_count(&self) -> usize {
        self.record.glyph_indices().len()
    }

    /// Its glyphs, in logical order.
    #[inline]
    pub fn glyphs(
        &self,
    ) -> impl DoubleEndedIterator<Item = ShapedGlyph> + ExactSizeIterator + use<'a> {
        self.shaped.glyphs[self.record.glyph_indices()]
            .iter()
            .copied()
    }
}

/// By what a cluster is, with where it is: two texts shaped alike have equal
/// clusters.
impl PartialEq for Cluster<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at
            && self.record == other.record
            && self.is_grapheme_start() == other.is_grapheme_start()
            && self.breaks_before() == other.breaks_before()
            && self.glyphs().eq(other.glyphs())
    }
}

impl std::fmt::Debug for Cluster<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Cluster")
            .field("at", &self.at)
            .field("record", self.record)
            .field("is_grapheme_start", &self.is_grapheme_start())
            .field("breaks_before", &self.breaks_before())
            .field("glyphs", &self.glyphs().collect::<Vec<_>>())
            .finish()
    }
}

/// The clusters of a range of a [`ShapedText`], in logical order.
#[derive(Clone)]
pub struct Clusters<'a> {
    shaped: &'a ShapedText,
    /// The number of the first one left.
    first: usize,
    records: std::slice::Iter<'a, ShapedCluster>,
}

impl<'a> Iterator for Clusters<'a> {
    type Item = Cluster<'a>;

    #[inline]
    fn next(&mut self) -> Option<Cluster<'a>> {
        let record = self.records.next()?;
        let at = self.first;
        // Below the count of the text's clusters, a `Vec`'s length.
        self.first = at.wrapping_add(1);
        Some(Cluster {
            shaped: self.shaped,
            at,
            record,
        })
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.records.size_hint()
    }
}

impl DoubleEndedIterator for Clusters<'_> {
    #[inline]
    fn next_back(&mut self) -> Option<Self::Item> {
        let record = self.records.next_back()?;
        Some(Cluster {
            shaped: self.shaped,
            // The ones left after taking it are those before it.
            at: self.first.wrapping_add(self.records.len()),
            record,
        })
    }
}

impl ExactSizeIterator for Clusters<'_> {}
