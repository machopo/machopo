//! How a shaped text is read: a cluster at a position, the clusters of a
//! range, and what the text says of a run's start and a byte's direction.

use std::sync::Arc;

use text::{
    AnalysisOptions, BaseDirection, Cluster, FontContext, FontFamily, PlainCluster, PlainEnd,
    RunSpacing, RunStart, ShapeContext, ShapeInput, ShapeStyle, ShapedText,
};

fn shape(family: &str, text: &str, options: AnalysisOptions) -> Arc<ShapedText> {
    let mut fonts = FontContext::new_test_fonts();
    let families = fonts.resolve_families_direct(&[FontFamily::named(family)]);
    let style = ShapeStyle::new(&families, 10.0);
    ShapeContext::new().shape(&mut fonts, &ShapeInput::single(text, &style, options))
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
    assert_eq!(shaped.clusters(shaped.all_clusters()).len(), 8);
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
    assert_eq!(both.len(), 4);
    assert_eq!(both.next().unwrap().byte_range().start, 1);
    assert_eq!(both.next_back().unwrap().byte_range().start, 4);
    assert_eq!(both.len(), 2);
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
    // A byte inside a character is the next character's: the second
    // letter's inside the first, the space's inside the second.
    assert_eq!(levels, [0, 0, 0, 1, 1, 1, 0, 0, 0, 0]);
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
    let (stop, end) = shaped.plain_clusters(text, range, byte_end, |cluster| {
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
        assert_eq!(cluster.position, shaped.position_for_testing(index));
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
    assert_eq!(seen[0].position, shaped.position_for_testing(1));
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
