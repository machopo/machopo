use text::{
    AnalysisOptions, Analyzer, BaseDirection, LineBreakRule, next_grapheme_boundary,
    next_word_boundary, prev_grapheme_boundary, prev_word_boundary,
};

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
    let breaks: Vec<usize> = normal
        .chars
        .iter()
        .filter(|c| c.is_line_break_opportunity())
        .map(|c| c.byte_offset as usize)
        .collect();
    assert_eq!(breaks, vec![6, 12]);
    // Word boundaries were disabled.
    assert!(normal.chars.iter().all(|c| !c.is_word_boundary()));

    // BreakAll allows breaking between every ASCII letter.
    let break_all = analyzer.analyze(
        "abcd",
        AnalysisOptions {
            base_direction: BaseDirection::Ltr,
            line_break: LineBreakRule::BreakAll,
            word_boundaries: true,
        },
    );
    let breaks: Vec<usize> = break_all
        .chars
        .iter()
        .filter(|c| c.is_line_break_opportunity())
        .map(|c| c.byte_offset as usize)
        .collect();
    assert_eq!(breaks, vec![1, 2, 3]);
    assert!(break_all.chars[0].is_word_boundary());

    // KeepAll suppresses breaks inside CJK runs while allowing spaces.
    let keep_all = analyzer.analyze(
        "\u{4E2D}\u{6587} \u{6E2C}\u{8A66}",
        AnalysisOptions {
            base_direction: BaseDirection::Ltr,
            line_break: LineBreakRule::KeepAll,
            word_boundaries: false,
        },
    );
    let keep_breaks: Vec<usize> = keep_all
        .chars
        .iter()
        .filter(|c| c.is_line_break_opportunity())
        .map(|c| c.byte_offset as usize)
        .collect();
    assert_eq!(keep_breaks, vec![7]);
}

#[test]
fn analyzer_flags_special_characters() {
    let mut analyzer = Analyzer::new();
    let text = "a\u{00AD}\u{FFFC}\n ";
    let result = analyzer.analyze(text, AnalysisOptions::default());
    assert_eq!(result.chars.len(), 5);
    assert!(result.chars[1].is_soft_hyphen());
    assert!(result.chars[1].is_default_ignorable());
    assert!(result.chars[2].is_inline_object());
    assert!(result.chars[2].is_grapheme_start());
    assert!(result.chars[2].is_line_break_opportunity());
    assert!(result.chars[3].is_mandatory_break());
    // Mandatory break after U+FFFC does not get turned into a soft break.
    assert!(!result.chars[3].is_line_break_opportunity());
    assert!(result.chars[4].is_whitespace());

    // Inline object provides soft breaks both before and after it even next to
    // opening/closing punctuation where UAX #14 LB13/LB14 would suppress them.
    let obj = analyzer.analyze("(\u{FFFC})", AnalysisOptions::default());
    assert!(obj.chars[1].is_inline_object());
    assert!(obj.chars[1].is_line_break_opportunity());
    assert!(obj.chars[2].is_grapheme_start());
    assert!(obj.chars[2].is_line_break_opportunity());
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
    let breaks: Vec<usize> = analysis
        .chars
        .iter()
        .filter(|c| c.is_line_break_opportunity())
        .map(|c| c.byte_offset as usize)
        .collect();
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
