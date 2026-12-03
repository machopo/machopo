//! Self-contained golden shaping regression tests on the built-in `Ahem` and
//! `Lato` test fonts across ASCII, kerning on/off, ligatures, letter/word
//! spacing, 2x scaling, combining marks, LTR/RTL/mixed bidi reordering, tabs,
//! and font fallback.

use text::{
    BaseDirection, FontContext, FontFamily, FontFeature, ShapeContext, ShapeStyle, ShapedLine,
    shape_line,
};

struct GoldenContexts {
    fonts: FontContext,
    shaper: ShapeContext,
}

impl GoldenContexts {
    fn new() -> Self {
        Self {
            fonts: FontContext::new_test_fonts(),
            shaper: ShapeContext::new(),
        }
    }

    #[expect(clippy::too_many_arguments, reason = "golden shaping helper")]
    fn shape(
        &mut self,
        text: &str,
        families: &[&str],
        font_size: f32,
        scale: f32,
        base_dir: BaseDirection,
        letter_spacing: f32,
        word_spacing: f32,
        features: &[FontFeature],
    ) -> (ShapedLine, Vec<(u16, f32, f32)>) {
        let fams: Vec<FontFamily> = families.iter().map(|&n| FontFamily::named(n)).collect();
        let fam_ids = self.fonts.resolve_families_direct(&fams);
        let style = ShapeStyle {
            letter_spacing,
            word_spacing,
            features,
            ..ShapeStyle::new(&fam_ids, font_size)
        };
        let line = shape_line(
            &mut self.fonts,
            &mut self.shaper,
            text,
            base_dir,
            &style,
            scale,
        );
        let glyphs = line
            .to_gfx_runs(0.0, true, true)
            .into_iter()
            .flat_map(|r| {
                r.glyphs
                    .into_iter()
                    .zip(r.positions)
                    .map(|(id, p)| (id, p.x, p.y))
            })
            .collect();
        (line, glyphs)
    }
}

#[test]
fn golden_shaping_across_latin_kerning_ligatures_spacing_and_bidi() {
    let mut cx = GoldenContexts::new();

    // 1. ASCII pangram in Lato 20px: 44 glyphs with strictly increasing X.
    let (ascii, ascii_glyphs) = cx.shape(
        "The quick brown fox jumps over the lazy dog.",
        &["Lato"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    assert_eq!(ascii.runs.len(), 1);
    assert_eq!(ascii_glyphs.len(), 44);
    assert!(
        ascii.width > 350.0 && ascii.width < 450.0,
        "w={}",
        ascii.width
    );
    for pair in ascii_glyphs.windows(2) {
        assert!(pair[1].1 > pair[0].1, "non-monotonic X: {pair:?}");
        assert_eq!(pair[0].2, 0.0);
    }

    // 2 & 3. Kerning on vs off ("AV To Wa Yo" in Lato 40px).
    let (kern_on, kern_on_g) = cx.shape(
        "AV To Wa Yo",
        &["Lato"],
        40.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    let (kern_off, kern_off_g) = cx.shape(
        "AV To Wa Yo",
        &["Lato"],
        40.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[FontFeature::new(*b"kern", 0)],
    );
    assert_eq!(kern_on_g.len(), 11);
    assert_eq!(kern_off_g.len(), 11);
    assert!(
        kern_on.width + 4.0 < kern_off.width,
        "expected kerning to tighten pairs: on={} off={}",
        kern_on.width,
        kern_off.width
    );
    // Identical glyph IDs; 'V' shifts closer to 'A' when kerning is on.
    assert_eq!(kern_on_g[1].0, kern_off_g[1].0);
    assert!(kern_on_g[1].1 < kern_off_g[1].1);

    // 4 & 5. Ligatures on vs disabled by non-zero letter-spacing.
    let (lig_on, lig_on_g) = cx.shape(
        "fi fl ffi ffl",
        &["Lato"],
        24.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    assert!(
        lig_on_g.len() < "fi fl ffi ffl".chars().count(),
        "expected Lato ligatures to reduce glyph count: {}",
        lig_on_g.len()
    );
    assert!(lig_on.width > 0.0);

    let (lig_off, lig_off_g) = cx.shape(
        "fi fl ab",
        &["Lato"],
        24.0,
        1.0,
        BaseDirection::Ltr,
        3.0,
        0.0,
        &[],
    );
    // Letter-spacing disables `liga`/`clig`, leaving 1 glyph per character (8).
    assert_eq!(lig_off_g.len(), 8);
    assert!(lig_off.width > 80.0);

    // 6. Letter + word spacing on Ahem 20px ("XX XX", ls=5, ws=7).
    let (spaced, spaced_g) = cx.shape(
        "XX XX",
        &["Ahem"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        5.0,
        7.0,
        &[],
    );
    // X:25, X:25, ' ':32, X:25, X:25 => total 132.0.
    assert!((spaced.width - 132.0).abs() < 1e-3, "w={}", spaced.width);
    let spaced_xs: Vec<f32> = spaced_g.iter().map(|g| g.1).collect();
    assert_eq!(spaced_xs, vec![0.0, 25.0, 50.0, 82.0, 107.0]);

    // 7. 2x scaling matches exactly 2x the 1x layout (including spacing).
    let (s1, s1_g) = cx.shape(
        "Hello World",
        &["Lato"],
        16.0,
        1.0,
        BaseDirection::Ltr,
        1.5,
        2.5,
        &[],
    );
    let (s2, s2_g) = cx.shape(
        "Hello World",
        &["Lato"],
        16.0,
        2.0,
        BaseDirection::Ltr,
        1.5,
        2.5,
        &[],
    );
    assert!((s2.width - s1.width * 2.0).abs() < 1e-2);
    assert_eq!(s1_g.len(), s2_g.len());
    for ((id1, x1, y1), (id2, x2, y2)) in s1_g.iter().zip(&s2_g) {
        assert_eq!(id1, id2);
        assert!((x2 - x1 * 2.0).abs() < 1e-2 && (y2 - y1 * 2.0).abs() < 1e-2);
    }

    // 8. Combining marks compose cleanly in Lato 24px.
    let (marks, marks_g) = cx.shape(
        "e\u{0301} a\u{0308} o\u{0302}",
        &["Lato"],
        24.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    assert_eq!(marks.runs.len(), 1);
    assert!(!marks_g.is_empty() && marks.width > 30.0);

    // 9 & 10. LTR vs RTL base direction on "XY\u{05D0}" in Ahem 10px.
    let (ltr_bidi, ltr_g) = cx.shape(
        "XY\u{05D0}",
        &["Ahem"],
        10.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    assert_eq!(ltr_bidi.runs.len(), 2);
    assert!(!ltr_bidi.runs[0].span.is_rtl && ltr_bidi.runs[1].span.is_rtl);
    assert!((ltr_bidi.width - 30.0).abs() < 1e-3);
    assert_eq!(
        ltr_g.iter().map(|g| g.1).collect::<Vec<_>>(),
        vec![0.0, 10.0, 20.0]
    );

    let (rtl_bidi, rtl_g) = cx.shape(
        "XY\u{05D0}",
        &["Ahem"],
        10.0,
        1.0,
        BaseDirection::Rtl,
        0.0,
        0.0,
        &[],
    );
    assert_eq!(rtl_bidi.runs.len(), 2);
    assert!(rtl_bidi.runs[0].span.is_rtl && !rtl_bidi.runs[1].span.is_rtl);
    assert!((rtl_bidi.width - 30.0).abs() < 1e-3);
    assert_eq!(
        rtl_g.iter().map(|g| g.1).collect::<Vec<_>>(),
        vec![0.0, 10.0, 20.0]
    );
    // Visual order swapped: RTL alef glyph moves from index 2 to index 0.
    assert_eq!(rtl_g[0].0, ltr_g[2].0);
    assert_eq!(rtl_g[1].0, ltr_g[0].0);
    assert_eq!(rtl_g[2].0, ltr_g[1].0);

    // 11. Mixed bidi sentence with alternating LTR/RTL segments. The space
    // after the first Hebrew run stays LTR (UAX #9) while inheriting the
    // preceding Hebrew script (UAX #24), yielding 5 runs in visual order.
    let (mixed, mixed_g) = cx.shape(
        "ab \u{05D0}\u{05D1} cd \u{05D2}\u{05D3}",
        &["Ahem"],
        16.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    assert_eq!(
        mixed.runs.iter().map(|r| r.span.is_rtl).collect::<Vec<_>>(),
        vec![false, true, false, false, true]
    );
    assert_eq!(mixed_g.len(), 11);
    assert!((mixed.width - 176.0).abs() < 1e-3);
    assert_eq!(
        mixed_g.iter().map(|g| g.1).collect::<Vec<_>>(),
        (0..11).map(|i| i as f32 * 16.0).collect::<Vec<_>>()
    );

    // 12. RTL letter-spacing on 3 Hebrew chars (10 + 4 = 14px each => 42px).
    let (rtl_ls, rtl_ls_g) = cx.shape(
        "\u{05D0}\u{05D1}\u{05D2}",
        &["Ahem"],
        10.0,
        1.0,
        BaseDirection::Rtl,
        4.0,
        0.0,
        &[],
    );
    assert!((rtl_ls.width - 42.0).abs() < 1e-3);
    assert_eq!(
        rtl_ls_g.iter().map(|g| g.1).collect::<Vec<_>>(),
        vec![0.0, 14.0, 28.0]
    );

    // 13. Tab shaped as space matches `"a b"` identically.
    let (tab, tab_g) = cx.shape(
        "a\tb",
        &["Lato"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    let (space, space_g) = cx.shape(
        "a b",
        &["Lato"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    assert!((tab.width - space.width).abs() < 1e-3);
    assert_eq!(tab_g, space_g);

    // 14. Fallback from Ahem to Lato for U+20AC (€).
    let (fb, fb_g) = cx.shape(
        "A\u{20AC}B",
        &["Ahem", "Lato"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    assert_eq!(fb.runs.len(), 3);
    assert_eq!(fb_g.len(), 3);
    assert!((fb_g[0].1 - 0.0).abs() < 1e-3);
    assert!((fb_g[1].1 - 20.0).abs() < 1e-3);
    assert!(fb_g[2].1 > 25.0 && fb_g[2].1 < 40.0);
    assert!((fb.width - (fb_g[2].1 + 20.0)).abs() < 1e-3);
}
