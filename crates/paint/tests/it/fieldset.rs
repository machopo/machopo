//! A fieldset's decoration: from where its legend is over the middle of its
//! border, with a gap in the border for it.

use compositor_paint::{PaintFlags, PaintOp};
use gfx::{Color, PointF, RectF, SizeF};
use paint::{DisplayItem, DisplayItemKind, PaintArtifact};

/// The legend is 60 by 20 at 20 from the left.
const STYLE: &str = "<style>html, body { margin: 0 }
     fieldset { margin: 0; border: 4px solid blue; padding: 0 16px; width: 200px; height: 46px }
     legend { padding: 0; width: 60px; height: 20px }</style>";

const RED: Color = Color::rgb(255, 0, 0);

fn paint_at(html: &str, dsf: f32) -> PaintArtifact {
    let (view, _) = crate::page::lay_out(&format!("{STYLE}{html}"), SizeF::new(800.0, 600.0));
    let pre = paint::pre_paint(&view, &Default::default(), dsf);
    paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        &(),
        &mut Default::default(),
    )
}

fn r(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

/// The items clipped, with the polygon and what is in it.
fn cut(artifact: &PaintArtifact) -> Vec<(&DisplayItem, &[PointF], &PaintOp)> {
    let items = artifact.items.iter();
    items
        .filter_map(|item| match &item.op {
            PaintOp::DrawClipped { polygon, op } => Some((item, &polygon[..], &**op)),
            _ => None,
        })
        .collect()
}

/// Whether `polygon` has the points of `drawn`, but for `gap` and what is above
/// it.
fn is_cut_at(polygon: &[PointF], drawn: RectF, gap: RectF) -> bool {
    let [a, b, c, d, e, f, g, h] = polygon else {
        return false;
    };
    let top = drawn.y.min(gap.y);
    let goes_around =
        a.x < drawn.x && f.x > drawn.right() && a.y < top && g.y > drawn.bottom().max(gap.bottom());
    goes_around
        && (h.x, g.x) == (a.x, f.x)
        && [b.y, e.y, f.y] == [a.y; 3]
        && h.y == g.y
        && [*c, *d]
            == [
                PointF::new(gap.x, gap.bottom()),
                PointF::new(gap.right(), gap.bottom()),
            ]
        && (b.x, e.x) == (gap.x, gap.right())
}

#[test]
fn a_fieldsets_border_has_a_gap_for_its_legend() {
    let artifact = paint_at("<fieldset><legend></legend></fieldset>", 1.0);
    let cut = cut(&artifact);
    assert_eq!(cut.len(), 1);
    let (item, polygon, op) = cut[0];
    assert_eq!(item.kind, DisplayItemKind::BoxDecorationBackground);
    // From 8 down: the legend's middle is the border's.
    let border = r(0.0, 8.0, 240.0, 46.0);
    assert_eq!(item.visual_rect, border);
    assert!(matches!(op, PaintOp::DrawPath { .. }), "{op:?}");
    let gap = r(20.0, 0.0, 60.0, 20.0);
    assert!(is_cut_at(polygon, border, gap), "{polygon:?}");
}

#[test]
fn the_gap_is_where_the_legend_was_laid_out() {
    for (legend, border, gap) in [
        // Its margins are in it down, not across.
        (
            "margin: 6px 0 5px 10px",
            r(0.0, 14.0, 240.0, 40.0),
            r(30.0, 0.0, 60.0, 31.0),
        ),
        (
            "position: relative; left: 30px; top: 9px",
            r(0.0, 8.0, 240.0, 46.0),
            r(20.0, 0.0, 60.0, 20.0),
        ),
        (
            "transform: translate(9px, 9px)",
            r(0.0, 8.0, 240.0, 46.0),
            r(20.0, 0.0, 60.0, 20.0),
        ),
        // Less than the border, which is all cut.
        (
            "height: 2px",
            r(0.0, 0.0, 240.0, 54.0),
            r(20.0, 0.0, 60.0, 4.0),
        ),
        (
            "width: 60.4px; margin-left: 0.4px",
            r(0.0, 8.0, 240.0, 46.0),
            r(20.0, 0.0, 61.0, 20.0),
        ),
    ] {
        let html = format!("<fieldset><legend style='{legend}'></legend></fieldset>");
        let artifact = paint_at(&html, 1.0);
        let cut = cut(&artifact);
        assert_eq!(cut.len(), 1, "{legend}");
        assert_eq!(cut[0].0.visual_rect, border, "{legend}");
        assert!(is_cut_at(cut[0].1, border, gap), "{legend}: {:?}", cut[0].1);
    }
    // On device pixels.
    let html = "<fieldset><legend style='width: 60.4px; height: 21.4px'></legend></fieldset>";
    let artifact = paint_at(html, 2.0);
    let (item, polygon, _) = cut(&artifact)[0];
    let gap = r(20.0, 0.0, 60.5, 21.5);
    assert!(is_cut_at(polygon, item.visual_rect, gap), "{polygon:?}");
}

#[test]
fn no_gap_without_a_legend_or_its_width() {
    for contents in [
        "",
        "<legend style='float: left'></legend>",
        "<legend style='width: 0'></legend>",
    ] {
        let artifact = paint_at(&format!("<fieldset>{contents}</fieldset>"), 1.0);
        assert!(cut(&artifact).is_empty(), "{contents}");
        assert!(!artifact.items.is_empty());
    }
    // One in a legend's own box, or another box's, isn't cut either.
    let artifact = paint_at(
        "<fieldset><legend style='border: 1px solid red'></legend>
           <div style='border: 1px solid red'></div></fieldset>",
        1.0,
    );
    assert_eq!(cut(&artifact).len(), 1);
}

#[test]
fn every_part_of_the_border_has_the_gap() {
    for (border, parts) in [
        ("border-color: red green blue black", 4),
        ("border-style: dashed", 4),
        ("border-radius: 9px; border-color: red green blue black", 4),
        (
            "border-width: 4px; border-image: linear-gradient(red, blue) 1; border-image-outset: 5px",
            8,
        ),
    ] {
        let html = format!("<fieldset style='{border}'><legend></legend></fieldset>");
        let artifact = paint_at(&html, 1.0);
        let cut = cut(&artifact);
        assert_eq!(cut.len(), parts, "{border}");
        for (item, polygon, _) in cut {
            let gap = r(20.0, 0.0, 60.0, 20.0);
            assert!(
                is_cut_at(polygon, item.visual_rect, gap),
                "{border}: {polygon:?}"
            );
        }
    }
}

#[test]
fn the_background_and_shadows_are_the_borders_and_have_no_gap() {
    let html = "<fieldset style='background: red; box-shadow: 0 0 2px red, inset 0 0 2px red;
                    outline: 1px solid red'><legend></legend></fieldset>";
    let artifact = paint_at(html, 1.0);
    let border = r(0.0, 8.0, 240.0, 46.0);
    let background = artifact.items.iter().find_map(|item| match &item.op {
        PaintOp::DrawRect { rect, flags } if *flags == PaintFlags::fill(RED) => Some(*rect),
        _ => None,
    });
    assert_eq!(background, Some(border));
    let shadows: Vec<(RectF, bool)> = artifact
        .items
        .iter()
        .filter_map(|item| match &item.op {
            PaintOp::DrawShadow { clip, inside, .. } => Some((clip.rect, *inside)),
            _ => None,
        })
        .collect();
    assert_eq!(shadows, [(border, false), (border.inset(4.0), true)]);
    // The outline is around all of the box.
    let outline = artifact
        .items
        .iter()
        .find(|item| item.kind == DisplayItemKind::Outline);
    assert_eq!(
        outline.expect("one").visual_rect,
        r(-1.0, -1.0, 242.0, 56.0)
    );
}

/// A background under an opaque border with round corners stops halfway under
/// it; but it shows in the gap.
#[test]
fn the_background_shows_in_the_gap() {
    let background = |legend: &str| {
        let html =
            format!("<fieldset style='background: red; border-radius: 9px'>{legend}</fieldset>");
        let artifact = paint_at(&html, 1.0);
        let mut items = artifact.items.iter();
        items
            .find_map(|item| match &item.op {
                PaintOp::DrawRRect { rrect, flags } if *flags == PaintFlags::fill(RED) => {
                    Some(rrect.rect)
                }
                _ => None,
            })
            .expect("one")
    };
    assert_eq!(background(""), r(2.0, 2.0, 236.0, 50.0));
    assert_eq!(background("<legend></legend>"), r(0.0, 8.0, 240.0, 46.0));
}
