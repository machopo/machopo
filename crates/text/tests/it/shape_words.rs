use std::sync::Arc;

use fontique::Blob;
use text::{
    AnalysisOptions, BaseDirection, FamilyId, FontContext, FontFamily, FontFeature, FontWeight,
    ShapeContext, ShapeInput, ShapeStyle, StyleRange,
};
use write_fonts::tables::layout::LookupFlag;

use crate::shape_words_space::{Rules, extra, font, font_named, g, ligature, pair};

/// The ranges of `text` in one style each, where `each` is the style of
/// each of its characters (the first style, of those past its end).
pub(crate) fn style_ranges(text: &str, each: &[u32]) -> Vec<StyleRange> {
    let mut ranges: Vec<StyleRange> = Vec::new();
    if each.is_empty() {
        return ranges;
    }
    for (index, (byte, _)) in text.char_indices().enumerate() {
        let style = each.get(index).copied().unwrap_or(0);
        if ranges.last().is_none_or(|last| last.style != style) {
            ranges.push(StyleRange {
                start: byte as u32,
                style,
            });
        }
    }
    ranges
}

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
                style_ranges: &style_ranges(text, indices),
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

    // The limit is of characters, not bytes: 32 of them in 48 bytes are
    // kept, 34 in 51 aren't.
    let marked32 = "a\u{301}".repeat(16);
    let marked34 = "a\u{301}".repeat(17);
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    assert_eq!(
        cx.words_delta(&format!("{marked32} {marked32}"), &[style], &[], 1.0, false),
        (1, 2)
    );
    assert_eq!(
        cx.words_delta(&format!("{marked34} {marked34}"), &[style], &[], 1.0, false),
        (1, 0)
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
    // Nor one right after the word's first character: it is that
    // character a join is asked of.
    let _ = cx.words_delta("aa b\u{00AD} aa", &[style], &[], 1.0, false);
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

/// Shapes `text` with the words kept in `cx`, checks it against the text
/// shaped whole, and returns it with `(words reused, words shaped)`.
pub(crate) fn shaped_as_whole(
    cx: &mut WordContexts,
    text: &str,
    styles: &[ShapeStyle<'_>],
    indices: &[u32],
) -> (Arc<text::ShapedText>, (usize, usize)) {
    shaped_as_whole_at(cx, text, styles, indices, 1.0)
}

/// [`shaped_as_whole`] at a scale.
fn shaped_as_whole_at(
    cx: &mut WordContexts,
    text: &str,
    styles: &[ShapeStyle<'_>],
    indices: &[u32],
    scale: f32,
) -> (Arc<text::ShapedText>, (usize, usize)) {
    let ranges = style_ranges(text, indices);
    let input = ShapeInput {
        text,
        styles,
        style_ranges: &ranges,
        out_of_flow_boxes: &[],
        scale,
        analysis: AnalysisOptions {
            base_direction: BaseDirection::Ltr,
            ..AnalysisOptions::default()
        },
        produce_unsafe_to_concat: false,
    };
    let before = cx.shaper.stats();
    let by_words = cx.shaper.shape(&mut cx.fonts, &input);
    let after = cx.shaper.stats();
    let mut whole = ShapeContext::new();
    whole.set_shape_words(false);
    let by_whole = whole.shape(&mut cx.fonts, &input);
    assert_eq!(by_words.runs, by_whole.runs, "{text:?} runs diverged");
    assert_eq!(
        by_words.clusters_for_testing(),
        by_whole.clusters_for_testing(),
        "{text:?} clusters diverged"
    );
    assert_eq!(
        by_words.glyphs_for_testing(),
        by_whole.glyphs_for_testing(),
        "{text:?} glyphs diverged"
    );
    assert_eq!(
        by_words.normalized_coords, by_whole.normalized_coords,
        "{text:?} coords diverged"
    );
    (
        by_words,
        (
            after.words_reused - before.words_reused,
            after.words_shaped - before.words_shaped,
        ),
    )
}

#[test]
fn a_word_met_again_goes_in_where_it_is_in_the_text() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    // The words, each seen once: a mark is two bytes, so a word after one
    // is at another byte than character.
    let (_, counts) = shaped_as_whole(&mut cx, "aa a\u{301}b bb", &[style], &[]);
    assert_eq!(counts, (1, 4));

    // Each of them again, elsewhere: none shaped, and all as the text shaped
    // whole has them.
    let (shaped, counts) = shaped_as_whole(&mut cx, "bb a\u{301}b aa a\u{301}b", &[style], &[]);
    assert_eq!(counts, (7, 0));
    let clusters = shaped.clusters_for_testing();
    let last = clusters.last().unwrap();
    assert_eq!(last.text_range, 14..15);
    assert_eq!(
        last.glyph_range.end as usize,
        shaped.glyphs_for_testing().len()
    );
    assert_eq!(shaped.runs.len(), 1);
    assert_eq!(
        shaped.cluster_range_for_testing(0),
        0..shaped.clusters_for_testing().len()
    );
    assert_eq!(shaped.runs[0].text_range, 0..15);
    // What a kept word holds is scaled as the text shaped whole is: the
    // glyphs are 1000 units of 1000 wide, at 20px.
    assert_eq!(shaped.glyphs_for_testing()[0].advance, 20.0);
    assert_eq!(shaped.clusters_for_testing()[0].advance, 20.0);
}

#[test]
fn a_word_kept_at_one_size_is_not_the_word_at_another() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let small = ShapeStyle::new(&made, 20.0);
    let large = ShapeStyle::new(&made, 30.0);

    // Two segments, each with its own spaces and words: the space looked up
    // for the first is not the second's.
    let indices = [0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 1, 1];
    let (shaped, counts) = shaped_as_whole(&mut cx, "aa aa aa aa ", &[small, large], &indices);
    assert_eq!(counts, (4, 4));
    assert_eq!(shaped.runs.len(), 2);
    assert_eq!(shaped.clusters_for_testing()[2].advance, 20.0);
    assert_eq!(shaped.clusters_for_testing()[8].advance, 30.0);
    // The second run's clusters and glyphs are after the first's.
    assert_eq!(shaped.cluster_range_for_testing(1), 6..12);
    assert_eq!(shaped.clusters_for_testing()[6].glyph_range, 6..7);
}

#[test]
fn a_word_in_two_fonts_is_kept_as_its_runs() {
    // `a`, `b` are in the made font, `c`, `d` only in Ahem.
    let mut cx = WordContexts::with_files(&[font(Rules::default()), text::AHEM.to_vec()]);
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Ahem")]);
    let style = ShapeStyle::new(&families, 20.0);

    let (shaped, counts) = shaped_as_whole(&mut cx, "abcd ab", &[style], &[]);
    assert_eq!(counts, (0, 3));
    assert_eq!(shaped.runs.len(), 3);

    // Met again after other words, in the made font's run before it and
    // with one after it.
    let (shaped, counts) = shaped_as_whole(&mut cx, "ab abcd ab abcd", &[style], &[]);
    assert_eq!(counts, (7, 0));
    assert_eq!(shaped.runs.len(), 4);
    assert_eq!(shaped.runs[1].text_range, 5..7);
    assert_eq!(shaped.cluster_range_for_testing(1), 5..7);
    assert_eq!(shaped.runs[2].text_range, 7..13);
    assert_eq!(shaped.cluster_range_for_testing(3), 13..15);
    assert_eq!(shaped.clusters_for_testing()[13].glyph_range, 13..14);
}

#[test]
fn words_shaped_again_with_the_one_before_replace_what_they_were() {
    // A `T` before a space is kerned with it: the word and the space are
    // shaped as one, in place of the word as it was put in.
    let rules = Rules {
        gpos: vec![pair(g('T'), g(' '), LookupFlag::empty())],
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(rules)]);
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    let (_, counts) = shaped_as_whole(&mut cx, "aT bb", &[style], &[]);
    assert_eq!(counts, (0, 3));
    assert_eq!(cx.shaper.stats().words_joined, 1);

    // The kept words, with the join after other words and before others.
    let (shaped, counts) = shaped_as_whole(&mut cx, "bb aT bb aT bb", &[style], &[]);
    assert_eq!(counts, (9, 0));
    assert_eq!(cx.shaper.stats().words_joined, 3);
    assert_eq!(shaped.clusters_for_testing().len(), 14);
    assert_eq!(shaped.glyphs_for_testing().len(), 14);
    assert_eq!(shaped.cluster_range_for_testing(0), 0..14);

    // At a scale, what is shaped again is scaled as the kept words are.
    let (shaped, _) = shaped_as_whole_at(&mut cx, "bb aT bb", &[style], &[], 2.0);
    assert_eq!(cx.shaper.stats().words_joined, 4);
    assert_eq!(shaped.glyphs_for_testing()[0].advance, 40.0);
}

#[test]
fn a_shaped_text_has_room_for_its_characters_up_front() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    let text = "aa bb ".repeat(50);
    let (shaped, _) = shaped_as_whole(&mut cx, &text, &[style], &[]);
    // As many as characters, not the next power of two up.
    assert_eq!(shaped.glyph_capacity_for_testing(), 300);
}

#[test]
fn words_shaped_again_in_a_later_run_leave_the_runs_before_it() {
    let small_then_large = |cx: &mut WordContexts, text: &str, small_chars: usize| {
        let made = cx.family("Made");
        let small = ShapeStyle::new(&made, 20.0);
        let large = ShapeStyle::new(&made, 30.0);
        let indices: Vec<u32> = (0..text.chars().count())
            .map(|at| u32::from(at >= small_chars))
            .collect();
        let joined = cx.shaper.stats().words_joined;
        let (shaped, _) = shaped_as_whole(cx, text, &[small, large], &indices);
        (shaped, cx.shaper.stats().words_joined - joined)
    };

    // A `T` kerned with the space after it: the second run's first word is
    // shaped again with its space, from where that run starts.
    let rules = Rules {
        gpos: vec![pair(g('T'), g(' '), LookupFlag::empty())],
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(rules)]);
    let (shaped, joined) = small_then_large(&mut cx, "aaT bb", 2);
    assert_eq!(joined, 1);
    assert_eq!(shaped.runs.len(), 2);
    assert_eq!(shaped.cluster_range_for_testing(0), 0..2);
    assert_eq!(shaped.glyphs_for_testing().len(), 6);

    // A space and the `T` after it made one glyph: the second run's first
    // two words are shaped as one, with no word before them in the run.
    let rules = Rules {
        gsub: vec![ligature(&[g(' '), g('T')], extra(0), LookupFlag::empty())],
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(rules)]);
    let (shaped, joined) = small_then_large(&mut cx, "aa Tb", 2);
    assert_eq!(joined, 1);
    assert_eq!(shaped.runs.len(), 2);
    assert_eq!(shaped.cluster_range_for_testing(0), 0..2);
    assert_eq!(shaped.glyphs_for_testing().len(), 4);
}

#[test]
fn a_kept_word_joins_by_its_own_font() {
    // The made font kerns a `T` with the space after it and the space
    // before it; Ahem, which has `c` and `d`, has no rule for a space.
    let none = LookupFlag::empty();
    let rules = Rules {
        gpos: vec![pair(g('T'), g(' '), none), pair(g(' '), g('T'), none)],
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(rules), text::AHEM.to_vec()]);
    let families = cx
        .fonts
        .resolve_families_direct(&[FontFamily::named("Made"), FontFamily::named("Ahem")]);
    let style = ShapeStyle::new(&families, 20.0);

    // Ahem's words first, then the made font's.
    let _ = shaped_as_whole(&mut cx, "cd", &[style], &[]);
    let _ = shaped_as_whole(&mut cx, "aT bb", &[style], &[]);
    let _ = shaped_as_whole(&mut cx, "aa Tb", &[style], &[]);
    let joined = cx.shaper.stats().words_joined;
    assert_eq!(joined, 2);
    // Kept, the made font's words are still joined where it kerns: the
    // space after a `T`, and the word that starts with one after a space.
    let (_, counts) = shaped_as_whole(&mut cx, "bb aT bb cd bb", &[style], &[]);
    assert_eq!(counts, (9, 0));
    assert_eq!(cx.shaper.stats().words_joined, joined + 1);
    let (_, counts) = shaped_as_whole(&mut cx, "cd aa Tb cd", &[style], &[]);
    assert_eq!(counts, (7, 0));
    assert_eq!(cx.shaper.stats().words_joined, joined + 2);
}

#[test]
fn a_segment_s_first_character_counts_for_where_its_words_start() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);

    // A space first: the word after it starts after it.
    let (_, counts) = shaped_as_whole(&mut cx, " aa aa", &[style], &[]);
    assert_eq!(counts, (2, 2));
    // An object first: the word after it starts after it.
    let (shaped, counts) = shaped_as_whole(&mut cx, "\u{FFFC}aa", &[style], &[]);
    assert_eq!(counts, (1, 0));
    assert_eq!(shaped.runs.len(), 2);
    // A space with a mark is not the space alone, however often it is met.
    let (_, counts) = shaped_as_whole(&mut cx, "aa \u{301}b aa \u{301}b aa", &[style], &[]);
    assert_eq!(counts, (6, 1));
}

#[test]
fn a_style_for_each_character_is_looked_up_by_the_character() {
    let mut cx = default_contexts();
    let made = cx.family("Made");
    let small = ShapeStyle::new(&made, 20.0);
    let large = ShapeStyle::new(&made, 30.0);

    // Two letters with a mark each (three bytes, two characters, one
    // grapheme cluster), then two under the other style: the sixth
    // character, at byte 6.
    let (shaped, _) = shaped_as_whole(
        &mut cx,
        "a\u{301}a\u{301}bb",
        &[small, large],
        &[0, 0, 0, 0, 1, 1],
    );
    let runs: Vec<_> = shaped
        .runs
        .iter()
        .map(|run| (run.text_range.clone(), run.point_size))
        .collect();
    assert_eq!(runs, [(0..6, 20.0), (6..8, 30.0)]);
}

#[test]
fn a_segment_with_an_emoji_is_not_split_into_words() {
    let watch = Rules {
        also: Some('\u{231A}'),
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(watch)]);
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    // The emoji is of the script around it: one segment, shaped whole.
    assert_eq!(
        cx.words_delta("aa \u{231A} aa", &[style], &[], 1.0, false),
        (0, 0)
    );
    assert_eq!(
        cx.words_delta("aa bb aa", &[style], &[], 1.0, false),
        (2, 3)
    );
}

#[test]
fn an_inline_object_the_font_has_a_glyph_for_is_still_a_run_of_its_own() {
    let object = Rules {
        also: Some('\u{FFFC}'),
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(object)]);
    let made = cx.family("Made");
    let style = ShapeStyle::new(&made, 20.0);
    // Shaped whole, and wholly in the first font: not for that one run.
    cx.shaper.set_shape_words(false);
    let shaped = cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single("aa\u{FFFC}aa", &style, AnalysisOptions::default()),
    );
    let runs: Vec<_> = shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect();
    assert_eq!(runs, [0..2, 2..5, 5..7]);

    // Without one it is a single run, asked about once.
    cx.shaper.reset_stats();
    let shaped = cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single("aa aa", &style, AnalysisOptions::default()),
    );
    assert_eq!(shaped.runs.len(), 1);
    assert_eq!(cx.shaper.stats().primary_font_hits, 1);
}

#[test]
fn an_emoji_takes_the_emoji_family_s_font() {
    let watch = Rules {
        also: Some('\u{231A}'),
        ..Default::default()
    };
    let mut cx = WordContexts::with_files(&[font(Rules::default()), font_named("Watches", watch)]);
    let made = cx.family("Made");
    let watches = cx.family("Watches");
    cx.fonts
        .set_generic_families(fontique::GenericFamily::Emoji, watches.into_iter());
    let style = ShapeStyle::new(&made, 20.0);
    let shaped = cx.shaper.shape(
        &mut cx.fonts,
        &ShapeInput::single("a\u{231A}a", &style, AnalysisOptions::default()),
    );
    // The family asked for has no such character: the emoji is a run of
    // its own, in the other font.
    let runs: Vec<_> = shaped
        .runs
        .iter()
        .map(|run| run.text_range.clone())
        .collect();
    assert_eq!(runs, [0..1, 1..4, 4..5]);
    assert_ne!(shaped.runs[0].font_index, shaped.runs[1].font_index);
    assert_eq!(shaped.runs[0].font_index, shaped.runs[2].font_index);
}
