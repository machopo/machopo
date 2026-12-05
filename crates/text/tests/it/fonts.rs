use std::sync::Arc;

use fontique::{Blob, FontInfoOverride};
use text::{
    AHEM, Attributes, BaseDirection, FontContext, FontFamily, FontWeight, LATO, ShapeContext,
    ShapeStyle, font_has_usable_em, gfx_font_metrics, needs_synthetic_bold, scaled_metrics,
    selected_font_metrics, shape_line,
};

/// Returns a copy of `LATO` with its `head.unitsPerEm` patched to `upem` (if
/// `Some`), or with the `head` table tag renamed (if `rename_head`).
fn patched_lato(upem: Option<u16>, rename_head: bool) -> Vec<u8> {
    let mut data = LATO.to_vec();
    let num_tables = usize::from(u16::from_be_bytes([data[4], data[5]]));
    let record = (0..num_tables)
        .map(|i| 12 + i * 16)
        .find(|&r| &data[r..r + 4] == b"head")
        .expect("Lato has a head table");
    if rename_head {
        data[record..record + 4].copy_from_slice(b"hea_");
        return data;
    }
    if let Some(upem) = upem {
        let offset = u32::from_be_bytes(data[record + 8..record + 12].try_into().unwrap()) as usize;
        data[offset + 18..offset + 20].copy_from_slice(&upem.to_be_bytes());
    }
    data
}

#[test]
fn font_without_em_or_head_is_left_out() {
    let valid = patched_lato(None, false);
    let patched_ok = patched_lato(Some(1000), false);
    let zero_em = patched_lato(Some(0), false);
    let no_head = patched_lato(None, true);

    assert!(font_has_usable_em(&valid, 0));
    assert!(font_has_usable_em(&patched_ok, 0));
    assert!(!font_has_usable_em(&zero_em, 0));
    assert!(!font_has_usable_em(&no_head, 0));

    let count_registered = |bytes: Vec<u8>| -> usize {
        let mut cx = FontContext::new_empty();
        cx.register_fonts(Blob::new(Arc::new(bytes)), None)
            .iter()
            .map(|(_, faces)| faces.len())
            .sum()
    };

    assert_eq!(count_registered(valid), 1);
    assert_eq!(count_registered(patched_ok), 1);
    assert_eq!(count_registered(zero_em), 0);
    assert_eq!(count_registered(no_head), 0);
}

#[test]
fn primary_font_fast_path_serves_covered_clusters_without_fallback_query() {
    let mut fonts = FontContext::new_test_fonts();
    let lato = fonts.resolve_families_direct(&[FontFamily::named("Lato")]);
    assert_eq!(lato.len(), 1);

    let mut shaper = ShapeContext::new();
    // Disable word cache so every cluster visits FontSelector.
    shaper.set_shape_words(false);
    let style = ShapeStyle::new(&lato, 16.0);
    let _ = shape_line(
        &mut fonts,
        &mut shaper,
        "Hello world",
        BaseDirection::Ltr,
        &style,
        1.0,
    );
    let stats = shaper.stats();
    assert_eq!(stats.primary_font_hits, 11);
    assert_eq!(stats.fallback_font_queries, 0);

    // Characters missing from Ahem trigger fallback queries to Lato.
    shaper.reset_stats();
    let ahem_then_lato =
        fonts.resolve_families_direct(&[FontFamily::named("Ahem"), FontFamily::named("Lato")]);
    assert_eq!(ahem_then_lato.len(), 2);
    let fallback_style = ShapeStyle::new(&ahem_then_lato, 16.0);
    // U+20AC (€) is in Lato but not Ahem.
    let line = shape_line(
        &mut fonts,
        &mut shaper,
        "A\u{20AC}B",
        BaseDirection::Ltr,
        &fallback_style,
        1.0,
    );
    assert_eq!(line.runs.len(), 3);
    let stats = shaper.stats();
    assert_eq!(stats.primary_font_hits, 2);
    assert_eq!(stats.fallback_font_queries, 1);
}

#[test]
fn metrics_and_synthetic_bold_match_expected_values() {
    // Lato Medium: OS/2 typo ascender 1974, descender -426, upem 2000.
    let m = gfx_font_metrics(LATO, 0, 40.0);
    assert!((m.ascent - 39.48).abs() < 1e-3, "ascent={}", m.ascent);
    assert!((m.descent - 8.52).abs() < 1e-3, "descent={}", m.descent);
    // Normalized to 1em (40px) and rounded to 1/64px: 32.90625 and 7.09375.
    assert_eq!((m.typo_ascent, m.typo_descent), (32.90625, 7.09375));

    // Ahem: ascent 800, descent 200, upem 1000 -> at 20px: 16.0 and 4.0.
    let ahem = scaled_metrics(AHEM, 0, 20.0, &[]);
    assert!((ahem.ascent - 16.0).abs() < 1e-3);
    assert!((ahem.descent - 4.0).abs() < 1e-3);

    // Synthetic bold threshold: Lato Medium has weight 500, so >= 600 asks for
    // synthetic bold while 400 / 500 do not.
    assert!(!needs_synthetic_bold(400.0, LATO, 0));
    assert!(!needs_synthetic_bold(500.0, LATO, 0));
    assert!(needs_synthetic_bold(700.0, LATO, 0));
    assert!(needs_synthetic_bold(600.0, AHEM, 0));
    assert!(!needs_synthetic_bold(599.0, AHEM, 0));

    // Zero or negative font size must return zero default metrics (no negative
    // scaling or zero-valued optional metrics).
    let zero = scaled_metrics(LATO, 0, 0.0, &[]);
    assert_eq!(zero, text::ScaledMetrics::default());
    let neg = scaled_metrics(AHEM, 0, -10.0, &[]);
    assert_eq!(neg, text::ScaledMetrics::default());
    let mut cx = FontContext::new_test_fonts();
    let ahem_ids = cx.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let face = cx
        .first_available_font(&ahem_ids, Attributes::default())
        .expect("Ahem resolves");
    let zero_sel = selected_font_metrics(&face, 0.0, &[]);
    assert_eq!(zero_sel, text::ScaledMetrics::default());
    let neg_sel = selected_font_metrics(&face, -10.0, &[]);
    assert_eq!(neg_sel, text::ScaledMetrics::default());
}

fn bold() -> Attributes {
    Attributes {
        weight: FontWeight::BOLD,
        ..Attributes::default()
    }
}

#[test]
fn the_first_available_font_is_looked_for_once_for_its_families_and_attributes() {
    let mut cx = FontContext::new_test_fonts();
    let ahem = cx.resolve_families_direct(&[FontFamily::named("Ahem")]);
    let lato = cx.resolve_families_direct(&[FontFamily::named("Lato")]);
    let ahem_then_lato = [ahem[0], lato[0]];
    let lato_then_ahem = [lato[0], ahem[0]];
    let regular = Attributes::default();
    assert_eq!(cx.take_first_available_queries(), 0);

    let first = cx.first_available_font(&ahem, regular).unwrap();
    assert_eq!(first.family, ahem[0]);
    assert_eq!(cx.take_first_available_queries(), 1);
    let again = cx.first_available_font(&ahem, regular).unwrap();
    assert!(again.same_face(&first) && again.family == first.family);
    assert_eq!(cx.take_first_available_queries(), 0);

    // Other families and other attributes are looked for themselves, each
    // once.
    let of_lato = cx.first_available_font(&lato, regular).unwrap();
    let of_lato_bold = cx.first_available_font(&lato, bold()).unwrap();
    assert_eq!((of_lato.family, of_lato_bold.family), (lato[0], lato[0]));
    // A list that starts with another's family, and one with its families
    // the other way around, are lists of their own.
    let of_both = cx.first_available_font(&ahem_then_lato, regular).unwrap();
    let of_both_reversed = cx.first_available_font(&lato_then_ahem, regular).unwrap();
    assert_eq!(of_both.family, ahem[0]);
    assert_eq!(of_both_reversed.family, lato[0]);
    // No font is an answer kept as well.
    assert!(cx.first_available_font(&[], regular).is_none());
    assert_eq!(cx.take_first_available_queries(), 5);

    assert!(cx.first_available_font(&[], regular).is_none());
    for (families, attrs, found) in [
        (&ahem[..], regular, &first),
        (&lato[..], regular, &of_lato),
        (&lato[..], bold(), &of_lato_bold),
        (&ahem_then_lato[..], regular, &of_both),
        (&lato_then_ahem[..], regular, &of_both_reversed),
    ] {
        let kept = cx.first_available_font(families, attrs).unwrap();
        assert!(kept.same_face(found) && kept.family == found.family);
    }
    assert_eq!(cx.take_first_available_queries(), 0);
}

#[test]
fn the_first_available_font_is_looked_for_again_once_the_fonts_change() {
    let mut cx = FontContext::new_empty();
    let named = |weight| FontInfoOverride {
        family_name: Some("Made"),
        weight: Some(weight),
        ..FontInfoOverride::default()
    };
    cx.register_fonts(Blob::new(Arc::new(LATO)), Some(named(FontWeight::NORMAL)));
    let made = cx.resolve_families_direct(&[FontFamily::named("Made")]);
    let regular = cx.first_available_font(&made, bold()).unwrap();
    assert!(regular.synthesis.embolden());
    assert_eq!(cx.take_first_available_queries(), 1);

    // A bold face of the same family comes: the answer kept is of the fonts
    // as they were, and the family has a better one now.
    let bold_face = Blob::new(Arc::new(patched_lato(Some(1000), false)));
    let bold_id = bold_face.id();
    cx.register_fonts(bold_face, Some(named(FontWeight::BOLD)));
    assert_eq!(
        cx.resolve_families_direct(&[FontFamily::named("Made")]),
        made
    );
    let now = cx.first_available_font(&made, bold()).unwrap();
    assert_eq!(now.blob.id(), bold_id);
    assert!(!now.synthesis.embolden());
    assert_eq!(cx.take_first_available_queries(), 1);

    // So many are kept, and then none of them: the next is looked for again.
    let regular_attrs = Attributes::default();
    cx.first_available_font(&made, regular_attrs).unwrap();
    assert_eq!(cx.take_first_available_queries(), 1);
    for weight in 0..1022u16 {
        let attrs = Attributes {
            weight: FontWeight::new(f32::from(weight) + 1000.0),
            ..Attributes::default()
        };
        cx.first_available_font(&made, attrs).unwrap();
    }
    assert_eq!(cx.take_first_available_queries(), 1022);
    cx.first_available_font(&made, regular_attrs).unwrap();
    assert_eq!(cx.take_first_available_queries(), 0);
    let one_more = Attributes {
        weight: FontWeight::new(3000.0),
        ..Attributes::default()
    };
    cx.first_available_font(&made, one_more).unwrap();
    cx.first_available_font(&made, regular_attrs).unwrap();
    assert_eq!(cx.take_first_available_queries(), 2);
    // Starting over is counting from none: these two stay.
    cx.first_available_font(&made, one_more).unwrap();
    cx.first_available_font(&made, regular_attrs).unwrap();
    assert_eq!(cx.take_first_available_queries(), 0);
}
