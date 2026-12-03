use text::{
    BaseDirection, FontContext, FontFamily, FontWeight, ShapeContext, ShapeStyle, shape_line,
};

#[test]
fn empty_line_has_zero_geometry() {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let style = ShapeStyle::new(&ahem, 20.0);

    let line = shape_line(&mut fonts, &mut shaper, "", BaseDirection::Ltr, &style, 1.0);
    assert!(line.runs.is_empty());
    assert_eq!(line.width, 0.0);
    assert_eq!(line.x_for_byte(0), 0.0);
    assert_eq!(line.byte_for_x(10.0), 0);
    assert!(line.selection_rects(0..0).is_empty());
    assert!(line.to_gfx_runs(0.0, true, true).is_empty());
}

#[test]
fn ltr_caret_hit_test_and_selection_on_ahem() {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let style = ShapeStyle::new(&ahem, 10.0);

    // Ahem gives every ASCII character an exact 1em = 10px advance.
    let line = shape_line(
        &mut fonts,
        &mut shaper,
        "ABCD",
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    assert!((line.width - 40.0).abs() < 1e-3);
    assert!((line.ascent - 8.0).abs() < 1e-3);
    assert!((line.descent - 2.0).abs() < 1e-3);

    for i in 0..=4 {
        assert!((line.x_for_byte(i) - (i as f32) * 10.0).abs() < 1e-3);
    }
    assert_eq!(line.byte_for_x(-5.0), 0);
    assert_eq!(line.byte_for_x(4.9), 0);
    assert_eq!(line.byte_for_x(5.1), 1);
    assert_eq!(line.byte_for_x(14.0), 1);
    assert_eq!(line.byte_for_x(16.0), 2);
    assert_eq!(line.byte_for_x(100.0), 4);

    let sel = line.selection_rects(1..3);
    assert_eq!(sel.len(), 1);
    assert!((sel[0].0 - 10.0).abs() < 1e-3);
    assert!((sel[0].1 - 30.0).abs() < 1e-3);
}

#[test]
fn mixed_bidi_reorders_runs_and_splits_selection() {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let style = ShapeStyle::new(&ahem, 10.0);

    // "XY" (LTR, 2 chars = 20px) + Hebrew alef U+05D0 (RTL, 1 char = 10px).
    // In RTL base direction, visual order is [alef (0..10), X (10..20), Y (20..30)].
    let text = "XY\u{05D0}";
    let rtl_line = shape_line(
        &mut fonts,
        &mut shaper,
        text,
        BaseDirection::Rtl,
        &style,
        1.0,
    );
    assert_eq!(rtl_line.runs.len(), 2);
    assert!(rtl_line.runs[0].span.is_rtl);
    assert!(!rtl_line.runs[1].span.is_rtl);
    assert!((rtl_line.width - 30.0).abs() < 1e-3);

    // Clicking at x = 2 hits inside alef's left half -> logical end of alef (byte 4).
    assert_eq!(rtl_line.byte_for_x(2.0), 4);
    // Clicking at x = 8 hits inside alef's right half -> logical start of alef (byte 2).
    assert_eq!(rtl_line.byte_for_x(8.0), 2);
    // Clicking at x = 12 hits X's left half -> byte 0.
    assert_eq!(rtl_line.byte_for_x(12.0), 0);

    // Mixed LTR paragraph: "ab \u{05D0}\u{05D1} cd"
    // Visual order: "ab " (0..30), "\u{05D1}" (30..40), "\u{05D0}" (40..50), " cd" (50..80).
    // Selecting bytes 1..5 ("b \u{05D0}") spans "b " (10..30) AND "\u{05D0}" (40..50)
    // skipping "\u{05D1}" (30..40) -> two separate visual highlight rects!
    let mixed = "ab \u{05D0}\u{05D1} cd";
    let mixed_line = shape_line(
        &mut fonts,
        &mut shaper,
        mixed,
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    let rects = mixed_line.selection_rects(1..5);
    assert_eq!(rects.len(), 2, "expected split bidi selection: {rects:?}");
    assert!((rects[0].0 - 10.0).abs() < 1e-3 && (rects[0].1 - 30.0).abs() < 1e-3);
    assert!((rects[1].0 - 40.0).abs() < 1e-3 && (rects[1].1 - 50.0).abs() < 1e-3);
}

#[test]
fn to_gfx_runs_carries_synthetic_bold_and_spacing() {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let style = ShapeStyle {
        font_weight: FontWeight::BOLD,
        letter_spacing: 5.0,
        word_spacing: 7.0,
        ..ShapeStyle::new(&ahem, 20.0)
    };

    let line = shape_line(
        &mut fonts,
        &mut shaper,
        "X X",
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    // X: 20+5=25, ' ': 20+5+7=32, X: 20+5=25 -> total 82.0.
    assert!((line.width - 82.0).abs() < 1e-3, "width={}", line.width);

    let gfx_runs = line.to_gfx_runs(0.0, true, true);
    assert_eq!(gfx_runs.len(), 1);
    assert!(gfx_runs[0].embolden);
    let xs: Vec<f32> = gfx_runs[0].positions.iter().map(|p| p.x).collect();
    assert!((xs[0] - 0.0).abs() < 1e-3);
    assert!((xs[1] - 25.0).abs() < 1e-3);
    assert!((xs[2] - 57.0).abs() < 1e-3);

    // Synthesis disabled suppresses embolden.
    let no_synth = line.to_gfx_runs(0.0, false, false);
    assert!(!no_synth[0].embolden);
}

#[test]
fn ligature_cluster_supports_partial_caret_and_selection() {
    let mut fonts = FontContext::new_test_fonts();
    let lato = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    let mut shaper = ShapeContext::new();
    let style = ShapeStyle::new(&lato, 40.0);

    let line = shape_line(
        &mut fonts,
        &mut shaper,
        "fi",
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    // If Lato forms a single ligature cluster for "fi", midpoint maps to byte 1.
    assert!((line.x_for_byte(0) - 0.0).abs() < 1e-3);
    let mid = line.x_for_byte(1);
    assert!(
        mid > 0.0 && mid < line.width,
        "mid={mid}, width={}",
        line.width
    );
    assert!((line.x_for_byte(2) - line.width).abs() < 1e-3);

    let half = line.selection_rects(0..1);
    assert_eq!(half.len(), 1);
    assert!((half[0].0 - 0.0).abs() < 1e-3);
    assert!((half[0].1 - mid).abs() < 1e-3);
}

#[test]
fn letter_spacing_respects_grapheme_clusters_and_default_ignorables() {
    let mut fonts = FontContext::new_test_fonts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let mut shaper = ShapeContext::new();
    let style = ShapeStyle {
        letter_spacing: 5.0,
        ..ShapeStyle::new(&ahem, 10.0)
    };

    // Ahem lacks Khmer glyphs, so a Khmer grapheme (consonant + dependent vowel)
    // splits into two `.notdef` shaped clusters belonging to one grapheme: only
    // the cluster ending the grapheme receives letter-spacing (1x 5px, not 2x).
    let khmer = shape_line(
        &mut fonts,
        &mut shaper,
        "\u{1780}\u{17BE}",
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    assert!((khmer.width - 25.0).abs() < 1e-3, "width={}", khmer.width);

    // A trailing ZWNJ (default ignorable) extends the grapheme without taking
    // letter-spacing itself; the preceding visible letter still receives
    // letter-spacing so "A\u{200C}B" has the same spacing as "AB" (2 * 15 = 30).
    let zwnj = shape_line(
        &mut fonts,
        &mut shaper,
        "A\u{200C}B",
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    assert!((zwnj.width - 30.0).abs() < 1e-3, "width={}", zwnj.width);

    // An emoji character without a registered emoji font stays in the same font
    // run rather than splitting the text into extra runs.
    let plain = ShapeStyle::new(&ahem, 10.0);
    let emoji = shape_line(
        &mut fonts,
        &mut shaper,
        "X\u{1F600}X",
        BaseDirection::Ltr,
        &plain,
        1.0,
    );
    assert_eq!(emoji.runs.len(), 1);
}
