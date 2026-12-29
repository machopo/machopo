//! What a shaped text keeps of its glyphs, as it reads: a stretch too long
//! for one run in more than one, glyphs not drawn at the pen, clusters of
//! no glyph, and positions from one run to the next.

use std::sync::Arc;

use text::{
    AnalysisOptions, Cluster, FontFamily, GlyphSpan, GlyphsKeepingLine, PlainEnd, RunSpacing,
    ShapeContext, ShapeInput, ShapeStyle, ShapedText,
};
use write_fonts::tables::layout::LookupFlag;

use crate::shape_read::plain_from;
use crate::shape_words::{WordContexts, shaped_as_whole};
use crate::shape_words_space::{Rules, also, extra, font, font_named, g, ligature, multiple};

/// One more than the last byte of a run a cluster can start at.
const RUN_BYTES: usize = 1 << 14;

fn made(rules: Rules) -> WordContexts {
    WordContexts::with_files(&[font(rules)])
}

/// `text` shaped with the font `rules` make.
fn shaped_with(rules: Rules, text: &str) -> Arc<ShapedText> {
    let mut cx = made(rules);
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single(text, &style, AnalysisOptions::default()),
    )
}

/// The glyphs a span of `range` with no spacing gives, from the left or
/// from the right.
fn span_glyphs(
    shaped: &ShapedText,
    range: std::ops::Range<text::ClusterPosition>,
    is_rtl: bool,
) -> Vec<text::ShapedGlyph> {
    GlyphSpan {
        run_index: 0,
        cluster_range: range,
        is_rtl,
        spacing: RunSpacing::default(),
    }
    .glyphs(shaped)
}

fn all(shaped: &ShapedText) -> Vec<Cluster<'_>> {
    shaped.clusters(shaped.all_clusters()).collect()
}

fn run_bytes(shaped: &ShapedText) -> Vec<std::ops::Range<usize>> {
    shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect()
}

/// Every position the text gives is where it says: no cluster is searched
/// for.
fn assert_positions_are_kept(shaped: &ShapedText) {
    let clusters = all(shaped);
    for (index, cluster) in clusters.iter().enumerate() {
        assert_eq!(
            shaped.index_and_searched_for_testing(cluster.position()),
            (index, None)
        );
        assert_eq!(
            shaped.index_and_searched_for_testing(cluster.next_position()),
            (index + 1, None)
        );
        assert_eq!(shaped.cluster(cluster.position()), *cluster);
    }
    let mut number = 0;
    for run in &shaped.runs {
        let of_run = run.clusters();
        assert_eq!(
            shaped.index_and_searched_for_testing(of_run.start),
            (number, None)
        );
        number += shaped.cluster_count(&of_run);
        assert_eq!(
            shaped.index_and_searched_for_testing(of_run.end),
            (number, None)
        );
    }
    assert_eq!(number, clusters.len());
    let every = shaped.all_clusters();
    assert_eq!(
        shaped.index_and_searched_for_testing(every.start),
        (0, None)
    );
    assert_eq!(
        shaped.index_and_searched_for_testing(every.end),
        (clusters.len(), None)
    );
}

#[test]
fn a_stretch_too_long_for_a_run_is_more_runs_than_one() {
    let mut cx = made(Rules::default());
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);

    // One word, too long to keep: shaped at once, and put in as the runs
    // it is cut into. A cluster starts at each byte: the second run with
    // the first that is too far into the first.
    let text = "a".repeat(20_000);
    let (shaped, counts) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    assert_eq!(counts, (0, 0));
    assert_eq!(run_bytes(&shaped), [0..RUN_BYTES, RUN_BYTES..20_000]);
    assert_eq!(shaped.runs[0].font_index, shaped.runs[1].font_index);
    assert_eq!(
        shaped.runs[0].normalized_coords_range,
        shaped.runs[1].normalized_coords_range
    );
    assert_eq!(shaped.cluster_range_for_testing(0), 0..RUN_BYTES);
    assert_eq!(shaped.cluster_range_for_testing(1), RUN_BYTES..20_000);

    // Read across the cut as any clusters, from either end.
    let clusters = all(&shaped);
    assert_eq!(clusters.len(), 20_000);
    for (index, cluster) in clusters.iter().enumerate() {
        assert_eq!(cluster.byte_range(), index..index + 1);
        assert_eq!(cluster.advance(), 20.0);
        assert_eq!(cluster.glyph_count(), 1);
    }
    let from_the_end = shaped
        .clusters(shaped.all_clusters())
        .rev()
        .map(|cluster| cluster.byte_range().start);
    assert!(from_the_end.eq((0..20_000).rev()));
    assert_positions_are_kept(&shaped);
    // A position that says nothing of where its cluster is kept.
    for byte in [
        0,
        1,
        RUN_BYTES - 1,
        RUN_BYTES,
        RUN_BYTES + 1,
        19_999,
        20_000,
    ] {
        let at = shaped.unhinted_position_for_testing(byte);
        assert_eq!(shaped.index_for_testing(at), byte);
    }
    // A run's clusters are its own.
    let second = shaped.runs[1].clusters();
    assert_eq!(
        shaped.cluster(second.start).byte_range(),
        RUN_BYTES..RUN_BYTES + 1
    );
    assert_eq!(shaped.cluster_count(&second), 20_000 - RUN_BYTES);
    let span = GlyphSpan {
        run_index: 1,
        cluster_range: second,
        is_rtl: false,
        spacing: RunSpacing::default(),
    };
    assert_eq!(span.text_range(&shaped), Some(RUN_BYTES..20_000));
    assert_eq!(span.glyphs(&shaped).len(), 20_000 - RUN_BYTES);

    // The plain clusters of a line go on from one run into the next.
    let mut visited = 0;
    let (stop, _) = plain_from(
        &shaped,
        &text,
        shaped.all_clusters(),
        text.len(),
        |cluster| {
            assert_eq!(cluster.position(), clusters[visited].position());
            visited += 1;
            true
        },
    );
    assert_eq!(visited, 20_000);
    assert_eq!(stop, shaped.all_clusters().end);
}

#[test]
fn a_run_is_cut_by_its_clusters_however_its_words_fall() {
    let mut cx = made(Rules::default());
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);

    // Words of two letters and a space: the cluster that starts the second
    // run is the second letter of a word kept and met again.
    let text = "ab ".repeat(7000);
    assert_eq!(&text[RUN_BYTES - 1..=RUN_BYTES], "ab");
    let (shaped, counts) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    assert_eq!(counts, (13_998, 2));
    assert_eq!(run_bytes(&shaped), [0..RUN_BYTES, RUN_BYTES..21_000]);
    assert_eq!(all(&shaped).len(), 21_000);
    assert_positions_are_kept(&shaped);

    // Characters of two bytes: a run ends before the first that starts
    // too far in, which is where the limit is here.
    let mut cx = made(Rules {
        also: Some('\u{E9}'),
        ..Default::default()
    });
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    let text = "\u{E9}".repeat(9000);
    let (shaped, _) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    assert_eq!(run_bytes(&shaped), [0..RUN_BYTES, RUN_BYTES..18_000]);
    assert_eq!(all(&shaped).len(), 9000);
    assert_positions_are_kept(&shaped);

    // Of three: the last cluster of the first run starts at its last byte
    // a cluster can, and the run ends where that one does.
    let mut cx = made(Rules {
        also: Some('\u{2014}'),
        ..Default::default()
    });
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    let text = "\u{2014}".repeat(6000);
    let (shaped, _) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    assert_eq!(
        run_bytes(&shaped),
        [0..RUN_BYTES + 2, RUN_BYTES + 2..18_000]
    );
    assert_eq!(all(&shaped).len(), 6000);
    assert_eq!(
        shaped.cluster(shaped.runs[1].clusters().start).byte_range(),
        RUN_BYTES + 2..RUN_BYTES + 5
    );
    assert_positions_are_kept(&shaped);
}

#[test]
fn words_shaped_again_across_a_cut_are_cut_as_the_text_shaped_whole() {
    // A `T` before a space is kerned with it: each word is shaped again
    // with the space after it, the one the cut is in too.
    let mut cx = made(Rules {
        kern: vec![(g('T'), g(' '), -300)],
        ..Default::default()
    });
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    let text = "aT ".repeat(7000);
    assert_eq!(&text[RUN_BYTES - 1..=RUN_BYTES], "aT");
    let (shaped, _) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    assert_eq!(cx.shaper.stats().words_joined, 7000);
    assert_eq!(run_bytes(&shaped), [0..RUN_BYTES, RUN_BYTES..21_000]);
    let clusters = all(&shaped);
    assert_eq!(clusters.len(), 21_000);
    // The `T` that starts the second run is kerned as every other.
    assert_eq!(clusters[RUN_BYTES].advance(), clusters[1].advance());
    assert!(clusters[1].advance() < clusters[0].advance());
    assert_positions_are_kept(&shaped);
}

#[test]
fn words_shaped_again_end_with_the_glyph_they_end_with_then() {
    let mut cx = made(Rules {
        kern: vec![(g('T'), g(' '), -300)],
        also: Some('\u{AD}'),
        ..Default::default()
    });
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    // The second word starts with a character that is ignored, and is
    // shaped again with the space before it. What the run ends with then
    // is its `T`, which is kerned with the space after: shaped again too.
    let (shaped, _) = shaped_as_whole(&mut cx, "a \u{AD}T b", &[style], &[]);
    assert_eq!(cx.shaper.stats().words_joined, 2);
    let clusters = all(&shaped);
    let bytes: Vec<_> = clusters.iter().map(Cluster::byte_range).collect();
    assert_eq!(bytes, [0..1, 1..2, 2..4, 4..5, 5..6, 6..7]);
    assert_eq!((clusters[0].advance(), clusters[3].advance()), (20.0, 17.0));
}

#[test]
fn a_run_is_cut_after_as_many_glyphs_as_a_position_counts() {
    // Each `T` is five glyphs: the clusters are a byte each, and the run's
    // glyphs run out before its bytes do.
    let mark = g('\u{301}');
    let mut cx = made(Rules {
        gsub: vec![multiple(g('T'), &[g('T'), mark, mark, mark, mark])],
        ..Default::default()
    });
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    let text = "T".repeat(14_000);
    let (shaped, _) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    // 65535 glyphs are 13107 clusters of five.
    assert_eq!(run_bytes(&shaped), [0..13_107, 13_107..14_000]);
    let clusters = all(&shaped);
    assert_eq!(clusters.len(), 14_000);
    assert!(clusters.iter().all(|cluster| cluster.glyph_count() == 5));
    assert_eq!(clusters[13_107].byte_range(), 13_107..13_108);
    assert_eq!(clusters[13_107].advance(), 100.0);
    assert_positions_are_kept(&shaped);
}

#[test]
fn a_glyph_not_drawn_at_the_pen_keeps_where_it_is_drawn() {
    // A mark is put on the letter before it.
    let rules = || Rules {
        marks: true,
        kern: vec![(g('T'), g(' '), -300)],
        ..Default::default()
    };
    let mut cx = made(rules());
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);

    let (plain, _) = shaped_as_whole(&mut cx, "ab ab", &[style], &[]);
    assert_eq!(plain.glyph_offsets_for_testing(), 0);
    // A span gives them from the left, or from the right.
    let glyphs = plain.glyphs_for_testing();
    assert_eq!(span_glyphs(&plain, plain.all_clusters(), false), glyphs);
    let from_the_right: Vec<_> = glyphs.iter().rev().copied().collect();
    assert_ne!(from_the_right, glyphs);
    assert_eq!(
        span_glyphs(&plain, plain.all_clusters(), true),
        from_the_right
    );
    assert!(
        plain
            .glyphs_for_testing()
            .iter()
            .all(|glyph| glyph.x_offset == 0.0 && glyph.y_offset == 0.0)
    );

    let (marked, _) = shaped_as_whole(&mut cx, "ab a\u{301}b ab", &[style], &[]);
    assert_eq!(marked.glyph_offsets_for_testing(), 1);
    let glyphs = marked.glyphs_for_testing();
    let moved: Vec<usize> = (0..glyphs.len())
        .filter(|&index| glyphs[index].x_offset != 0.0 || glyphs[index].y_offset != 0.0)
        .collect();
    // The mark, a cluster of its own.
    assert_eq!(moved, [4]);
    let cluster = &all(&marked)[4];
    assert_eq!(cluster.byte_range(), 4..6);
    let of_cluster: Vec<_> = cluster.glyphs().collect();
    assert_eq!(of_cluster, glyphs[4..5]);
    assert_eq!(all(&marked)[3].glyphs().next(), Some(glyphs[3]));
    // A span gives it as the cluster does, from either side.
    let span = |is_rtl| GlyphSpan {
        run_index: 0,
        cluster_range: marked.all_clusters(),
        is_rtl,
        spacing: RunSpacing::default(),
    };
    assert_eq!(span(false).glyphs(&marked), glyphs);
    let mut backwards = span(true).glyphs(&marked);
    backwards.reverse();
    assert_eq!(backwards, glyphs);

    // The word met again has it where the word is; the words shaped again
    // with the space after them (a `T` is kerned with it, which moves the
    // space too) have theirs, and none is left of what they were before.
    let text = "a\u{301}b a\u{301}T a\u{301}T ab a\u{301}b";
    let (again, _) = shaped_as_whole(&mut cx, text, &[style], &[]);
    assert_eq!(again.glyph_offsets_for_testing(), 6);
    let glyphs = again.glyphs_for_testing();
    let moved: Vec<usize> = (0..glyphs.len())
        .filter(|&index| glyphs[index].x_offset != 0.0 || glyphs[index].y_offset != 0.0)
        .collect();
    assert_eq!(moved, [1, 5, 7, 9, 11, 16]);
    assert_eq!(
        (glyphs[1].x_offset, glyphs[1].y_offset),
        (glyphs[16].x_offset, glyphs[16].y_offset)
    );
    // A span of any of them gives each where it is drawn, from either
    // side: a cluster is a glyph here.
    let clusters = all(&again);
    assert_eq!(clusters.len(), glyphs.len());
    for first in 0..clusters.len() {
        for last in first..clusters.len() {
            let range = clusters[first].position()..clusters[last].next_position();
            let of_span = &glyphs[first..=last];
            assert_eq!(span_glyphs(&again, range.clone(), false), of_span);
            let from_the_right: Vec<_> = of_span.iter().rev().copied().collect();
            assert_eq!(span_glyphs(&again, range, true), from_the_right);
        }
    }

    // Shaped whole, the same glyphs are kept the same way.
    let mut whole = ShapeContext::new();
    whole.set_shape_words(false);
    let by_whole = whole.shape(
        &mut cx.fonts,
        &ShapeInput::single(text, &style, AnalysisOptions::default()),
    );
    assert_eq!(by_whole.glyph_offsets_for_testing(), 6);
}

#[test]
fn a_cluster_s_advance_is_set_on_its_first_glyph() {
    let mut cx = made(Rules {
        gsub: vec![multiple(g('T'), &[g('T'), g('\u{301}')])],
        ..Default::default()
    });
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    // A tab is shaped as a space, one glyph; a `T` here is a cluster of
    // two.
    let (shaped, _) = shaped_as_whole(&mut cx, "a\tbT", &[style], &[]);
    let mut shaped = (*shaped).clone();
    let at = |shaped: &ShapedText, index: usize| shaped.position_for_testing(index);
    let (tab, accented) = (at(&shaped, 1), at(&shaped, 3));
    assert!(shaped.cluster(tab).is_tab());
    assert_eq!(shaped.cluster(tab).advance(), 20.0);
    assert_eq!(shaped.cluster(accented).glyph_count(), 2);
    assert_eq!(shaped.cluster(accented).advance(), 40.0);

    shaped.set_cluster_advance(tab, 33.3);
    let cluster = shaped.cluster(tab);
    // To the bit: a tab's advance is its glyph's.
    assert_eq!(cluster.advance().to_bits(), 33.3_f32.to_bits());
    assert_eq!(cluster.glyphs().next().unwrap().advance, 33.3);

    shaped.set_cluster_advance(accented, 100.0);
    let cluster = shaped.cluster(accented);
    assert_eq!(cluster.advance(), 100.0);
    let advances: Vec<f32> = cluster.glyphs().map(|glyph| glyph.advance).collect();
    assert_eq!(advances, [80.0, 20.0]);
    // The others are as they were.
    let advances: Vec<f32> = all(&shaped).iter().map(Cluster::advance).collect();
    assert_eq!(advances, [20.0, 33.3, 20.0, 100.0]);
    // Past the last cluster there is nothing to set.
    let end = shaped.all_clusters().end;
    shaped.set_cluster_advance(end, 5.0);
    let advances: Vec<f32> = all(&shaped).iter().map(Cluster::advance).collect();
    assert_eq!(advances, [20.0, 33.3, 20.0, 100.0]);
}

#[test]
fn positions_go_from_a_run_to_the_next() {
    // An inline object is a run of its own, between the runs of the text
    // around it.
    let mut cx = made(Rules::default());
    let family = cx.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    let shaped = cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single("abab\u{FFFC}a", &style, AnalysisOptions::default()),
    );
    assert_eq!(run_bytes(&shaped), [0..4, 4..7, 7..8]);
    let clusters = all(&shaped);
    let bytes: Vec<_> = clusters.iter().map(Cluster::byte_range).collect();
    assert_eq!(bytes, [0..1, 1..2, 2..3, 3..4, 4..7, 7..8]);
    assert_positions_are_kept(&shaped);
    // The cluster after a run's last is the next run's first.
    assert_eq!(clusters[3].next_position(), clusters[4].position());
    assert_eq!(shaped.cluster(clusters[3].next_position()), clusters[4]);
    for (byte, number) in [0, 1, 2, 3, 4, 5, 5, 5, 6, 6].into_iter().enumerate() {
        let at = shaped.unhinted_position_for_testing(byte);
        assert_eq!(shaped.index_for_testing(at), number, "byte {byte}");
    }
    // A byte inside a run's last cluster is the next run's first.
    for byte in [5, 6] {
        let at = shaped.unhinted_position_for_testing(byte);
        assert_eq!(shaped.cluster(at).byte_range(), 7..8);
        let rest: Vec<_> = shaped
            .clusters(at..shaped.all_clusters().end)
            .map(|cluster| cluster.byte_range().start)
            .collect();
        assert_eq!(rest, [7]);
    }
    // From the end, and from both.
    let mut both = shaped.clusters(shaped.all_clusters());
    assert_eq!(both.next_back().unwrap().byte_range(), 7..8);
    assert_eq!(both.next().unwrap().byte_range(), 0..1);
    assert_eq!(both.next_back().unwrap().byte_range(), 4..7);
    assert_eq!(both.next_back().unwrap().byte_range(), 3..4);
    assert_eq!(both.next().unwrap().byte_range(), 1..2);
    assert_eq!(both.next_back().unwrap().byte_range(), 2..3);
    assert!(both.next().is_none() && both.next_back().is_none());
    // A range that ends inside a run, from its end.
    let part = clusters[1].position()..clusters[5].position();
    let from_the_end: Vec<_> = shaped
        .clusters(part.clone())
        .rev()
        .map(|cluster| cluster.byte_range().start)
        .collect();
    assert_eq!(from_the_end, [4, 3, 2, 1]);
    assert_eq!(shaped.cluster_count(&part), 4);
    assert_eq!(shaped.cluster_count_at_most(&part), 4);

    // An inline object is a cluster of no glyph.
    let object = &clusters[4];
    assert!(shaped.runs[1].is_inline_object && !shaped.runs[0].is_inline_object);
    assert!(object.is_inline_object() && !clusters[3].is_inline_object());
    assert_eq!(object.glyph_count(), 0);
    assert_eq!(object.glyphs().len(), 0);
    assert_eq!(object.advance(), 0.0);
    assert!(object.safe_to_break_before() && object.ends_grapheme());
    assert!(object.is_grapheme_start() && object.breaks_before());
    assert_eq!(shaped.glyphs_for_testing().len(), 5);
    // A span over it draws the glyphs on both sides, and nothing for it.
    let span = |is_rtl| GlyphSpan {
        run_index: 0,
        cluster_range: shaped.all_clusters(),
        is_rtl,
        spacing: RunSpacing::default(),
    };
    assert_eq!(span(false).glyphs(&shaped), shaped.glyphs_for_testing());
    assert_eq!(span(true).glyphs(&shaped).len(), 5);
    assert_eq!(span(false).clusters(&shaped).len(), 6);
    assert_eq!(span(false).advance(&shaped), 100.0);

    // With no font at all, a text has no run and no cluster: every
    // position is its end.
    let mut none = WordContexts::with_files(&[]);
    let family = none.family("Made");
    let style = ShapeStyle::new(&family, 20.0);
    let empty = none.shaper.shape(
        &mut none.fonts,
        &ShapeInput::single("abc", &style, AnalysisOptions::default()),
    );
    assert!(empty.runs.is_empty());
    assert_eq!(all(&empty).len(), 0);
    assert_eq!(empty.all_clusters().start, empty.all_clusters().end);
    for byte in 0..4 {
        let at = empty.unhinted_position_for_testing(byte);
        assert_eq!(empty.index_and_searched_for_testing(at), (0, Some(0)));
        assert_eq!(empty.clusters(at..at).count(), 0);
    }
    assert_eq!(
        empty.index_and_searched_for_testing(empty.all_clusters().end),
        (0, None)
    );
}

#[test]
fn a_position_of_another_shaping_is_searched_for() {
    let mark = g('\u{301}');
    let two = |of: char| Rules {
        gsub: vec![multiple(g(of), &[g(of), mark])],
        ..Default::default()
    };
    // Where one shaping has the `T`, the other has the second glyph of
    // the `T`'s own cluster: not where a cluster starts.
    let first = shaped_with(two('a'), "aTb");
    let second = shaped_with(two('T'), "aTb");
    let at = all(&first)[1].position();
    assert_eq!(first.index_and_searched_for_testing(at), (1, None));
    assert_eq!(second.index_and_searched_for_testing(at), (1, Some(4)));
    assert_eq!(second.cluster(at).byte_range(), 1..2);
    assert_eq!(second.cluster(at).glyph_count(), 2);
    // And the other way: the glyph kept there is of the cluster before.
    let at = all(&second)[1].position();
    assert_eq!(first.index_and_searched_for_testing(at), (1, Some(4)));
    assert_eq!(first.cluster(at).byte_range(), 1..2);

    // Where one shaping has a run start, the other has its second run
    // too, but after more of the first: the byte is in the first.
    let longer = shaped_with(Rules::default(), "abb\u{FFFC}");
    for (text, byte) in [("a\u{FFFC}", 1), ("ab\u{FFFC}", 2)] {
        let shorter = shaped_with(Rules::default(), text);
        let object = shorter.runs[1].clusters().start;
        assert_eq!(shorter.index_and_searched_for_testing(object), (byte, None));
        assert_eq!(
            longer.index_and_searched_for_testing(object),
            (byte, Some(3)),
            "{text:?}"
        );
        assert_eq!(longer.cluster(object).byte_range(), byte..byte + 1);
        // Its end is inside the other's last cluster: nothing is at it
        // or after.
        let end = shorter.all_clusters().end;
        assert_eq!(
            longer.index_and_searched_for_testing(end),
            (4, Some(1)),
            "{text:?}"
        );
    }
}

#[test]
fn plain_clusters_are_given_where_they_are_kept() {
    // A `T` is a cluster of two glyphs: a cluster isn't the glyph of its
    // number.
    let mark = g('\u{301}');
    let rules = Rules {
        gsub: vec![multiple(g('T'), &[g('T'), mark])],
        ..Default::default()
    };
    let text = "TaT\u{FFFC}Ta";
    let shaped = shaped_with(rules, text);
    assert_eq!(run_bytes(&shaped), [0..3, 3..6, 6..8]);
    let every = shaped.all_clusters();

    let mut visited = Vec::new();
    let (stop, why) = plain_from(&shaped, text, every.clone(), text.len(), |cluster| {
        visited.push(cluster);
        true
    });
    // To the inline object, which isn't one.
    assert_eq!(why, PlainEnd::NotPlain);
    assert_eq!(shaped.index_and_searched_for_testing(stop), (3, None));
    let advances: Vec<f32> = visited.iter().map(|cluster| cluster.advance).collect();
    assert_eq!(advances, [40.0, 20.0, 40.0]);
    for (index, cluster) in visited.iter().enumerate() {
        assert_eq!(
            shaped.index_and_searched_for_testing(cluster.position()),
            (index, None)
        );
    }

    // From after it, to the end.
    let after = shaped.cluster(stop).next_position();
    let mut visited = Vec::new();
    let (stop, why) = plain_from(&shaped, text, after..every.end, text.len(), |cluster| {
        visited.push(cluster);
        true
    });
    assert_eq!(why, PlainEnd::End);
    assert_eq!(stop, every.end);
    for (index, cluster) in visited.iter().enumerate() {
        assert_eq!(
            shaped.index_and_searched_for_testing(cluster.position()),
            (4 + index, None)
        );
    }
    assert_eq!(visited.len(), 2);

    // Refused, and out of bytes: the cluster not gone past, where it is.
    let (stop, why) = plain_from(&shaped, text, every.clone(), text.len(), |cluster| {
        cluster.advance != 20.0
    });
    assert_eq!(why, PlainEnd::Stopped);
    assert_eq!(shaped.index_and_searched_for_testing(stop), (1, None));
    let (stop, why) = plain_from(&shaped, text, every, 2, |_| true);
    assert_eq!(why, PlainEnd::End);
    assert_eq!(shaped.index_and_searched_for_testing(stop), (2, None));
}

#[test]
fn a_tab_made_one_glyph_with_more_is_no_tab() {
    // A tab is shaped as a space, which this font makes one glyph with
    // the mark after it.
    let rules = Rules {
        gsub: vec![ligature(
            &[g(' '), g('\u{301}')],
            extra(0),
            LookupFlag::empty(),
        )],
        ..Default::default()
    };
    let shaped = shaped_with(rules, "a\t\u{301}\tb");
    let clusters = all(&shaped);
    let bytes: Vec<_> = clusters.iter().map(Cluster::byte_range).collect();
    assert_eq!(bytes, [0..1, 1..4, 4..5, 5..6]);
    assert!(!clusters[1].is_tab() && clusters[2].is_tab());
    assert!(!clusters[0].is_tab() && !clusters[3].is_tab());
}

#[test]
fn a_word_in_two_fonts_keeps_what_each_font_made_of_it() {
    // `\u{E9}` is in the second font only; the first puts a mark on the
    // letter before it.
    let files = || {
        [
            font(Rules {
                marks: true,
                ..Default::default()
            }),
            font_named(
                "Other",
                Rules {
                    also: Some('\u{E9}'),
                    ..Default::default()
                },
            ),
        ]
    };
    let mut cx = WordContexts::with_files(&files());
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Other")]);
    let style = ShapeStyle::new(&families, 20.0);

    // The mark is the second glyph of its font's part of the word, the
    // third of the word: kept, and met again.
    let text = "\u{E9}a\u{301} ab \u{E9}a\u{301}";
    let (shaped, counts) = shaped_as_whole(&mut cx, text, &[style], &[]);
    assert_eq!(counts, (2, 3));
    assert_eq!(run_bytes(&shaped), [0..2, 2..9, 9..11, 11..14]);
    let glyphs = shaped.glyphs_for_testing();
    let moved: Vec<usize> = (0..glyphs.len())
        .filter(|&index| glyphs[index].x_offset != 0.0 || glyphs[index].y_offset != 0.0)
        .collect();
    assert_eq!(moved, [2, 9]);
    assert_eq!(shaped.glyph_offsets_for_testing(), 2);
    assert_positions_are_kept(&shaped);

    // A word too long for a run, after another word and after the part
    // of it in the other font: cut where the text shaped whole is.
    let mut cx = WordContexts::with_files(&files());
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Other")]);
    let style = ShapeStyle::new(&families, 20.0);
    let text = format!("ab {}{}", '\u{E9}', "a".repeat(20_000));
    let (shaped, _) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    assert_eq!(
        run_bytes(&shaped),
        [0..3, 3..5, 5..5 + RUN_BYTES, 5 + RUN_BYTES..20_005]
    );
    assert_eq!(all(&shaped).len(), 20_004);
    assert_positions_are_kept(&shaped);
}

#[test]
fn words_given_up_on_leave_nothing_of_their_glyphs() {
    // The second font has a rule that reaches across spaces: a text that
    // comes to need it is shaped whole, after its first words were put in
    // a word at a time, one with a mark moved onto its letter.
    let reaching = Rules {
        gsub: vec![ligature(
            &[g('a'), g('b')],
            extra(0),
            LookupFlag::IGNORE_BASE_GLYPHS,
        )],
        also: Some('\u{E9}'),
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[
        font(Rules {
            marks: true,
            ..Default::default()
        }),
        font_named("Reaching", reaching),
    ]);
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Reaching")]);
    let style = ShapeStyle::new(&families, 20.0);
    let (shaped, _) = shaped_as_whole(&mut cx, "a\u{301}b \u{E9}", &[style], &[]);
    assert_eq!(run_bytes(&shaped), [0..5, 5..7]);
    assert_eq!(shaped.glyph_offsets_for_testing(), 1);
    let glyphs = shaped.glyphs_for_testing();
    assert_eq!(glyphs.len(), 5);
    assert!(glyphs[1].x_offset != 0.0 || glyphs[1].y_offset != 0.0);
}

/// A line under a text is whole, or not, at all of a cluster's glyphs, as
/// its first character says: one made into two, and two into one.
#[test]
fn a_cluster_keeps_a_line_whole_by_its_first_character() {
    let keeping = |lookup, text: &str| {
        let shaped = shaped_with(
            Rules {
                gsub: vec![lookup],
                also: Some('_'),
                ..Default::default()
            },
            text,
        );
        GlyphSpan {
            run_index: 0,
            cluster_range: shaped.all_clusters(),
            is_rtl: false,
            spacing: RunSpacing::default(),
        }
        .glyphs_keeping_line(&shaped)
    };
    let two = || multiple(also(), &[extra(0), extra(1)]);
    let one = |of: [_; 2]| ligature(&of, extra(0), LookupFlag::empty());
    assert_eq!(
        keeping(two(), "a_b"),
        GlyphsKeepingLine::Each(vec![false, true, true, false])
    );
    assert_eq!(
        keeping(one([g('a'), also()]), "a_b_"),
        GlyphsKeepingLine::Each(vec![false, false, true])
    );
    assert_eq!(
        keeping(one([also(), g('a')]), "b_a"),
        GlyphsKeepingLine::Each(vec![false, true])
    );
}
