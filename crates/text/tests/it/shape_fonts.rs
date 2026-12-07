//! Which of a style's fonts a text is shaped in: the first, and another
//! only for what the first shapes to no glyph.

use fontique::{FallbackKey, Script};
use text::{AnalysisOptions, FontFamily, ShapeInput, ShapeStyle};

use crate::shape_words::{WordContexts, shaped_as_whole};
use crate::shape_words_space::{Rules, font, font_named, g};

/// The made font, which has ` `, `a`, `b`, `T` and U+0301, and Ahem, which
/// has the letters and no U+0301.
fn made_and_ahem() -> WordContexts {
    WordContexts::with_files(&[font(Rules::default()), text::AHEM.to_vec()])
}

fn ranges(shaped: &text::ShapedText) -> Vec<std::ops::Range<usize>> {
    shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect()
}

#[test]
fn a_character_the_first_font_shapes_from_its_parts_stays_in_it() {
    let mut cx = made_and_ahem();
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Ahem")]);
    let style = ShapeStyle::new(&families, 20.0);

    // The made font has no U+00E1, and has the `a` and the U+0301 it is
    // composed of: shaped as those, with no other font looked for.
    cx.shaper.reset_stats();
    let (shaped, _) = shaped_as_whole(&mut cx, "a\u{E1}b a", &[style], &[]);
    assert_eq!(shaped.runs.len(), 1);
    assert_eq!(shaped.runs[0].text_range, 0..6);
    let glyphs: Vec<u32> = shaped
        .glyphs_for_testing()
        .iter()
        .map(|glyph| glyph.id)
        .collect();
    let id = |ch: char| u32::from(g(ch).to_u16());
    assert_eq!(
        glyphs,
        [id('a'), id('a'), id('\u{301}'), id('b'), id(' '), id('a')]
    );
    assert_eq!(cx.shaper.stats().fallback_font_queries, 0);

    // Its two glyphs are one cluster still, next to a letter only Ahem
    // has.
    let (shaped, _) = shaped_as_whole(&mut cx, "\u{E1}c", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..2, 2..3]);

    // No font has all of a `c` with a U+0302 on it: the cluster is in the
    // one that has the most of it, Ahem, with its glyph for none.
    let (shaped, _) = shaped_as_whole(&mut cx, "ac\u{302}a", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..1, 1..4, 4..5]);
    assert_eq!(shaped.glyphs_for_testing()[2].id, 0);
}

#[test]
fn what_the_first_font_lacks_is_looked_for_a_grapheme_cluster_at_a_time() {
    let mut cx = made_and_ahem();
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Ahem"), FontFamily::named("Made")]);
    let style = ShapeStyle::new(&families, 20.0);

    // Ahem has the `T` and not the U+0301 on it: the two are one cluster,
    // in the font that has both, and the letters around it stay in Ahem.
    cx.shaper.reset_stats();
    let (shaped, _) = shaped_as_whole(&mut cx, "bT\u{301}b", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..1, 1..4, 4..5]);
    assert_eq!(shaped.runs[0].font_index, shaped.runs[2].font_index);
    assert_ne!(shaped.runs[0].font_index, shaped.runs[1].font_index);
    // Looked for once, in the text shaped a word at a time.
    assert_eq!(cx.shaper.stats().fallback_font_queries, 1);

    // In a word that isn't the text's first, as in the first.
    let (shaped, _) = shaped_as_whole(&mut cx, "bb bT\u{301}b", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..4, 4..7, 7..8]);

    // Clusters next to each other in the other font are one run of it.
    let (shaped, _) = shaped_as_whole(&mut cx, "T\u{301}T\u{301} bb", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..6, 6..9]);

    // No font has U+0180: the cluster is the first font's, with the glyph
    // it has for none, as it is when asked about on its own.
    cx.shaper.reset_stats();
    let (shaped, _) = shaped_as_whole(&mut cx, "b\u{180}b", &[style], &[]);
    assert_eq!(cx.shaper.stats().fallback_font_queries, 1);
    assert_eq!(shaped.runs.len(), 1);
    assert_eq!(shaped.runs[0].text_range, 0..4);
    assert_eq!(shaped.glyphs_for_testing()[1].id, 0);
}

#[test]
fn what_the_first_font_lacks_is_in_the_first_of_the_fonts_that_has_it() {
    // Each of the made fonts has `a`, `b` and a space; the second has an
    // `x` too, as Ahem has, and only Ahem a `c`.
    let second = Rules {
        also: Some('x'),
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[
        font(Rules::default()),
        font_named("Second", second),
        text::AHEM.to_vec(),
    ]);
    let families = cx.fonts.resolve_families_direct(&[
        FontFamily::named("Made"),
        FontFamily::named("Second"),
        FontFamily::named("Ahem"),
    ]);
    let style = ShapeStyle::new(&families, 20.0);
    let face = |shaped: &text::ShapedText, run: usize| {
        let font = &shaped.fonts[shaped.runs[run].font_index];
        (font.blob.id(), font.index)
    };

    cx.shaper.reset_stats();
    let (shaped, _) = shaped_as_whole(&mut cx, "axcb", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..1, 1..2, 2..3, 3..4]);
    let (made, second, ahem) = (face(&shaped, 0), face(&shaped, 1), face(&shaped, 2));
    assert!(made != second && made != ahem && second != ahem);
    assert_eq!(face(&shaped, 3), made);
    assert_eq!(cx.shaper.stats().fallback_font_queries, 2);

    // Whatever comes before it: an `x` after a `c` only the third font
    // has is the second's still.
    let (shaped, _) = shaped_as_whole(&mut cx, "cxxa cc bxb", &[style], &[]);
    assert_eq!(
        ranges(&shaped),
        [0..1, 1..3, 3..5, 5..7, 7..9, 9..10, 10..11]
    );
    let of: Vec<_> = (0..shaped.runs.len())
        .map(|run| face(&shaped, run))
        .collect();
    assert_eq!(of, [ahem, second, made, ahem, made, second, made]);
}

#[test]
fn what_a_style_s_fonts_lack_is_in_a_font_its_script_falls_back_to() {
    // The style's font has neither Greek letter nor a `c`; of the fonts
    // Greek falls back to, the first has an alpha and Lato has both, and
    // Latin falls back to Ahem.
    let alpha = Rules {
        also: Some('\u{3B1}'),
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[
        font(Rules::default()),
        font_named("Alpha", alpha),
        text::LATO.to_vec(),
        text::AHEM.to_vec(),
    ]);
    let families = cx.family("Made");
    let latin = cx.family("Ahem");
    cx.fonts.collection.set_fallbacks(
        FallbackKey::new(Script::from_bytes(*b"Latn"), None),
        latin.into_iter(),
    );
    let fallbacks = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Alpha"), FontFamily::named("Lato")]);
    assert_eq!(fallbacks.len(), 2);
    cx.fonts.collection.set_fallbacks(
        FallbackKey::new(Script::from_bytes(*b"Grek"), None),
        fallbacks.into_iter(),
    );
    let style = ShapeStyle::new(&families, 20.0);
    cx.shaper.set_shape_words(false);
    let shape = |cx: &mut WordContexts, text: &str| {
        let shaped = cx.shaper.shape(
            &mut cx.fonts,
            &ShapeInput::single(text, &style, AnalysisOptions::default()),
        );
        ranges(&shaped)
    };

    // Each letter is in the first of them that has it, whichever it
    // follows.
    assert_eq!(shape(&mut cx, "\u{3B1}\u{3B2}"), [0..2, 2..4]);
    assert_eq!(shape(&mut cx, "\u{3B2}\u{3B1}\u{3B1}"), [0..2, 2..6]);
    // A text's first script has the fonts it falls back to as the ones
    // after it have: Ahem's `c`, between the letters the style's font has.
    assert_eq!(shape(&mut cx, "aca"), [0..1, 1..2, 2..3]);
}

#[test]
fn text_from_the_right_is_looked_for_in_the_order_it_is_read() {
    let mut cx = made_and_ahem();
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Ahem"), FontFamily::named("Made")]);
    let style = ShapeStyle::new(&families, 20.0);
    cx.shaper.set_shape_words(false);

    // Overridden to run from the right: shaped with its last glyph first.
    let shaped = cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single("\u{202E}bbT\u{301}b", &style, AnalysisOptions::default()),
    );
    // After the override itself, which is a run of its own.
    let levels: Vec<u8> = shaped.runs.iter().map(|run| run.bidi_level).collect();
    assert_eq!(levels, [0, 1, 1, 1]);
    assert_eq!(ranges(&shaped), [0..3, 3..5, 5..8, 8..9]);
    assert_eq!(shaped.runs[1].font_index, shaped.runs[3].font_index);
    assert_ne!(shaped.runs[1].font_index, shaped.runs[2].font_index);
}

#[test]
fn a_line_feed_is_no_lack_of_a_font() {
    let mut cx = made_and_ahem();
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Ahem")]);
    let style = ShapeStyle::new(&families, 20.0);

    // No font draws one: the text is the one run it would be without it,
    // shaped once, and nothing is asked of any font.
    cx.shaper.set_shape_words(false);
    for text in ["ab\nab", "ab\r\nab", "ab\u{C}ab"] {
        cx.shaper.reset_stats();
        let shaped = cx.shaper.shape(
            &mut cx.fonts,
            &ShapeInput::single(text, &style, AnalysisOptions::default()),
        );
        assert_eq!(shaped.runs.len(), 1, "{text:?}");
        let stats = cx.shaper.stats();
        assert_eq!(stats.fallback_font_queries, 0, "{text:?}");
        assert_eq!(stats.primary_font_hits, 1, "{text:?}");
    }
    // Nor in a word of a text shaped a word at a time.
    cx.shaper.set_shape_words(true);
    let (shaped, counts) = shaped_as_whole(&mut cx, "ab\nab ab", &[style], &[]);
    assert_eq!(shaped.runs.len(), 1);
    assert_eq!(counts.0 + counts.1, 3);
}

#[test]
fn an_inline_object_is_in_the_font_of_the_run_before_it() {
    let mut cx = made_and_ahem();
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Ahem"), FontFamily::named("Made")]);
    let style = ShapeStyle::new(&families, 20.0);

    // After a cluster only the second font has, and before text the first
    // has: the objects are the second font's.
    let (shaped, _) = shaped_as_whole(&mut cx, "bT\u{301}\u{FFFC}\u{FFFC}b", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..1, 1..4, 4..7, 7..10, 10..11]);
    let fonts: Vec<usize> = shaped.runs.iter().map(|run| run.font_index).collect();
    assert_eq!(fonts[1], fonts[2]);
    assert_eq!(fonts[1], fonts[3]);
    assert_eq!(fonts[0], fonts[4]);
    assert_ne!(fonts[0], fonts[1]);
    assert!(shaped.runs[2].is_inline_object && shaped.runs[3].is_inline_object);
    assert!(!shaped.runs[1].is_inline_object && !shaped.runs[4].is_inline_object);

    // With no run before it, in the font it is given on its own: the
    // first, as the text after it.
    let (shaped, _) = shaped_as_whole(&mut cx, "\u{FFFC}b", &[style], &[]);
    assert_eq!(ranges(&shaped), [0..3, 3..4]);
    assert_eq!(shaped.runs[0].font_index, shaped.runs[1].font_index);
}
