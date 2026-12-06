//! The tables a shaped text kept before its glyph records: a record for
//! each cluster, and one for each glyph. Only debug builds make them, and
//! only of a text shaped a run at a time (not a word at a time: such a text
//! is shaped again a run at a time and compared, in a debug build), to check
//! what is read off the records against.

use std::ops::Range;

use crate::analysis::TextAnalysis;

use super::{
    CLUSTER_DEFAULT_IGNORABLE, CLUSTER_INLINE_OBJECT, CLUSTER_MANDATORY_BREAK,
    CLUSTER_SAFE_TO_BREAK, CLUSTER_SOFT_HYPHEN, CLUSTER_TAB, CLUSTER_WHITESPACE,
    CLUSTER_WORD_SEPARATOR, HarfGlyph, ShapedCluster, ShapedGlyph, ShapedText,
};

#[derive(Debug, Clone, Default)]
pub(super) struct Before {
    clusters: Vec<ShapedCluster>,
    glyphs: Vec<ShapedGlyph>,
    /// Whether some of the text went in without these: a word at a time.
    pub(super) partial: bool,
}

impl Before {
    pub(super) fn mark(&self) -> (usize, usize) {
        (self.clusters.len(), self.glyphs.len())
    }

    pub(super) fn truncate(&mut self, (clusters, glyphs): (usize, usize)) {
        self.clusters.truncate(clusters);
        self.glyphs.truncate(glyphs);
    }

    /// The cluster of an inline object at `bytes` of the text.
    pub(super) fn push_inline_object(&mut self, bytes: &Range<usize>, safe_to_concat: bool) {
        let text_start = u32::try_from(bytes.start).unwrap_or(u32::MAX);
        let text_end = u32::try_from(bytes.end).unwrap_or(u32::MAX);
        let g_pos = u32::try_from(self.glyphs.len()).unwrap_or(u32::MAX);
        self.clusters.push(ShapedCluster {
            text_range: text_start..text_end,
            glyph_range: g_pos..g_pos,
            advance: 0.0,
            flags: CLUSTER_INLINE_OBJECT | CLUSTER_SAFE_TO_BREAK,
            safe_to_concat_before: safe_to_concat,
            ends_grapheme: true,
        });
    }

    /// Makes the shaper's glyphs of the run at `run_bytes` of `text` into
    /// clusters and glyphs. A glyph's cluster is a byte of the run.
    pub(super) fn push_glyphs(
        &mut self,
        text: &str,
        analysis: &TextAnalysis,
        run_bytes: &Range<usize>,
        scale_factor: f32,
        shaped_glyphs: impl Iterator<Item = HarfGlyph>,
        produce_safe_to_concat: bool,
    ) {
        let run_len = run_bytes.len();
        let mut cur_cluster_id: u32 = 0;
        let mut cur_byte_start = run_bytes.start;
        let mut cur_glyph_start = self.glyphs.len();
        let mut cur_glyph_count: usize = 0;
        let mut cur_advance: f32 = 0.0;
        let mut cur_safe_to_break = true;
        let mut cur_safe_to_concat = produce_safe_to_concat;

        let push_cluster = |b_start: usize,
                            b_end: usize,
                            glyph_start: usize,
                            glyph_end: usize,
                            advance: f32,
                            safe_to_break: bool,
                            safe_to_concat: bool,
                            clusters_out: &mut Vec<ShapedCluster>| {
            if b_start >= b_end {
                return;
            }
            let slice = &text[b_start..b_end];
            // What its first character, its last, and all of them are.
            let first = analysis.flags(b_start);
            let (mut last, mut every) = (first, first);
            for at in b_start.saturating_add(1)..b_end {
                if text.is_char_boundary(at) {
                    last = analysis.flags(at);
                    every = every.and(last);
                }
            }

            let mut flags: u8 = 0;
            if every.is_whitespace() {
                flags |= CLUSTER_WHITESPACE;
            }
            if slice == " " || slice == "\u{00A0}" {
                flags |= CLUSTER_WORD_SEPARATOR;
            }
            if slice == "\t" {
                flags |= CLUSTER_TAB;
            }
            let is_mandatory = first.is_mandatory_break();
            if is_mandatory {
                flags |= CLUSTER_MANDATORY_BREAK;
            }
            if last.is_soft_hyphen() {
                flags |= CLUSTER_SOFT_HYPHEN;
            }
            if first.is_inline_object() {
                flags |= CLUSTER_INLINE_OBJECT;
            }
            if every.is_default_ignorable() {
                flags |= CLUSTER_DEFAULT_IGNORABLE;
            }
            if safe_to_break {
                flags |= CLUSTER_SAFE_TO_BREAK;
            }

            let final_glyph_end = if is_mandatory { glyph_start } else { glyph_end };
            let final_advance = if is_mandatory { 0.0 } else { advance };

            // CSS Text 3 §8.2: `letter-spacing` applies between grapheme clusters
            // (never inside a multi-cluster grapheme like Khmer consonant + vowel),
            // ignoring trailing default-ignorable format controls (ZWJ/ZWNJ) that
            // extend the grapheme without taking letter spacing themselves.
            let mut next = b_end;
            loop {
                // Past the text's end there is nothing ignorable.
                let flags = analysis.flags(next);
                if flags.is_grapheme_start() || !flags.is_default_ignorable() {
                    break;
                }
                // On to the character after the ignorable one.
                let ignorable = text.get(next..).and_then(|rest| rest.chars().next());
                next = next.saturating_add(ignorable.map_or(1, char::len_utf8));
            }
            let ends_grapheme = analysis.starts_grapheme(next);

            clusters_out.push(ShapedCluster {
                text_range: u32::try_from(b_start).unwrap_or(u32::MAX)
                    ..u32::try_from(b_end).unwrap_or(u32::MAX),
                glyph_range: u32::try_from(glyph_start).unwrap_or(u32::MAX)
                    ..u32::try_from(final_glyph_end).unwrap_or(u32::MAX),
                advance: final_advance,
                flags,
                safe_to_concat_before: safe_to_concat,
                ends_grapheme,
            });
        };

        for g in shaped_glyphs {
            if g.cluster != cur_cluster_id {
                let clamped = (g.cluster as usize).min(run_len);
                let byte_end = run_bytes.start.saturating_add(clamped);
                let glyph_end = self.glyphs.len();
                if byte_end > cur_byte_start {
                    push_cluster(
                        cur_byte_start,
                        byte_end,
                        cur_glyph_start,
                        glyph_end,
                        cur_advance,
                        cur_safe_to_break,
                        cur_safe_to_concat,
                        &mut self.clusters,
                    );
                    cur_cluster_id = g.cluster;
                    cur_byte_start = byte_end;
                    cur_glyph_start = glyph_end;
                    cur_glyph_count = 0;
                    cur_advance = 0.0;
                    cur_safe_to_break = true;
                    cur_safe_to_concat = produce_safe_to_concat;
                }
            }

            if cur_glyph_count == 0 {
                cur_safe_to_break = !g.unsafe_to_break;
                cur_safe_to_concat = produce_safe_to_concat && !g.unsafe_to_concat;
            }

            let glyph = ShapedGlyph {
                id: g.id,
                x_offset: (g.x_offset as f32) * scale_factor,
                // Font coordinates are Y-up; layout coordinates are Y-down.
                y_offset: -(g.y_offset as f32) * scale_factor,
                advance: (g.x_advance as f32) * scale_factor,
            };
            cur_advance += glyph.advance;
            self.glyphs.push(glyph);
            cur_glyph_count = cur_glyph_count.saturating_add(1);
        }

        push_cluster(
            cur_byte_start,
            run_bytes.end,
            cur_glyph_start,
            self.glyphs.len(),
            cur_advance,
            cur_safe_to_break,
            cur_safe_to_concat,
            &mut self.clusters,
        );
    }
}

impl ShapedText {
    /// Checks what the records stand on, and what is read off them against
    /// the tables kept before them; those go once checked.
    pub(super) fn debug_check(&mut self, text_len: usize) {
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

        let before = std::mem::take(&mut self.before);
        if before.partial {
            return;
        }
        let mut clusters = self.clusters(self.all_clusters());
        for old in &before.clusters {
            let cluster = clusters.next().expect("a cluster for each kept before");
            let read = cluster.record();
            // The glyphs are numbered by the records now: compared one by
            // one below.
            assert_eq!(
                ShapedCluster {
                    glyph_range: old.glyph_range.clone(),
                    ..read
                },
                *old
            );
            assert_eq!(read.advance.to_bits(), old.advance.to_bits());
            let old_glyphs =
                &before.glyphs[old.glyph_range.start as usize..old.glyph_range.end as usize];
            assert_eq!(cluster.glyph_count(), old_glyphs.len(), "{old:?}");
            for (glyph, old_glyph) in cluster.glyphs().zip(old_glyphs) {
                // A glyph ID past OpenType's is no glyph of the font.
                let id = u16::try_from(old_glyph.id)
                    .ok()
                    .filter(|&id| id != u16::MAX)
                    .unwrap_or(0);
                assert_eq!(glyph.id, u32::from(id));
                assert_eq!(glyph.advance.to_bits(), old_glyph.advance.to_bits());
                assert_eq!(
                    (glyph.x_offset, glyph.y_offset),
                    (old_glyph.x_offset, old_glyph.y_offset)
                );
            }
        }
        assert!(clusters.next().is_none(), "a cluster not kept before");
    }
}
