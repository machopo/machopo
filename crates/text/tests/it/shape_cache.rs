use std::sync::Arc;

use fontique::Blob;
use text::{
    AHEM, AnalysisOptions, Analyzer, BaseDirection, FontContext, FontFamily, FontFeature,
    FontStyle, FontWeight, FontWidth, GlyphSpan, LineBreakRule, RunSpacing, ShapeContext,
    ShapeInput, ShapeStyle, ShapedText, StyleRange,
};

use crate::shape_words::style_ranges;

fn make_contexts() -> (FontContext, ShapeContext, Vec<text::FamilyId>) {
    let mut fonts = FontContext::new_test_fonts();
    let lato = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    (fonts, ShapeContext::new(), lato)
}

fn glyphs_summary(shaped: &ShapedText) -> Vec<(u32, i32)> {
    shaped
        .clusters(shaped.all_clusters())
        .flat_map(|c| c.glyphs())
        .map(|g| (g.id, (g.advance * 100.0).round() as i32))
        .collect()
}

#[test]
fn a_layout_alike_takes_the_shaping_of_the_first() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    let input = ShapeInput::single("aaa bb ccc", &style, AnalysisOptions::default());

    let first = shaper.shape(&mut fonts, &input);
    assert_eq!(shaper.stats().layouts_reused, 0);

    let second = shaper.shape(&mut fonts, &input);
    assert_eq!(shaper.stats().layouts_reused, 1);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(glyphs_summary(&first), glyphs_summary(&second));

    // Different text misses once, then hits on repeat.
    let other = ShapeInput::single("aaa bb ccd", &style, AnalysisOptions::default());
    let _ = shaper.shape(&mut fonts, &other);
    assert_eq!(shaper.stats().layouts_reused, 1);
    let _ = shaper.shape(&mut fonts, &other);
    assert_eq!(shaper.stats().layouts_reused, 2);
}

#[test]
fn distinct_style_indices_with_identical_shaping_properties_share_without_copy() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);

    let plain = shaper.shape(
        &mut fonts,
        &ShapeInput::single("aaa bbb", &style, AnalysisOptions::default()),
    );
    let before = shaper.stats().layouts_reused;

    // Two style entries with identical shaping fields (e.g. only paint color
    // differs in the caller) coalesce in ShapeCache and return the same Arc.
    let styles = [style, style];
    let ranges = style_ranges("aaa bbb", &[0, 0, 0, 0, 1, 1, 1]);
    let colored = shaper.shape(
        &mut fonts,
        &ShapeInput {
            text: "aaa bbb",
            styles: &styles,
            style_ranges: &ranges,
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis: AnalysisOptions::default(),
            produce_unsafe_to_concat: false,
        },
    );
    assert_eq!(shaper.stats().layouts_reused - before, 1);
    assert!(Arc::ptr_eq(&plain, &colored));
}

#[test]
fn font_size_scale_and_weight_change_shaping_key() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let s20 = ShapeStyle::new(&lato, 20.0);
    let s30 = ShapeStyle::new(&lato, 30.0);
    let s10 = ShapeStyle::new(&lato, 10.0);
    let bold = ShapeStyle {
        font_weight: FontWeight::BOLD,
        ..s20
    };

    let _ = shaper.shape(
        &mut fonts,
        &ShapeInput::single("aaa bbb", &s20, AnalysisOptions::default()),
    );
    let before = shaper.stats().layouts_reused;

    // Different font size.
    let _ = shaper.shape(
        &mut fonts,
        &ShapeInput::single("aaa bbb", &s30, AnalysisOptions::default()),
    );
    // Same scaled px (10 * 2 = 20) but different point_size / scale.
    let scaled_input = ShapeInput {
        text: "aaa bbb",
        styles: std::slice::from_ref(&s10),
        style_ranges: &[],
        out_of_flow_boxes: &[],
        scale: 2.0,
        analysis: AnalysisOptions::default(),
        produce_unsafe_to_concat: false,
    };
    let _ = shaper.shape(&mut fonts, &scaled_input);
    assert_eq!(shaper.stats().layouts_reused, before);
    let _ = shaper.shape(&mut fonts, &scaled_input);
    assert_eq!(shaper.stats().layouts_reused, before + 1);

    // Bold span at different positions misses until repeated.
    let styles = [s20, bold];
    let idx_a = style_ranges("aaa bbb", &[0, 0, 0, 0, 1, 1, 1]);
    let idx_b = style_ranges("aaa bbb", &[0, 0, 0, 1, 1, 1, 1]);
    let reused_before_bold = shaper.stats().layouts_reused;
    for indices in [&idx_a[..], &idx_b[..]] {
        let _ = shaper.shape(
            &mut fonts,
            &ShapeInput {
                text: "aaa bbb",
                styles: &styles,
                style_ranges: indices,
                out_of_flow_boxes: &[],
                scale: 1.0,
                analysis: AnalysisOptions::default(),
                produce_unsafe_to_concat: false,
            },
        );
    }
    assert_eq!(shaper.stats().layouts_reused, reused_before_bold);
    let _ = shaper.shape(
        &mut fonts,
        &ShapeInput {
            text: "aaa bbb",
            styles: &styles,
            style_ranges: &idx_a,
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis: AnalysisOptions::default(),
            produce_unsafe_to_concat: false,
        },
    );
    assert_eq!(shaper.stats().layouts_reused, reused_before_bold + 1);
}

#[test]
fn out_of_flow_box_splits_shaping_and_cache_key() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    let shape_with_boxes = |fonts: &mut FontContext, shaper: &mut ShapeContext, boxes: &[usize]| {
        shaper.shape(
            fonts,
            &ShapeInput {
                text: "aaabbb",
                styles: std::slice::from_ref(&style),
                style_ranges: &[],
                out_of_flow_boxes: boxes,
                scale: 1.0,
                analysis: AnalysisOptions::default(),
                produce_unsafe_to_concat: false,
            },
        )
    };

    let split_3 = shape_with_boxes(&mut fonts, &mut shaper, &[3]);
    assert_eq!(split_3.runs.len(), 2);
    assert_eq!(split_3.runs[0].text_range, 0..3);
    assert_eq!(split_3.runs[1].text_range, 3..6);

    let before = shaper.stats().layouts_reused;
    let split_3_again = shape_with_boxes(&mut fonts, &mut shaper, &[3]);
    assert_eq!(shaper.stats().layouts_reused, before + 1);
    assert!(Arc::ptr_eq(&split_3, &split_3_again));

    // Box at a different offset or absent misses cache.
    let split_2 = shape_with_boxes(&mut fonts, &mut shaper, &[2]);
    let unsplit = shape_with_boxes(&mut fonts, &mut shaper, &[]);
    assert_eq!(shaper.stats().layouts_reused, before + 1);
    assert_eq!(split_2.runs[0].text_range, 0..2);
    assert_eq!(unsplit.runs.len(), 1);
}

#[test]
fn inline_object_and_tab_advances_copy_on_write_without_mutating_shared_cache() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);

    let obj_input = ShapeInput::single("aa\u{FFFC}bb", &style, AnalysisOptions::default());
    let shared = shaper.shape(&mut fonts, &obj_input);
    let obj_cluster = shared
        .clusters(shared.all_clusters())
        .find(|c| c.is_inline_object())
        .expect("inline object cluster exists")
        .position();
    assert_eq!(shared.cluster(obj_cluster).advance(), 0.0);

    // Copy-on-write mutation leaves cached Arc untouched.
    let mut owned = Arc::clone(&shared);
    Arc::make_mut(&mut owned).set_cluster_advance(obj_cluster, 42.0);
    assert_eq!(owned.cluster(obj_cluster).advance(), 42.0);
    assert_eq!(shared.cluster(obj_cluster).advance(), 0.0);

    // Tab shapes as space (non-.notdef) and can be widened via set_cluster_advance.
    let tab_input = ShapeInput::single("a\tb", &style, AnalysisOptions::default());
    let tab_shaped = shaper.shape(&mut fonts, &tab_input);
    let tab_idx = tab_shaped
        .clusters(tab_shaped.all_clusters())
        .find(|c| c.is_tab())
        .expect("tab cluster exists")
        .position();
    let tab_glyphs: Vec<_> = tab_shaped.cluster(tab_idx).glyphs().collect();
    assert_eq!(tab_glyphs.len(), 1);
    assert_ne!(tab_glyphs[0].id, 0, "tab must not render as .notdef");

    let mut tab_owned = Arc::clone(&tab_shaped);
    Arc::make_mut(&mut tab_owned).set_cluster_advance(tab_idx, 80.0);
    assert!((tab_owned.cluster(tab_idx).advance() - 80.0).abs() < 1e-3);
    let widened = tab_owned.cluster(tab_idx).glyphs().next().unwrap();
    assert!((widened.advance - 80.0).abs() < 1e-3);
    assert_ne!(tab_shaped.cluster(tab_idx).advance(), 80.0);
}

#[test]
fn glyph_span_slices_and_walks_shared_shaped_text() {
    let (mut fonts, mut shaper, _) = make_contexts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let style = ShapeStyle::new(&ahem, 10.0);
    let shaped = shaper.shape(
        &mut fonts,
        &ShapeInput::single("abcde", &style, AnalysisOptions::default()),
    );
    assert_eq!(shaped.runs.len(), 1);

    let span = GlyphSpan {
        run_index: 0,
        cluster_range: shaped.position_for_testing(1)..shaped.position_for_testing(4),
        is_rtl: false,
        spacing: RunSpacing {
            letter_spacing: 2.0,
            word_spacing: 0.0,
            extra_word_spacing: 0.0,
        },
    };
    assert_eq!(span.text_range(&shaped), Some(1..4));
    // 3 chars * (10 + 2) = 36.0.
    assert!((span.advance(&shaped) - 36.0).abs() < 1e-3);
    let clusters = span.clusters(&shaped);
    assert_eq!(clusters.len(), 3);
    assert_eq!(clusters[0].text_range, 1..2);
    assert_eq!(clusters[2].text_range, 3..4);

    let (ids, positions) = span.positioned_glyphs(&shaped, 5.0, 12.0);
    assert_eq!(ids.len(), 3);
    assert!((positions[0].x - 5.0).abs() < 1e-3);
    assert!((positions[1].x - 17.0).abs() < 1e-3);
    assert!((positions[2].x - 29.0).abs() < 1e-3);
    assert!((positions[0].y - 12.0).abs() < 1e-3);
}

#[test]
fn registering_a_new_font_automatically_invalidates_shaping_caches() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    let input = ShapeInput::single("hello world", &style, AnalysisOptions::default());

    let first = shaper.shape(&mut fonts, &input);
    let second = shaper.shape(&mut fonts, &input);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(shaper.stats().layouts_reused, 1);

    // Registering another font bumps FontContext::generation(), causing
    // ShapeContext to flush stale caches on the next shape call.
    fonts.register_fonts(Blob::new(Arc::new(AHEM)), None);
    let after_reg = shaper.shape(&mut fonts, &input);
    // Cache was cleared so this shape did NOT reuse the stale entry.
    assert_eq!(shaper.stats().layouts_reused, 1);
    assert!(!Arc::ptr_eq(&first, &after_reg));
    // Subsequent identical call hits the fresh cache entry.
    let after_reg_again = shaper.shape(&mut fonts, &input);
    assert_eq!(shaper.stats().layouts_reused, 2);
    assert!(Arc::ptr_eq(&after_reg, &after_reg_again));
}

/// `text` in `styles`, each range of it in the one `ranges` says.
fn styled<'a>(
    text: &'a str,
    styles: &'a [ShapeStyle<'a>],
    ranges: &'a [StyleRange],
) -> ShapeInput<'a> {
    ShapeInput {
        text,
        styles,
        style_ranges: ranges,
        out_of_flow_boxes: &[],
        scale: 1.0,
        analysis: AnalysisOptions::default(),
        produce_unsafe_to_concat: false,
    }
}

#[test]
fn a_text_shaped_before_is_not_analyzed_again() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    let input = ShapeInput::single("aaa bb ccc", &style, AnalysisOptions::default());

    let first = shaper.shape(&mut fonts, &input);
    assert_eq!(shaper.stats().line_breaks_looked_up, 1);
    // The analysis it is given is the text's all the same.
    assert_eq!(
        *first.analysis_for_testing(),
        Analyzer::new().analyze("aaa bb ccc", AnalysisOptions::default())
    );

    let second = shaper.shape(&mut fonts, &input);
    assert!(Arc::ptr_eq(&first, &second));
    assert_eq!(shaper.stats().line_breaks_looked_up, 1);

    // One not shaped before is.
    let other = ShapeInput::single("aaa bb ccd", &style, AnalysisOptions::default());
    let _ = shaper.shape(&mut fonts, &other);
    assert_eq!(shaper.stats().line_breaks_looked_up, 2);
}

#[test]
fn a_text_analyzed_another_way_is_shaped_anew() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    let text = "aaa bb ccc";
    let plain = AnalysisOptions::default();
    let break_all = [LineBreakRule::BreakAll; 10];
    let mut keep_some = [LineBreakRule::Normal; 10];
    keep_some[4] = LineBreakRule::KeepAll;
    // Each differs from the first in one of the things an analysis is made
    // from, and from the others.
    let ways: [(AnalysisOptions, &[LineBreakRule]); 7] = [
        (plain, &[]),
        (
            AnalysisOptions {
                base_direction: BaseDirection::Rtl,
                ..plain
            },
            &[],
        ),
        (
            AnalysisOptions {
                line_break: LineBreakRule::BreakAll,
                ..plain
            },
            &[],
        ),
        (
            AnalysisOptions {
                word_boundaries: true,
                ..plain
            },
            &[],
        ),
        (plain, &break_all),
        (plain, &keep_some),
        (plain, &break_all[..9]),
    ];

    let mut shaped = Vec::new();
    for (options, rules) in ways {
        let input = ShapeInput::single(text, &style, options);
        let result = shaper.shape_with_line_breaks(&mut fonts, &input, rules);
        assert_eq!(shaper.stats().layouts_reused, 0, "{options:?} {rules:?}");
        assert_eq!(
            *result.analysis_for_testing(),
            Analyzer::new().analyze_with_char_rules(text, options, rules),
            "{options:?} {rules:?}"
        );
        shaped.push(result);
    }
    // Each is found again, and is its own.
    for (index, (options, rules)) in ways.into_iter().enumerate() {
        let input = ShapeInput::single(text, &style, options);
        let result = shaper.shape_with_line_breaks(&mut fonts, &input, rules);
        assert_eq!(shaper.stats().layouts_reused, index + 1);
        assert!(
            Arc::ptr_eq(&result, &shaped[index]),
            "{options:?} {rules:?}"
        );
    }
}

#[test]
fn every_property_of_a_style_that_shaping_reads_is_in_the_key() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let base = ShapeStyle::new(&lato, 20.0);
    let small_caps = [FontFeature::new(*b"smcp", 1)];
    let no_ligatures = [FontFeature::new(*b"liga", 0)];
    let weight_500 = [gfx::FontVariation {
        tag: *b"wght",
        value: 500.0,
    }];
    let weight_600 = [gfx::FontVariation {
        tag: *b"wght",
        value: 600.0,
    }];
    let width_500 = [gfx::FontVariation {
        tag: *b"wdth",
        value: 500.0,
    }];
    let weight_500_twice = [weight_500[0], weight_500[0]];
    // The first, and others each differing from it (and from each other) in
    // one property.
    let styles = [
        base,
        ShapeStyle {
            families: &ahem,
            ..base
        },
        ShapeStyle {
            font_size: 21.0,
            ..base
        },
        ShapeStyle {
            font_weight: FontWeight::BOLD,
            ..base
        },
        ShapeStyle {
            font_width: FontWidth::CONDENSED,
            ..base
        },
        ShapeStyle {
            font_style: FontStyle::Italic,
            ..base
        },
        ShapeStyle {
            features: &small_caps,
            ..base
        },
        ShapeStyle {
            features: &no_ligatures,
            ..base
        },
        ShapeStyle {
            variations: &weight_500,
            ..base
        },
        ShapeStyle {
            variations: &weight_600,
            ..base
        },
        ShapeStyle {
            variations: &width_500,
            ..base
        },
        ShapeStyle {
            variations: &weight_500_twice,
            ..base
        },
        ShapeStyle {
            language: Some("ja"),
            ..base
        },
        ShapeStyle {
            language: Some("ar"),
            ..base
        },
        ShapeStyle {
            letter_spacing: 1.0,
            ..base
        },
        ShapeStyle {
            word_spacing: 1.0,
            ..base
        },
    ];

    // A text all in one of them is none of the others'.
    let mut shaped = Vec::new();
    for style in &styles {
        let input = ShapeInput::single("aaa bbb", style, AnalysisOptions::default());
        shaped.push(shaper.shape(&mut fonts, &input));
        assert_eq!(shaper.stats().layouts_reused, 0, "{style:?}");
    }
    for (index, style) in styles.iter().enumerate() {
        let input = ShapeInput::single("aaa bbb", style, AnalysisOptions::default());
        let again = shaper.shape(&mut fonts, &input);
        assert_eq!(shaper.stats().layouts_reused, index + 1, "{style:?}");
        assert!(Arc::ptr_eq(&again, &shaped[index]), "{style:?}");
    }

    // And a text with a run in another of them isn't the text all in the
    // first: the two runs aren't taken for one.
    let reused = shaper.stats().layouts_reused;
    for other in &styles[1..] {
        let pair = [base, *other];
        let ranges = style_ranges("aaa bbb", &[0, 0, 0, 0, 1, 1, 1]);
        let input = styled("aaa bbb", &pair, &ranges);
        let result = shaper.shape(&mut fonts, &input);
        assert_eq!(shaper.stats().layouts_reused, reused, "{other:?}");
        assert!(!Arc::ptr_eq(&result, &shaped[0]), "{other:?}");
    }
}

#[test]
fn runs_of_styles_alike_are_one_run_however_they_are_numbered() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let a = ShapeStyle::new(&lato, 20.0);
    let b = ShapeStyle {
        font_weight: FontWeight::BOLD,
        ..a
    };
    let text = "aaa bbb";

    let of = |each: &[u32]| style_ranges(text, each);
    let first = shaper.shape(
        &mut fonts,
        &styled(text, &[a, b], &of(&[0, 0, 0, 0, 1, 1, 1])),
    );
    assert_eq!(shaper.stats().layouts_reused, 0);

    // The same two runs, under other numbers: each run in several styles
    // alike, the styles in another order, a number past the last style
    // (taken for the first).
    let alike: [(&[ShapeStyle<'_>], [u32; 7]); 4] = [
        (&[a, a, b, b], [0, 1, 1, 0, 2, 3, 2]),
        (&[b, a], [1, 1, 1, 1, 0, 0, 0]),
        (&[a, b], [9, 0, 0, 0, 1, 1, 1]),
        (&[a, b, a, b], [0, 2, 0, 2, 1, 3, 3]),
    ];
    for (index, (styles, indices)) in alike.into_iter().enumerate() {
        let again = shaper.shape(&mut fonts, &styled(text, styles, &of(&indices)));
        assert_eq!(shaper.stats().layouts_reused, index + 1, "{indices:?}");
        assert!(Arc::ptr_eq(&again, &first), "{indices:?}");
    }

    // Runs that end elsewhere, or more of them, are another text: the
    // second run a character earlier, the first style back after the
    // second, the second style all the way to the end and then alike.
    let reused = shaper.stats().layouts_reused;
    let others: [(&[ShapeStyle<'_>], [u32; 7]); 3] = [
        (&[a, b], [0, 0, 0, 1, 1, 1, 1]),
        (&[a, b, a], [0, 0, 0, 0, 1, 1, 2]),
        (&[a, b, b], [0, 0, 1, 1, 1, 2, 2]),
    ];
    for (styles, indices) in others {
        let result = shaper.shape(&mut fonts, &styled(text, styles, &of(&indices)));
        assert_eq!(shaper.stats().layouts_reused, reused, "{indices:?}");
        assert!(!Arc::ptr_eq(&result, &first), "{indices:?}");
    }
    // The last of them, with its second run numbered as one.
    let _ = shaper.shape(
        &mut fonts,
        &styled(text, &[a, b], &of(&[0, 0, 1, 1, 1, 1, 1])),
    );
    assert_eq!(shaper.stats().layouts_reused, reused + 1);
}

#[test]
fn a_text_s_ranges_are_all_of_it_whatever_they_say() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    let larger = ShapeStyle::new(&lato, 30.0);
    let bold = ShapeStyle {
        font_weight: FontWeight::BOLD,
        ..style
    };
    let styles = [style, larger, bold];
    let text = "aaa bbb";
    let range = |start, style| StyleRange { start, style };

    let whole = shaper.shape(&mut fonts, &styled(text, &styles, &[]));
    // One range is the text all in its style; it is from the text's start
    // wherever it says it starts, and one past the text's end is none.
    let alike = [
        vec![range(0, 0)],
        vec![range(3, 0)],
        vec![range(0, 0), range(7, 1)],
        vec![range(0, 0), range(90, 1)],
    ];
    for (index, ranges) in alike.iter().enumerate() {
        let again = shaper.shape(&mut fonts, &styled(text, &styles, ranges));
        assert!(Arc::ptr_eq(&whole, &again), "{ranges:?}");
        assert_eq!(shaper.stats().layouts_reused, index + 1);
    }

    // Two ranges; the same two with one between them that has no
    // character, and with the first not from the text's start.
    let two = shaper.shape(
        &mut fonts,
        &styled(text, &styles, &[range(0, 0), range(4, 1)]),
    );
    assert!(!Arc::ptr_eq(&whole, &two));
    let reused = shaper.stats().layouts_reused;
    let alike = [
        vec![range(0, 0), range(4, 2), range(4, 1)],
        vec![range(2, 0), range(4, 1)],
    ];
    for (index, ranges) in alike.iter().enumerate() {
        let again = shaper.shape(&mut fonts, &styled(text, &styles, ranges));
        assert!(Arc::ptr_eq(&two, &again), "{ranges:?}");
        assert_eq!(shaper.stats().layouts_reused, reused + index + 1);
    }
    assert_eq!(two.runs.len(), 2);
    assert_eq!(two.runs[0].text_range, 0..4);
}

#[test]
fn a_text_all_under_one_number_is_the_text_in_that_style_alone() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    let larger = ShapeStyle::new(&lato, 30.0);
    let text = "aaa bbb";

    // Every character in the second of two styles, and the text given with
    // that style and no numbers: one text.
    let all = [StyleRange { start: 0, style: 1 }];
    let numbered = shaper.shape(&mut fonts, &styled(text, &[style, larger], &all));
    let alone = shaper.shape(&mut fonts, &styled(text, &[larger], &[]));
    assert!(Arc::ptr_eq(&numbered, &alone));
    assert_eq!(shaper.stats().layouts_reused, 1);
    // And not the text in the first.
    let other = shaper.shape(&mut fonts, &styled(text, &[style], &[]));
    assert!(!Arc::ptr_eq(&numbered, &other));
    assert_eq!(shaper.stats().layouts_reused, 1);
}

#[test]
fn a_text_is_dropped_when_the_cache_fills_twice_without_it() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let style = ShapeStyle::new(&lato, 20.0);
    // Characters, not bytes: each of these is two bytes.
    let most: String = "\u{e9}\u{e9}\u{e9} ".repeat(1 << 17);
    let all_but_one = &most[..most.len() - 1];
    assert_eq!(all_but_one.chars().count(), (1 << 19) - 1);
    let single = |text| ShapeInput::single(text, &style, AnalysisOptions::default());

    // One character short of what fills it, and one more: both stay.
    let first = shaper.shape(&mut fonts, &single(all_but_one));
    let _ = shaper.shape(&mut fonts, &single("a"));
    let again = shaper.shape(&mut fonts, &single(all_but_one));
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(shaper.stats().layouts_reused, 1);

    // One more fills it: the two are from before that now, and still there.
    let _ = shaper.shape(&mut fonts, &single("b"));
    let _ = shaper.shape(&mut fonts, &single("b"));
    assert_eq!(shaper.stats().layouts_reused, 2);
    let kept = shaper.shape(&mut fonts, &single(all_but_one));
    assert_eq!(shaper.stats().layouts_reused, 3);
    assert!(Arc::ptr_eq(&first, &kept));

    // It fills again: the two shaped or used since it last did stay; the
    // one that wasn't goes.
    let _ = shaper.shape(&mut fonts, &single("c"));
    let _ = shaper.shape(&mut fonts, &single("b"));
    assert_eq!(shaper.stats().layouts_reused, 4);
    let kept = shaper.shape(&mut fonts, &single(all_but_one));
    assert_eq!(shaper.stats().layouts_reused, 5);
    assert!(Arc::ptr_eq(&first, &kept));
    let _ = shaper.shape(&mut fonts, &single("a"));
    assert_eq!(shaper.stats().layouts_reused, 5);
}

#[test]
fn a_run_s_kept_metrics_are_by_its_own_font_size_and_coordinates() {
    let (mut fonts, mut shaper, lato) = make_contexts();
    let ahem = fonts.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let styles = [ShapeStyle::new(&lato, 20.0), ShapeStyle::new(&ahem, 30.0)];
    let shaped = shaper.shape(
        &mut fonts,
        &ShapeInput {
            text: "aa bb",
            styles: &styles,
            style_ranges: &style_ranges("aa bb", &[0, 0, 0, 1, 1]),
            out_of_flow_boxes: &[],
            scale: 1.0,
            analysis: AnalysisOptions::default(),
            produce_unsafe_to_concat: false,
        },
    );
    assert_eq!(shaped.runs.len(), 2);
    let _ = fonts.take_metrics_read();
    for run in 0..2 {
        assert_eq!(
            shaped.run_metrics_kept(&mut fonts, run),
            shaped.run_metrics(run)
        );
    }
    assert_ne!(shaped.run_metrics(0), shaped.run_metrics(1));
    assert_eq!(fonts.take_metrics_read(), 2);
    for run in 0..2 {
        assert_eq!(
            shaped.run_metrics_kept(&mut fonts, run),
            shaped.run_metrics(run)
        );
    }
    assert_eq!(fonts.take_metrics_read(), 0);
    // A run past the last has none, and reads none.
    assert_eq!(
        shaped.run_metrics_kept(&mut fonts, 2),
        shaped.run_metrics(2)
    );
    assert_eq!(fonts.take_metrics_read(), 0);

    // A run under variation coordinates (as a variable font's has): its own
    // part of the text's coordinates, kept apart from the run without.
    let mut varied = ShapedText::clone(&shaped);
    varied.normalized_coords = vec![1 << 12, 1 << 13];
    varied.runs[0].normalized_coords_range = 0..1;
    varied.runs[1].normalized_coords_range = 1..2;
    let _ = varied.run_metrics_kept(&mut fonts, 0);
    let _ = varied.run_metrics_kept(&mut fonts, 1);
    assert_eq!(fonts.take_metrics_read(), 2);
    // The second run with the first's coordinates is another again.
    varied.runs[1].normalized_coords_range = 0..1;
    let _ = varied.run_metrics_kept(&mut fonts, 0);
    assert_eq!(fonts.take_metrics_read(), 0);
    let _ = varied.run_metrics_kept(&mut fonts, 1);
    assert_eq!(fonts.take_metrics_read(), 1);
}
