use std::sync::Arc;

use fontique::Blob;
use text::{
    AHEM, AnalysisOptions, FontContext, FontFamily, FontWeight, GlyphSpan, RunSpacing,
    ShapeContext, ShapeInput, ShapeStyle, ShapedText,
};

fn make_contexts() -> (FontContext, ShapeContext, Vec<text::FamilyId>) {
    let mut fonts = FontContext::new_test_fonts();
    let lato = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    (fonts, ShapeContext::new(), lato)
}

fn glyphs_summary(shaped: &ShapedText) -> Vec<(u32, i32)> {
    shaped
        .glyphs
        .iter()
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
    let indices = [0, 0, 0, 0, 1, 1, 1];
    let colored = shaper.shape(
        &mut fonts,
        &ShapeInput {
            text: "aaa bbb",
            styles: &styles,
            char_style_indices: &indices,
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
        char_style_indices: &[],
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
    let idx_a = [0, 0, 0, 0, 1, 1, 1];
    let idx_b = [0, 0, 0, 1, 1, 1, 1];
    let reused_before_bold = shaper.stats().layouts_reused;
    for indices in [&idx_a[..], &idx_b[..]] {
        let _ = shaper.shape(
            &mut fonts,
            &ShapeInput {
                text: "aaa bbb",
                styles: &styles,
                char_style_indices: indices,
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
            char_style_indices: &idx_a,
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
                char_style_indices: &[],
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
        .clusters
        .iter()
        .position(|c| c.is_inline_object())
        .expect("inline object cluster exists");
    assert_eq!(shared.clusters[obj_cluster].advance, 0.0);

    // Copy-on-write mutation leaves cached Arc untouched.
    let mut owned = Arc::clone(&shared);
    Arc::make_mut(&mut owned).set_inline_object_advance(obj_cluster, 42.0);
    assert_eq!(owned.clusters[obj_cluster].advance, 42.0);
    assert_eq!(shared.clusters[obj_cluster].advance, 0.0);

    // Tab shapes as space (non-.notdef) and can be widened via set_cluster_advance.
    let tab_input = ShapeInput::single("a\tb", &style, AnalysisOptions::default());
    let tab_shaped = shaper.shape(&mut fonts, &tab_input);
    let tab_idx = tab_shaped
        .clusters
        .iter()
        .position(|c| c.is_tab())
        .expect("tab cluster exists");
    let tab_glyphs = &tab_shaped.glyphs[tab_shaped.clusters[tab_idx].glyph_indices()];
    assert_eq!(tab_glyphs.len(), 1);
    assert_ne!(tab_glyphs[0].id, 0, "tab must not render as .notdef");

    let mut tab_owned = Arc::clone(&tab_shaped);
    Arc::make_mut(&mut tab_owned).set_cluster_advance(tab_idx, 80.0);
    assert!((tab_owned.clusters[tab_idx].advance - 80.0).abs() < 1e-3);
    assert!(
        (tab_owned.glyphs[tab_owned.clusters[tab_idx].glyph_indices().start].advance - 80.0).abs()
            < 1e-3
    );
    assert_ne!(tab_shaped.clusters[tab_idx].advance, 80.0);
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
        cluster_range: 1..4,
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
