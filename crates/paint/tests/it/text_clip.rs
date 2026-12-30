//! Backgrounds clipped to the text (`background-clip: text`): one item, the
//! background in a layer that a layer of the box's text, in black, cuts;
//! and what is in that text. Then the text's stroke
//! (`-webkit-text-stroke`).

use compositor_paint::{BlendMode, PaintFlags, PaintOp, PaintStyle};
use gfx::{Color, RectF, SizeF};
use paint::{DisplayItem, DisplayItemKind, PaintArtifact};

const RED: Color = Color::rgb(255, 0, 0);
const LIME: Color = Color::rgb(0, 255, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

/// Ahem: each character a square of 20px, its line as high. An underline is
/// in it, and there is none of it left if it skips its ink.
const STYLE: &str = "<style>html, body { margin: 0 } p { margin: 0 }\
     body { font: 20px/1 Ahem; text-decoration-skip-ink: none } ul { margin: 0 } .clip { background: lime text; width: 200px }</style>";

fn paint_html(html: &str) -> PaintArtifact {
    let (view, _) = crate::page::lay_out(&format!("{STYLE}{html}"), SizeF::new(800.0, 600.0));
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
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

/// The ops of `item`'s record, and where it is drawn.
fn record(item: &DisplayItem) -> (&[PaintOp], RectF) {
    let PaintOp::DrawRecord { record, size, dst } = &item.op else {
        panic!("{:?}", item.op)
    };
    // Not scaled.
    assert_eq!(*size, dst.size());
    assert_eq!(item.visual_rect, *dst);
    (record.ops(), *dst)
}

/// The records, each a background clipped to the text.
fn records(artifact: &PaintArtifact) -> Vec<&DisplayItem> {
    artifact
        .items
        .iter()
        .filter(|item| matches!(item.op, PaintOp::DrawRecord { .. }))
        .collect()
}

/// Where the text is that the background `item` shows in: its glyphs'
/// boxes, and its decorations'.
fn text(item: &DisplayItem) -> Vec<RectF> {
    let (ops, _) = record(item);
    let mask = ops
        .iter()
        .position(|op| {
            matches!(op, PaintOp::SaveLayer { flags, .. } if flags.blend_mode == BlendMode::DstIn)
        })
        .expect("a mask");
    ops[mask + 1..]
        .iter()
        .filter_map(|op| match op {
            PaintOp::DrawGlyphs { bounds, flags, .. } => {
                assert_eq!(flags.color, Color::BLACK);
                Some(*bounds)
            }
            PaintOp::DrawRect { rect, flags } => {
                assert_eq!(flags.color, Color::BLACK);
                Some(*rect)
            }
            PaintOp::Restore => None,
            op => panic!("{op:?}"),
        })
        .collect()
}

/// The text the only clipped background of `html` shows in.
fn only_text(html: &str) -> Vec<RectF> {
    let artifact = paint_html(html);
    let records = records(&artifact);
    assert_eq!(records.len(), 1, "{html}");
    text(records[0])
}

/// The color and the image in one layer, cut by the text in another, only
/// as big as the text (and a device pixel, in the border box); over it the
/// text as ever, here transparent.
#[test]
fn a_background_is_drawn_in_a_layer_the_text_cuts() {
    let artifact = paint_html(
        "<div style='width: 200px; padding: 10px; color: transparent;
                     background: linear-gradient(red, blue) lime text'>XX</div>",
    );
    assert_eq!(artifact.items.len(), 1);
    let item = &artifact.items[0];
    assert_eq!(item.kind, DisplayItemKind::BoxDecorationBackground);
    let (ops, dst) = record(item);
    assert_eq!(dst, r(9.0, 9.0, 42.0, 22.0));
    let [
        PaintOp::Translate { dx, dy },
        PaintOp::SaveLayer {
            bounds: outer,
            flags: over,
        },
        PaintOp::DrawRect {
            rect: color,
            flags: lime,
        },
        PaintOp::DrawRect {
            rect: image,
            flags: gradient,
        },
        PaintOp::SaveLayer {
            bounds: inner,
            flags: cut,
        },
        PaintOp::DrawGlyphs { flags: glyphs, .. },
        PaintOp::Restore,
        PaintOp::Restore,
    ] = ops
    else {
        panic!("{ops:?}")
    };
    assert_eq!((*dx, *dy), (-9.0, -9.0));
    assert_eq!((*outer, *inner), (Some(dst), Some(dst)));
    assert_eq!(over.blend_mode, BlendMode::SrcOver);
    assert_eq!(cut.blend_mode, BlendMode::DstIn);
    // Placed in the whole box, not where it is cut.
    let border_box = r(0.0, 0.0, 220.0, 40.0);
    assert_eq!((*color, *image), (border_box, border_box));
    assert_eq!(lime.color, LIME);
    assert!(gradient.shader.is_some());
    assert_eq!(*glyphs, PaintFlags::fill(Color::BLACK));
}

/// Each layer by its own clip, the color by the bottom one's; a rounded
/// box's is cut by its corners too; with no text, or none of it in the box,
/// nothing is painted.
#[test]
fn each_layer_has_its_own_clip() {
    let kinds = |style: &str, text: &str| -> Vec<bool> {
        paint_html(&format!(
            "<div style='width: 200px; height: 20px; color: transparent; {style}'>{text}</div>"
        ))
        .items
        .iter()
        .map(|item| matches!(item.op, PaintOp::DrawRecord { .. }))
        .collect()
    };
    let two = "background: linear-gradient(red, blue), linear-gradient(red, blue) lime";
    // The bottom layer's, color and image, first.
    assert_eq!(
        kinds(&format!("{two}; background-clip: text, border-box"), "X"),
        [false, false, true]
    );
    assert_eq!(
        kinds(&format!("{two}; background-clip: border-box, text"), "X"),
        [true, false]
    );
    assert!(kinds("background: lime text", "").is_empty());
    assert!(kinds("background: lime text; text-indent: 300px", "X").is_empty());
    assert!(kinds("background: transparent text", "X").is_empty());

    let rounded = paint_html("<div class=clip style='border-radius: 5px'>X</div>");
    let (ops, _) = record(&rounded.items[0]);
    let PaintOp::DrawRRect { rrect, .. } = &ops[2] else {
        panic!("{ops:?}")
    };
    assert_eq!(rrect.rect, r(0.0, 0.0, 200.0, 20.0));
}

/// What is in the box is in its text: its blocks, floats, inline blocks and
/// positioned boxes, where layout puts them, whatever fades, clips, scrolls
/// or transforms them; not hidden text, nor one outside the border box.
#[test]
fn a_boxs_text_is_all_the_text_in_it() {
    for (html, places) in [
        (
            "X<p>X</p>",
            vec![r(0.0, 0.0, 20.0, 20.0), r(0.0, 20.0, 20.0, 20.0)],
        ),
        (
            "<span style='float: right'>X</span>X",
            vec![r(0.0, 0.0, 20.0, 20.0), r(180.0, 0.0, 20.0, 20.0)],
        ),
        (
            "X<span style='display: inline-block; padding-left: 5px'><p>X</p></span>",
            vec![r(0.0, 0.0, 20.0, 20.0), r(25.0, 0.0, 20.0, 20.0)],
        ),
        (
            "<p style='position: relative; left: 7px; z-index: 1'>X</p>",
            vec![r(7.0, 0.0, 20.0, 20.0)],
        ),
        (
            "<p style='opacity: 0.5; transform: translate(50px, 0); clip-path: circle(1px)'>X</p>",
            vec![r(0.0, 0.0, 20.0, 20.0)],
        ),
        (
            "<p style='width: 10px; height: 10px; overflow: hidden'>X</p><p>X</p>",
            vec![r(0.0, 0.0, 20.0, 20.0), r(0.0, 10.0, 20.0, 20.0)],
        ),
        (
            "<p style='visibility: hidden'>X<span style='visibility: visible'>X</span></p>",
            vec![r(20.0, 0.0, 20.0, 20.0)],
        ),
        (
            "<p style='content-visibility: hidden; height: 20px'>X</p><p>X</p>",
            vec![r(0.0, 20.0, 20.0, 20.0)],
        ),
        (
            "<p>X</p><p style='margin-left: 300px'>X</p>",
            vec![r(0.0, 0.0, 20.0, 20.0)],
        ),
    ] {
        assert_eq!(
            only_text(&format!("<div class=clip>{html}</div>")),
            places,
            "{html}"
        );
    }
}

/// An out-of-flow box's text is in that of the box it is laid out against
/// if that has blocks in it, not if it has lines (Blink walks what is on
/// them); nor in that of one it only is in.
#[test]
fn out_of_flow_text_is_in_a_containing_block_of_blocks() {
    let out = "<span style='position: absolute; left: 100px; top: 0'>X</span>";
    let first = r(0.0, 0.0, 20.0, 20.0);
    let clip = |style: &str, html: &str| {
        only_text(&format!("<div class=clip style='{style}'>{html}</div>"))
    };
    assert_eq!(
        clip("position: relative", &format!("<p>X</p>{out}")),
        [first, r(100.0, 0.0, 20.0, 20.0)]
    );
    assert_eq!(clip("position: relative", &format!("X{out}")), [first]);
    assert_eq!(clip("", &format!("<p>X</p>{out}")), [first]);
}

/// The text's underline and other lines are in it, and its stroke, wider
/// than the glyphs; not its shadow. A list item's marker is, but one that
/// is a symbol, a shape.
#[test]
fn decorations_strokes_and_markers_are_text() {
    assert_eq!(
        only_text(
            "<div class=clip style='text-shadow: 5px 5px red; color: blue;
                                    text-decoration: underline line-through 2px red'>X</div>"
        ),
        [
            r(0.0, 0.0, 20.0, 20.0),
            r(0.0, 17.0, 20.0, 2.0),
            r(0.0, 10.0, 20.0, 2.0)
        ]
    );
    // With its gaps, where the line skips the text's ink.
    assert_eq!(
        only_text(
            "<div class=clip style='text-decoration: underline 2px red;
                                    text-decoration-skip-ink: auto'>\u{c9}p\u{c9}</div>"
        ),
        [
            r(0.0, 0.0, 60.0, 20.0),
            r(0.0, 17.0, 18.0, 2.0),
            r(42.0, 17.0, 18.0, 2.0)
        ]
    );
    let stroked = "<div class=clip style='-webkit-text-stroke: 2px red'>X</div>";
    assert_eq!(
        only_text(stroked),
        [r(0.0, 0.0, 20.0, 20.0), r(-4.0, -4.0, 28.0, 28.0)]
    );
    let item = |style: &str| {
        only_text(&format!(
            "<style>li::marker {{ {style} }}</style>\
             <ul class=clip style='padding-left: 100px; list-style: disc'><li>X</ul>"
        ))
        .len()
    };
    assert_eq!(item(""), 1);
    assert_eq!(item("content: 'X'"), 2);
    let ordered = |kind: &str| {
        only_text(&format!(
            "<ul class=clip style='padding-left: 100px; list-style: {kind}'><li>X</ul>"
        ))
        .len()
    };
    assert_eq!(ordered("decimal"), 2);
    assert_eq!(ordered("inside square"), 1);
    assert_eq!(ordered("disclosure-open"), 1);
    assert_eq!(ordered("none"), 1);
}

/// An inline element's background shows in its own text, line by line: the
/// text in the elements in it and the inline blocks, not what is before or
/// after it, or between in the line's visual order.
#[test]
fn an_inline_elements_text_is_its_own_on_each_line() {
    let artifact = paint_html(
        "<div style='width: 100px'>X<span class=clip>XX<span>X</span><span style='display: inline-block'>\
         X</span> X</span>X<span style='display: inline-block'>X</span></div>",
    );
    let lines = records(&artifact);
    assert_eq!(lines.len(), 2);
    assert_eq!(
        text(lines[0]),
        [
            r(20.0, 0.0, 40.0, 20.0),
            r(60.0, 0.0, 20.0, 20.0),
            r(80.0, 0.0, 20.0, 20.0)
        ]
    );
    assert_eq!(text(lines[1]), [r(0.0, 20.0, 20.0, 20.0)]);

    // Nor what is over it but not in it.
    assert_eq!(
        only_text(
            "<span class=clip>XX</span><span style='display: inline-block; margin-left: -30px'>\
             X</span>"
        ),
        [r(0.0, 0.0, 40.0, 20.0)]
    );

    // The hyphen of a word broken in it, which is not in the document.
    let hyphenated = paint_html(
        "<div style='width: 70px'><span class=clip>XX\u{ad}XX</span><span>X</span></div>",
    );
    let lines: Vec<_> = records(&hyphenated).into_iter().map(text).collect();
    assert_eq!(
        lines,
        [
            vec![r(0.0, 0.0, 40.0, 20.0), r(40.0, 0.0, 20.0, 20.0)],
            vec![r(0.0, 20.0, 40.0, 20.0)]
        ]
    );

    // Of `ABC def` with `B` to `d` in the element in a right-to-left run,
    // what is in it isn't side by side.
    let bidi = paint_html(
        "<div style='width: 400px'>X<span class=clip>X\u{202e}X</span>XXX\u{202c}</div>",
    );
    let [item] = records(&bidi)[..] else { panic!() };
    assert_eq!(
        text(item),
        [r(20.0, 0.0, 20.0, 20.0), r(100.0, 0.0, 20.0, 20.0)]
    );
}

/// The canvas's background isn't clipped, whichever element it is from;
/// `<body>`'s own is.
#[test]
fn the_canvas_isnt_clipped() {
    for html in [
        "<style>html { background: lime text }</style>X",
        "<style>body { background: lime text }</style>X",
    ] {
        let artifact = paint_html(html);
        let item = &artifact.items[0];
        assert_eq!(item.kind, DisplayItemKind::DocumentBackground, "{html}");
        assert!(matches!(item.op, PaintOp::DrawRect { .. }), "{html}");
        assert_eq!(records(&artifact).len(), 0, "{html}");
    }
    let own = "<style>html { background: white } body { background: lime text }</style>X";
    assert_eq!(only_text(own), [r(0.0, 0.0, 20.0, 20.0)]);
}

/// A row's, row group's and column's backgrounds, painted in each cell,
/// show in that cell's text.
#[test]
fn a_table_parts_text_is_each_cells() {
    let first = vec![r(0.0, 0.0, 20.0, 20.0)];
    let second = vec![r(20.0, 0.0, 40.0, 20.0)];
    for (part, cells) in [
        ("tr", vec![first.clone(), second.clone()]),
        ("tbody", vec![first.clone(), second]),
        ("col", vec![first]),
    ] {
        let artifact = paint_html(&format!(
            "<style>td {{ padding: 0 }} {part} {{ background: lime text }}</style>\
             <table style='border-spacing: 0'><col><tr><td>X<td>XX</table>"
        ));
        let texts: Vec<_> = records(&artifact).into_iter().map(text).collect();
        assert_eq!(texts, cells, "{part}");
    }
}

/// `-webkit-text-stroke`: the glyphs again, stroked over their fill and
/// under the line through them, centered on their outlines, so that far
/// past them, and a miter further; with no shadow of its own.
#[test]
fn a_stroke_is_drawn_over_the_fill() {
    let artifact = paint_html(
        "<div style='color: blue; -webkit-text-stroke: 3px red; text-shadow: 50px 0 lime;
                     text-decoration: underline line-through black'>X</div>",
    );
    let drawn: Vec<(DisplayItemKind, Color, Option<f32>, RectF)> = artifact
        .items
        .iter()
        .map(|item| {
            let (PaintOp::DrawRect { flags, .. } | PaintOp::DrawGlyphs { flags, .. }) = &item.op
            else {
                panic!("{:?}", item.op)
            };
            let width = match flags.style {
                PaintStyle::Fill => None,
                PaintStyle::Stroke { width } => Some(width),
            };
            (item.kind, flags.color, width, item.visual_rect)
        })
        .filter(|(_, color, ..)| *color != Color::BLACK)
        .collect();
    use DisplayItemKind::{Text, TextDecoration};
    let glyph = r(0.0, 0.0, 20.0, 20.0);
    assert_eq!(drawn.len(), 5, "{drawn:?}");
    assert_eq!(drawn[0], (Text, LIME, None, glyph.offset(50.0, 0.0)));
    assert_eq!((drawn[1].0, drawn[1].1), (TextDecoration, LIME));
    assert_eq!(drawn[2], (Text, BLUE, None, glyph));
    assert_eq!(drawn[3], (Text, RED, Some(3.0), r(-6.0, -6.0, 32.0, 32.0)));
    assert_eq!((drawn[4].0, drawn[4].1), (TextDecoration, LIME));

    // `currentcolor`, on transparent text too.
    let artifact = paint_html(
        "<div style='color: red; -webkit-text-fill-color: transparent;
                     -webkit-text-stroke: 1px'>X</div>",
    );
    let [item] = &artifact.items[..] else {
        panic!()
    };
    let PaintOp::DrawGlyphs { flags, bounds, .. } = &item.op else {
        panic!()
    };
    assert_eq!(*flags, PaintFlags::stroke(RED, 1.0));
    assert_eq!(*bounds, item.visual_rect);
}
