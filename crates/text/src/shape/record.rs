//! What a shaped text keeps of its glyphs: one small record each, in logical
//! order, with nothing kept of a cluster (Blink's `HarfBuzzRunGlyphData` in a
//! `ShapeResultRun`). A cluster is the records next to each other that start
//! at one byte of their run; it ends where the next one starts, or the run.

use std::ops::Range;

use smallvec::SmallVec;

use crate::analysis::TextAnalysis;

use super::HarfGlyph;
#[cfg(debug_assertions)]
use super::ShapedText;

/// The glyph ID of a record that stands for no glyph: the cluster of an
/// inline object, of a forced break, or of characters the shaper gave no
/// glyph for. OpenType's glyph IDs end below it.
const NO_GLYPH: u16 = u16::MAX;

/// The last byte of a run a cluster can start at: its place is kept in 14
/// bits (Blink keeps a character's in 15, having one flag where we have two).
pub(crate) const MAX_RUN_BYTE: usize = (1 << 14) - 1;

/// How many records of a run can be before a cluster's first: a position's
/// hint of where a cluster is kept has 16 bits for it.
pub(crate) const MAX_RUN_GLYPHS: usize = u16::MAX as usize;

const PLACE: u16 = (1 << 14) - 1;
const SAFE_TO_BREAK: u16 = 1 << 14;
const SAFE_TO_CONCAT: u16 = 1 << 15;

/// One glyph of a shaped text, as it is kept.
#[derive(Clone, Copy, PartialEq)]
pub(crate) struct GlyphRecord {
    /// In px, without spacing; of a record of no glyph, its cluster's.
    advance: f32,
    id: u16,
    /// The byte of its run its cluster starts at, with whether the text is
    /// safe to break and to concatenate before the cluster: the same in
    /// each of a cluster's records.
    place: u16,
}

impl GlyphRecord {
    /// A record of no glyph, at `place` (with its flags).
    #[inline]
    fn none(place: u16) -> Self {
        Self {
            advance: 0.0,
            id: NO_GLYPH,
            place,
        }
    }

    /// The byte of its run its cluster starts at.
    #[inline]
    pub(crate) fn at(self) -> usize {
        usize::from(self.place & PLACE)
    }

    /// Whether it is a glyph, not the record of a cluster of none.
    #[inline]
    pub(crate) fn is_glyph(self) -> bool {
        self.id != NO_GLYPH
    }

    #[inline]
    pub(crate) fn id(self) -> u16 {
        self.id
    }

    #[inline]
    pub(crate) fn advance(self) -> f32 {
        self.advance
    }

    #[inline]
    pub(crate) fn set_advance(&mut self, advance: f32) {
        self.advance = advance;
    }

    #[inline]
    pub(crate) fn safe_to_break_before(self) -> bool {
        self.place & SAFE_TO_BREAK != 0
    }

    #[inline]
    pub(crate) fn safe_to_concat_before(self) -> bool {
        self.place & SAFE_TO_CONCAT != 0
    }

    /// It `by` bytes further into its run, which is no further than
    /// [`MAX_RUN_BYTE`].
    #[inline]
    #[must_use]
    fn moved(self, by: u16) -> Self {
        debug_assert!(self.at().saturating_add(usize::from(by)) <= MAX_RUN_BYTE);
        Self {
            // Both are places in a run: the sum is one, in 14 bits.
            place: self.place.wrapping_add(by),
            ..self
        }
    }

    /// It at `place` of its run.
    #[inline]
    #[must_use]
    fn placed(self, place: u16) -> Self {
        Self {
            place: (self.place & !PLACE) | (place & PLACE),
            ..self
        }
    }
}

impl std::fmt::Debug for GlyphRecord {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut record = f.debug_struct("GlyphRecord");
        let _ = record.field("at", &self.at());
        let _ = if self.is_glyph() {
            record.field("id", &self.id)
        } else {
            record.field("id", &"none")
        };
        record
            .field("advance", &self.advance)
            .field("safe_to_break_before", &self.safe_to_break_before())
            .field("safe_to_concat_before", &self.safe_to_concat_before())
            .finish()
    }
}

/// Where a glyph is drawn from the pen, for the few that aren't drawn at
/// it: kept apart from the records, in the order of the glyphs (Blink keeps
/// a run's offsets apart too, only when it has some).
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) struct GlyphOffset {
    /// Which of the records it is of.
    pub(crate) glyph: u32,
    /// From the pen position in px (+right).
    pub(crate) x: f32,
    /// From the baseline in layout coordinates (+down).
    pub(crate) y: f32,
}

/// The offsets of a glyph drawn at the pen: what the shaper's zeroes come to
/// (font coordinates are Y-up, layout's Y-down).
pub(crate) const AT_PEN: (f32, f32) = (0.0, -0.0);

/// Where a piece of a run starts: in the text, and among the records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RunCut {
    pub(crate) byte: usize,
    pub(crate) glyph: usize,
}

/// A run being put together: where it starts, and where it is cut into
/// more than one because a cluster's place wouldn't fit a record. A cut is
/// by the clusters before it alone (the first that starts too far from the
/// piece's start, or after too many records), so a run comes to the same
/// pieces however its glyphs got there: shaped as one, or a word at a time.
/// Blink's `ShapeResult` cuts a run the same way, as it takes the glyphs.
#[derive(Debug, Clone)]
pub(crate) struct OpenRun {
    /// Where the piece being added to starts: the last of `pieces`, read
    /// for every cluster.
    piece: RunCut,
    /// Where each piece starts, the run's own start first.
    pieces: SmallVec<[RunCut; 1]>,
}

impl OpenRun {
    pub(crate) fn new(byte: usize, glyph: usize) -> Self {
        let piece = RunCut { byte, glyph };
        let mut pieces = SmallVec::new();
        pieces.push(piece);
        Self { piece, pieces }
    }

    /// Where its pieces start, in order: one at least.
    #[inline]
    pub(crate) fn pieces(&self) -> &[RunCut] {
        &self.pieces
    }

    /// Where the piece being added to starts.
    #[inline]
    fn piece(&self) -> RunCut {
        self.piece
    }

    /// The place in its piece of a cluster that starts at `byte` of the
    /// text, whose first record is to be numbered `glyph`: a new piece
    /// starts with it when it wouldn't fit the one before.
    #[inline]
    fn place(&mut self, byte: usize, glyph: usize) -> u16 {
        let piece = self.piece();
        let (at, before) = (
            byte.saturating_sub(piece.byte),
            glyph.saturating_sub(piece.glyph),
        );
        match u16::try_from(at) {
            Ok(at) if usize::from(at) <= MAX_RUN_BYTE && before < MAX_RUN_GLYPHS => at,
            _ => {
                self.piece = RunCut { byte, glyph };
                self.pieces.push(self.piece);
                0
            }
        }
    }

    /// Whether clusters that all start before `byte_end` of the text, in
    /// records that end at `glyph_end`, go into the piece being added to.
    #[inline]
    fn fits(&self, byte_end: usize, glyph_end: usize) -> bool {
        let piece = self.piece();
        byte_end.saturating_sub(piece.byte) <= MAX_RUN_BYTE.saturating_add(1)
            && glyph_end.saturating_sub(piece.glyph) <= MAX_RUN_GLYPHS
    }

    /// Takes back the pieces that start at record `glyph` or after: the
    /// records from it on are to be made again.
    pub(crate) fn cut_back(&mut self, glyph: usize) {
        while self.pieces.len() > 1 && self.pieces.last().is_some_and(|cut| cut.glyph >= glyph) {
            let _ = self.pieces.pop();
        }
        if let Some(&last) = self.pieces.last() {
            self.piece = last;
        }
    }
}

/// The IDs of the first and the last glyph the shaper gave for a stretch,
/// in logical order: what the rules of a font that reach across a space are
/// asked about. Kept apart from the records, which have none of a forced
/// break's glyph.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct GlyphEnds {
    pub(crate) first: u32,
    pub(crate) last: u32,
}

/// Takes the records from `glyph` on, and their offsets, back out.
pub(crate) fn cut_back(
    glyphs: &mut Vec<GlyphRecord>,
    offsets: &mut Vec<GlyphOffset>,
    glyph: usize,
) {
    glyphs.truncate(glyph);
    while offsets
        .last()
        .is_some_and(|last| last.glyph as usize >= glyph)
    {
        let _ = offsets.pop();
    }
}

/// Ends the cluster at `bytes` of the text whose records are those from
/// `first` on.
fn close_cluster(
    analysis: &TextAnalysis,
    open: &mut OpenRun,
    glyphs_out: &mut Vec<GlyphRecord>,
    offsets_out: &mut Vec<GlyphOffset>,
    bytes: Range<usize>,
    first: usize,
    unflagged: u16,
) {
    if bytes.is_empty() {
        // Glyphs of no byte of the text are in no cluster.
        cut_back(glyphs_out, offsets_out, first);
        open.cut_back(first);
        return;
    }
    if glyphs_out.len() == first {
        let place = open.place(bytes.start, first);
        glyphs_out.push(GlyphRecord::none(place | unflagged));
    } else if analysis.flags(bytes.start).is_mandatory_break()
        && let Some(&record) = glyphs_out.get(first)
    {
        // A forced break is drawn as nothing and takes no room, whatever
        // the font has for it.
        cut_back(glyphs_out, offsets_out, first);
        glyphs_out.push(GlyphRecord::none(record.place));
    }
}

/// Makes the shaper's glyphs of the run at `run_bytes` of the text into
/// records, added to `open`. A glyph's cluster is a byte of the run (see
/// `Harf::shape`). Returns the first and last of the glyphs' IDs.
#[expect(clippy::too_many_arguments, reason = "record conversion inputs")]
pub(crate) fn records_of(
    analysis: &TextAnalysis,
    run_bytes: &Range<usize>,
    scale_factor: f32,
    shaped_glyphs: impl Iterator<Item = HarfGlyph>,
    produce_safe_to_concat: bool,
    open: &mut OpenRun,
    glyphs_out: &mut Vec<GlyphRecord>,
    offsets_out: &mut Vec<GlyphOffset>,
) -> Option<GlyphEnds> {
    let run_len = run_bytes.len();
    // What a cluster of no glyph is flagged: nothing says it isn't safe.
    let unflagged = SAFE_TO_BREAK
        | if produce_safe_to_concat {
            SAFE_TO_CONCAT
        } else {
            0
        };
    let mut cluster_id: u32 = 0;
    let mut byte_start = run_bytes.start;
    let mut first = glyphs_out.len();
    let mut place: u16 = 0;
    let mut ends: Option<GlyphEnds> = None;

    for g in shaped_glyphs {
        if g.cluster != cluster_id {
            let clamped = (g.cluster as usize).min(run_len);
            let byte_end = run_bytes.start.saturating_add(clamped);
            if byte_end > byte_start {
                close_cluster(
                    analysis,
                    open,
                    glyphs_out,
                    offsets_out,
                    byte_start..byte_end,
                    first,
                    unflagged,
                );
                cluster_id = g.cluster;
                byte_start = byte_end;
                first = glyphs_out.len();
            }
        }

        let index = glyphs_out.len();
        if index == first {
            // A cluster is flagged as its first glyph is.
            place = open.place(byte_start, index)
                | if g.unsafe_to_break { 0 } else { SAFE_TO_BREAK }
                | if produce_safe_to_concat && !g.unsafe_to_concat {
                    SAFE_TO_CONCAT
                } else {
                    0
                };
        }

        let x = (g.x_offset as f32) * scale_factor;
        // Font coordinates are Y-up; layout coordinates are Y-down.
        let y = -(g.y_offset as f32) * scale_factor;
        if x != 0.0 || y != 0.0 {
            offsets_out.push(GlyphOffset {
                // As many records as a text has bytes, counted in a u32,
                // times the few glyphs a character makes.
                glyph: u32::try_from(index).unwrap_or(u32::MAX),
                x,
                y,
            });
        }
        glyphs_out.push(GlyphRecord {
            advance: (g.x_advance as f32) * scale_factor,
            // A glyph ID past OpenType's is no glyph of the font.
            id: u16::try_from(g.id)
                .ok()
                .filter(|&id| id != NO_GLYPH)
                .unwrap_or(0),
            place,
        });
        ends = Some(GlyphEnds {
            first: ends.map_or(g.id, |ends| ends.first),
            last: g.id,
        });
    }

    close_cluster(
        analysis,
        open,
        glyphs_out,
        offsets_out,
        byte_start..run_bytes.end,
        first,
        unflagged,
    );
    ends
}

/// The record of an inline object's cluster, added to `open` at `byte` of
/// the text.
pub(crate) fn object_record(
    open: &mut OpenRun,
    glyphs_out: &mut Vec<GlyphRecord>,
    byte: usize,
    safe_to_concat: bool,
) {
    let place = open.place(byte, glyphs_out.len());
    let flags = SAFE_TO_BREAK | if safe_to_concat { SAFE_TO_CONCAT } else { 0 };
    glyphs_out.push(GlyphRecord::none(place | flags));
}

/// A stretch's records and offsets, as [`records_of`] made them into a run
/// that starts with it: the records placed from the stretch's first byte,
/// the offsets numbered from its first record.
#[derive(Clone, Copy)]
pub(crate) struct Records<'a> {
    pub(crate) glyphs: &'a [GlyphRecord],
    pub(crate) offsets: &'a [GlyphOffset],
    /// Where the pieces after the first start, from the stretch's first
    /// byte and record: none unless the stretch is longer than a run.
    pub(crate) cuts: &'a [RunCut],
}

/// Copies a stretch's records in at `byte` of the text, added to `open`.
pub(crate) fn append_records(
    open: &mut OpenRun,
    glyphs_out: &mut Vec<GlyphRecord>,
    offsets_out: &mut Vec<GlyphOffset>,
    records: Records<'_>,
    bytes: Range<usize>,
) {
    let glyph_start = glyphs_out.len();
    let by = bytes.start.saturating_sub(open.piece().byte);
    if let Ok(by) = u16::try_from(by)
        && open.fits(bytes.end, glyph_start.saturating_add(records.glyphs.len()))
    {
        // Every cluster is in the piece (a stretch with cuts of its own is
        // longer than one): each record as it is, further in.
        debug_assert!(records.cuts.is_empty());
        glyphs_out.extend(records.glyphs.iter().map(|record| record.moved(by)));
    } else {
        // Each cluster placed as one the shaper just gave is.
        let mut cuts = records.cuts.iter().peekable();
        let mut piece_byte = bytes.start;
        let mut cluster: Option<usize> = None;
        let mut place: u16 = 0;
        for (index, record) in records.glyphs.iter().enumerate() {
            if let Some(cut) = cuts.next_if(|cut| cut.glyph == index) {
                piece_byte = bytes.start.saturating_add(cut.byte);
                cluster = None;
            }
            if cluster != Some(record.at()) {
                cluster = Some(record.at());
                place = open.place(piece_byte.saturating_add(record.at()), glyphs_out.len());
            }
            glyphs_out.push(record.placed(place));
        }
    }
    offsets_out.extend(records.offsets.iter().map(|offset| {
        GlyphOffset {
            // Numbers of the text's records, counted in a u32.
            glyph: u32::try_from(glyph_start)
                .unwrap_or(u32::MAX)
                .saturating_add(offset.glyph),
            ..*offset
        }
    }));
}

#[cfg(debug_assertions)]
impl ShapedText {
    /// Checks what reading the records stands on.
    pub(super) fn debug_check(&self, text_len: usize) {
        // The runs are pieces of the text's bytes in order, none over
        // another, and of the records in order, with none left out. A
        // run's clusters are from its first byte to its last (bytes no
        // font was found for are in no run), in order, each starting no
        // further in than a record has room for.
        let (mut byte, mut glyph) = (0, 0);
        for (index, run) in self.runs.iter().enumerate() {
            assert_eq!(run.number as usize, index);
            assert!(
                run.text_range.start >= byte
                    && run.text_range.end >= run.text_range.start
                    && run.glyph_range.start == glyph
                    && run.glyph_range.end >= glyph,
                "run {index} is bytes {:?} and glyphs {:?}, after one ending at {byte} and {glyph}",
                run.text_range,
                run.glyph_range
            );
            let records = &self.glyphs[run.glyph_range.clone()];
            assert_eq!(records.is_empty(), run.text_range.is_empty(), "run {index}");
            assert!(records.first().is_none_or(|first| first.at() == 0));
            assert!(
                records
                    .iter()
                    .all(|record| record.at() < run.text_range.len()),
                "run {index} of bytes {:?} has a cluster past them",
                run.text_range
            );
            for pair in records.windows(2) {
                assert!(pair[0].at() <= pair[1].at(), "run {index}'s clusters");
                // A cluster's records are flagged alike; one of no glyph
                // is alone.
                if pair[0].at() == pair[1].at() {
                    assert!(pair[0].is_glyph() && pair[1].is_glyph());
                    assert_eq!(
                        (
                            pair[0].safe_to_break_before(),
                            pair[0].safe_to_concat_before()
                        ),
                        (
                            pair[1].safe_to_break_before(),
                            pair[1].safe_to_concat_before()
                        )
                    );
                }
            }
            byte = run.text_range.end;
            glyph = run.glyph_range.end;
        }
        assert!(byte <= text_len, "the runs end in the text");
        assert_eq!(glyph, self.glyphs.len(), "every glyph is in a run");
        // The offsets are of glyphs in order, each not at the pen.
        assert!(
            self.offsets
                .windows(2)
                .all(|pair| pair[0].glyph < pair[1].glyph)
        );
        assert!(self.offsets.iter().all(|offset| {
            (offset.x != 0.0 || offset.y != 0.0) && (offset.glyph as usize) < self.glyphs.len()
        }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analysis::{AnalysisOptions, Analyzer};

    fn harf(id: u32, cluster: u32) -> HarfGlyph {
        HarfGlyph {
            id,
            cluster,
            x_advance: 500,
            x_offset: 0,
            y_offset: 0,
            unsafe_to_break: false,
            unsafe_to_concat: false,
        }
    }

    /// The records and offsets [`records_of`] makes of `glyphs` for all of
    /// `text`, in a run that starts with it, and what it returns.
    fn records(
        text: &str,
        glyphs: &[HarfGlyph],
        produce_safe_to_concat: bool,
    ) -> (
        Vec<GlyphRecord>,
        Vec<GlyphOffset>,
        OpenRun,
        Option<GlyphEnds>,
    ) {
        let analysis = Analyzer::new().analyze(text, AnalysisOptions::default());
        let (mut out, mut offsets) = (Vec::new(), Vec::new());
        let mut open = OpenRun::new(0, 0);
        let ends = records_of(
            &analysis,
            &(0..text.len()),
            0.01,
            glyphs.iter().copied(),
            produce_safe_to_concat,
            &mut open,
            &mut out,
            &mut offsets,
        );
        (out, offsets, open, ends)
    }

    #[test]
    fn a_glyph_is_kept_in_eight_bytes() {
        assert_eq!(size_of::<GlyphRecord>(), 8);
        // A place and the two flags are apart in one of its fields.
        let record = GlyphRecord::none(MAX_RUN_BYTE as u16 | SAFE_TO_BREAK);
        assert_eq!(record.at(), MAX_RUN_BYTE);
        assert!(record.safe_to_break_before() && !record.safe_to_concat_before());
        assert!(!record.is_glyph());
        let record = GlyphRecord::none(SAFE_TO_CONCAT).moved(7);
        assert_eq!(record.at(), 7);
        assert!(!record.safe_to_break_before() && record.safe_to_concat_before());
        let record = record.placed(3);
        assert_eq!(record.at(), 3);
        assert!(!record.safe_to_break_before() && record.safe_to_concat_before());
    }

    #[test]
    fn a_cluster_is_the_glyphs_of_one_byte_of_the_run() {
        // `b`'s cluster is two glyphs, and `c` and `d` are one cluster of
        // one glyph.
        let glyphs = [harf(1, 0), harf(2, 1), harf(3, 1), harf(4, 2)];
        let (out, offsets, open, ends) = records("abcd", &glyphs, false);
        let places: Vec<usize> = out.iter().map(|record| record.at()).collect();
        assert_eq!(places, [0, 1, 1, 2]);
        let ids: Vec<u16> = out.iter().map(|record| record.id()).collect();
        assert_eq!(ids, [1, 2, 3, 4]);
        assert!(out.iter().all(|record| record.advance() == 5.0));
        assert!(out.iter().all(|record| record.is_glyph()
            && record.safe_to_break_before()
            && !record.safe_to_concat_before()));
        assert!(offsets.is_empty());
        assert_eq!(open.pieces(), [RunCut { byte: 0, glyph: 0 }]);
        assert_eq!(ends, Some(GlyphEnds { first: 1, last: 4 }));
    }

    #[test]
    fn a_cluster_is_flagged_as_its_first_glyph_is() {
        let mut glyphs = [harf(1, 0), harf(2, 0), harf(3, 1), harf(4, 2)];
        glyphs[0].unsafe_to_break = true;
        glyphs[1].unsafe_to_concat = true;
        glyphs[2].unsafe_to_concat = true;
        let (out, ..) = records("abc", &glyphs, true);
        let flags: Vec<(bool, bool)> = out
            .iter()
            .map(|record| {
                (
                    record.safe_to_break_before(),
                    record.safe_to_concat_before(),
                )
            })
            .collect();
        // The second glyph is of the first's cluster.
        assert_eq!(
            flags,
            [(false, true), (false, true), (true, false), (true, true)]
        );
        // Not asked for, nothing is safe to concatenate before.
        let (out, ..) = records("abc", &glyphs, false);
        assert!(out.iter().all(|record| !record.safe_to_concat_before()));
    }

    #[test]
    fn characters_with_no_glyph_are_a_record_of_none() {
        // The shaper's first glyph is of the second character.
        let (out, _, _, ends) = records("ab", &[harf(7, 1)], true);
        assert_eq!(out.len(), 2);
        assert!(!out[0].is_glyph() && out[0].at() == 0 && out[0].advance() == 0.0);
        assert!(out[0].safe_to_break_before() && out[0].safe_to_concat_before());
        assert!(out[1].is_glyph() && out[1].at() == 1);
        assert_eq!(ends, Some(GlyphEnds { first: 7, last: 7 }));

        // No glyph at all: one cluster of the whole run.
        let (out, _, _, ends) = records("ab", &[], false);
        assert_eq!(out.len(), 1);
        assert!(!out[0].is_glyph() && out[0].at() == 0);
        assert!(out[0].safe_to_break_before() && !out[0].safe_to_concat_before());
        assert_eq!(ends, None);

        // And none of no text.
        let (out, ..) = records("", &[], false);
        assert!(out.is_empty());
        // Glyphs of no byte of the text are in no cluster.
        let (out, offsets, ..) = records(
            "",
            &[HarfGlyph {
                x_offset: 5,
                ..harf(1, 0)
            }],
            false,
        );
        assert!(out.is_empty() && offsets.is_empty());
    }

    #[test]
    fn a_forced_break_keeps_no_glyph_and_takes_no_room() {
        // Two glyphs for the line feed, the first of them moved and not
        // safe to break before.
        let mut glyphs = [harf(1, 0), harf(2, 1), harf(3, 1), harf(4, 2)];
        glyphs[1].unsafe_to_break = true;
        glyphs[1].x_offset = 100;
        glyphs[2].y_offset = 100;
        let (out, offsets, _, ends) = records("a\nb", &glyphs, false);
        assert_eq!(out.len(), 3);
        assert!(!out[1].is_glyph() && out[1].at() == 1 && out[1].advance() == 0.0);
        // Flagged as its first glyph was.
        assert!(!out[1].safe_to_break_before());
        assert!(out[2].is_glyph() && out[2].at() == 2 && out[2].id() == 4);
        assert!(offsets.is_empty());
        // The glyphs the shaper gave, with the break's.
        assert_eq!(ends, Some(GlyphEnds { first: 1, last: 4 }));

        // The last of a run too.
        let mut glyphs = [harf(1, 0), harf(2, 1)];
        glyphs[1].x_offset = 100;
        let (out, offsets, _, ends) = records("a\n", &glyphs, false);
        assert_eq!(out.len(), 2);
        assert!(!out[1].is_glyph() && out[1].advance() == 0.0);
        // Safe to break before, as its glyph was.
        assert!(out[1].safe_to_break_before());
        assert!(offsets.is_empty());
        assert_eq!(ends, Some(GlyphEnds { first: 1, last: 2 }));
    }

    #[test]
    fn a_glyph_not_at_the_pen_has_an_offset_kept_apart() {
        let mut glyphs = [harf(1, 0), harf(2, 1), harf(3, 2), harf(4, 3)];
        glyphs[1].x_offset = 300;
        glyphs[3].y_offset = 200;
        let (out, offsets, ..) = records("abcd", &glyphs, false);
        assert_eq!(out.len(), 4);
        // Font coordinates are Y-up; layout's Y-down.
        assert_eq!(
            offsets,
            [
                GlyphOffset {
                    glyph: 1,
                    x: 3.0,
                    y: 0.0
                },
                GlyphOffset {
                    glyph: 3,
                    x: 0.0,
                    y: -2.0
                },
            ]
        );
        // A glyph at the pen is what the shaper's zeroes come to.
        assert_eq!(AT_PEN.0.to_bits(), (0.0_f32 * 0.01).to_bits());
        assert_eq!(AT_PEN.1.to_bits(), (-(0.0_f32) * 0.01).to_bits());

        // Cut back to a glyph, the offsets from it on go too.
        let (mut out, mut offsets) = (out, offsets);
        cut_back(&mut out, &mut offsets, 3);
        assert_eq!((out.len(), offsets.len()), (3, 1));
        cut_back(&mut out, &mut offsets, 2);
        assert_eq!((out.len(), offsets.len()), (2, 1));
        cut_back(&mut out, &mut offsets, 1);
        assert_eq!((out.len(), offsets.len()), (1, 0));
    }

    #[test]
    fn a_glyph_id_past_opentype_s_is_no_glyph_of_the_font() {
        let glyphs = [harf(0xFFFE, 0), harf(0xFFFF, 1), harf(0x1_0000, 2)];
        let (out, _, _, ends) = records("abc", &glyphs, false);
        let ids: Vec<u16> = out.iter().map(|record| record.id()).collect();
        assert_eq!(ids, [0xFFFE, 0, 0]);
        assert!(out.iter().all(|record| record.is_glyph()));
        assert_eq!(
            ends,
            Some(GlyphEnds {
                first: 0xFFFE,
                last: 0x1_0000
            })
        );
    }

    #[test]
    fn a_run_is_cut_at_the_first_cluster_that_does_not_fit_its_piece() {
        let mut open = OpenRun::new(100, 10);
        // The last byte a cluster can start at, and the last record.
        assert_eq!(
            open.place(100 + MAX_RUN_BYTE, 10 + MAX_RUN_GLYPHS - 1),
            MAX_RUN_BYTE as u16
        );
        assert_eq!(open.pieces().len(), 1);
        assert!(open.fits(100 + MAX_RUN_BYTE + 1, 10 + MAX_RUN_GLYPHS));
        assert!(!open.fits(100 + MAX_RUN_BYTE + 2, 10 + MAX_RUN_GLYPHS));
        assert!(!open.fits(100 + MAX_RUN_BYTE + 1, 10 + MAX_RUN_GLYPHS + 1));
        // A byte further: a piece starts with it.
        assert_eq!(open.place(100 + MAX_RUN_BYTE + 1, 500), 0);
        assert_eq!(
            open.pieces(),
            [
                RunCut {
                    byte: 100,
                    glyph: 10
                },
                RunCut {
                    byte: 101 + MAX_RUN_BYTE,
                    glyph: 500
                },
            ]
        );
        // Places are from the piece's start now.
        assert_eq!(open.place(111 + MAX_RUN_BYTE, 501), 10);
        // After as many records as a hint can count, another.
        assert_eq!(open.place(112 + MAX_RUN_BYTE, 500 + MAX_RUN_GLYPHS), 0);
        assert_eq!(open.pieces().len(), 3);

        // Cut back to a record, the pieces from it on are taken back, but
        // the run's own start.
        open.cut_back(500 + MAX_RUN_GLYPHS + 1);
        assert_eq!(open.pieces().len(), 3);
        open.cut_back(500 + MAX_RUN_GLYPHS);
        assert_eq!(open.pieces().len(), 2);
        open.cut_back(499);
        assert_eq!(open.pieces().len(), 1);
        open.cut_back(0);
        assert_eq!(
            open.pieces(),
            [RunCut {
                byte: 100,
                glyph: 10
            }]
        );
    }

    #[test]
    fn records_copied_in_are_placed_as_the_shaper_s_are() {
        // Three clusters, the second of two glyphs, the last moved.
        let mut glyphs = [harf(1, 0), harf(2, 1), harf(3, 1), harf(4, 2)];
        glyphs[3].x_offset = 100;
        glyphs[1].unsafe_to_break = true;
        let (word, word_offsets, ..) = records("abc", &glyphs, false);
        let word = Records {
            glyphs: &word,
            offsets: &word_offsets,
            cuts: &[],
        };

        // Into a piece it fits: each record further in.
        let (mut out, mut offsets) = (vec![GlyphRecord::none(0); 5], Vec::new());
        let mut open = OpenRun::new(40, 2);
        append_records(&mut open, &mut out, &mut offsets, word, 50..53);
        let places: Vec<usize> = out[5..].iter().map(|record| record.at()).collect();
        assert_eq!(places, [10, 11, 11, 12]);
        assert!(!out[6].safe_to_break_before() && out[8].safe_to_break_before());
        assert_eq!(out[8].id(), 4);
        assert_eq!(offsets.len(), 1);
        assert_eq!(offsets[0].glyph, 8);
        assert_eq!(open.pieces().len(), 1);

        // Where its last cluster would start too far in, a piece starts
        // with that cluster, as it would had the shaper given it there.
        let (mut out, mut offsets) = (vec![GlyphRecord::none(0); 5], Vec::new());
        let mut open = OpenRun::new(40, 2);
        let at = 40 + MAX_RUN_BYTE - 1;
        append_records(&mut open, &mut out, &mut offsets, word, at..at + 3);
        let places: Vec<usize> = out[5..].iter().map(|record| record.at()).collect();
        assert_eq!(places, [MAX_RUN_BYTE - 1, MAX_RUN_BYTE, MAX_RUN_BYTE, 0]);
        assert!(!out[6].safe_to_break_before() && !out[7].safe_to_break_before());
        assert_eq!(
            open.pieces()[1..],
            [RunCut {
                byte: at + 2,
                glyph: 8
            }]
        );
        assert_eq!(offsets[0].glyph, 8);

        // A stretch in pieces of its own, longer than a run: its clusters
        // are where each piece's are, placed in the run's pieces.
        let far = MAX_RUN_BYTE + 1;
        let pieces = Records {
            cuts: &[RunCut {
                byte: far,
                glyph: 3,
            }],
            ..word
        };
        let (mut out, mut offsets) = (Vec::new(), Vec::new());
        let mut open = OpenRun::new(0, 0);
        append_records(&mut open, &mut out, &mut offsets, pieces, 20..20 + far + 3);
        let places: Vec<usize> = out.iter().map(|record| record.at()).collect();
        // The last record is 2 into the piece that starts `far` into the
        // stretch: too far into the run's, which is cut there.
        assert_eq!(places, [20, 21, 21, 0]);
        assert_eq!(
            open.pieces()[1..],
            [RunCut {
                byte: 20 + far + 2,
                glyph: 3
            }]
        );
    }

    #[test]
    fn an_inline_object_is_a_record_of_none() {
        let mut out = Vec::new();
        let mut open = OpenRun::new(4, 0);
        object_record(&mut open, &mut out, 4, false);
        object_record(&mut open, &mut out, 9, true);
        assert!(out.iter().all(|record| !record.is_glyph()
            && record.advance() == 0.0
            && record.safe_to_break_before()));
        assert_eq!((out[0].at(), out[1].at()), (0, 5));
        assert!(!out[0].safe_to_concat_before() && out[1].safe_to_concat_before());
    }
}
