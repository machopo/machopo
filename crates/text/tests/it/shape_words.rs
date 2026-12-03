use std::sync::Arc;

use fontique::Blob;
use text::{
    AnalysisOptions, BaseDirection, FamilyId, FontContext, FontFamily, FontFeature, FontWeight,
    ShapeContext, ShapeInput, ShapeStyle,
};
use write_fonts::tables::layout::LookupFlag;

use crate::shape_words_space::{Rules, extra, font, font_named, g, ligature};

pub(crate) struct WordContexts {
    pub(crate) fonts: FontContext,
    pub(crate) shaper: ShapeContext,
}

impl WordContexts {
    pub(crate) fn with_files(files: &[Vec<u8>]) -> Self {
        let mut fonts = FontContext::new_empty();
        for file in files {
            fonts.register_fonts(Blob::new(Arc::new(file.clone())), None);
        }
        Self {
            fonts,
            shaper: ShapeContext::new(),
        }
    }

    pub(crate) fn family(&mut self, name: &str) -> Vec<FamilyId> {
        self.fonts
            .resolve_families_direct(&[FontFamily::named(name)])
    }

    /// Shapes `text` with `styles`/`indices` and returns `(words_reused_delta,
    /// words_shaped_delta)`.
    pub(crate) fn words_delta(
        &mut self,
        text: &str,
        styles: &[ShapeStyle<'_>],
        indices: &[u32],
        scale: f32,
        produce_unsafe_to_concat: bool,
    ) -> (usize, usize) {
        let before = self.shaper.stats();
        let _ = self.shaper.shape(
            &mut self.fonts,
            &ShapeInput {
                text,
                styles,
                char_style_indices: indices,
                out_of_flow_boxes: &[],
                scale,
                analysis: AnalysisOptions {
                    base_direction: BaseDirection::Auto,
                    ..AnalysisOptions::default()
                },
                produce_unsafe_to_concat,
            },
        );
        let after = self.shaper.stats();
        (
            after.words_reused - before.words_reused,
            after.words_shaped - before.words_shaped,
        )
    }
}

fn default_contexts() -> WordContexts {
    let reaching = Rules {
        gsub: vec![ligature(
            &[g('a'), g('b')],
            extra(0),
            LookupFlag::IGNORE_BASE_GLYPHS,
        )],
        ..Default::default()
    };
    WordContexts::with_files(&[font(Rules::default()), font_named("Reaching", reaching)])
}

#[test]
fn text_is_split_before_and_after_each_space() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    // `aa`, ` ` and `bb` are shaped; the remaining 6 occurrences are reused.
    assert_eq!(
        cx.words_delta("aa bb aa bb aa", &[style], &[], 1.0, false),
        (6, 3)
    );
    // Re-shaping an identical paragraph hits the layout cache (0 word work).
    assert_eq!(
        cx.words_delta("aa bb aa bb aa", &[style], &[], 1.0, false),
        (0, 0)
    );

    // `aa`, ` `, ` `, `bb` on a fresh context.
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    assert_eq!(cx.words_delta("aa  bb", &[style], &[], 1.0, false), (1, 3));

    // A combining mark on a space stays in the space's grapheme: `aa`, ` \u{301}bb`.
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    assert_eq!(
        cx.words_delta("aa \u{301}bb", &[style], &[], 1.0, false),
        (0, 2)
    );
}

#[test]
fn a_long_word_is_not_kept() {
    let a32 = "a".repeat(32);
    let a33 = "a".repeat(33);

    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    assert_eq!(
        cx.words_delta(&format!("{a32} {a32}"), &[style], &[], 1.0, false),
        (1, 2)
    );

    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    // Only the space is kept; the 33-char words bypass the word cache.
    assert_eq!(
        cx.words_delta(&format!("{a33} {a33}"), &[style], &[], 1.0, false),
        (0, 1)
    );
}

#[test]
fn a_word_asking_for_other_fonts_or_options_is_shaped_again() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let normal = ShapeStyle::new(&made, 20.0);
    let bold = ShapeStyle {
        font_weight: FontWeight::BOLD,
        ..normal
    };

    // Normal `aa`, ` `, bold `aa`: 3 distinct words shaped, 0 reused.
    assert_eq!(
        cx.words_delta("aa aa", &[normal, bold], &[0, 0, 0, 1, 1], 1.0, false),
        (0, 3)
    );

    // Distinct options each shape `"aa"` anew.
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let base = ShapeStyle::new(&made, 20.0);
    assert_eq!(cx.words_delta("aa", &[base], &[], 1.0, false), (0, 1));

    let larger = ShapeStyle::new(&made, 30.0);
    assert_eq!(cx.words_delta("aa", &[larger], &[], 1.0, false), (0, 1));

    // Same final px (10 * 2 = 20) but different point_size / scale.
    let scaled_10 = ShapeStyle::new(&made, 10.0);
    assert_eq!(cx.words_delta("aa", &[scaled_10], &[], 2.0, false), (0, 1));
    assert_eq!(
        cx.words_delta("aa aa", &[scaled_10], &[], 2.0, false),
        (2, 1)
    );

    let no_liga = ShapeStyle {
        features: &[FontFeature::new(*b"liga", 0)],
        ..base
    };
    assert_eq!(cx.words_delta("aa", &[no_liga], &[], 1.0, false), (0, 1));

    let var_wght = ShapeStyle {
        variations: &[gfx::FontVariation {
            tag: *b"wght",
            value: 500.0,
        }],
        ..base
    };
    assert_eq!(cx.words_delta("aa", &[var_wght], &[], 1.0, false), (0, 1));

    let turkish = ShapeStyle {
        language: Some("tr"),
        ..base
    };
    assert_eq!(cx.words_delta("aa", &[turkish], &[], 1.0, false), (0, 1));
}

#[test]
fn a_word_in_another_script_is_shaped_again() {
    let mut cx = WordContexts::with_files(&[font(Rules::default())]);
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    assert_eq!(cx.words_delta("ab 12", &[style], &[], 1.0, false), (0, 3));
    // ` 12` adopts the Greek script of `\u{3b1}\u{3b2}` so every word shapes anew.
    assert_eq!(
        cx.words_delta("\u{3b1}\u{3b2} 12", &[style], &[], 1.0, false),
        (0, 3)
    );
}

#[test]
fn inline_object_splits_words_and_is_not_cached() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    // `aa` and ` ` are shaped; `aa` after the object and `aa` after space are reused.
    assert_eq!(
        cx.words_delta("aa\u{FFFC}aa aa", &[style], &[], 1.0, false),
        (2, 2)
    );
    // Objects alone do not enter the word cache.
    assert_eq!(
        cx.words_delta("\u{FFFC}\u{FFFC}", &[style], &[], 1.0, false),
        (0, 0)
    );
}

#[test]
fn default_ignorable_after_space_joins_with_space() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    let _ = cx.words_delta("aa \u{00AD}bb aa", &[style], &[], 1.0, false);
    assert_eq!(cx.shaper.stats().words_joined, 1);

    // A default ignorable at the end of a word does not trigger a join.
    let _ = cx.words_delta("aa bb\u{00AD} aa", &[style], &[], 1.0, false);
    assert_eq!(cx.shaper.stats().words_joined, 1);
}

#[test]
fn word_cache_resets_when_word_or_option_or_font_style_cap_is_exceeded() {
    // 1. Word count cap (1 << 15 = 32768, including the space).
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    let many: String = (0..(1 << 15) - 1)
        .map(|i| i.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let _ = cx.words_delta(&many, &[style], &[], 1.0, false);
    assert_eq!(cx.words_delta("0", &[style], &[], 1.0, false), (1, 0));
    // One more distinct word resets the word cache.
    assert_eq!(cx.words_delta("x", &[style], &[], 1.0, false), (0, 1));
    assert_eq!(cx.words_delta("0 0", &[style], &[], 1.0, false), (1, 2));

    // 2. Options ID cap (1 << 12 = 4096).
    let mut cx = default_contexts();
    let made = cx.family("Made");
    for i in 0..(1_u16 << 12) {
        let s = ShapeStyle::new(&made, f32::from(i) + 1.0);
        assert_eq!(cx.words_delta("aa", &[s], &[], 1.0, false), (0, 1));
    }
    let overflow = ShapeStyle::new(&made, f32::from(1_u16 << 12) + 1.0);
    assert_eq!(cx.words_delta("aa", &[overflow], &[], 1.0, false), (0, 1));
    let first = ShapeStyle::new(&made, 1.0);
    assert_eq!(cx.words_delta("aa aa", &[first], &[], 1.0, false), (1, 2));

    // 3. Font-style ID cap (1 << 12 = 4096).
    let mut cx = default_contexts();
    let made = cx.family("Made");
    for i in 0..(1_u16 << 12) {
        let s = ShapeStyle {
            font_weight: FontWeight::new(1.0 + f32::from(i) / 8.0),
            ..ShapeStyle::new(&made, 20.0)
        };
        assert_eq!(cx.words_delta("aa", &[s], &[], 1.0, false), (0, 1));
    }
    let overflow_w = ShapeStyle {
        font_weight: FontWeight::new(1.0 + f32::from(1_u16 << 12) / 8.0),
        ..ShapeStyle::new(&made, 20.0)
    };
    assert_eq!(cx.words_delta("aa", &[overflow_w], &[], 1.0, false), (0, 1));
    let first_w = ShapeStyle {
        font_weight: FontWeight::new(1.0),
        ..ShapeStyle::new(&made, 20.0)
    };
    assert_eq!(cx.words_delta("aa aa", &[first_w], &[], 1.0, false), (1, 2));
}

#[test]
fn text_is_shaped_whole_where_words_would_shape_otherwise() {
    // Reaching font (SpaceReach::Across).
    let mut cx = default_contexts();
    let reaching = cx.family("Reaching");
    let r_style = ShapeStyle::new(&reaching, 20.0);
    assert_eq!(
        cx.words_delta("aa bb aa", &[r_style], &[], 1.0, false),
        (0, 0)
    );

    // Fallback mid-segment to Reaching font aborts word shaping and shapes whole.
    let mut cx = default_contexts();
    let made_and_reaching = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Reaching")]);
    // Register a custom Reaching font that uniquely covers 'z' and has IGNORE_BASE_GLYPHS.
    let mut cx_fb = WordContexts::with_files(&[
        font(Rules::default()),
        font_named(
            "Reaching",
            Rules {
                gsub: vec![ligature(
                    &[g('a'), g('b')],
                    extra(0),
                    LookupFlag::IGNORE_BASE_GLYPHS,
                )],
                ..Default::default()
            },
        ),
    ]);
    let _ = made_and_reaching;
    let r_only = cx_fb.family("Reaching");
    assert_eq!(
        cx_fb.words_delta(
            "aa bb aa",
            &[ShapeStyle::new(&r_only, 20.0)],
            &[],
            1.0,
            false
        ),
        (0, 0)
    );

    // Feature off by default (`smcp`).
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let smcp = ShapeStyle {
        features: &[FontFeature::new(*b"smcp", 1)],
        ..ShapeStyle::new(&made, 20.0)
    };
    assert_eq!(cx.words_delta("aa bb aa", &[smcp], &[], 1.0, false), (0, 0));

    // RTL Hebrew.
    let style = ShapeStyle::new(&made, 20.0);
    assert_eq!(
        cx.words_delta("\u{5d0}\u{5d1} \u{5d0}\u{5d1}", &[style], &[], 1.0, false),
        (0, 0)
    );

    // LTR-overridden Arabic (HarfBuzz Arabic shaper inspects surrounding context).
    assert_eq!(
        cx.words_delta(
            "\u{202d}\u{628}\u{628} \u{628}\u{628}\u{202c}",
            &[style],
            &[],
            1.0,
            false
        ),
        (0, 0)
    );

    // Tabs shape whole.
    assert_eq!(
        cx.words_delta("aa\tbb aa", &[style], &[], 1.0, false),
        (0, 0)
    );

    // `produce_unsafe_to_concat` shapes whole.
    assert_eq!(cx.words_delta("aa bb aa", &[style], &[], 1.0, true), (0, 0));
}

#[test]
fn words_are_shaped_again_once_cleared() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    assert_eq!(cx.words_delta("aa", &[style], &[], 1.0, false), (0, 1));
    cx.shaper.clear_caches();
    assert_eq!(cx.words_delta("aa bb", &[style], &[], 1.0, false), (0, 3));
}
