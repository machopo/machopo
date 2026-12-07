//! Word-level shaping cache tests with fonts that have contextual rules across
//! spaces: Lato has a contextual alternate reaching across a space and is
//! shaped whole; some of the WPT's fonts take a space with the glyph beside
//! it, so words around that space are shaped again as one. In a debug build
//! every text shaped a word at a time is also shaped whole and compared.

use std::sync::Arc;

use text::{
    AHEM, AnalysisOptions, BaseDirection, Blob, FontContext, FontFamily, LATO, LineBreakRule,
    ShapeContext, ShapeInput, ShapeStyle, StyleRange,
};

type Contexts = (FontContext, ShapeContext);

/// A font context with the fonts in `files` only.
fn contexts_with(files: &[Vec<u8>]) -> Contexts {
    let mut fonts = FontContext::new_empty();
    for file in files {
        fonts.register_fonts(Blob::new(Arc::new(file.clone())), None);
    }
    (fonts, ShapeContext::new())
}

type FamilySpans<'a> = &'a [(std::ops::Range<usize>, &'a str)];

/// Shapes `text` in 20px `family`, with `overrides` setting a different family
/// over parts of it.
fn shape(
    fonts: &mut FontContext,
    shaper: &mut ShapeContext,
    family: &str,
    text: &str,
    overrides: FamilySpans<'_>,
) {
    let base_fams = fonts.resolve_families_direct(&[FontFamily::named(family)]);
    let mut family_lists = vec![base_fams];
    for &(_, fam) in overrides {
        family_lists.push(fonts.resolve_families_direct(&[FontFamily::named(fam)]));
    }
    let styles: Vec<ShapeStyle<'_>> = family_lists
        .iter()
        .map(|ids| ShapeStyle::new(ids, 20.0))
        .collect();
    let mut style_ranges: Vec<StyleRange> = Vec::new();
    if !overrides.is_empty() {
        for (byte, _) in text.char_indices() {
            let style = overrides
                .iter()
                .position(|(range, _)| range.contains(&byte))
                .map_or(0, |i| i + 1) as u32;
            if style_ranges.last().is_none_or(|last| last.style != style) {
                style_ranges.push(StyleRange {
                    start: byte as u32,
                    style,
                });
            }
        }
    }
    shaper.shape(
        fonts,
        &ShapeInput {
            text,
            styles: &styles,
            style_ranges: &style_ranges,
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis: AnalysisOptions {
                base_direction: BaseDirection::Ltr,
                line_break: LineBreakRule::Normal,
                word_boundaries: false,
            },
            produce_unsafe_to_concat: false,
        },
    );
}

/// How many words shaping `text` took from those shaped before, and how
/// many it shaped and kept.
fn words(
    cx: &mut Contexts,
    family: &str,
    text: &str,
    overrides: FamilySpans<'_>,
) -> (usize, usize) {
    let before = cx.1.stats();
    shape(&mut cx.0, &mut cx.1, family, text, overrides);
    let after = cx.1.stats();
    (
        after.words_reused - before.words_reused,
        after.words_shaped - before.words_shaped,
    )
}

#[test]
fn text_in_lato_is_shaped_whole() {
    let mut cx = contexts_with(&[AHEM.to_vec(), LATO.to_vec()]);
    assert_eq!(words(&mut cx, "Lato", "aa bb aa", &[]), (0, 0));
    // A Lato span is shaped whole, while surrounding Ahem segments still reuse
    // and cache their own words independently.
    assert_eq!(
        words(&mut cx, "Ahem", "aa bb aa", &[(3..5, "Lato")]),
        (2, 2)
    );
    // Without one, its words are kept.
    let mut cx = contexts_with(&[AHEM.to_vec(), LATO.to_vec()]);
    assert_eq!(words(&mut cx, "Ahem", "aa bb aa", &[]), (2, 3));
}

/// A font file of the WPT's, at `path` in it.
fn wpt_font(path: &str) -> Vec<u8> {
    let path = format!(
        "{}/../../../third_party/wpt/{path}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn words_beside_a_space_a_font_shapes_with_them_are_shaped_again_as_one() {
    for (path, text, joined) in [
        // A substitution taking `ि` (or what it becomes) and a space after
        // it: shaping puts it before its consonant, never before a space.
        (
            "fonts/noto/NotoSansDevanagari-Regular.ttf",
            "\u{915}\u{93f} \u{916} \u{915}\u{93f}",
            0,
        ),
        // Kerning with a space: `T` after one, `V` before one.
        (
            "css/css-fonts/support/fonts/Exo2-SemiBold.otf",
            "aa bb aa",
            0,
        ),
        ("css/css-fonts/support/fonts/Exo2-SemiBold.otf", "aa Ta", 1),
        ("css/css-fonts/support/fonts/Exo2-SemiBold.otf", "aV aa", 1),
        // Neither.
        ("fonts/Lato-Bold.ttf", "aa bb aa", 0),
        ("css/css-fonts/support/fonts/Rochester.otf", "aa bb aa", 0),
    ] {
        let mut cx = contexts_with(&[wpt_font(path)]);
        let family = cx.0.collection.family_names().next().unwrap().to_owned();
        let (reused, shaped) = words(&mut cx, &family, text, &[]);
        assert!(reused + shaped > 0, "{path}: {text}");
        assert_eq!(cx.1.stats().words_joined, joined, "{path}: {text}");
    }
}
