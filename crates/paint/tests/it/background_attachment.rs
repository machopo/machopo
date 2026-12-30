//! What a background moves with (`background-attachment`): a fixed one is
//! painted in its frame's viewport and cut to its box by a clip that
//! scrolls over it, in a layer of its own; a `local` one with the content
//! its box scrolls.

use std::collections::HashMap;
use std::sync::Arc;

use compositor_paint::PaintOp;
use gfx::{Color, NodeId, PointF, RectF, SizeF};
use layout::BoxFragment;
use paint::{
    ChildFrames, DisplayItemKind, PaintArtifact, PaintController, PaintedLayer, PendingLayer,
    PrePaint,
};

use crate::page::{self, Frames, find};

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);
const RED: Color = Color::rgb(255, 0, 0);
const LIME: Color = Color::rgb(0, 255, 0);
const FIXED: DisplayItemKind = DisplayItemKind::FixedAttachmentBackground;
const DECORATION: DisplayItemKind = DisplayItemKind::BoxDecorationBackground;
const CANVAS: DisplayItemKind = DisplayItemKind::DocumentBackground;

/// An image that isn't one color, as big as what it is placed in.
const G: &str = "linear-gradient(red, blue)";

/// Ahem: each character a square of 20px, its line as high.
const STYLE: &str = "<style>html, body { margin: 0 } p { margin: 0 }
     body { font: 20px/1 Ahem; color: transparent } .b { width: 200px; height: 100px }</style>";

struct Painted {
    view: Arc<BoxFragment>,
    pre: PrePaint,
    artifact: PaintArtifact,
    ids: HashMap<String, NodeId>,
}

fn paint(view: &Arc<BoxFragment>, pre: &PrePaint) -> PaintArtifact {
    let document = layout::document_size(view);
    paint::paint(view, pre, document, &(), &mut Default::default())
}

/// Pre-painted after `previous`, with nothing scrolled.
fn pre_paint(
    view: &Arc<BoxFragment>,
    child_frames: &ChildFrames,
    previous: Option<PrePaint>,
) -> PrePaint {
    paint::pre_paint_frame_tree(
        view,
        &Default::default(),
        &Default::default(),
        child_frames,
        1.0,
        PointF::new(0.0, 0.0),
        previous,
    )
}

fn paint_html(html: &str) -> Painted {
    paint_html_at(html, 1.0)
}

fn paint_html_at(html: &str, dsf: f32) -> Painted {
    let (view, ids) = page::lay_out(&format!("{STYLE}{html}"), VIEWPORT);
    let pre = paint::pre_paint(&view, &Default::default(), dsf);
    let artifact = paint(&view, &pre);
    Painted {
        view,
        pre,
        artifact,
        ids,
    }
}

fn r(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

/// What a filled rect is of: a color, or an image.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Of {
    Color(Color),
    Image,
}

/// A filled rect: what it is in its space, whether that is one the main
/// frame's viewport doesn't scroll, and the innermost clip's rect.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Fill {
    kind: DisplayItemKind,
    of: Of,
    rect: RectF,
    fixed: bool,
    clip: Option<RectF>,
}

/// The rects filled in `artifact`, in order; those of `kinds`.
fn fills_of(pre: &PrePaint, artifact: &PaintArtifact, kinds: &[DisplayItemKind]) -> Vec<Fill> {
    let mut fills = Vec::new();
    for chunk in &artifact.chunks {
        for item in &artifact.items[chunk.items.clone()] {
            let PaintOp::DrawRect { rect, flags } = &item.op else {
                continue;
            };
            if !kinds.contains(&item.kind) {
                continue;
            }
            fills.push(Fill {
                kind: item.kind,
                of: match flags.shader {
                    Some(_) => Of::Image,
                    None => Of::Color(flags.color),
                },
                rect: *rect,
                fixed: pre.trees.is_fixed(chunk.state.transform),
                clip: pre.trees.clip[chunk.state.clip.0].rect,
            });
        }
    }
    fills
}

impl Painted {
    /// The boxes' own.
    fn fills(&self) -> Vec<Fill> {
        fills_of(&self.pre, &self.artifact, &[FIXED, DECORATION])
    }

    fn layers(&self) -> Vec<PendingLayer> {
        paint::layerize(
            &self.artifact,
            &self.pre.trees,
            layout::document_size(&self.view),
        )
    }
}

/// A color in the box's own space.
fn color(color: Color, rect: RectF) -> Fill {
    Fill {
        kind: DECORATION,
        of: Of::Color(color),
        rect,
        fixed: false,
        clip: None,
    }
}

/// An image there.
fn image(rect: RectF) -> Fill {
    Fill {
        of: Of::Image,
        ..color(RED, rect)
    }
}

/// An image filling `rect` of the viewport, cut to `clip`.
fn fixed(rect: RectF, clip: RectF) -> Fill {
    Fill {
        kind: FIXED,
        of: Of::Image,
        rect,
        fixed: true,
        clip: Some(clip),
    }
}

const ALL: RectF = RectF::new(0.0, 0.0, 800.0, 600.0);

/// The color stays with the box; the image is as big as the viewport,
/// where that is, under a clip of the box.
#[test]
fn a_fixed_background_is_painted_in_the_viewport_under_a_clip_of_its_box() {
    let p = paint_html(&format!(
        "<div style='height: 300px'></div>
         <div id=b class=b style='background: red {G} fixed'></div>"
    ));
    let at = r(0.0, 300.0, 200.0, 100.0);
    assert_eq!(p.fills(), [color(RED, at), fixed(ALL, at)]);
    assert_eq!(p.artifact.items.last().unwrap().client, Some(p.ids["b"]));
}

/// It is placed and sized in the viewport, whatever its origin.
#[test]
fn a_fixed_background_is_placed_and_sized_in_the_viewport() {
    let at = r(0.0, 0.0, 240.0, 140.0);
    for origin in ["border-box", "content-box"] {
        let p = paint_html(&format!(
            "<div class=b style='padding: 20px; background: {G} right 10px bottom 20px / 25% 50% \
               no-repeat fixed; background-origin: {origin}'></div>"
        ));
        let place = r(800.0 - 200.0 - 10.0, 600.0 - 300.0 - 20.0, 200.0, 300.0);
        assert_eq!(p.fills(), [fixed(place, at)], "{origin}");
    }
}

/// `background-clip` is what its clip is, with the corners there.
#[test]
fn a_fixed_backgrounds_clip_is_the_box_it_is_clipped_to() {
    for (clip, rect, radius) in [
        ("border-box", r(0.0, 0.0, 260.0, 160.0), 40.0),
        ("padding-box", r(10.0, 10.0, 240.0, 140.0), 30.0),
        ("content-box", r(30.0, 30.0, 200.0, 100.0), 10.0),
    ] {
        let p = paint_html(&format!(
            "<div class=b style='border: 10px solid transparent; padding: 20px; border-radius: 40px;\
               background: {G} fixed; background-clip: {clip}'></div>"
        ));
        assert_eq!(p.fills(), [fixed(ALL, rect)], "{clip}");
        let clip_of = p.artifact.chunks[0].state.clip;
        let radii = p.pre.trees.clip[clip_of.0].radii;
        assert_eq!(radii, [SizeF::new(radius, radius); 4], "{clip}");
    }
}

/// Under a border that hides it, it isn't painted: no edge of it shows
/// around the border's.
#[test]
fn a_fixed_background_stops_under_an_opaque_border() {
    let p = paint_html(&format!(
        "<div class=b style='border: 10px solid; border-color: lime; background: {G} fixed'></div>"
    ));
    assert_eq!(p.fills()[0], fixed(ALL, r(10.0, 10.0, 200.0, 100.0)));
}

/// Each layer moves with what its own `background-attachment` says, in
/// their order; those together under one clip are in one chunk.
#[test]
fn the_layers_of_a_box_each_move_as_they_say() {
    let p = paint_html(&format!(
        "<div class=b style='background: {G}, {G} fixed, {G} fixed, {G}, red {G} fixed content-box'>
         </div>"
    ));
    let at = r(0.0, 0.0, 200.0, 100.0);
    let expected = [
        color(RED, at),
        fixed(ALL, at),
        image(at),
        fixed(ALL, at),
        fixed(ALL, at),
        image(at),
    ];
    assert_eq!(p.fills(), expected);
    assert_eq!(p.artifact.chunks.len(), 5, "the two in a row in one");
}

/// Two clipped to two boxes are under a clip each.
#[test]
fn fixed_layers_clipped_to_two_boxes_have_a_clip_each() {
    let p = paint_html(&format!(
        "<div class=b style='padding: 5px; background: {G} fixed content-box, {G} fixed'></div>"
    ));
    assert_eq!(
        p.fills(),
        [
            fixed(ALL, r(0.0, 0.0, 210.0, 110.0)),
            fixed(ALL, r(5.0, 5.0, 200.0, 100.0)),
        ]
    );
}

/// Under a transform, its box's or one around it, it is as `scroll`
/// (css-transforms 1): placed in the box, with it.
#[test]
fn a_fixed_background_under_a_transform_scrolls() {
    let at = r(0.0, 0.0, 200.0, 100.0);
    for style in [
        "transform: translate(0)",
        "transform: rotate(10deg)",
        "translate: 10px",
        "scale: 2",
        "rotate: 10deg",
        "perspective: 100px",
        "transform-style: preserve-3d",
        "will-change: transform",
        "will-change: color, offset-path",
    ] {
        let p = paint_html(&format!(
            "<div style='{style}'><div class=b style='background: {G} fixed'></div></div>"
        ));
        assert_eq!(p.fills(), [image(at)], "in a box of {style}");
    }
    for style in [
        "transform: translate(0)",
        "transform-style: preserve-3d",
        "will-change: perspective",
    ] {
        let p = paint_html(&format!(
            "<div class=b style='{style}; background: {G} fixed'></div>"
        ));
        assert_eq!(p.fills(), [image(at)], "of {style}");
    }
    // Not after such a box, nor with what isn't a transform.
    let p = paint_html(&format!(
        "<div style='transform: translate(0)'></div>
         <div style='filter: invert(1); opacity: 0.5; will-change: filter, position'>
         <div class=b style='background: {G} fixed'></div></div>"
    ));
    assert_eq!(p.fills(), [fixed(ALL, at)]);
}

/// A color has nowhere it is placed, and a failed image is none.
#[test]
fn a_fixed_background_without_an_image_is_a_color_of_the_box() {
    let p = paint_html("<div class=b style='background: red fixed'></div>");
    let nodes = p.pre.trees.clip.len();
    assert_eq!(p.fills(), [color(RED, r(0.0, 0.0, 200.0, 100.0))]);
    let without = paint_html("<div class=b style='background: red'></div>");
    assert_eq!(nodes, without.pre.trees.clip.len(), "no clip made for it");
}

/// Clipped to the text, which scrolls, it scrolls too: the two are one
/// item.
#[test]
fn a_fixed_background_clipped_to_the_text_scrolls_with_it() {
    let p = paint_html(&format!("<p style='background: {G} fixed text'>XX</p>"));
    let records: Vec<_> = p
        .artifact
        .items
        .iter()
        .filter(|item| matches!(item.op, PaintOp::DrawRecord { .. }))
        .collect();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].kind, DECORATION);
    assert!(p.fills().iter().all(|fill| !fill.fixed));
    // Its others, which aren't, are fixed all the same.
    let p = paint_html(&format!(
        "<p style='background: {G} fixed text, {G} fixed'>XX</p>"
    ));
    assert_eq!(p.fills(), [fixed(ALL, r(0.0, 0.0, 800.0, 20.0))]);
    let is_record = |item: &&paint::DisplayItem| matches!(item.op, PaintOp::DrawRecord { .. });
    let text = p.artifact.items.iter().filter(is_record).count();
    assert_eq!(text, 1);
    for chunk in &p.artifact.chunks {
        if is_record(&&p.artifact.items[chunk.items.start]) {
            assert!(!p.pre.trees.is_fixed(chunk.state.transform));
        }
    }
}

/// An inline element's is cut to its part of each line.
#[test]
fn an_inline_elements_fixed_background_is_cut_to_each_line() {
    let p = paint_html(&format!(
        "<p style='width: 100px'>X<i></i><span style='padding: 0 5px; background: {G} fixed'>XX XXX\
         </span></p>"
    ));
    assert_eq!(
        p.fills(),
        [
            fixed(ALL, r(20.0, 0.0, 45.0, 20.0)),
            fixed(ALL, r(0.0, 20.0, 65.0, 20.0)),
        ]
    );
}

/// One in what a container scrolls, on the lines the container has, moves
/// with it: its clip is under the container's.
#[test]
fn an_inline_elements_fixed_background_in_a_scroller_is_under_its_clip() {
    let p = paint_html(&format!(
        "<div class=b style='overflow: hidden'><span style='background: {G} fixed'>X</span>\
         <br>X<br>X<br>X<br>X<br>X<br>X</div>"
    ));
    let chunk = p
        .artifact
        .chunks
        .iter()
        .find(|chunk| p.artifact.items[chunk.items.start].kind == FIXED)
        .unwrap();
    let clip = &p.pre.trees.clip[chunk.state.clip.0];
    let around = &p.pre.trees.clip[clip.parent.unwrap().0];
    assert_eq!(around.rect, Some(r(0.0, 0.0, 200.0, 100.0)));
    let (_, scroller) = p.pre.trees.scroll_nodes().next().unwrap();
    assert_eq!(clip.transform, scroller.scroll_translation);
}

/// A table's parts: a row's, a row group's and a column's are painted in
/// their cells, and so are cut to them.
#[test]
fn a_table_parts_fixed_background_is_cut_to_its_cells() {
    let table = |group: &str, row: &str, column: &str, cell: &str| {
        let style = |on: &str| format!("style='{on}'");
        paint_html(&format!(
            "<table style='border-spacing: 10px'><col><col {}><tbody {}>
             <tr {}><td {}><td></tr><tr><td><td></tr></tbody></table>
             <style>td {{ width: 50px; height: 30px; padding: 0 }}</style>",
            style(column),
            style(group),
            style(row),
            style(cell),
        ))
    };
    let background = format!("background: {G} fixed");
    let cell = |column: f32, row: f32| {
        let at = r(10.0 + 60.0 * column, 10.0 + 40.0 * row, 50.0, 30.0);
        fixed(ALL, at)
    };
    let all = [
        cell(0.0, 0.0),
        cell(1.0, 0.0),
        cell(0.0, 1.0),
        cell(1.0, 1.0),
    ];
    assert_eq!(table(&background, "", "", "").fills(), all);
    assert_eq!(table("", &background, "", "").fills(), all[..2]);
    assert_eq!(table("", "", &background, "").fills(), [all[1], all[3]]);
    assert_eq!(table("", "", "", &background).fills(), all[..1]);
}

/// With collapsed borders, a cell in a layer of its own has its background
/// inside them.
#[test]
fn a_cells_fixed_background_is_inside_the_collapsed_borders() {
    let p = paint_html(&format!(
        "<table style='border-collapse: collapse'><td style='position: relative; z-index: 0;
           width: 50px; height: 30px; padding: 0; border: 8px solid #0008;
           background: {G} fixed'></table>"
    ));
    let fills = p.fills();
    let fill = fills.iter().find(|fill| fill.fixed).unwrap();
    assert_eq!(*fill, fixed(ALL, r(8.0, 8.0, 50.0, 30.0)));
}

/// A table's own goes around its grid, not its caption.
#[test]
fn a_tables_fixed_background_is_cut_to_its_grid() {
    let p = paint_html(&format!(
        "<table style='border-spacing: 0; background: {G} fixed'><caption>X</caption>
         <td style='width: 50px; height: 30px; padding: 0'></table>"
    ));
    assert_eq!(p.fills(), [fixed(ALL, r(0.0, 20.0, 50.0, 30.0))]);
}

/// Nor a clip made for one; nor has a control drawn natively, which shows no
/// background.
#[test]
fn a_box_that_shows_no_background_has_no_fixed_one() {
    for html in [
        "<div class=b style='visibility: hidden; BG'></div>",
        "<input type=checkbox style='BG'>",
    ] {
        let p = paint_html(&html.replace("BG", &format!("background: {G} fixed")));
        assert_eq!(p.fills(), [], "{html}");
        let without = paint_html(&html.replace("BG", ""));
        let clips = |p: &Painted| p.pre.trees.clip.len();
        assert_eq!(clips(&p), clips(&without), "{html}");
    }
}

/// The canvas's fills the viewport with no clip of a box, whether it is the
/// root's or `<body>`'s; its color is under it, where it scrolls. A
/// transform of the element doesn't count: it isn't the canvas's.
#[test]
fn the_canvas_background_is_fixed_to_the_viewport() {
    for on in [
        "body { background: BG }",
        "html { background: BG }",
        "html { background: BG; transform: translate(0) }",
    ] {
        let on = on.replace("BG", &format!("lime {G} fixed"));
        let p = paint_html(&format!(
            "<style>{on}</style><div style='height: 2000px'></div>"
        ));
        let fills = fills_of(&p.pre, &p.artifact, &[CANVAS, FIXED, DECORATION]);
        let canvas = Fill {
            kind: CANVAS,
            clip: None,
            ..color(LIME, r(0.0, 0.0, 800.0, 2000.0))
        };
        let over = Fill {
            of: Of::Image,
            rect: ALL,
            fixed: true,
            ..canvas
        };
        assert_eq!(fills, [canvas, over], "{on}");
        let layers = p.layers();
        assert_eq!(layers.len(), 2);
        assert!(!layers[0].fixed && layers[1].fixed);
        assert_eq!(layers[1].bounds.intersect(&ALL), ALL);
    }
}

/// A layer of its own, whose clip the compositor scrolls over it: as big as
/// what it paints. What is over it is in another; what it is under, in the
/// document's.
#[test]
fn a_fixed_background_is_a_layer_with_its_clip_handed_over() {
    let p = paint_html(&format!(
        "<div style='height: 50px; background: lime'></div>
         <div class=b style='background: {G} 0 100px / 300px 200px no-repeat fixed'>
           <div style='height: 10px; background: lime'></div></div>"
    ));
    let layers = p.layers();
    assert_eq!(layers.len(), 3);
    let layer = &layers[1];
    let clip = layer.background_clip.expect("its box's");
    assert_eq!(layer.clip(&p.pre.trees), clip);
    let at = r(0.0, 50.0, 200.0, 100.0);
    assert_eq!(p.pre.trees.clip[clip.0].rect, Some(at));
    assert!(layer.fixed);
    assert_eq!(layer.bounds, r(0.0, 100.0, 300.0, 200.0));
    // The clip isn't painted into it.
    let ops = layer.display_list(&p.artifact, &p.pre.trees);
    assert!(
        !ops.ops()
            .iter()
            .any(|op| matches!(op, PaintOp::ClipRect { .. } | PaintOp::ClipRRect { .. })),
        "{:?}",
        ops.ops()
    );
    assert_eq!(layers[2].background_clip, None);
    assert!(!layers[2].fixed);
}

/// Two boxes' are two layers, though nothing is between them: their clips
/// are two.
#[test]
fn two_boxes_fixed_backgrounds_are_two_layers() {
    let one = format!("<div class=b style='background: {G} fixed'></div>");
    let p = paint_html(&format!("{one}{one}"));
    let clips: Vec<_> = p.layers().iter().map(|l| l.background_clip).collect();
    assert_eq!(clips.len(), 3, "the document's, then theirs");
    assert_eq!(clips[0], None);
    assert!(clips[1].is_some() && clips[2].is_some() && clips[1] != clips[2]);
}

/// In a fixed box nothing moves its clip over it: it is painted into the
/// layer of the box.
#[test]
fn a_fixed_background_in_a_fixed_box_is_in_its_layer() {
    let p = paint_html(&format!(
        "<div class=b style='position: fixed; top: 10px; box-shadow: 0 0 5px lime; border: 1px solid lime;
           background: {G}, {G} fixed content-box, {G}, {G} fixed, lime'></div>"
    ));
    let layers = p.layers();
    assert_eq!(layers.len(), 2);
    assert_eq!(layers[1].background_clip, None);
    // Each of its runs of items has ids of its own in it (debug builds
    // check).
    let _ = PaintedLayer::new(&Arc::new(p.artifact.clone()), &p.pre.trees, &layers[1]);
}

/// In a container the compositor scrolls, and in one it doesn't: what moves
/// its clip is what the container is in, as well.
#[test]
fn a_fixed_background_in_a_scroller_is_a_layer_out_of_it() {
    for overflow in ["auto", "hidden"] {
        let p = paint_html(&format!(
            "<div class=b style='overflow: {overflow}'>
             <div style='height: 300px; background: {G} fixed'></div></div>"
        ));
        let layers = p.layers();
        let own: Vec<_> = layers
            .iter()
            .filter(|l| l.background_clip.is_some())
            .collect();
        assert_eq!(own.len(), 1, "{overflow}");
        assert_eq!(own[0].scroller, None);
        assert!(own[0].fixed);
        // What of the viewport shows through the container.
        let clips = p.pre.trees.clip_chain(own[0].clip(&p.pre.trees));
        assert_eq!(clips.len(), 2, "{overflow}");
    }
}

/// A child frame's viewport: what isn't moved by its scroll, cut to its
/// frame, and as big as it.
#[test]
fn a_child_frames_fixed_backgrounds_are_in_its_viewport() {
    let mut frames = Frames::new();
    let page = frames.lay_out(
        "<style>body { margin: 0 }</style><iframe id=f style='display: block; border: 0; \
         margin: 30px; width: 300px; height: 200px'></iframe>",
        VIEWPORT,
    );
    let inner = SizeF::new(300.0, 200.0);
    let child = frames.lay_out(
        &format!(
            "<style>body {{ margin: 0; background: {G} fixed }}</style>
             <div style='height: 1000px'><div style='height: 40px; background: {G} fixed'></div>"
        ),
        inner,
    );
    let child = frames.child_frame(&child, PointF::new(0.0, 25.0));
    let child_frames = ChildFrames::from_iter([(frames.id("f"), child)]);
    let pre = pre_paint(&page, &child_frames, None);
    let artifact = paint(&page, &pre);
    let fills = fills_of(&pre, &artifact, &[CANVAS, FIXED]);
    let frame = Some(r(30.0, 30.0, 300.0, 200.0));
    let canvas = Fill {
        kind: CANVAS,
        of: Of::Image,
        rect: r(0.0, 0.0, 300.0, 200.0),
        fixed: false,
        clip: frame,
    };
    let own = Fill {
        kind: FIXED,
        clip: Some(r(0.0, 0.0, 300.0, 40.0)),
        ..canvas
    };
    assert_eq!(fills, [canvas, own]);
    // Where they are in the page: not scrolled with the frame's content.
    let to_root = pre.trees.to_root();
    for chunk in &artifact.chunks {
        if [CANVAS, FIXED].contains(&artifact.items[chunk.items.start].kind) {
            let at = to_root[chunk.state.transform.0].as_translation();
            assert_eq!(at, Some(PointF::new(30.0, 30.0)));
        }
    }
    let layers = paint::layerize(&artifact, &pre.trees, layout::document_size(&page));
    let own = layers
        .iter()
        .find(|layer| layer.background_clip.is_some())
        .expect("a layer of its own");
    // In the page's space, cut to the frame: as it scrolls, so does the
    // clip.
    assert!(!own.fixed);
    assert_eq!(own.bounds, r(30.0, 30.0, 300.0, 200.0));
    // The canvas's stays with the document's: nothing scrolls it but the
    // page, which scrolls its clip along.
    assert_eq!(layers[0].chunks.start, 0);
    assert_eq!(layers[0].background_clip, None);
}

/// Snapped to device pixels, the viewport and the clip.
#[test]
fn a_fixed_backgrounds_clip_is_on_device_pixels() {
    let p = paint_html_at(
        &format!("<div class=b style='margin-left: 10.3px; background: {G} fixed'></div>"),
        2.0,
    );
    assert_eq!(p.fills(), [fixed(ALL, r(10.5, 0.0, 200.0, 100.0))]);
}

/// The viewport resized, all that is fixed to it is painted as big as it
/// is, whatever of the layout is the same: only that is walked again.
#[test]
fn a_resized_viewport_paints_fixed_backgrounds_again() {
    let mut page = page::Page::new(&format!(
        "{STYLE}<div id=outer class=b><div class=b style='background: {G} fixed'></div></div>
         <div class=b style='background: red'></div>"
    ));
    let mut controller = PaintController::default();
    let mut paint_in = |viewport: SizeF, previous: Option<PrePaint>| {
        let view = page.lay_out(viewport);
        let pre = pre_paint(&view, &Default::default(), previous);
        let document = layout::document_size(&view);
        let artifact = controller.paint(&view, &pre, document, &(), &mut Default::default());
        let fills = fills_of(&pre, &artifact, &[FIXED, DECORATION]);
        (fills, pre)
    };
    let at = r(0.0, 0.0, 200.0, 100.0);
    let red = color(RED, r(0.0, 100.0, 200.0, 100.0));
    let (fills, pre) = paint_in(VIEWPORT, None);
    assert_eq!(fills, [fixed(ALL, at), red]);
    // Only as tall: no box is laid out again.
    let (fills, pre) = paint_in(SizeF::new(800.0, 400.0), Some(pre));
    assert_eq!(fills, [fixed(r(0.0, 0.0, 800.0, 400.0), at), red]);
    let (fills, _) = paint_in(SizeF::new(700.0, 400.0), Some(pre));
    assert_eq!(fills, [fixed(r(0.0, 0.0, 700.0, 400.0), at), red]);
}

/// Painted again after a change elsewhere, and of their own, they are as
/// painted anew.
#[test]
fn backgrounds_that_move_apart_are_painted_as_anew_after_a_change() {
    let html = format!(
        "{STYLE}<div id=a class=b style='background: {G}, {G} fixed, {G}, red {G} fixed'></div>
         <div id=s class=b style='overflow: auto; border: 1px solid lime;
           background: {G} local, {G}, {G} local'><div style='height: 300px'></div></div>
         <p><span id=i style='background: {G} fixed'>XX</span></p>
         <div id=c class=b style='background: lime'></div>
         <div id=o><div class=b style='background: {G} fixed'><div>X</div></div></div>"
    );
    let mut page = page::Page::new(&html);
    let mut controller = PaintController::default();
    let mut previous = None;
    let changes = [
        ("c", "background: red"),
        ("a", "margin-top: 5px; background: red"),
        ("a", "background: linear-gradient(red, lime) fixed"),
        (
            "s",
            "overflow: hidden; background: linear-gradient(red, lime) local",
        ),
        ("s", "background: linear-gradient(red, lime) local"),
        ("i", "background: red"),
        ("i", "background: linear-gradient(red, lime) fixed"),
        (
            "c",
            "background: linear-gradient(red, lime) fixed; transform: scale(1)",
        ),
        ("c", "background: linear-gradient(red, lime) fixed"),
        ("o", "perspective: 100px"),
        ("o", "transform-style: preserve-3d"),
        ("o", ""),
        ("o", "transform: translate(0)"),
        ("o", ""),
        ("c", "background: lime"),
    ];
    for (id, style) in changes {
        let view = page.lay_out(VIEWPORT);
        let pre = pre_paint(&view, &Default::default(), previous);
        let document = layout::document_size(&view);
        let artifact = controller.paint(&view, &pre, document, &(), &mut Default::default());
        let anew = paint(&view, &pre);
        assert_eq!(artifact.items, anew.items, "before {id} {style}");
        assert_eq!(artifact.chunks, anew.chunks);
        for layer in paint::layerize(&artifact, &pre.trees, document) {
            let _ = PaintedLayer::new(&artifact, &pre.trees, &layer);
        }
        previous = Some(pre);
        page.change(|cx, document| cx.set_attribute(find(cx, document, id), "style", style));
    }
}

/// The scrollable overflow of a container of `overflow`, and the space it
/// scrolls in.
fn local(p: &Painted) -> Vec<(Of, RectF, bool)> {
    let (_, scroller) = p.pre.trees.scroll_nodes().next().expect("a container");
    let mut fills = Vec::new();
    for chunk in &p.artifact.chunks {
        for item in &p.artifact.items[chunk.items.clone()] {
            if let PaintOp::DrawRect { rect, flags } = &item.op {
                let of = match flags.shader {
                    Some(_) => Of::Image,
                    None => Of::Color(flags.color),
                };
                let scrolled = chunk.state.transform == scroller.scroll_translation
                    && chunk.state.clip == scroller.overflow_clip;
                fills.push((of, *rect, scrolled));
            }
        }
    }
    fills
}

/// A `local` background is as big as what its box scrolls, and scrolls with
/// it; with its color, if it is the bottom one. The box's other layers
/// don't.
#[test]
fn a_local_background_scrolls_with_its_boxs_content() {
    let content = "<div style='width: 300px; height: 400px'></div>";
    let p = paint_html(&format!(
        "<div class=b style='overflow: auto; background: red {G} local'>{content}</div>"
    ));
    let all = r(0.0, 0.0, 300.0, 400.0);
    assert_eq!(
        local(&p),
        [(Of::Color(RED), all, true), (Of::Image, all, true)]
    );
    // It is in the layer of what the container scrolls.
    assert_eq!(p.layers().len(), 2);
    let p = paint_html(&format!(
        "<div class=b style='overflow: auto; background: {G} local, red {G}'>{content}</div>"
    ));
    let at = r(0.0, 0.0, 200.0, 100.0);
    assert_eq!(
        local(&p),
        [
            (Of::Color(RED), at, false),
            (Of::Image, at, false),
            (Of::Image, all, true)
        ]
    );
    let p = paint_html(&format!(
        "<div class=b style='overflow: auto; background: {G}, red {G} local'>{content}</div>"
    ));
    assert_eq!(
        local(&p),
        [
            (Of::Color(RED), all, true),
            (Of::Image, all, true),
            (Of::Image, at, false)
        ]
    );
}

/// Its boxes are around the content: the padding box is what is scrolled,
/// and the border box has the border around that, out of the clip.
#[test]
fn a_local_backgrounds_boxes_are_around_what_is_scrolled() {
    for (at, rect) in [
        ("border-box", r(0.0, 0.0, 320.0, 420.0)),
        ("padding-box", r(10.0, 10.0, 300.0, 400.0)),
        ("content-box", r(15.0, 15.0, 290.0, 390.0)),
    ] {
        let p = paint_html(&format!(
            "<div class=b style='overflow: auto; border: 10px dashed transparent; padding: 5px;
               background: {G} local {at} no-repeat'>
             <div style='width: 290px; height: 390px'></div></div>"
        ));
        assert_eq!(local(&p), [(Of::Image, rect, true)], "{at}");
    }
}

/// With less in it than it has room for, the box.
#[test]
fn a_local_background_is_no_smaller_than_its_box() {
    let p = paint_html(&format!(
        "<div class=b style='overflow: auto; background: {G} local'><div style='width: 300px; \
           height: 10px'></div></div>"
    ));
    assert_eq!(local(&p), [(Of::Image, r(0.0, 0.0, 300.0, 100.0), true)]);
}

/// Scrolled from the end, the content starts left of the box, and so does
/// the layer.
#[test]
fn a_local_background_and_its_layer_start_where_the_content_does() {
    let p = paint_html(&format!(
        "<div class=b style='overflow: auto; direction: rtl; background: {G} local'>\
           <div style='width: 300px; height: 10px'></div></div>"
    ));
    let all = r(-100.0, 0.0, 300.0, 100.0);
    assert_eq!(local(&p), [(Of::Image, all, true)]);
    let layers = p.layers();
    let layer = layers.iter().find(|l| l.scroller.is_some()).unwrap();
    assert_eq!(layer.bounds, all);
    let p = paint_html(&format!(
        "<div class=b style='overflow: auto; display: flex; flex-direction: column-reverse;
           background: {G} local'><div style='height: 250px; flex: none'></div></div>"
    ));
    assert_eq!(local(&p), [(Of::Image, r(0.0, -150.0, 200.0, 250.0), true)]);
}

/// What doesn't scroll its content has `local` as `scroll`, the canvas too:
/// it scrolls with the viewport's content either way.
#[test]
fn a_local_background_of_what_scrolls_nothing_is_its_boxs() {
    let at = r(0.0, 0.0, 200.0, 100.0);
    for style in ["", "overflow: clip"] {
        let p = paint_html(&format!(
            "<div class=b style='{style}; background: {G} local'></div>"
        ));
        assert_eq!(p.fills(), [image(at)], "{style}");
    }
    // Nor does one in a container that scrolls.
    let p = paint_html(&format!(
        "<div class=b style='overflow: auto'><div class=b style='background: {G} local'></div>
         <div style='height: 100px'></div></div>"
    ));
    assert_eq!(p.fills()[0].rect, at);
    let p = paint_html(&format!(
        "<style>html {{ background: {G} local; overflow: auto }}</style>
         <div style='height: 1000px'></div>"
    ));
    let fills = fills_of(&p.pre, &p.artifact, &[CANVAS]);
    assert_eq!(fills.len(), 1);
    assert_eq!(fills[0].rect, r(0.0, 0.0, 800.0, 1000.0));
}

/// Where the user can scroll it, a `local` background on top comes after
/// the border, next to the content it moves with, and is in its layer; but
/// under what is drawn over a background, and where nothing scrolls it,
/// where a background comes.
#[test]
fn a_local_background_comes_after_the_border_where_that_shows_the_same() {
    let content = "<div style='height: 300px'></div>";
    for (style, layers, after) in [
        ("overflow: auto", 2, true),
        ("overflow: hidden", 1, false),
        ("overflow: auto; box-shadow: inset 0 0 5px lime", 4, false),
        ("overflow: auto; box-shadow: 0 0 5px lime", 2, true),
        (
            "overflow: auto; border-image: linear-gradient(red, lime) 1",
            4,
            false,
        ),
    ] {
        let p = paint_html(&format!(
            "<div class=b style='border: 1px solid lime; {style}; background: {G} local'>{content}\
             <p style='color: lime'>X</p></div>"
        ));
        // The document's layer first, the content's last.
        let (_, scroller) = p.pre.trees.scroll_nodes().next().unwrap();
        let own: Vec<bool> = p
            .artifact
            .chunks
            .iter()
            .filter(|chunk| p.artifact.items[chunk.items.start].kind != DisplayItemKind::Text)
            .map(|chunk| chunk.state.transform == scroller.scroll_translation)
            .collect();
        assert_eq!(own.last(), Some(&after), "{style}: {own:?}");
        assert_eq!(own.iter().filter(|local| **local).count(), 1, "{style}");
        assert_eq!(p.layers().len(), layers, "{style}");
    }
}

/// Only those on top: one under a layer that stays with the box is under it.
#[test]
fn a_local_background_under_another_comes_before_the_border() {
    let p = paint_html(&format!(
        "<div class=b style='border: 1px solid lime; overflow: auto;
           background: {G} local, {G}, {G} local'><div style='height: 300px'></div></div>"
    ));
    let (_, scroller) = p.pre.trees.scroll_nodes().next().unwrap();
    let order: Vec<(bool, bool)> = p
        .artifact
        .chunks
        .iter()
        .flat_map(|chunk| {
            let local = chunk.state.transform == scroller.scroll_translation;
            let items = &p.artifact.items[chunk.items.clone()];
            items.iter().map(move |item| {
                let image = matches!(&item.op, PaintOp::DrawRect { flags, .. }
                    if flags.shader.is_some());
                (local, image)
            })
        })
        .collect();
    let image_of = |local| (local, true);
    let border = (false, false);
    assert_eq!(
        order,
        [image_of(true), image_of(false), border, image_of(true)]
    );
}
