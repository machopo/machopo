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

/// Its contents under a legend are clipped, inside its corners, and scroll in
/// the box below the legend; the legend, and a `local` background, don't.
#[test]
fn what_is_below_the_legend_scrolls_and_the_legend_does_not() {
    let html = format!(
        "{STYLE}<fieldset id=f style='background: red local; border-radius: 9px; overflow: auto'>
           <legend id=l style='background: lime'></legend>
           <p id=a style='margin: 0; height: 90px; background: blue'></p></fieldset>"
    );
    let (view, ids) = crate::page::lay_out(&html, SizeF::new(800.0, 600.0));
    let scrolled = [(ids["f"], PointF::new(0.0, 10.0))].into_iter().collect();
    let pre = paint::pre_paint(&view, &scrolled, 1.0);
    let nodes: Vec<_> = pre.trees.scroll.iter().flatten().collect();
    let [node] = nodes[..] else {
        panic!("{nodes:?}");
    };
    assert_eq!(node.element, ids["f"]);
    // 4 and 46 and 4 high, less the legend's 20 and the border below.
    let port = r(4.0, 20.0, 232.0, 30.0);
    assert_eq!((node.container, node.border_box), (port, port));
    assert_eq!(node.contents, SizeF::new(232.0, 90.0));
    let clip = &pre.trees.clip[node.overflow_clip.0];
    assert_eq!(clip.rect, Some(port));
    assert_eq!(clip.radii, [SizeF::new(9.0, 9.0); 4]);

    // Where each is, and whether the clip cuts it.
    let at = |id: &str| paint::element_bounds(&view, &pre, ids[id]);
    assert_eq!(at("l"), Some(r(20.0, 0.0, 60.0, 20.0)));
    assert_eq!(at("a"), Some(r(20.0, 10.0, 200.0, 90.0)));
    let hit = |x, y| {
        let hit = paint::hit_test(&view, &pre, PointF::new(x, y));
        let id = ids.iter().find(|(_, id)| Some(**id) == hit.node);
        (id.map(|(name, _)| name.as_str()), hit.scroll.is_some())
    };
    assert_eq!(hit(30.0, 15.0), (Some("l"), false));
    assert_eq!(hit(30.0, 25.0), (Some("a"), true));
    // Its padding scrolls it, its border and what shows beside the legend don't.
    assert_eq!(hit(10.0, 40.0), (Some("f"), true));
    assert_eq!(hit(2.0, 40.0), (Some("f"), false));
    assert_eq!(hit(100.0, 15.0), (Some("f"), false));

    // The background is where the border is, not in what scrolls.
    let document = layout::document_size(&view);
    let artifact = paint::paint(&view, &pre, document, &(), &mut Default::default());
    let under = artifact.chunks.iter().find(|chunk| {
        artifact.items[chunk.items.clone()].iter().any(|item| {
            matches!(&item.op, PaintOp::DrawRRect { flags, .. } if *flags == PaintFlags::fill(RED))
        })
    });
    let state = under.expect("a background").state;
    assert_ne!(state.transform, node.scroll_translation);
    assert_ne!(state.clip, node.overflow_clip);
}

/// The box a fieldset scrolls in is no element's, but keeps its nodes as what is
/// in it changes; and each fieldset's has its own.
#[test]
fn the_box_that_scrolls_keeps_its_nodes() {
    let html = ["a", "b"].map(|id| {
        format!(
            "<fieldset style='overflow: auto; contain: paint'><legend></legend>
               <p id={id} style='height: 90px'></p></fieldset>"
        )
    });
    let mut page = crate::page::Page::new(&format!("{STYLE}{}", html.concat()));
    let viewport = SizeF::new(800.0, 600.0);
    let mut previous = None;
    let mut nodes = Vec::new();
    for height in [70, 80] {
        page.change(|cx, document| {
            for id in ["a", "b"] {
                let p = crate::page::find(cx, document, id);
                cx.set_attribute(p, "style", &format!("height: {height}px"));
            }
        });
        let view = page.tree.layout(viewport, &mut page.text);
        let (scroll, sticky, frames) = Default::default();
        let at = PointF::new(0.0, 0.0);
        let pre = paint::pre_paint_frame_tree(&view, &scroll, &sticky, &frames, 1.0, at, previous);
        let scrolls = pre.trees.scroll.iter().enumerate();
        nodes.push(
            scrolls
                .filter_map(|(id, node)| {
                    let node = node.as_ref()?;
                    Some((id, node.scroll_translation, node.overflow_clip))
                })
                .collect::<Vec<_>>(),
        );
        previous = Some(pre);
    }
    assert_eq!(nodes[0].len(), 2);
    assert_eq!(nodes[0], nodes[1]);
}
