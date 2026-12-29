//! How a shaped text is read: a cluster at a position, the clusters of a
//! range, and what the text says of a run's start and a byte's direction.

use std::ops::Range;
use std::sync::Arc;

use text::{
    AnalysisOptions, BaseDirection, Cluster, ClusterPosition, FontContext, FontFamily, GlyphSpan,
    GlyphsKeepingLine, PlainCluster, PlainEnd, RunSpacing, RunStart, ShapeContext, ShapeInput,
    ShapeStyle, ShapedText,
};

fn shape(family: &str, text: &str, options: AnalysisOptions) -> Arc<ShapedText> {
    let mut fonts = FontContext::new_test_fonts();
    let families = fonts.resolve_families_direct(&[FontFamily::named(family)]);
    let style = ShapeStyle::new(&families, 10.0);
    ShapeContext::new().shape(&mut fonts, &ShapeInput::single(text, &style, options))
}

/// The number of the cluster at `byte` of `shaped`'s text, asked by a
/// position that doesn't say where it is kept, and how many glyphs it was
/// searched for among.
fn searched(shaped: &ShapedText, byte: usize) -> (usize, usize) {
    let (index, searched) =
        shaped.index_and_searched_for_testing(shaped.unhinted_position_for_testing(byte));
    (index, searched.expect("searched for"))
}

fn all(shaped: &ShapedText) -> Vec<Cluster<'_>> {
    shaped.clusters(shaped.all_clusters()).collect()
}

#[test]
fn clusters_are_read_in_order_one_or_a_range_at_a_time() {
    // Ahem has a glyph of one em for each character, and no ligatures: a
    // cluster a byte.
    let shaped = shape("Ahem", "ab c\td\ne", AnalysisOptions::default());
    let at = |index| shaped.position_for_testing(index);
    let clusters = all(&shaped);
    assert_eq!(clusters.len(), 8);
    assert_eq!(shaped.cluster_count(&shaped.all_clusters()), 8);
    assert_eq!(shaped.clusters(shaped.all_clusters()).count(), 8);
    assert_eq!(shaped.all_clusters(), at(0)..at(8));
    for (index, cluster) in clusters.iter().enumerate() {
        assert_eq!(cluster.byte_range(), index..index + 1);
        assert_eq!(cluster.position(), at(index));
        assert_eq!(cluster.next_position(), at(index + 1));
        assert_eq!(shaped.index_for_testing(cluster.position()), index);
        // Asked for alone, it is the same cluster.
        assert_eq!(shaped.cluster(cluster.position()), *cluster);
        assert!(cluster.is_grapheme_start() && cluster.ends_grapheme());
    }
    // Positions compare in logical order.
    assert!(at(2) < at(3) && at(3).max(at(2)) == at(3));

    // A range of them, from either end, and from both.
    let bytes = |range: std::ops::Range<usize>| -> Vec<usize> {
        shaped
            .clusters(at(range.start)..at(range.end))
            .map(|c| c.byte_range().start)
            .collect()
    };
    assert_eq!(bytes(2..5), [2, 3, 4]);
    assert_eq!(bytes(7..8), [7]);
    assert_eq!(bytes(3..3), [0_usize; 0]);
    assert_eq!(shaped.cluster_count(&(at(2)..at(5))), 3);
    assert_eq!(shaped.cluster_count(&(at(3)..at(3))), 0);
    let backwards: Vec<usize> = shaped
        .clusters(at(2)..at(5))
        .rev()
        .map(|c| c.byte_range().start)
        .collect();
    assert_eq!(backwards, [4, 3, 2]);
    let places: Vec<usize> = shaped
        .clusters(at(2)..at(5))
        .rev()
        .map(|c| shaped.index_for_testing(c.position()))
        .collect();
    assert_eq!(places, [4, 3, 2]);
    let mut both = shaped.clusters(at(1)..at(5));
    assert_eq!(both.clone().count(), 4);
    assert_eq!(both.next().unwrap().byte_range().start, 1);
    assert_eq!(both.next_back().unwrap().byte_range().start, 4);
    assert_eq!(both.clone().count(), 2);
    assert_eq!(both.next_back().unwrap().position(), at(3));
    assert_eq!(both.next().unwrap().position(), at(2));
    assert!(both.next().is_none() && both.next_back().is_none());

    // What each is.
    let flags = |c: &Cluster<'_>| {
        (
            c.is_whitespace(),
            c.is_word_separator(),
            c.is_tab(),
            c.is_mandatory_break(),
        )
    };
    assert_eq!(flags(&clusters[0]), (false, false, false, false));
    assert_eq!(flags(&clusters[2]), (true, true, false, false));
    assert_eq!(flags(&clusters[4]), (true, false, true, false));
    assert_eq!(flags(&clusters[6]), (true, false, false, true));
    // A line may break after the space and the tab, not inside a word.
    assert!(clusters[3].breaks_before() && clusters[5].breaks_before());
    assert!(!clusters[1].breaks_before() && !clusters[2].breaks_before());
    for cluster in &clusters {
        assert!(!cluster.is_inline_object() && !cluster.is_soft_hyphen());
        assert!(!cluster.is_default_ignorable());
    }

    // Its glyphs: one of an em for a letter.
    assert_eq!(clusters[0].advance(), 10.0);
    assert_eq!(clusters[0].glyph_count(), 1);
    let glyphs: Vec<_> = clusters[1].glyphs().collect();
    assert_eq!(glyphs.len(), 1);
    assert_eq!(glyphs[0].advance, 10.0);
    assert_ne!(glyphs[0].id, 0);
    // A forced break has no glyph to draw.
    assert_eq!(clusters[6].glyph_count(), 0);
    assert_eq!(clusters[6].glyphs().len(), 0);
    assert_eq!(clusters.iter().map(Cluster::glyph_count).sum::<usize>(), 7);
    // A different letter is a different cluster, in the same place or not.
    assert_ne!(clusters[0], clusters[1]);
    let other = shape("Ahem", "ab c\td\nE", AnalysisOptions::default());
    assert_eq!(all(&other)[..7], clusters[..7]);
    let (e, upper) = (clusters[7], all(&other)[7]);
    assert_eq!(e.byte_range(), upper.byte_range());
    assert_eq!(
        e == upper,
        e.glyphs().next().unwrap().id == upper.glyphs().next().unwrap().id
    );
}

/// A position is a byte of the text: a cluster's is where its bytes start,
/// the one after it where they end, and a run's are its bytes. The cluster
/// at a byte is the one that starts there, or the next one for a byte
/// inside a cluster; a position the text gave is found without searching,
/// and one it didn't by searching the glyphs of one run.
#[test]
fn a_space_and_a_no_break_space_separate_words() {
    // Word spacing goes after either (CSS Text's word separators), and
    // after no other space: an ideographic one isn't one.
    let shaped = shape("Ahem", "a b\u{A0}c\u{3000}d", AnalysisOptions::default());
    let separators: Vec<bool> = all(&shaped)
        .iter()
        .map(Cluster::is_word_separator)
        .collect();
    assert_eq!(separators, [false, true, false, true, false, false, false]);
    let spacing = RunSpacing {
        letter_spacing: 0.0,
        word_spacing: 3.0,
        extra_word_spacing: 0.0,
    };
    let advances: Vec<f32> = all(&shaped)
        .iter()
        .map(|cluster| cluster.spaced_advance(spacing) - cluster.advance())
        .collect();
    assert_eq!(advances, [0.0, 3.0, 0.0, 3.0, 0.0, 0.0, 0.0]);
}

#[test]
fn a_position_is_a_byte_of_the_text() {
    // U+00E9 is two bytes, and a cluster of Ahem's as any other.
    let mut shaped = shape("Ahem", "a\u{e9} b\u{e9}", AnalysisOptions::default());
    let at = |shaped: &ShapedText, index| shaped.position_for_testing(index);
    let clusters = all(&shaped);
    assert_eq!(clusters.len(), 5);
    for (index, cluster) in clusters.iter().enumerate() {
        let bytes = cluster.byte_range();
        assert_eq!(cluster.position(), at(&shaped, index));
        assert_eq!(cluster.next_position(), at(&shaped, index + 1));
        assert_eq!(shaped.index_for_testing(cluster.position()), index);
        assert_eq!(shaped.cluster(cluster.position()), *cluster);
        // Where it starts and where it ends are both its bytes'.
        assert_eq!(searched(&shaped, bytes.start).0, index);
        assert_eq!(searched(&shaped, bytes.end).0, index + 1);
    }
    assert_eq!(
        clusters.iter().map(|c| c.byte_range()).collect::<Vec<_>>(),
        [0..1, 1..3, 3..4, 4..5, 5..7]
    );
    // The number of the cluster at each byte: inside a cluster, the one
    // after it; past the last, the count of them.
    let found: Vec<usize> = (0..9).map(|byte| searched(&shaped, byte).0).collect();
    assert_eq!(found, [0, 1, 2, 2, 3, 4, 5, 5, 5]);

    assert_eq!(shaped.all_clusters(), at(&shaped, 0)..at(&shaped, 5));
    assert_eq!(shaped.cluster_count(&shaped.all_clusters()), 5);
    assert_eq!(shaped.cluster_count(&(at(&shaped, 1)..at(&shaped, 4))), 3);
    let run = &shaped.runs[0];
    assert_eq!(run.clusters(), shaped.all_clusters());
    assert_eq!(run.text_range, 0..7);

    // Clusters of two bytes and then of one: the cluster at a byte is
    // searched for among its run's glyphs, but where the run starts and
    // past where it ends.
    let mixed = shape(
        "Ahem",
        "\u{e9}\u{e9}\u{e9}\u{e9}abcdef",
        AnalysisOptions::default(),
    );
    let found: Vec<(usize, usize)> = (0..16).map(|byte| searched(&mixed, byte)).collect();
    let numbers = [0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 6, 7, 8, 9, 10, 10];
    for (byte, (&found, number)) in found.iter().zip(numbers).enumerate() {
        let among = if (1..14).contains(&byte) { 10 } else { 0 };
        assert_eq!(found, (number, among), "byte {byte}");
    }

    let ascii = shape("Ahem", "ab c d", AnalysisOptions::default());
    for byte in 0..8 {
        assert_eq!(searched(&ascii, byte).0, byte.min(6));
    }

    // A position says where its text kept the cluster, which is checked:
    // one of another text, or of none, is the byte it is all the same.
    let other = shape("Ahem", "abcdefghijklmnop", AnalysisOptions::default());
    for byte in 0..16 {
        let expected = searched(&mixed, byte).0;
        // Of the text of a byte a cluster: the cluster numbered as the
        // byte, which this text keeps later or not at all.
        let stale = other.position_for_testing(byte);
        let (index, how) = mixed.index_and_searched_for_testing(stale);
        assert_eq!(index, expected, "byte {byte}");
        // It is searched for unless that happens to be where it is.
        assert_eq!(how.is_none(), byte == expected, "byte {byte}");
        // The same place by their bytes, wherever they are from.
        assert_eq!(stale, mixed.unhinted_position_for_testing(byte));
        if byte < 14 {
            assert_eq!(
                mixed.cluster(stale),
                mixed.cluster(mixed.position_for_testing(expected))
            );
        }
    }
    // And the other way: of the text whose clusters are longer, the hint
    // is of a cluster too early.
    for index in 0..=10 {
        let stale = mixed.position_for_testing(index);
        let byte = [0, 2, 4, 6, 8, 9, 10, 11, 12, 13, 14][index];
        let (found, how) = other.index_and_searched_for_testing(stale);
        assert_eq!(found, byte, "cluster {index}");
        assert_eq!(how.is_none(), index == byte, "cluster {index}");
    }
    // A text's own positions are where they say: its clusters', the one
    // after each, its runs' and its ends.
    for shaped in [&mixed, &other] {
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
            assert_eq!(
                shaped.index_and_searched_for_testing(shaped.position_for_testing(index)),
                (index, None)
            );
        }
        let count = clusters.len();
        for at in [
            shaped.all_clusters().end,
            shaped.runs[0].clusters().end,
            shaped.position_for_testing(count),
        ] {
            assert_eq!(shaped.index_and_searched_for_testing(at), (count, None));
        }
        for at in [shaped.all_clusters().start, shaped.runs[0].clusters().start] {
            assert_eq!(shaped.index_and_searched_for_testing(at), (0, None));
        }
    }
    assert!(other.position_for_testing(3) < mixed.unhinted_position_for_testing(4));
    assert!(other.position_for_testing(5) > mixed.unhinted_position_for_testing(4));
    let hash = |at: text::ClusterPosition| {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        BuildHasherDefault::<DefaultHasher>::default().hash_one(at)
    };
    assert_eq!(
        hash(other.position_for_testing(4)),
        hash(mixed.unhinted_position_for_testing(4))
    );

    // A cluster's advance is set by where it is.
    let space = at(&shaped, 2);
    Arc::make_mut(&mut shaped).set_cluster_advance(space, 25.0);
    let advances: Vec<f32> = all(&shaped).iter().map(Cluster::advance).collect();
    assert_eq!(advances, [10.0, 10.0, 25.0, 10.0, 10.0]);
}

/// A byte of the text is given as a position that says where the text
/// keeps its cluster, and a cluster and the clusters left say which run
/// they are in: what cuts a text where no run ends, and reads the pieces a
/// run at a time, asks these.
#[test]
fn a_byte_is_given_as_a_position_and_a_cluster_says_its_run() {
    // Latin, Hebrew, a space and Latin: four runs, the second of two-byte
    // clusters.
    let shaped = shape("Ahem", "ab \u{05D0}\u{05D1} cd", AnalysisOptions::default());
    let ranges: Vec<_> = shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect();
    assert_eq!(ranges, [0..3, 3..7, 7..8, 8..10]);
    let clusters = all(&shaped);
    let runs: Vec<usize> = clusters.iter().map(Cluster::run).collect();
    assert_eq!(runs, [0, 0, 0, 1, 1, 2, 3, 3]);

    // The first cluster that starts at the byte or after it, found where
    // the position says: at a run's first, inside a run, inside a cluster
    // and past the last.
    let numbers = [0, 1, 2, 3, 4, 4, 5, 5, 6, 7, 8, 8];
    for (byte, number) in numbers.into_iter().enumerate() {
        let at = shaped.position_at(byte);
        assert_eq!(
            shaped.index_and_searched_for_testing(at),
            (number, None),
            "byte {byte}"
        );
        // It is its cluster's own, wherever in it the byte is.
        match clusters.get(number) {
            Some(cluster) => {
                assert_eq!(at.byte(), cluster.byte_range().start, "byte {byte}");
                assert_eq!(shaped.cluster(at), *cluster, "byte {byte}");
            }
            None => assert_eq!(at, shaped.all_clusters().end, "byte {byte}"),
        }
    }

    // The clusters left say the run of the first of them, as it is passed.
    let mut rest = shaped.clusters(shaped.all_clusters());
    let mut seen = Vec::new();
    while let Some(cluster) = rest.first() {
        assert_eq!(rest.run(), Some(cluster.run()));
        seen.push(cluster.run());
        rest.pass(&cluster);
    }
    assert_eq!(seen, runs);
    assert_eq!(rest.run(), None);
    // Of a range that starts in a later run, and of an empty one.
    let from = shaped.position_at(5);
    assert_eq!(
        shaped.clusters(from..shaped.all_clusters().end).run(),
        Some(1)
    );
    assert_eq!(shaped.clusters(from..from).run(), None);
}

#[test]
fn a_cluster_s_advance_takes_the_spacing_it_is_asked_with() {
    let shaped = shape("Ahem", "a b\nc", AnalysisOptions::default());
    let clusters = all(&shaped);
    let spacing = RunSpacing {
        letter_spacing: 2.0,
        word_spacing: 3.0,
        extra_word_spacing: 0.5,
    };
    // A letter: the letter spacing.
    assert_eq!(clusters[0].spacing_delta(spacing), 2.0);
    assert_eq!(clusters[0].spaced_advance(spacing), 12.0);
    // A space between words: the word spacing too, and what justifying adds.
    assert_eq!(clusters[1].spacing_delta(spacing), 5.5);
    assert_eq!(
        clusters[1].spaced_advance(spacing),
        clusters[1].advance() + 5.5
    );
    // A forced break has none.
    assert_eq!(clusters[3].spacing_delta(spacing), 0.0);
    assert_eq!(clusters[3].spaced_advance(spacing), clusters[3].advance());
    assert_eq!(
        clusters[0].spaced_advance(RunSpacing::default()),
        clusters[0].advance()
    );
}

#[test]
fn a_cluster_inside_a_grapheme_cluster_starts_none() {
    // An `e` with a combining acute, then a letter: whether the font makes
    // one cluster of the first two or two, only bytes 0 and 3 start a
    // grapheme cluster.
    for family in ["Lato", "Ahem"] {
        let shaped = shape(family, "e\u{301}x", AnalysisOptions::default());
        let clusters = all(&shaped);
        assert!(clusters.len() >= 2, "{family}");
        for cluster in &clusters {
            let start = cluster.byte_range().start;
            assert_eq!(
                cluster.is_grapheme_start(),
                start == 0 || start == 3,
                "{family} at byte {start}"
            );
        }
        let last = clusters.last().unwrap();
        assert_eq!(last.byte_range(), 3..4, "{family}");
        assert!(last.ends_grapheme(), "{family}");
    }
}

#[test]
fn a_byte_s_direction_and_a_run_s_start_are_the_text_s_to_say() {
    // Latin, Hebrew, Latin: bytes 0-2, 3-7, 8-9.
    let text = "ab \u{5D0}\u{5D1} cd";
    let shaped = shape("Lato", text, AnalysisOptions::default());
    assert_eq!(shaped.paragraph_level(), 0);
    let levels: Vec<u8> = (0..text.len()).map(|b| shaped.bidi_level_at(b)).collect();
    // A byte inside a character is that character's.
    assert_eq!(levels, [0, 0, 0, 1, 1, 1, 1, 0, 0, 0]);
    // Past the text: the paragraph's.
    assert_eq!(shaped.bidi_level_at(text.len()), 0);
    assert_eq!(shaped.bidi_level_at(usize::MAX), 0);

    let rtl = shape(
        "Lato",
        text,
        AnalysisOptions {
            base_direction: BaseDirection::Rtl,
            ..AnalysisOptions::default()
        },
    );
    assert_eq!(rtl.paragraph_level(), 1);
    assert_eq!(rtl.bidi_level_at(0), 2);
    assert_eq!(rtl.bidi_level_at(3), 1);
    assert_eq!(rtl.bidi_level_at(text.len()), 1);

    // A run's start is its first cluster's: a line may break before the
    // Hebrew and the last word, after the spaces, and not before the text's
    // first letter by this alone.
    assert!(shaped.runs.len() >= 3);
    let mut starts = Vec::new();
    for run in &shaped.runs {
        let first = shaped.clusters(run.clusters()).next().unwrap();
        let start = shaped.run_start(run).unwrap();
        assert_eq!(
            start,
            RunStart {
                is_grapheme_start: first.is_grapheme_start(),
                breaks_before: first.breaks_before(),
            }
        );
        assert!(start.is_grapheme_start);
        starts.push((run.text_range.start, start.breaks_before));
        // Its clusters are its own bytes, in order.
        let bytes: Vec<_> = shaped
            .clusters(run.clusters())
            .map(|c| c.byte_range())
            .collect();
        assert_eq!(bytes.first().unwrap().start, run.text_range.start);
        assert_eq!(bytes.last().unwrap().end, run.text_range.end);
        assert!(bytes.windows(2).all(|pair| pair[0].end == pair[1].start));
    }
    assert!(starts.contains(&(3, true)), "{starts:?}");
    assert!(starts.iter().any(|&(byte, breaks)| byte > 3 && !breaks) || starts.len() == 3);
    assert_eq!(starts[0], (0, false));

    // A text of nothing has no clusters, and the paragraph's direction.
    let empty = shape("Lato", "", AnalysisOptions::default());
    assert!(empty.all_clusters().is_empty());
    assert_eq!(all(&empty).len(), 0);
    assert_eq!(empty.bidi_level_at(0), 0);
}

/// The plain clusters of `range` that start before `byte_end` of `text`,
/// each given to `visit`: where the walk went no further (the cluster not
/// visited, or refused; the range's end past its last), and why.
pub(crate) fn plain_from(
    shaped: &ShapedText,
    text: &str,
    range: std::ops::Range<ClusterPosition>,
    byte_end: usize,
    visit: impl FnMut(PlainCluster) -> bool,
) -> (ClusterPosition, PlainEnd) {
    let mut clusters = shaped.clusters(range.clone());
    let end = clusters.plain(text, byte_end, visit);
    (clusters.position().unwrap_or(range.end), end)
}

/// The plain clusters of `range` before `byte_end`, the first `limit` of
/// them, and where and why the walk went no further.
fn plain(
    shaped: &ShapedText,
    text: &str,
    range: std::ops::Range<usize>,
    byte_end: usize,
    limit: usize,
) -> (Vec<PlainCluster>, usize, PlainEnd) {
    let mut seen = Vec::new();
    let range = shaped.position_for_testing(range.start)..shaped.position_for_testing(range.end);
    let (stop, end) = plain_from(shaped, text, range, byte_end, |cluster| {
        if seen.len() == limit {
            return false;
        }
        seen.push(cluster);
        true
    });
    (seen, shaped.index_for_testing(stop), end)
}

#[test]
fn plain_clusters_are_walked_until_one_is_not() {
    // A space, an ideographic space, a no-break space, a zero width space,
    // a tab, a soft hyphen, a forced break and an inline object among
    // letters. Ahem: a cluster a character.
    let text = "ab c\u{3000}d\u{A0}e\u{200B}f\tg\u{AD}h\ni\u{FFFC}j";
    let shaped = shape("Ahem", text, AnalysisOptions::default());
    let starts: Vec<usize> = text.char_indices().map(|(byte, _)| byte).collect();
    let count = starts.len();
    assert_eq!(all(&shaped).len(), count);
    let tab = text.find('\t').unwrap();
    let tab_at = starts.iter().position(|&byte| byte == tab).unwrap();

    // Up to the tab: each with its position, advance and what it is.
    let (seen, stop, end) = plain(&shaped, text, 0..count, usize::MAX, usize::MAX);
    assert_eq!((stop, end), (tab_at, PlainEnd::NotPlain));
    assert_eq!(seen.len(), tab_at);
    for (index, (cluster, whole)) in seen.iter().zip(all(&shaped)).enumerate() {
        assert_eq!(cluster.position(), shaped.position_for_testing(index));
        assert_eq!(cluster.advance, whole.advance(), "cluster {index}");
        assert_eq!(cluster.is_grapheme_start, whole.is_grapheme_start());
        assert_eq!(
            cluster.breaks_before,
            whole.is_grapheme_start() && whole.breaks_before(),
            "cluster {index}"
        );
        assert_eq!(
            cluster.is_default_ignorable,
            whole.is_default_ignorable(),
            "cluster {index}"
        );
        // Only U+0020 and U+3000 are spaces that hang.
        let character = text[starts[index]..].chars().next().unwrap();
        assert_eq!(
            cluster.is_space,
            matches!(character, ' ' | '\u{3000}'),
            "{character:?}"
        );
    }
    // A line may break after the spaces, not inside a word.
    assert!(seen[3].breaks_before && seen[5].breaks_before);
    assert!(!seen[0].breaks_before && !seen[1].breaks_before && !seen[2].breaks_before);
    assert!(seen.iter().any(|c| c.is_default_ignorable));
    assert!(!seen[0].is_default_ignorable);

    // Each of the tab, the soft hyphen, the forced break and the inline
    // object stops a walk that starts at it, and the walk after it goes on
    // to the next.
    let mut from = 0;
    let mut stops = Vec::new();
    loop {
        let (seen, stop, end) = plain(&shaped, text, from..count, usize::MAX, usize::MAX);
        assert_eq!(seen.len(), stop - from);
        if end == PlainEnd::End {
            assert_eq!(stop, count);
            break;
        }
        assert_eq!(end, PlainEnd::NotPlain);
        // Asked again from there, it visits nothing.
        assert_eq!(
            plain(&shaped, text, stop..count, usize::MAX, usize::MAX),
            (vec![], stop, PlainEnd::NotPlain)
        );
        stops.push(text[starts[stop]..].chars().next().unwrap());
        from = stop + 1;
    }
    assert_eq!(stops, ['\t', '\u{AD}', '\n', '\u{FFFC}']);

    // The range's end, and the bytes': a cluster that starts at `byte_end`
    // isn't visited, one that starts before it is.
    assert_eq!(plain(&shaped, text, 1..3, usize::MAX, usize::MAX).1, 3);
    assert_eq!(
        plain(&shaped, text, 1..3, usize::MAX, usize::MAX).2,
        PlainEnd::End
    );
    assert_eq!(
        plain(&shaped, text, 1..3, usize::MAX, usize::MAX).0.len(),
        2
    );
    assert_eq!(plain(&shaped, text, 3..3, usize::MAX, usize::MAX).0, vec![]);
    let (seen, stop, end) = plain(&shaped, text, 0..count, 3, usize::MAX);
    assert_eq!((seen.len(), stop, end), (3, 3, PlainEnd::End));
    // Inside the ideographic space (bytes 4 to 7): it started before.
    let (seen, stop, end) = plain(&shaped, text, 0..count, 5, usize::MAX);
    assert_eq!((seen.len(), stop, end), (5, 5, PlainEnd::End));
    let (seen, stop, end) = plain(&shaped, text, 2..count, 2, usize::MAX);
    assert_eq!((seen.len(), stop, end), (0, 2, PlainEnd::End));
    // The bytes' end comes before what the cluster there is.
    let (_, stop, end) = plain(&shaped, text, tab_at..count, tab, usize::MAX);
    assert_eq!((stop, end), (tab_at, PlainEnd::End));

    // The visitor's: the cluster it refuses is where the walk stopped.
    let (seen, stop, end) = plain(&shaped, text, 1..count, usize::MAX, 2);
    assert_eq!((seen.len(), stop, end), (2, 3, PlainEnd::Stopped));
    assert_eq!(seen[0].position(), shaped.position_for_testing(1));
    let (seen, stop, end) = plain(&shaped, text, 1..count, usize::MAX, 0);
    assert_eq!((seen.len(), stop, end), (0, 1, PlainEnd::Stopped));
}

#[test]
fn a_plain_cluster_inside_a_grapheme_cluster_starts_none() {
    // An `e` with a combining acute, then a letter: where the font makes a
    // cluster of the accent, it starts no grapheme cluster and no line.
    for family in ["Lato", "Ahem"] {
        let text = "e\u{301}x";
        let shaped = shape(family, text, AnalysisOptions::default());
        let count = all(&shaped).len();
        let (seen, stop, end) = plain(&shaped, text, 0..count, usize::MAX, usize::MAX);
        assert_eq!((seen.len(), stop, end), (count, count, PlainEnd::End));
        for (cluster, whole) in seen.iter().zip(all(&shaped)) {
            let start = whole.byte_range().start;
            assert_eq!(
                cluster.is_grapheme_start,
                start == 0 || start == 3,
                "{family} at byte {start}"
            );
            assert!(!cluster.breaks_before, "{family} at byte {start}");
        }
    }
    // A Devanagari conjunct, which Ahem has no glyphs for: three clusters
    // of its four characters, and one grapheme cluster. No line starts
    // inside it, where `line-break: anywhere` breaks between characters too.
    let text = "\u{0928}\u{094D}\u{0926}\u{0940}";
    for line_break in [text::LineBreakRule::Normal, text::LineBreakRule::BreakAll] {
        let options = AnalysisOptions {
            line_break,
            ..AnalysisOptions::default()
        };
        let shaped = shape("Ahem", text, options);
        let (seen, stop, end) = plain(&shaped, text, 0..3, usize::MAX, usize::MAX);
        assert_eq!((seen.len(), stop, end), (3, 3, PlainEnd::End));
        let starts: Vec<bool> = seen.iter().map(|c| c.is_grapheme_start).collect();
        assert_eq!(starts, [true, false, false]);
        assert!(seen.iter().all(|c| !c.breaks_before));
    }
}

/// A range of clusters is read a run at a time: each run that has some of
/// them with those, from either end; and a span's parts, in the order they
/// are drawn, have the span's glyphs between them.
#[test]
fn a_range_is_read_a_run_at_a_time() {
    // Latin, Hebrew, a space and Latin: four runs.
    let shaped = shape("Ahem", "ab \u{05D0}\u{05D1} cd", AnalysisOptions::default());
    let parts = |range: Range<usize>| -> Vec<(usize, Range<usize>)> {
        let range = shaped.position_at(range.start)..shaped.position_at(range.end);
        let parts: Vec<_> = shaped.run_parts(&range).collect();
        // The same from the end.
        let mut back: Vec<_> = shaped.run_parts(&range).rev().collect();
        back.reverse();
        assert_eq!(parts, back);
        // Each is of its run's clusters alone, and they are the range's.
        let mut clusters = Vec::new();
        for (run, part) in &parts {
            for cluster in shaped.clusters(part.clone()) {
                assert_eq!(cluster.run(), *run);
                clusters.push(cluster.byte_range());
            }
        }
        let whole: Vec<_> = shaped
            .clusters(range)
            .map(|cluster| cluster.byte_range())
            .collect();
        assert_eq!(clusters, whole);
        parts
            .into_iter()
            .map(|(run, part)| (run, part.start.byte()..part.end.byte()))
            .collect()
    };
    assert_eq!(parts(0..10), [(0, 0..3), (1, 3..7), (2, 7..8), (3, 8..10)]);
    // From inside a run to inside another; to a run's end, and from one's
    // start; of one run, and of none.
    assert_eq!(parts(1..9), [(0, 1..3), (1, 3..7), (2, 7..8), (3, 8..9)]);
    assert_eq!(parts(2..7), [(0, 2..3), (1, 3..7)]);
    assert_eq!(parts(3..8), [(1, 3..7), (2, 7..8)]);
    assert_eq!(parts(5..7), [(1, 5..7)]);
    assert_eq!(parts(8..9), [(3, 8..9)]);
    assert_eq!(parts(3..3), []);
    assert_eq!(parts(10..10), []);

    // A span of runs in one direction: its parts in the order they are
    // drawn, the last run's first from right to left.
    for (text, rtl) in [
        ("ab\u{05D0}\u{05D1}", false),
        ("\u{05D0}\u{05D1}\u{0627}\u{0628}", true),
    ] {
        let shaped = shape("Ahem", text, AnalysisOptions::default());
        assert_eq!(shaped.runs.len(), 2, "{text}");
        let span = GlyphSpan {
            run_index: 0,
            // Not the first cluster, nor the last.
            cluster_range: shaped.position_at(1)..shaped.position_at(text.len() - 1),
            is_rtl: rtl,
            spacing: RunSpacing::default(),
        };
        let mut runs = Vec::new();
        let mut glyphs = Vec::new();
        span.for_each_part(&shaped, |part| {
            assert_eq!(part.is_rtl, rtl);
            runs.push(part.run_index);
            glyphs.extend(part.glyphs(&shaped));
        });
        assert_eq!(runs, if rtl { [1, 0] } else { [0, 1] }, "{text}");
        assert!(glyphs.len() >= 2, "{text}");
        assert_eq!(glyphs, span.glyphs(&shaped), "{text}");
    }
}

/// At which of a span's glyphs a line under it is left whole, as its
/// characters say: none, all, or each glyph's own in the order they are
/// drawn, of the span's own characters only.
#[test]
fn a_span_says_at_which_glyphs_a_line_stays_whole() {
    let keeping = |text: &str, bytes: std::ops::Range<usize>, is_rtl: bool| {
        let shaped = shape("Lato", text, AnalysisOptions::default());
        let span = GlyphSpan {
            run_index: 0,
            cluster_range: shaped.position_at(bytes.start)..shaped.position_at(bytes.end),
            is_rtl,
            spacing: RunSpacing::default(),
        };
        let keeping = span.glyphs_keeping_line(&shaped);
        if let GlyphsKeepingLine::Each(each) = &keeping {
            assert_eq!(each.len(), span.glyphs(&shaped).len(), "{text}");
        }
        keeping
    };
    let each = |keep: &[bool]| GlyphsKeepingLine::Each(keep.to_vec());
    assert_eq!(keeping("gap", 0..3, false), GlyphsKeepingLine::None);
    assert_eq!(keeping("/_\\", 0..3, false), GlyphsKeepingLine::All);
    assert_eq!(
        keeping("a_b/", 0..4, false),
        each(&[false, true, false, true])
    );
    assert_eq!(keeping("a_b/", 2..4, false), each(&[false, true]));
    assert_eq!(keeping("a_b/", 0..1, false), GlyphsKeepingLine::None);
    assert_eq!(keeping("a_b/", 1..2, false), GlyphsKeepingLine::All);
    assert_eq!(keeping("", 0..0, false), GlyphsKeepingLine::None);
    // From right to left the last is drawn first.
    assert_eq!(
        keeping("\u{5D0}\u{5D1}_\u{5D2}", 0..7, true),
        each(&[false, true, false, false])
    );
}
