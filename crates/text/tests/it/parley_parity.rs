//! Head-to-head parity tests comparing `crates/text` against `parley` on
//! identical `Ahem` and `Lato` test fonts across ASCII, kerning, ligatures,
//! spacing, scaling, combining marks, bidi reordering, tabs, and fallback.

use std::borrow::Cow;
use std::sync::Arc;

use text::{
    AHEM, BaseDirection, FontContext, FontFamily, FontFeature, LATO, ShapeContext, ShapeStyle,
    shape_line,
};

struct ParityContexts {
    text_fonts: FontContext,
    text_shaper: ShapeContext,
    parley_fonts: parley::FontContext,
    parley_layouts: parley::LayoutContext<()>,
}

impl ParityContexts {
    fn new() -> Self {
        let text_fonts = FontContext::new_test_fonts();

        let mut collection =
            parley::fontique::Collection::new(parley::fontique::CollectionOptions {
                shared: false,
                system_fonts: false,
            });
        collection.register_fonts(parley::fontique::Blob::new(Arc::new(AHEM)), None);
        let lato = collection.register_fonts(parley::fontique::Blob::new(Arc::new(LATO)), None);
        let lato_id = lato.first().expect("Lato registers one family").0;
        for &generic in parley::GenericFamily::all() {
            collection.set_generic_families(generic, std::iter::once(lato_id));
        }
        let parley_fonts = parley::FontContext {
            collection,
            source_cache: parley::fontique::SourceCache::default(),
        };

        Self {
            text_fonts,
            text_shaper: ShapeContext::new(),
            parley_fonts,
            parley_layouts: parley::LayoutContext::new(),
        }
    }

    #[expect(clippy::too_many_arguments, reason = "parity test helper")]
    fn compare(
        &mut self,
        label: &str,
        text: &str,
        families: &[&str],
        font_size: f32,
        scale: f32,
        base_dir: BaseDirection,
        letter_spacing: f32,
        word_spacing: f32,
        features: &[FontFeature],
    ) {
        // 1. Shape with crates/text.
        let text_fams: Vec<FontFamily> = families.iter().map(|&n| FontFamily::named(n)).collect();
        let fam_ids = self.text_fonts.resolve_families_direct(&text_fams);
        let style = ShapeStyle {
            letter_spacing,
            word_spacing,
            features,
            ..ShapeStyle::new(&fam_ids, font_size)
        };
        let line = shape_line(
            &mut self.text_fonts,
            &mut self.text_shaper,
            text,
            base_dir,
            &style,
            scale,
        );
        let our_glyphs: Vec<(u16, f32, f32)> = line
            .to_gfx_runs(0.0, true, true)
            .into_iter()
            .flat_map(|r| {
                r.glyphs
                    .into_iter()
                    .zip(r.positions)
                    .map(|(id, p)| (id, p.x, p.y))
            })
            .collect();

        // 2. Shape with parley.
        let mut builder =
            self.parley_layouts
                .ranged_builder(&mut self.parley_fonts, text, scale, false);
        builder.set_base_direction(match base_dir {
            BaseDirection::Ltr => parley::BaseDirection::Ltr,
            BaseDirection::Rtl => parley::BaseDirection::Rtl,
            BaseDirection::Auto => parley::BaseDirection::Auto,
        });
        let parley_fams: Vec<parley::FontFamilyName<'static>> = families
            .iter()
            .map(|&n| parley::FontFamilyName::Named(Cow::Owned(n.to_owned())))
            .collect();
        builder.push_default(parley::StyleProperty::FontFamily(parley::FontFamily::List(
            Cow::Owned(parley_fams),
        )));
        builder.push_default(parley::StyleProperty::FontSize(font_size));
        builder.push_default(parley::StyleProperty::LetterSpacing(letter_spacing));
        builder.push_default(parley::StyleProperty::WordSpacing(word_spacing));
        builder.push_default(parley::StyleProperty::TextWrapMode(
            parley::TextWrapMode::NoWrap,
        ));
        if !features.is_empty() {
            let p_feats: Vec<parley::FontFeature> = features
                .iter()
                .map(|f| parley::FontFeature::new(parley::setting::Tag::new(&f.tag), f.value))
                .collect();
            builder.push_default(parley::StyleProperty::FontFeatures(
                parley::FontFeatures::List(Cow::Owned(p_feats)),
            ));
        }
        let mut layout = builder.build(text);
        layout.break_all_lines(None);

        let mut parley_width = 0.0_f32;
        let mut parley_glyphs: Vec<(u16, f32, f32)> = Vec::new();
        for pline in layout.lines() {
            parley_width += pline.metrics().advance;
            for item in pline.items() {
                let parley::PositionedLayoutItem::GlyphRun(gr) = item else {
                    continue;
                };
                let baseline = gr.baseline();
                for g in gr.positioned_glyphs() {
                    parley_glyphs.push((g.id as u16, g.x, g.y - baseline));
                }
            }
        }

        assert!(
            (line.width - parley_width).abs() < 1e-2,
            "{label}: width mismatch: text={} vs parley={parley_width}",
            line.width
        );
        assert_eq!(
            our_glyphs.len(),
            parley_glyphs.len(),
            "{label}: glyph count mismatch: text={our_glyphs:?} vs parley={parley_glyphs:?}"
        );
        for (i, ((id_a, xa, ya), (id_b, xb, yb))) in
            our_glyphs.iter().zip(&parley_glyphs).enumerate()
        {
            assert_eq!(
                id_a, id_b,
                "{label}: glyph[{i}] id mismatch: text={id_a} vs parley={id_b}"
            );
            assert!(
                (xa - xb).abs() < 1e-2 && (ya - yb).abs() < 1e-2,
                "{label}: glyph[{i}] pos mismatch: text=({xa}, {ya}) vs parley=({xb}, {yb})"
            );
        }
    }
}

#[test]
fn parity_with_parley_across_latin_kerning_ligatures_spacing_and_bidi() {
    let mut cx = ParityContexts::new();

    cx.compare(
        "ascii_lato",
        "The quick brown fox jumps over the lazy dog.",
        &["Lato"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "kerning_on",
        "AV To Wa Yo",
        &["Lato"],
        40.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "kerning_off",
        "AV To Wa Yo",
        &["Lato"],
        40.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[FontFeature::new(*b"kern", 0)],
    );
    cx.compare(
        "ligatures_on",
        "fi fl ffi ffl",
        &["Lato"],
        24.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "ligatures_disabled_by_letter_spacing",
        "fi fl ab",
        &["Lato"],
        24.0,
        1.0,
        BaseDirection::Ltr,
        3.0,
        0.0,
        &[],
    );
    cx.compare(
        "letter_and_word_spacing_ahem",
        "XX XX",
        &["Ahem"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        5.0,
        7.0,
        &[],
    );
    cx.compare(
        "scaled_2x",
        "Hello World",
        &["Lato"],
        16.0,
        2.0,
        BaseDirection::Ltr,
        1.5,
        2.5,
        &[],
    );
    cx.compare(
        "combining_marks",
        "e\u{0301} a\u{0308} o\u{0302}",
        &["Lato"],
        24.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "bidi_ltr_with_hebrew",
        "XY\u{05D0}",
        &["Ahem"],
        10.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "bidi_rtl_with_latin_and_hebrew",
        "XY\u{05D0}",
        &["Ahem"],
        10.0,
        1.0,
        BaseDirection::Rtl,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "bidi_mixed_sentence",
        "ab \u{05D0}\u{05D1} cd \u{05D2}\u{05D3}",
        &["Ahem"],
        16.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "bidi_rtl_letter_spacing",
        "\u{05D0}\u{05D1}\u{05D2}",
        &["Ahem"],
        10.0,
        1.0,
        BaseDirection::Rtl,
        4.0,
        0.0,
        &[],
    );
    cx.compare(
        "tab_shaped_as_space",
        "a\tb",
        &["Lato"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
    cx.compare(
        "fallback_ahem_to_lato",
        "A\u{20AC}B",
        &["Ahem", "Lato"],
        20.0,
        1.0,
        BaseDirection::Ltr,
        0.0,
        0.0,
        &[],
    );
}
