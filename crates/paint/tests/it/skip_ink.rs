//! The gaps in lines under and over text where its glyphs cross them
//! (`text-decoration-skip-ink`). The numbers are of Ahem at 20px on a line
//! as high: each character 20px wide, its baseline 16px down; `É` is all
//! above the baseline, `p` all below it, `X` both. An underline is 2px
//! thick, from 17px down.

use std::sync::Arc;

use compositor_paint::{ImageFilter, PaintOp, PaintStyle};
use gfx::Color;
use layout::{BoxFragment, GlyphInk};
use paint::{DisplayItem, DisplayItemKind, PaintArtifact};

use crate::page::Page;

const RED: Color = Color::rgb(255, 0, 0);

/// `html` laid out.
fn lay_out(html: &str) -> Arc<BoxFragment> {
    let html = format!(
        "<style>html, body {{ margin: 0 }} div {{ font: 20px/1 Ahem; color: red }}</style>{html}"
    );
    Page::new(&html).lay_out(gfx::SizeF::new(800.0, 600.0))
}

fn paint_with(view: &Arc<BoxFragment>, dsf: f32, glyph_ink: &mut GlyphInk) -> PaintArtifact {
    let pre = paint::pre_paint(view, &Default::default(), dsf);
    paint::paint(view, &pre, layout::document_size(view), &(), glyph_ink)
}

/// The lines drawn in `html`, in paint order.
fn lines_at(html: &str, dsf: f32) -> Vec<DisplayItem> {
    paint_with(&lay_out(html), dsf, &mut GlyphInk::default())
        .items
        .into_iter()
        .filter(|item| item.kind == DisplayItemKind::TextDecoration)
        .collect()
}

fn lines(style: &str, text: &str) -> Vec<DisplayItem> {
    lines_at(&format!("<div style='{style}'>{text}</div>"), 1.0)
}

/// Each line's rect: left, top, right, bottom.
fn rects(items: &[DisplayItem]) -> Vec<(f32, f32, f32, f32)> {
    items
        .iter()
        .map(|item| {
            let PaintOp::DrawRect { rect, .. } = &item.op else {
                panic!("{:?}", item.op)
            };
            assert_eq!(item.visual_rect, *rect);
            (rect.x, rect.y, rect.right(), rect.bottom())
        })
        .collect()
}

/// What of a line drawn through a clip shows, each part's left and right,
/// all as high as what it may touch; and the line itself.
fn parts(item: &DisplayItem) -> (Vec<(f32, f32)>, &PaintOp) {
    let PaintOp::DrawClipped { polygon, op } = &item.op else {
        panic!("{:?}", item.op)
    };
    let (top, bottom) = (item.visual_rect.y, item.visual_rect.bottom());
    // Alone it is a rect; each of more goes back to where it began.
    let corners = if polygon.len() == 4 { 4 } else { 5 };
    let parts: Vec<(f32, f32)> = polygon
        .chunks(corners)
        .map(|part| {
            let (left, right) = (part[0].x, part[1].x);
            let corners = [(left, top), (right, top), (right, bottom), (left, bottom)];
            let part: Vec<(f32, f32)> = part.iter().map(|p| (p.x, p.y)).collect();
            assert_eq!(part[..4], corners);
            assert!(part.len() == 4 || part[4] == corners[0]);
            (left, right)
        })
        .collect();
    assert_eq!(item.visual_rect.x, parts[0].0);
    assert_eq!(item.visual_rect.right(), parts[parts.len() - 1].1);
    (parts, op)
}

/// An underline stops as far before a glyph that crosses it as it is thick,
/// at most 13px, and goes on as far after; nothing of it is left between
/// two such glyphs, and none at all under text that is all of them.
#[test]
fn an_underline_stops_around_the_glyphs_that_cross_it() {
    let under = |style: &str, text: &str| {
        rects(&lines(
            &format!("text-decoration: underline; {style}"),
            text,
        ))
    };
    assert_eq!(under("", "ÉÉ"), [(0.0, 17.0, 40.0, 19.0)]);
    assert_eq!(
        under("", "ÉpÉ"),
        [(0.0, 17.0, 18.0, 19.0), (42.0, 17.0, 60.0, 19.0)]
    );
    assert_eq!(under("", "Ép"), [(0.0, 17.0, 18.0, 19.0)]);
    assert_eq!(under("", "pÉ"), [(22.0, 17.0, 40.0, 19.0)]);
    assert_eq!(
        under("", "ÉppÉXÉ"),
        [
            (0.0, 17.0, 18.0, 19.0),
            (62.0, 17.0, 78.0, 19.0),
            (102.0, 17.0, 120.0, 19.0)
        ]
    );
    assert_eq!(under("", "Xp"), []);
    // As thick as it is: 6px, and no more than 13 for 20.
    assert_eq!(
        under("text-decoration-thickness: 6px", "ÉpÉ"),
        [(0.0, 19.0, 14.0, 25.0), (46.0, 19.0, 60.0, 25.0)]
    );
    assert_eq!(
        under(
            "text-decoration-thickness: 20px; text-underline-offset: 0px",
            "ÉpÉ"
        ),
        [(0.0, 16.0, 7.0, 36.0), (53.0, 16.0, 60.0, 36.0)]
    );
    // A gap wider than what is between two: none of it.
    assert_eq!(
        under(
            "text-decoration-thickness: 10px; text-underline-offset: 0px",
            "pÉpÉ"
        ),
        [(70.0, 16.0, 80.0, 26.0)]
    );
}

/// The gaps are where the glyphs are on the page: in a block moved right,
/// after other text on the line, and in what is left of a text cut at its
/// start.
#[test]
fn gaps_are_where_the_glyphs_are_on_the_page() {
    let under = |style: &str, text: &str| -> Vec<(f32, f32)> {
        let style = format!("text-decoration: underline; {style}");
        let drawn = rects(&lines(&style, text));
        drawn.iter().map(|rect| (rect.0, rect.2)).collect()
    };
    assert_eq!(
        under("margin-left: 33px", "ÉpÉ"),
        [(33.0, 51.0), (75.0, 93.0)]
    );
    assert_eq!(
        under("margin-left: 33px", "É<b style='font-weight: 400'>ÉpÉ</b>"),
        [(33.0, 53.0), (53.0, 71.0), (95.0, 113.0)]
    );
    // The last four show, from 50px, and the ellipsis left of them.
    let cut = "margin-left: 30px; width: 100px; white-space: nowrap; overflow: hidden; \
               text-overflow: ellipsis; direction: rtl";
    assert_eq!(under(cut, "pppÉÉpÉÉ"), [(50.0, 68.0), (92.0, 130.0)]);
}

/// A glyph is in a line's way that reaches more than half a pixel into it:
/// `p` ends a fifth of the font size below the baseline.
#[test]
fn a_glyph_half_a_pixel_into_a_line_isnt_in_its_way() {
    let cut = |size: &str, offset: &str| {
        let style = format!(
            "font-size: {size}; text-decoration: underline 2px; text-underline-offset: {offset}"
        );
        lines(&style, "\u{A0}p\u{A0}").len() == 2
    };
    // 3.6px, and 3.4, into a line from 3px down.
    assert!(cut("18px", "3px"));
    assert!(!cut("17px", "3px"));
    assert!(!cut("18px", "4px"));
    // One that ends a pixel below the baseline, where `p` starts, and one
    // that ends at it.
    assert!(cut("18px", "-1px"));
    assert!(!cut("18px", "-2px"));
}

/// `none` cuts nothing, `all` at every glyph, `auto` not at characters that
/// would leave nothing of the line (a slash, a low line, an ideograph). The
/// value is the text's own, not the decorated box's, and each text's gaps
/// are its own glyphs'.
#[test]
fn the_text_says_what_is_skipped() {
    let under = |style: &str, text: &str| {
        let drawn = rects(&lines(
            &format!("text-decoration: underline; {style}"),
            text,
        ));
        drawn.iter().map(|r| (r.0, r.2)).collect::<Vec<_>>()
    };
    let (none, all) = (
        "text-decoration-skip-ink: none",
        "text-decoration-skip-ink: all",
    );
    assert_eq!(under(none, "ÉpÉ"), [(0.0, 60.0)]);
    assert_eq!(under(all, "ÉpÉ"), [(0.0, 18.0), (42.0, 60.0)]);
    assert_eq!(under("", "_/É"), [(0.0, 60.0)]);
    assert_eq!(under("", "_É中"), [(0.0, 60.0)]);
    assert_eq!(under("", "_ÉpÉ"), [(0.0, 38.0), (62.0, 80.0)]);
    assert_eq!(under(all, "_É_"), [(22.0, 38.0)]);
    // A box in the decorated one says it of its own text, which is a run
    // of its own: what is around a glyph of the next one isn't cut.
    let inner = |value: &str| format!("ÉpÉ<b style='text-decoration-skip-ink: {value}'>p</b>É");
    let after = [(0.0, 18.0), (42.0, 60.0), (80.0, 100.0)];
    assert_eq!(under("", &inner("auto")), after);
    assert_eq!(
        under("", &inner("none")),
        [after[0], after[1], (60.0, 80.0), after[2]]
    );
    assert_eq!(under(none, &inner("auto")), [(0.0, 60.0), (80.0, 100.0)]);
}

/// An overline is cut as an underline is, where a glyph reaches above the
/// text; a line through the text isn't, which crosses all of it.
#[test]
fn an_overline_is_cut_and_a_line_through_isnt() {
    // Lato's circumflex on a `W`, above Ahem's ascent.
    let style = "font-family: Ahem, Lato; text-decoration-thickness: 1px";
    let over = |more: &str| {
        lines(
            &format!("{style}; text-decoration-line: overline; {more}"),
            "X\u{174}X",
        )
    };
    let whole = rects(&over("text-decoration-skip-ink: none"));
    let [(left, top, right, bottom)] = whole[..] else {
        panic!("{whole:?}")
    };
    assert_eq!((left, top, bottom), (0.0, -1.0, 0.0));
    let cut = rects(&over(""));
    let [first, second] = cut[..] else {
        panic!("{cut:?}")
    };
    assert_eq!((first.0, second.2), (0.0, right));
    assert!(first.2 > 20.0 && second.0 < right - 20.0, "{cut:?}");
    assert!(second.0 - first.2 < 12.0, "{cut:?}");
    // The second of a double one is above the first: as far as it reaches,
    // both are cut.
    assert_eq!(over("text-decoration-style: double").len(), 4);

    assert_eq!(
        rects(&lines("text-decoration: line-through", "XpX")),
        [(0.0, 10.0, 60.0, 12.0)]
    );
}

/// Both lines of a `double` one are cut where a glyph crosses either, or is
/// between them.
#[test]
fn both_of_a_double_line_are_cut_as_one() {
    let double = |offset: &str| {
        rects(&lines(
            &format!("text-decoration: underline double; text-underline-offset: {offset}"),
            "\u{A0}p\u{A0}",
        ))
    };
    assert_eq!(
        double("auto"),
        [
            (0.0, 17.0, 18.0, 19.0),
            (42.0, 17.0, 60.0, 19.0),
            (0.0, 20.0, 18.0, 22.0),
            (42.0, 20.0, 60.0, 22.0)
        ]
    );
    // The first is above `p`, the second in it; then both are below it.
    assert_eq!(double("-3px").len(), 4);
    assert_eq!(double("5px").len(), 2);
}

/// The dashes, dots and waves are where they would be, and what shows of
/// them is what the gaps leave: as far as a line of their kind reaches up
/// and down.
#[test]
fn dashes_and_waves_are_cut_through_a_clip() {
    for style in ["dotted", "dashed", "wavy", "dotted 6px", "dashed 5px"] {
        let drawn = |more: &str, text: &str| {
            lines(&format!("text-decoration: underline {style}; {more}"), text)
        };
        let around = match style {
            "dotted 6px" => 6.0,
            "dashed 5px" => 5.0,
            _ => 2.0,
        };
        let whole = drawn("text-decoration-skip-ink: none", "ÉpÉpÉ");
        let whole = match &whole[..] {
            [item] => match &item.op {
                PaintOp::DrawClipped { op, .. } => &**op,
                op => op,
            },
            items => panic!("{items:?}"),
        };
        let cut = drawn("", "ÉpÉpÉ");
        assert_eq!(cut.len(), 1, "{style}");
        let (showing, op) = parts(&cut[0]);
        assert_eq!(
            showing,
            [
                (0.0, 20.0 - around),
                (40.0 + around, 60.0 - around),
                (80.0 + around, 100.0)
            ],
            "{style}"
        );
        // The same line, not three with dashes of their own; none of it is
        // above what shows, or below.
        assert_eq!(op, whole, "{style}");
        if let PaintOp::DrawLine { p0, flags, .. } = op {
            let PaintStyle::Stroke { width } = flags.style else {
                panic!("{flags:?}")
            };
            let shows = cut[0].visual_rect;
            assert_eq!(
                (shows.y, shows.bottom()),
                (p0.y - width / 2.0, p0.y + width / 2.0),
                "{style}"
            );
        }
        assert_eq!(parts(&drawn("", "Ép")[0]).0, [(0.0, 20.0 - around)]);
        assert_eq!(drawn("", "pX"), []);
        // Below all glyphs, by as little as the style takes.
        let below = drawn("text-underline-offset: 20px", "ÉpÉ");
        assert_eq!(below.len(), 1);
        if style != "wavy" {
            assert!(matches!(below[0].op, PaintOp::DrawLine { .. }), "{style}");
        }
    }
}

/// How far up and down a line of each style is looked for glyphs in: a
/// stroke around the whole pixel its middle is snapped to, a wave as far as
/// its curve goes, two lines from the first to the second.
#[test]
fn a_line_reaches_as_far_as_its_style_draws() {
    // The least and the most a line is moved below the baseline, by whole
    // pixels, for `p`, the 4px under it, to be in its way.
    let reach = |style: &str| {
        let cut: Vec<i32> = (-20..20)
            .filter(|offset| {
                let style = format!(
                    "text-decoration: underline {style}; text-underline-offset: {offset}px"
                );
                lines(&style, "\u{A0}p")
                    .iter()
                    .all(|line| line.visual_rect.right() < 40.0)
            })
            .collect();
        assert!(cut.windows(2).all(|two| two[0] + 1 == two[1]), "{style}");
        (cut[0], cut[cut.len() - 1])
    };
    assert_eq!(reach("solid 1px"), (0, 3));
    assert_eq!(reach("solid 3px"), (-2, 3));
    assert_eq!(reach("double 3px"), (-6, 3));
    // From half a pixel above the middle.
    assert_eq!(reach("dotted 1px"), (1, 3));
    // Its middle a pixel and a half down, taken as one.
    assert_eq!(reach("dashed 3px"), (-1, 3));
    // Its middle 4px down, its curve 4.5px either way of half a pixel
    // below that.
    assert_eq!(reach("wavy 3px"), (-9, 4));
}

/// Glyphs drawn back over those before them, and past where the line ends:
/// it is what is left between all their gaps, wherever they come.
#[test]
fn gaps_are_in_any_order() {
    let under = |text: &str| {
        let style = "text-decoration: underline; white-space: pre; word-spacing: -100px";
        rects(&lines(style, text))
    };
    // Five characters, the space 80px back, and one from 20px on: 40px.
    assert_eq!(under("ÉÉÉÉÉ É"), [(0.0, 17.0, 40.0, 19.0)]);
    assert_eq!(under("ÉÉÉÉp p"), [(0.0, 17.0, 18.0, 19.0)]);
    // The gap is past the line's end, which stays where it is.
    assert_eq!(under("ÉÉÉÉp É"), [(0.0, 17.0, 40.0, 19.0)]);
}

/// Where a line goes is counted from the text's top, a whole number of
/// device pixels above its baseline: of an ascent of 18.4px, 18.
#[test]
fn lines_are_placed_by_a_whole_ascent() {
    let through = lines("font-size: 23px; text-decoration: line-through 1px", "É");
    // Two thirds of 18 below the top, less half its thickness, rounded.
    assert_eq!(rects(&through), [(0.0, 12.0, 23.0, 13.0)]);
}

/// At two device pixels to one, a gap ends at a device pixel, as far from
/// the glyph as the line is thick on the screen.
#[test]
fn gaps_end_at_device_pixels() {
    let drawn = lines_at(
        "<div style='text-decoration: underline 1.5px; font-size: 19.1px'>ÉpÉ</div>",
        2.0,
    );
    let drawn = rects(&drawn);
    // `p` from 38.2 to 76.4 device pixels, the line 3 thick.
    assert_eq!(
        drawn.iter().map(|r| (r.0, r.2)).collect::<Vec<_>>(),
        [(0.0, 17.5), (39.5, 57.5)]
    );
    // One 13 device pixels thick has the most around: 26 thick here.
    let thick = lines_at(
        "<div style='text-decoration: underline 13px; text-underline-offset: 0px'>ÉpÉ</div>",
        2.0,
    );
    assert_eq!(rects(&thick)[0].2, 20.0 - 6.5);
}

/// A shadow is that of the line with its gaps, moved: one with sharp edges
/// of each part; a blurred one of all of them in a layer that is blurred,
/// so that it fades into the gaps.
#[test]
fn shadows_have_the_lines_gaps() {
    let shadows = |decoration: &str, text: &str, shadow: &str| -> Vec<DisplayItem> {
        lines(
            &format!("text-decoration: {decoration}; text-shadow: {shadow}"),
            text,
        )
    };
    let sharp = shadows("underline", "ÉpÉ", "lime 5px 30px");
    assert_eq!(
        rects(&sharp),
        [
            (5.0, 47.0, 23.0, 49.0),
            (47.0, 47.0, 65.0, 49.0),
            (0.0, 17.0, 18.0, 19.0),
            (42.0, 17.0, 60.0, 19.0)
        ]
    );
    let lime = Color::rgb(0, 255, 0);
    for (decoration, count) in [
        ("underline", 2),
        ("underline dotted", 1),
        ("underline wavy", 1),
    ] {
        let drawn = shadows(decoration, "ÉpÉ", "lime 5px 30px 4px");
        assert_eq!(drawn.len(), 1 + count, "{decoration}");
        let PaintOp::DrawRecord { record, size, dst } = &drawn[0].op else {
            panic!("{:?}", drawn[0].op)
        };
        assert_eq!((*size, *dst), (dst.size(), drawn[0].visual_rect));
        // Around the parts moved, by three times half the radius.
        let around = drawn[1..]
            .iter()
            .map(|item| item.visual_rect)
            .reduce(|a, b| a.union(&b))
            .expect("the line")
            .offset(5.0, 30.0)
            .inset(-6.0);
        assert_eq!(*dst, around, "{decoration}");
        let ops = record.ops();
        let [
            PaintOp::Translate { dx, dy },
            PaintOp::SaveLayer {
                bounds: None,
                flags,
            },
            cast @ ..,
            PaintOp::Restore,
        ] = ops
        else {
            panic!("{ops:?}")
        };
        assert_eq!((*dx, *dy), (-dst.x, -dst.y));
        assert_eq!(flags.alpha, 1.0);
        assert_eq!(flags.image_filter, Some(ImageFilter::Blur { sigma: 2.0 }));
        // The lines as they are, moved, in its color, themselves sharp.
        assert_eq!(cast.len(), count);
        for (cast, line) in cast.iter().zip(&drawn[1..]) {
            assert_eq!(left_top_of(cast), {
                let (x, y) = left_top_of(&line.op);
                (x + 5.0, y + 30.0)
            });
            let flags = flags_of(cast);
            assert_eq!((flags.color, flags.blur), (lime, 0.0));
            assert_eq!(flags_of(&line.op).color, RED);
        }
    }
    // A line drawn whole is blurred by itself, as text is.
    let whole = shadows("underline", "ÉÉ", "lime 5px 30px 4px");
    assert_eq!(whole.len(), 2);
    assert!(matches!(whole[0].op, PaintOp::DrawRect { .. }));
    assert_eq!(flags_of(&whole[0].op).blur, 2.0);
    // One that doesn't show isn't drawn; nor that of no line.
    assert_eq!(shadows("underline", "ÉpÉ", "transparent 0 0 4px").len(), 2);
    assert_eq!(shadows("underline", "pp", "lime 0 0 4px"), []);
}

fn flags_of(op: &PaintOp) -> &compositor_paint::PaintFlags {
    match op {
        PaintOp::DrawClipped { op, .. } => flags_of(op),
        PaintOp::DrawRect { flags, .. }
        | PaintOp::DrawLine { flags, .. }
        | PaintOp::DrawPath { flags, .. } => flags,
        op => panic!("{op:?}"),
    }
}

fn left_top_of(op: &PaintOp) -> (f32, f32) {
    match op {
        PaintOp::DrawClipped { polygon, .. } => (polygon[0].x, polygon[0].y),
        PaintOp::DrawRect { rect, .. } => (rect.x, rect.y),
        op => panic!("{op:?}"),
    }
}

/// Where a line crosses a glyph is found once, however many lines are at the
/// same place under the same glyph, wherever they are on the page, and is
/// there for the next paint; text with no line that skips it asks for
/// nothing.
#[test]
fn crossings_are_found_once() {
    let mut glyph_ink = GlyphInk::default();
    let mut found = |view: &Arc<BoxFragment>, dsf: f32| {
        paint_with(view, dsf, &mut glyph_ink);
        glyph_ink.take_crossings_measured()
    };
    let none = lay_out(
        "<div>XpX</div><div style='text-decoration: line-through'>XpX</div>\
         <div style='text-decoration: underline; text-decoration-skip-ink: none'>XpX</div>",
    );
    assert_eq!(found(&none, 1.0), 0);
    let line = "<div style='text-decoration: underline'>ÉpÉp</div>";
    let twice = lay_out(&format!("{line}<div style='height: 33.3px'></div>{line}"));
    assert_eq!(found(&twice, 1.0), 1);
    assert_eq!(found(&twice, 1.0), 0);
    // The line is at another place, for the glyph, on another screen.
    assert_eq!(found(&twice, 3.0), 1);
}
