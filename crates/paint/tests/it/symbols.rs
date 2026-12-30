//! Counters' symbols: the shape each is drawn as, where layout put it.

use compositor_paint::{PaintFlags, PaintOp};
use gfx::{Color, PathElement, PointF, RRectF, RectF, SizeF};
use paint::{DisplayItem, DisplayItemKind, PaintArtifact};

const STYLE: &str = "<style>html, body { margin: 0 } body { font: 20px/1 Ahem; color: blue }\
     ul { margin: 0; padding: 0 100px; width: 200px }</style>";

const BLUE: Color = Color::rgb(0, 0, 255);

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

fn symbols(artifact: &PaintArtifact) -> Vec<&DisplayItem> {
    let items = artifact.items.iter();
    items
        .filter(|item| item.kind == DisplayItemKind::Image)
        .collect()
}

fn r(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

/// The three bullets are drawn on device pixels, a circle as a line of one
/// of them, half of it past its shape.
#[test]
fn bullets_are_drawn_on_device_pixels() {
    for (dsf, shape) in [
        (1.0, r(83.0, 9.0, 5.0, 5.0)),
        (2.0, r(83.0, 9.0, 5.0, 5.0)),
        // 124.5 to 132 and 13.5 to 21 of its pixels.
        (1.5, r(125.0 / 1.5, 14.0 / 1.5, 7.0 / 1.5, 7.0 / 1.5)),
    ] {
        let of = |kind: &str| {
            let html = format!("<ul><li style='list-style-type: {kind}'>X</ul>");
            let artifact = paint_at(&html, dsf);
            let items = symbols(&artifact);
            assert_eq!(items.len(), 1, "{kind}");
            (items[0].op.clone(), items[0].visual_rect)
        };
        let near = |a: RectF, b: RectF| {
            let edges = |r: RectF| [r.x, r.y, r.right(), r.bottom()];
            std::iter::zip(edges(a), edges(b)).all(|(a, b)| (a - b).abs() < 0.001)
        };
        let round = |rrect: &RRectF| {
            let radius = rrect.rect.width / 2.0;
            near(rrect.rect, shape) && *rrect == RRectF::uniform(rrect.rect, radius)
        };
        let (op, drawn) = of("disc");
        assert!(near(drawn, shape), "{drawn:?}");
        assert!(
            matches!(&op, PaintOp::DrawRRect { rrect, flags }
                if round(rrect) && *flags == PaintFlags::fill(BLUE)),
            "{op:?}"
        );
        let (op, drawn) = of("circle");
        let line = 1.0 / dsf;
        assert!(near(drawn, shape.inset(-line / 2.0)), "{drawn:?}");
        assert!(
            matches!(&op, PaintOp::DrawRRect { rrect, flags }
                if round(rrect) && *flags == PaintFlags::stroke(BLUE, line)),
            "{op:?}"
        );
        let (op, drawn) = of("square");
        assert!(near(drawn, shape), "{drawn:?}");
        assert!(
            matches!(&op, PaintOp::DrawRect { rect, flags }
                if near(*rect, shape) && *flags == PaintFlags::fill(BLUE)),
            "{op:?}"
        );
    }
}

/// A triangle is drawn where it is, not on device pixels, and a closed
/// one points where the line goes.
#[test]
fn triangles_point_where_the_text_goes() {
    let side = 13.2;
    for (html, x, points) in [
        (
            "<ul><li style='list-style-type: disclosure-closed'>X</ul>",
            78.8,
            [(0.0, 0.0), (0.86, 0.5), (0.0, 1.0)],
        ),
        (
            "<ul dir=rtl><li style='list-style-type: disclosure-closed'>X</ul>",
            308.0,
            [(1.0, 0.0), (0.14, 0.5), (1.0, 1.0)],
        ),
        (
            "<ul dir=rtl><li style='list-style-type: disclosure-open'>X</ul>",
            308.0,
            [(0.0, 0.07), (0.5, 0.93), (1.0, 0.07)],
        ),
        // A summary's own.
        (
            "<details><summary>X</summary></details>",
            0.0,
            [(0.0, 0.0), (0.86, 0.5), (0.0, 1.0)],
        ),
        (
            "<details open><summary>X</summary></details>",
            0.0,
            [(0.0, 0.07), (0.5, 0.93), (1.0, 0.07)],
        ),
    ] {
        let artifact = paint_at(html, 1.0);
        let items = symbols(&artifact);
        assert_eq!(items.len(), 1, "{html}");
        let PaintOp::DrawPath { path, flags } = &items[0].op else {
            panic!("{html}: {:?}", items[0].op);
        };
        assert_eq!(*flags, PaintFlags::fill(BLUE));
        let [
            PathElement::MoveTo(a),
            PathElement::LineTo(b),
            PathElement::LineTo(c),
            PathElement::Close,
        ] = *path.elements()
        else {
            panic!("{html}: {path:?}");
        };
        for (got, (px, py)) in std::iter::zip([a, b, c], points) {
            let want = PointF::new(x + px * side, 2.8 + py * side);
            assert!(
                (got.x - want.x).abs() < 0.001 && (got.y - want.y).abs() < 0.001,
                "{html}: {got:?}, not {want:?}"
            );
        }
    }
}

/// In the color its text would be filled with; none that is hidden, or in a
/// font of no size.
#[test]
fn a_symbol_is_in_its_texts_color() {
    let colors = |style: &str| -> Vec<Color> {
        let html = format!(
            "<style>li::marker {{ {style} }}</style><ul><li>X
             <li style='list-style-type: disclosure-open'>X</ul>"
        );
        let artifact = paint_at(&html, 1.0);
        symbols(&artifact)
            .iter()
            .map(|item| match &item.op {
                PaintOp::DrawRRect { flags, .. } | PaintOp::DrawPath { flags, .. } => flags.color,
                op => panic!("{op:?}"),
            })
            .collect()
    };
    let red = Color::rgb(255, 0, 0);
    assert_eq!(colors(""), [BLUE; 2]);
    assert_eq!(colors("color: red"), [red; 2]);
    let html = "<ul style='-webkit-text-fill-color: red'><li>X</ul>";
    let artifact = paint_at(html, 1.0);
    let items = symbols(&artifact);
    assert!(
        matches!(&items[..], [DisplayItem { op: PaintOp::DrawRRect { flags, .. }, .. }]
            if flags.color == red)
    );
    for hidden in [
        "<ul style='visibility: hidden'><li>X</ul>",
        "<ul style='font-size: 0'><li>X</ul>",
    ] {
        assert!(symbols(&paint_at(hidden, 1.0)).is_empty(), "{hidden}");
    }
    // In a line of no height, past which it is drawn.
    let flat = "<ul style='line-height: 0; margin-top: 50px'><li style='list-style: circle'>X</ul>";
    assert_eq!(symbols(&paint_at(flat, 1.0)).len(), 1);
}
