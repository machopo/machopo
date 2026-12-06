use text::{
    AnalysisOptions, AnalysisRun, Analyzer, BaseDirection, LineBreakRule, TextAnalysis,
    next_grapheme_boundary, next_word_boundary, prev_grapheme_boundary, prev_word_boundary,
};

/// The bytes of the text a line may break before.
fn breaks_of(analysis: &TextAnalysis) -> Vec<usize> {
    (0..analysis.len())
        .filter(|&at| analysis.flags(at).is_line_break_opportunity())
        .collect()
}

#[test]
fn analyzer_tracks_line_break_table_lookups_and_rules() {
    let mut analyzer = Analyzer::new();

    // Normal rule uses the fast pair table for Latin ASCII.
    let normal = analyzer.analyze(
        "hello world foo",
        AnalysisOptions {
            base_direction: BaseDirection::Ltr,
            line_break: LineBreakRule::Normal,
            word_boundaries: false,
        },
    );
    let (looked_up, given) = analyzer.line_breaks_looked_up();
    // 100% handled by the fast pair table; 0 spans handed off to ICU4X.
    assert!(looked_up > 0 && given == 0, "({looked_up}, {given})");

    // Break opportunities after the two spaces.
    let breaks = breaks_of(&normal);
    assert_eq!(breaks, vec![6, 12]);
    // Word boundaries were disabled.
    assert!((0..normal.len()).all(|at| !normal.is_word_boundary(at)));

    // BreakAll allows breaking between every ASCII letter.
    let break_all = analyzer.analyze(
        "abcd",
        AnalysisOptions {
            base_direction: BaseDirection::Ltr,
            line_break: LineBreakRule::BreakAll,
            word_boundaries: true,
        },
    );
    let breaks = breaks_of(&break_all);
    assert_eq!(breaks, vec![1, 2, 3]);
    assert!(break_all.is_word_boundary(0) && !break_all.is_word_boundary(1));

    // KeepAll suppresses breaks inside CJK runs while allowing spaces.
    let keep_all = analyzer.analyze(
        "\u{4E2D}\u{6587} \u{6E2C}\u{8A66}",
        AnalysisOptions {
            base_direction: BaseDirection::Ltr,
            line_break: LineBreakRule::KeepAll,
            word_boundaries: false,
        },
    );
    let keep_breaks = breaks_of(&keep_all);
    assert_eq!(keep_breaks, vec![7]);
}

#[test]
fn analyzer_flags_special_characters() {
    let mut analyzer = Analyzer::new();
    let text = "a\u{00AD}\u{FFFC}\n ";
    let result = analyzer.analyze(text, AnalysisOptions::default());
    // The characters are at bytes 0, 1, 3, 6 and 7.
    assert_eq!(result.len(), 8);
    assert!(result.flags(1).is_soft_hyphen());
    assert!(result.flags(1).is_default_ignorable());
    assert!(result.flags(3).is_inline_object());
    assert!(result.flags(3).is_grapheme_start());
    assert!(result.flags(3).is_line_break_opportunity());
    assert!(result.flags(6).is_mandatory_break());
    // Mandatory break after U+FFFC does not get turned into a soft break.
    assert!(!result.flags(6).is_line_break_opportunity());
    assert!(result.flags(7).is_whitespace());

    // What follows an object starts a grapheme cluster, a mark too, with a
    // break before it; and an object after a character of two bytes has one.
    let after = analyzer.analyze("\u{E9}\u{FFFC}\u{301}", AnalysisOptions::default());
    assert!(after.flags(2).is_inline_object() && after.flags(2).is_grapheme_start());
    assert!(after.flags(2).is_line_break_opportunity());
    assert!(after.flags(5).is_grapheme_start() && after.flags(5).is_line_break_opportunity());
    assert!(!after.flags(1).is_grapheme_start() && !after.flags(3).is_line_break_opportunity());
    // An object is a grapheme cluster of its own after a character that
    // takes what follows into its own (a prepended mark).
    let prepended = analyzer.analyze("\u{600}\u{FFFC}", AnalysisOptions::default());
    assert!(prepended.flags(2).is_grapheme_start());
    assert!(
        !analyzer
            .analyze("\u{600}a", AnalysisOptions::default())
            .flags(2)
            .is_grapheme_start()
    );
    // A text that starts with one has no break before it.
    let first = analyzer.analyze("\u{FFFC}a", AnalysisOptions::default());
    assert!(!first.flags(0).is_line_break_opportunity());
    assert!(first.flags(3).is_line_break_opportunity());

    // Inline object provides soft breaks both before and after it even next to
    // opening/closing punctuation where UAX #14 LB13/LB14 would suppress them.
    let obj = analyzer.analyze("(\u{FFFC})", AnalysisOptions::default());
    assert!(obj.flags(1).is_inline_object());
    assert!(obj.flags(1).is_line_break_opportunity());
    assert!(obj.flags(4).is_grapheme_start());
    assert!(obj.flags(4).is_line_break_opportunity());
}

#[test]
fn analyze_with_char_rules_mixes_word_break_per_character() {
    let mut analyzer = Analyzer::new();
    let text = "abcd efgh";
    // First word BreakAll, second word Normal.
    let rules = vec![
        LineBreakRule::BreakAll,
        LineBreakRule::BreakAll,
        LineBreakRule::BreakAll,
        LineBreakRule::BreakAll,
        LineBreakRule::Normal,
        LineBreakRule::Normal,
        LineBreakRule::Normal,
        LineBreakRule::Normal,
        LineBreakRule::Normal,
    ];
    let analysis = analyzer.analyze_with_char_rules(text, AnalysisOptions::default(), &rules);
    let breaks = breaks_of(&analysis);
    // Breaks inside "abcd" (1, 2, 3) and after the space (5), none inside "efgh".
    assert_eq!(breaks, vec![1, 2, 3, 5]);
}

#[test]
fn grapheme_and_word_boundary_helpers_navigate_correctly() {
    // Combining mark stays inside one grapheme cluster.
    let s = "ae\u{0301}b";
    assert_eq!(next_grapheme_boundary(s, 0), 1);
    assert_eq!(next_grapheme_boundary(s, 1), 4);
    assert_eq!(next_grapheme_boundary(s, 4), 5);
    assert_eq!(prev_grapheme_boundary(s, 5), 4);
    assert_eq!(prev_grapheme_boundary(s, 4), 1);
    assert_eq!(prev_grapheme_boundary(s, 1), 0);

    // Word navigation skips intervening spaces.
    let words = "hello   world!";
    assert_eq!(next_word_boundary(words, 0), 5);
    assert_eq!(next_word_boundary(words, 5), 13);
    assert_eq!(next_word_boundary(words, 13), 14);
    assert_eq!(prev_word_boundary(words, 14), 13);
    assert_eq!(prev_word_boundary(words, 13), 8);
    assert_eq!(prev_word_boundary(words, 8), 0);
}

#[test]
fn scripts_and_levels_are_the_stretches_they_hold_over() {
    let mut analyzer = Analyzer::new();
    // Latin, Hebrew (two bytes a letter, right to left; the space after it
    // is of its script and the paragraph's level), Latin again, Han.
    let text = "ab \u{5D0}\u{5D1} cd\u{4E2D}";
    let analysis = analyzer.analyze(text, AnalysisOptions::default());
    let runs: Vec<(u32, [u8; 4], u8)> = analysis
        .runs()
        .iter()
        .map(|run| (run.end, run.script.to_bytes(), run.bidi_level))
        .collect();
    assert_eq!(
        runs,
        [
            (3, *b"Latn", 0),
            (7, *b"Hebr", 1),
            (8, *b"Hebr", 0),
            (10, *b"Latn", 0),
            (13, *b"Hani", 0),
        ]
    );
    // A byte is in the stretch that ends after it: the first of the next
    // one at an end, and none at the text's.
    let at = |byte: usize| analysis.run_at(byte).map(|run: &AnalysisRun| run.end);
    assert_eq!(
        [at(0), at(2), at(3), at(6), at(7), at(8), at(12), at(13)],
        [
            Some(3),
            Some(3),
            Some(7),
            Some(7),
            Some(8),
            Some(10),
            Some(13),
            None
        ]
    );
    assert!(!analysis.is_pure_ltr);

    // A script alone changes one too.
    let text = "a\u{4E2D}";
    let analysis = analyzer.analyze(text, AnalysisOptions::default());
    let ends: Vec<(u32, u8)> = analysis
        .runs()
        .iter()
        .map(|run| (run.end, run.bidi_level))
        .collect();
    assert_eq!(ends, [(1, 0), (4, 0)]);

    // An emoji presentation sequence is found in the bytes it is in.
    let text = "ab\u{1F600}cd";
    let analysis = analyzer.analyze(text, AnalysisOptions::default());
    assert!(analysis.flags(2).is_emoji() && !analysis.flags(0).is_emoji());
    assert!(analysis.has_emoji(0..text.len()) && analysis.has_emoji(2..3));
    assert!(!analysis.has_emoji(0..2) && !analysis.has_emoji(6..text.len()));
    assert!(!analysis.has_emoji(0..text.len() + 1));
}
