//! Masks: one item, after all that the element and what is in it paint, in
//! an effect that keeps of that only what is where the mask is.

use std::sync::Arc;

use compositor_paint::{BlendMode, DisplayItemList, ImageFilter, PaintFlags, PaintOp};
use gfx::{Color, RectF, SizeF};
use layout::BoxFragment;
use paint::{
    CompositedEffect, DisplayItem, DisplayItemKind, EffectNode, EffectNodeId, PaintArtifact,
    PaintedLayer, PendingLayer, PrePaint, PropertyTrees,
};

/// A box of 100x50 in a square of 20px a character.
const STYLE: &str = "<style>html, body { margin: 0 } body { font: 20px/1 Ahem }\
     .m { width: 100px; height: 50px; background: red }\
     .g { mask-image: linear-gradient(red, blue) }</style>";

struct Painted {
    view: Arc<BoxFragment>,
    pre: PrePaint,
    artifact: PaintArtifact,
}

impl Painted {
    fn new(html: &str) -> Self {
        Self::at(html, 1.0)
    }

    fn at(html: &str, dsf: f32) -> Self {
        let (view, _) = crate::page::lay_out(&format!("{STYLE}{html}"), SizeF::new(800.0, 600.0));
        let pre = paint::pre_paint(&view, &Default::default(), dsf);
        let artifact = paint::paint(
            &view,
            &pre,
            layout::document_size(&view),
            &(),
            &mut Default::default(),
        );
        Self {
            view,
            pre,
            artifact,
        }
    }

    fn masks(&self) -> Vec<&DisplayItem> {
        let items = self.artifact.items.iter();
        items
            .filter(|item| item.kind == DisplayItemKind::Mask)
            .collect()
    }

    /// The only mask.
    fn mask(&self) -> &DisplayItem {
        let masks = self.masks();
        let [mask] = masks[..] else {
            panic!("{} masks", masks.len())
        };
        mask
    }

    /// The effects item `index` is in, the innermost first, without the root.
    fn effects(&self, index: usize) -> Vec<&EffectNode> {
        let mut chunks = self.artifact.chunks.iter();
        let chunk = chunks.find(|chunk| chunk.items.contains(&index)).unwrap();
        let effects = &self.pre.trees.effect;
        let mut chain = vec![&effects[chunk.state.effect.0]];
        while let Some(parent) = chain.last().unwrap().parent {
            chain.push(&effects[parent.0]);
        }
        chain.pop();
        chain
    }

    fn layers(&self) -> Vec<PendingLayer> {
        let document = layout::document_size(&self.view);
        paint::layerize(&self.artifact, &self.pre.trees, document)
    }

    /// The document's layer's display list.
    fn list(&self) -> DisplayItemList {
        self.layers()[0].display_list(&self.artifact, &self.pre.trees)
    }

    /// The only mask's effect, and the one it masks.
    fn mask_effects(&self) -> (EffectNodeId, EffectNodeId) {
        let effects = &self.pre.trees.effect;
        let mask = effects
            .iter()
            .position(|node| node.blend_mode == BlendMode::DstIn)
            .expect("a mask's effect");
        (EffectNodeId(mask), effects[mask].parent.unwrap())
    }
}

fn r(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

/// Where the image of `op`, a fill with one, is painted.
fn filled(op: &PaintOp) -> RectF {
    match op {
        PaintOp::DrawRect { rect, flags } if flags.shader.is_some() => *rect,
        PaintOp::DrawRRect { rrect, flags } if flags.shader.is_some() => rrect.rect,
        op => panic!("{op:?}"),
    }
}

/// The ops of `item`'s record, but the translation they begin with, which
/// puts them in where it is drawn.
fn record(item: &DisplayItem) -> &[PaintOp] {
    let PaintOp::DrawRecord { record, size, dst } = &item.op else {
        panic!("{:?}", item.op)
    };
    assert_eq!((*size, item.visual_rect), (dst.size(), *dst));
    let [PaintOp::Translate { dx, dy }, ops @ ..] = record.ops() else {
        panic!("{:?}", record.ops())
    };
    assert_eq!((*dx, *dy), (-dst.x, -dst.y));
    ops
}

/// The mask is after the box's background, its text, what is in it and its
/// outline, whatever is over what; its effect in the box's, a group though
/// all of it shows.
#[test]
fn a_mask_is_painted_after_all_it_masks() {
    let painted = Painted::new(
        "<div class='m g' style='outline: 1px solid'>X<div style='position: absolute; \
           z-index: 5; width: 5px; height: 5px; background: blue'></div></div>\
         <p style='background: lime'>X</p>",
    );
    let kinds: Vec<_> = painted
        .artifact
        .items
        .iter()
        .map(|item| item.kind)
        .collect();
    let mask = kinds
        .iter()
        .position(|&kind| kind == DisplayItemKind::Mask)
        .unwrap();
    // The paragraph's background and text are in the root's stacking
    // context, before.
    use DisplayItemKind::*;
    let last = &kinds[mask - 4..];
    assert!(kinds.contains(&Outline));
    assert_eq!(last[3..], [BoxDecorationBackground, Mask], "{kinds:?}");
    assert_eq!(painted.masks().len(), 1);
    assert_eq!(filled(&painted.mask().op), r(0.0, 0.0, 100.0, 50.0));
    let [of_mask, of_box] = painted.effects(mask)[..] else {
        panic!("{:?}", painted.effects(mask))
    };
    assert_eq!(of_mask.blend_mode, BlendMode::DstIn);
    assert_eq!(
        (of_box.blend_mode, of_box.isolated),
        (BlendMode::SrcOver, true)
    );
    assert_eq!(of_box.opacity, 1.0);
    assert!(of_box.is_backdrop_root);
    for before in 1..=4 {
        let item = mask - before;
        assert_eq!(painted.effects(item), [of_box], "{:?}", kinds[item]);
    }
}

/// Played, the box is a layer, and its mask another in it that clears what
/// it doesn't draw on: played for all the box has drawn, also past the mask
/// and past the box, and for no more.
#[test]
fn a_mask_is_played_where_what_it_masks_is() {
    let painted = Painted::new(
        "<div class='m g' style='mask-size: 10px 10px; mask-repeat: no-repeat'>\
           <div style='width: 300px; height: 5px; background: blue'></div></div>",
    );
    let list = painted.list();
    let [
        PaintOp::SaveLayerAlpha { alpha: 1.0, .. },
        PaintOp::DrawRect { .. },
        PaintOp::DrawRect { .. },
        PaintOp::SaveLayer { flags, .. },
        mask,
        PaintOp::Restore,
        PaintOp::Restore,
    ] = list.ops()
    else {
        panic!("{:#?}", list.ops())
    };
    assert_eq!(flags.blend_mode, BlendMode::DstIn);
    assert_eq!((flags.alpha, &flags.image_filter), (1.0, &None));
    assert_eq!(filled(mask), r(0.0, 0.0, 10.0, 10.0));
    let all = r(0.0, 0.0, 300.0, 50.0);
    assert_eq!(
        list.visual_rects()[3..],
        [all, r(0.0, 0.0, 10.0, 10.0), all, all]
    );
    // Past the mask and the box, the ops that clear what is there.
    assert_eq!(list.ops_in(r(250.0, 1.0, 1.0, 1.0)), [0, 2, 3, 5, 6]);
    assert_eq!(list.ops_in(r(50.0, 100.0, 1.0, 1.0)), [0usize; 0]);
}

/// A filter in the box may draw past what it filters: the mask is played
/// wherever that is.
#[test]
fn a_mask_over_a_filter_is_played_everywhere() {
    let painted =
        Painted::new("<div class='m g'><div class=m style='filter: blur(2px)'></div></div>");
    let list = painted.list();
    let mask = list.ops().iter().position(
        |op| matches!(op, PaintOp::SaveLayer { flags, .. } if flags.blend_mode == BlendMode::DstIn),
    );
    assert!(
        list.ops_in(r(9000.0, 9000.0, 1.0, 1.0))
            .contains(&mask.unwrap())
    );
}

/// The box's clips cut what is in it, not its mask too: at an edge that is
/// not on a pixel's, that would fade it twice. A transform moves both.
#[test]
fn a_mask_is_in_the_boxs_space_and_in_no_clip() {
    let clips = |list: &DisplayItemList| {
        let ops = list.ops().iter();
        let is_clip = |op: &&PaintOp| {
            matches!(
                op,
                PaintOp::ClipPath { .. } | PaintOp::ClipPaths { .. } | PaintOp::ClipRect { .. }
            )
        };
        ops.filter(is_clip).count()
    };
    let html = |mask: &str| {
        format!(
            "<div class='m {mask}' style='clip-path: polygon(0 0, 50px 0.5px, 9px 9px); \
             transform: translate(7px, 3px)'></div>"
        )
    };
    let (with, without) = (
        Painted::new(&html("g")).list(),
        Painted::new(&html("")).list(),
    );
    assert!(clips(&without) > 0);
    assert_eq!(clips(&with), clips(&without));
    let mask = with
        .ops()
        .iter()
        .rposition(|op| matches!(op, PaintOp::DrawRect { .. }));
    assert_eq!(with.visual_rects()[mask.unwrap()], r(7.0, 3.0, 100.0, 50.0));
}

/// The image is placed and tiled as a background's, in the box `mask-origin`
/// says, and cut to the one `mask-clip` says, with its corners.
#[test]
fn a_mask_is_placed_as_a_background_is() {
    let of = |style: &str| {
        let painted = Painted::new(&format!(
            "<div class='m g' style='border: 10px solid; padding: 5px; {style}'></div>"
        ));
        painted.mask().op.clone()
    };
    for (style, expected) in [
        ("", r(0.0, 0.0, 130.0, 80.0)),
        ("mask-clip: padding-box", r(10.0, 10.0, 110.0, 60.0)),
        ("mask-clip: content-box", r(15.0, 15.0, 100.0, 50.0)),
        // `mask-origin` says where the tiles begin, not where they end.
        ("mask-origin: content-box", r(0.0, 0.0, 130.0, 80.0)),
        (
            "mask-origin: content-box; mask-repeat: no-repeat",
            r(15.0, 15.0, 100.0, 50.0),
        ),
        (
            "mask-origin: padding-box; mask-repeat: no-repeat; mask-size: 20px 10px; \
             mask-position: right 0 bottom 5px",
            r(100.0, 55.0, 20.0, 10.0),
        ),
    ] {
        assert_eq!(filled(&of(style)), expected, "{style}");
    }
    let PaintOp::DrawRRect { rrect, .. } = of("border-radius: 20px; mask-clip: padding-box") else {
        panic!()
    };
    assert_eq!(rrect.rect, r(10.0, 10.0, 110.0, 60.0));
    assert_eq!(rrect.radii, [SizeF::new(10.0, 10.0); 4]);
}

/// `no-clip`: not the box's corners, and the image goes on over all the box
/// painted, what is in it past its edges too.
#[test]
fn a_mask_that_is_not_clipped_goes_on_past_the_box() {
    let of = |inside: &str, dsf: f32| {
        let painted = Painted::at(
            &format!(
                "<p style='margin: 0; background: blue'>X</p>\
                 <div class='m g' style='border-radius: 9px; mask-clip: no-clip; \
                 transform: translate(3px, 0)'>{inside}</div>"
            ),
            dsf,
        );
        filled(&painted.mask().op)
    };
    // In the space the transform makes.
    assert_eq!(of("", 1.0), r(0.0, 0.0, 100.0, 50.0));
    let over = "<div style='width: 200px; height: 5px; background: blue; transform: translate(-9.7px)'></div>";
    // Out to whole device pixels.
    assert_eq!(of(over, 1.0), r(-10.0, 0.0, 201.0, 50.0));
    assert_eq!(of(over, 2.0), r(-10.0, 0.0, 200.5, 50.0));
}

/// Clipped to the text: the image in a layer that one of the box's text, in
/// black, cuts.
#[test]
fn a_mask_can_be_the_boxs_text() {
    let painted = Painted::new("<div class='m g' style='-webkit-mask-clip: text'>XX</div>");
    let ops = record(painted.mask());
    let [
        PaintOp::SaveLayer { .. },
        image,
        PaintOp::SaveLayer { flags, .. },
        PaintOp::DrawGlyphs { flags: glyphs, .. },
        PaintOp::Restore,
        PaintOp::Restore,
    ] = ops
    else {
        panic!("{ops:?}")
    };
    assert_eq!(filled(image), r(0.0, 0.0, 100.0, 50.0));
    assert_eq!(flags.blend_mode, BlendMode::DstIn);
    assert_eq!(*glyphs, PaintFlags::fill(Color::BLACK));
}

/// The layers from the bottom up, each put on those below it as its operator
/// says: `add`, the first of all, as is; another in a layer of its own, for
/// what it doesn't draw on to be cleared too. The bottom one's operator has
/// nothing to work on.
#[test]
fn mask_layers_are_put_on_those_below() {
    for (operator, blend_mode) in [
        ("add", None),
        ("subtract", Some(BlendMode::SrcOut)),
        ("intersect", Some(BlendMode::SrcIn)),
        ("exclude", Some(BlendMode::Xor)),
    ] {
        let painted = Painted::new(&format!(
            "<div class=m style='mask: linear-gradient(red, red) 0 0 / 10px 10px no-repeat, \
             linear-gradient(red, blue); mask-composite: {operator}'></div>"
        ));
        let ops = record(painted.mask());
        // A device pixel around, for the edge to be nobody's.
        assert_eq!(painted.mask().visual_rect, r(-1.0, -1.0, 102.0, 52.0));
        assert_eq!(filled(&ops[0]), r(0.0, 0.0, 100.0, 50.0), "{operator}");
        match (&ops[1..], blend_mode) {
            ([top], None) => assert_eq!(filled(top), r(0.0, 0.0, 10.0, 10.0)),
            ([PaintOp::SaveLayer { flags, .. }, top, PaintOp::Restore], Some(blend_mode)) => {
                assert_eq!(flags.blend_mode, blend_mode);
                assert_eq!(flags.image_filter, None);
                assert_eq!(filled(top), r(0.0, 0.0, 10.0, 10.0));
            }
            (ops, _) => panic!("{operator}: {ops:?}"),
        }
    }
}

/// The prefixed operators are how Blink names the Porter-Duff ones.
#[test]
fn prefixed_operators_are_the_ones_they_name() {
    for (operator, blend_mode) in [
        ("clear", BlendMode::Clear),
        ("copy", BlendMode::Src),
        ("source-out", BlendMode::SrcOut),
        ("source-in", BlendMode::SrcIn),
        ("source-atop", BlendMode::SrcATop),
        ("destination-over", BlendMode::DstOver),
        ("destination-in", BlendMode::DstIn),
        ("destination-out", BlendMode::DstOut),
        ("destination-atop", BlendMode::DstATop),
        ("xor", BlendMode::Xor),
        ("plus-lighter", BlendMode::Plus),
    ] {
        let painted = Painted::new(&format!(
            "<div class=m style='mask: linear-gradient(red, red), linear-gradient(red, blue); \
             -webkit-mask-composite: {operator}'></div>"
        ));
        let ops = record(painted.mask());
        let PaintOp::SaveLayer { flags, .. } = &ops[1] else {
            panic!("{operator}: {ops:?}")
        };
        assert_eq!(flags.blend_mode, blend_mode, "{operator}");
    }
    let over = Painted::new(
        "<div class=m style='mask: linear-gradient(red, red), linear-gradient(red, blue); \
         -webkit-mask-composite: source-over'></div>",
    );
    assert_eq!(record(over.mask()).len(), 2);
}

/// A layer with no image is passed over, but is the bottom one where it is:
/// what is on it is put on nothing.
#[test]
fn a_mask_layer_with_no_image_is_passed_over() {
    let ops = |mask: &str| {
        Painted::new(&format!("<div class=m style='mask: {mask}'></div>"))
            .mask()
            .op
            .clone()
    };
    let gradient = "linear-gradient(red, blue)";
    for alone in [
        format!("none subtract, {gradient} subtract"),
        format!("{gradient}, none"),
    ] {
        assert_eq!(filled(&ops(&alone)), r(0.0, 0.0, 100.0, 50.0), "{alone}");
    }
    let PaintOp::DrawRecord { record, .. } = ops(&format!("{gradient} intersect, none")) else {
        panic!()
    };
    let PaintOp::SaveLayer { flags, .. } = &record.ops()[1] else {
        panic!("{:?}", record.ops())
    };
    assert_eq!(flags.blend_mode, BlendMode::SrcIn);
}

/// By its luminance: the image on black, its color made its alpha; also put
/// on those below as its operator says. Not a gradient or a raster image
/// unless told to.
#[test]
fn a_mask_can_go_by_luminance() {
    let html = |mask: &str| format!("<div class=m style='mask: {mask}'></div>");
    let gradient = "linear-gradient(red, blue)";
    let painted = Painted::new(&html(&format!("{gradient} luminance")));
    let [
        PaintOp::SaveLayer { flags, .. },
        PaintOp::DrawRect {
            rect,
            flags: behind,
        },
        image,
        PaintOp::Restore,
    ] = record(painted.mask())
    else {
        panic!("{:?}", record(painted.mask()))
    };
    assert_eq!(flags.blend_mode, BlendMode::SrcOver);
    let Some(ImageFilter::ColorMatrix(matrix)) = &flags.image_filter else {
        panic!("{flags:?}")
    };
    assert_eq!(matrix[15..], [0.2126, 0.7152, 0.0722, 0.0, 0.0]);
    assert_eq!(*behind, PaintFlags::fill(Color::BLACK));
    assert_eq!((*rect, filled(image)), (r(0.0, 0.0, 100.0, 50.0), *rect));
    let painted = Painted::new(&html(&format!(
        "{gradient} luminance intersect, {gradient} alpha"
    )));
    let PaintOp::SaveLayer { flags, .. } = &record(painted.mask())[1] else {
        panic!("{:?}", record(painted.mask()))
    };
    assert_eq!(flags.blend_mode, BlendMode::SrcIn);
    assert!(flags.image_filter.is_some());
    for by_alpha in ["alpha", "match-source"] {
        let painted = Painted::new(&html(&format!("{gradient} {by_alpha}")));
        filled(&painted.mask().op);
    }
}

/// Till the images of its mask came or failed, nothing of the box shows,
/// whatever its other layers are. One that failed is transparent, and hides
/// all the box if it is the only one.
#[test]
fn what_a_mask_hides_while_it_loads_and_once_it_failed() {
    let opacity = |painted: &Painted| {
        let index = painted.artifact.items.len() - 1;
        let effects = painted.effects(index);
        effects.last().unwrap().opacity
    };
    let html =
        |images: &str| format!("<div class=m style='opacity: 0.5; mask-image: {images}'></div>");
    let gradient = "linear-gradient(red, blue)";
    let loading = Painted::new(&html(&format!("{gradient}, url(http://t/loading.png)")));
    assert_eq!(opacity(&loading), 0.0);
    let failed = Painted::new(&html("url(http://t/failed.png)"));
    assert_eq!(opacity(&failed), 0.5);
    let mask = failed.mask();
    assert!(mask.visual_rect.is_empty(), "{mask:?}");
    // Its layer is played over all of the box all the same.
    let list = failed.list();
    let clears = list.ops().iter().position(
        |op| matches!(op, PaintOp::SaveLayer { flags, .. } if flags.blend_mode == BlendMode::DstIn),
    );
    assert_eq!(
        list.visual_rects()[clears.unwrap()],
        r(0.0, 0.0, 100.0, 50.0)
    );
    // What it filters behind it isn't under the mask: it is hidden with it.
    let backdrop = |images: &str| {
        let filter = "; backdrop-filter: blur(1px)";
        opacity(&Painted::new(&html(&format!("{images}{filter}"))))
    };
    assert_eq!(backdrop("url(http://t/failed.png), none"), 0.0);
    assert_eq!(
        backdrop(&format!("url(http://t/failed.png), {gradient}")),
        0.5
    );
    let one = Painted::new(&html(&format!("url(http://t/failed.png), {gradient}")));
    assert_eq!(record(one.mask()).len(), 1);
    // Cleared by what isn't there: nothing is in both.
    let both = Painted::new(&html(&format!(
        "url(http://t/failed.png), {gradient}; mask-composite: intersect"
    )));
    assert!(
        matches!(
            record(both.mask()),
            [_, PaintOp::SaveLayer { .. }, PaintOp::Restore]
        ),
        "{:?}",
        both.mask()
    );
}

/// A box that skips its contents is masked as any: its own background is
/// painted all the same.
#[test]
fn a_box_that_skips_its_contents_is_masked() {
    let painted = Painted::new("<div class='m g' style='content-visibility: hidden'>X</div>");
    let kinds: Vec<_> = painted.artifact.items.iter().map(|i| i.kind).collect();
    assert_eq!(
        kinds[kinds.len() - 2..],
        [
            DisplayItemKind::BoxDecorationBackground,
            DisplayItemKind::Mask
        ]
    );
    assert_eq!(filled(&painted.mask().op), r(0.0, 0.0, 100.0, 50.0));
}

/// A fieldset's mask is where its background is: from the middle of its
/// border on, where its legend is.
#[test]
fn a_fieldsets_mask_begins_at_its_border() {
    let painted = Painted::new(
        "<style>fieldset { margin: 0; border: 4px solid; padding: 0; width: 100px; height: 60px }\
           legend { padding: 0; width: 60px; height: 20px }</style>\
         <fieldset class='g'><legend></legend></fieldset>",
    );
    let at = filled(&painted.mask().op);
    assert_eq!((at.x, at.y, at.width), (0.0, 8.0, 108.0));
}

/// Nothing painted in it, a box has no mask to paint; nor has one with none.
#[test]
fn a_mask_of_nothing_is_not_painted() {
    for html in [
        "<div class=g style='width: 100px; height: 50px'></div>",
        "<div class=m style='mask-image: none, none; mask-size: 3px'></div>",
        "<div class=m style='mask-image: url(#a)'></div>",
    ] {
        let painted = Painted::new(html);
        assert_eq!(painted.masks().len(), 0, "{html}");
        assert_eq!(painted.list(), Painted::new(html).list());
    }
}

/// All it masks may be out of sight, turned away: the page under it isn't
/// cleared then.
#[test]
fn a_mask_of_what_is_turned_away_clears_nothing() {
    let painted = |class: &str| {
        Painted::new(&format!(
            "<p style='height: 50px; background: lime'></p>\
             <div class='m {class}' style='background: none; position: absolute; top: 0'>\
               <div style='height: 20px; background: blue; \
                 backface-visibility: hidden; transform: rotateY(180deg)'></div></div>"
        ))
    };
    let masked = painted("g");
    assert_eq!(masked.masks().len(), 1);
    assert_eq!(masked.list(), painted("").list());
}

/// What the document's layer rasters again going from `old` to `new`.
fn invalidated(old: &str, new: &str) -> Vec<RectF> {
    let layer = |html: &str| {
        let painted = Painted::new(html);
        let document = layout::document_size(&painted.view);
        let layers = paint::layerize(&painted.artifact, &painted.pre.trees, document);
        PaintedLayer::new(&Arc::new(painted.artifact), &painted.pre.trees, &layers[0])
    };
    layer(new).invalidation(&layer(old))
}

/// All the box has is drawn again as it gets a mask or loses it, also what
/// is past the mask; and where the mask was and is as that changes.
#[test]
fn a_mask_that_changes_draws_the_box_again() {
    let html = |mask: &str| {
        format!(
            "<div class=m style='mask: {mask}'><div style='width: 300px; height: 5px; \
             background: blue'></div></div>"
        )
    };
    let bounds = |rects: Vec<RectF>| rects.into_iter().reduce(|a, b| a.union(&b));
    let all = r(0.0, 0.0, 300.0, 50.0);
    let gradient = "linear-gradient(red, blue)";
    for (old, new) in [("none", gradient), (gradient, "none")] {
        let drawn = bounds(invalidated(&html(old), &html(new))).unwrap();
        assert_eq!(drawn.union(&all), drawn, "{old} to {new}");
    }
    assert_eq!(bounds(invalidated(&html(gradient), &html(gradient))), None);
    let small = |x| html(&format!("{gradient} {x}px 0 / 10px 10px no-repeat"));
    let drawn = bounds(invalidated(&small(20), &small(60))).unwrap();
    assert_eq!(
        drawn.intersect(&r(20.0, 0.0, 50.0, 10.0)),
        r(20.0, 0.0, 50.0, 10.0)
    );
    assert!(drawn.right() < 80.0 && drawn.x > 10.0, "{drawn:?}");
}

/// A mask is in no clip: as one around it changes, what it masks is drawn
/// again, and no more of where the mask is.
#[test]
fn a_clip_that_changes_draws_no_mask_again() {
    let html = |width: u32| {
        format!(
            "<div style='overflow: hidden; width: {width}px'>\
             <div class='m g' style='background: none'>\
             <div style='width: 5px; height: 5px; background: blue'></div></div></div>"
        )
    };
    let drawn = invalidated(&html(90), &html(80));
    let drawn = drawn.into_iter().reduce(|a, b| a.union(&b)).unwrap();
    assert_eq!(drawn.union(&r(0.0, 0.0, 5.0, 5.0)), drawn);
    assert!(drawn.right() < 10.0 && drawn.bottom() < 10.0, "{drawn:?}");
}

/// The transform of `layer`'s space, all the way out.
fn at(trees: &PropertyTrees, layer: &PendingLayer) -> (f32, f32) {
    let to_root = &trees.to_root()[layer.transform(trees).0];
    let at = to_root.as_translation().expect("only moved");
    (at.x + layer.bounds.x, at.y + layer.bounds.y)
}

/// Where what is masked is in layers of its own, so is the mask, after them:
/// in the box's space, as big as it is, drawn with no group of its own. The
/// compositor draws them all in the box's effect.
#[test]
fn a_mask_over_layers_is_a_layer() {
    let painted = Painted::new(
        "<p>X</p><div class='m g' style='overflow: scroll; transform: translate(7px, 3px)'>\
           <div style='height: 500px; background: blue'></div></div>\
         <p style='position: relative'>X</p>",
    );
    let trees = &painted.pre.trees;
    let layers = painted.layers();
    let (mask, of_box) = painted.mask_effects();
    let [page, background, scrolled, masking, after] = &layers[..] else {
        panic!("{layers:#?}")
    };
    let of_layers: Vec<EffectNodeId> = layers.iter().map(|layer| layer.effect).collect();
    let root = EffectNodeId(0);
    assert_eq!(of_layers, [root, of_box, of_box, mask, root]);
    assert!(scrolled.scroller.is_some());
    for (layer, masked) in [
        (page, None),
        (background, None),
        (scrolled, None),
        (masking, Some(of_box)),
        (after, None),
    ] {
        assert_eq!(layer.masks(trees), masked);
        assert_eq!(layer.mask.is_some(), masked.is_some());
    }
    assert_eq!(masking.scroller, None);
    // The box is after the paragraph's 20px and margins of as much.
    assert_eq!(at(trees, masking), (7.0, 63.0));
    assert_eq!(
        (masking.bounds.width, masking.bounds.height),
        (100.0, 50.0),
        "{:?}",
        masking.bounds
    );
    let list = masking.display_list(&painted.artifact, trees);
    let drawn: Vec<&PaintOp> = list
        .ops()
        .iter()
        .filter(|op| {
            !matches!(
                op,
                PaintOp::Save
                    | PaintOp::Restore
                    | PaintOp::SetMatrix { .. }
                    | PaintOp::Translate { .. }
            )
        })
        .collect();
    let [mask] = drawn[..] else {
        panic!("{:#?}", list.ops())
    };
    assert_eq!((filled(mask).width, filled(mask).height), (100.0, 50.0));
    let effects = paint::composited_effects(trees, &layers);
    let masked = vec![CompositedEffect::Masked(of_box)];
    assert_eq!(
        effects,
        [vec![], masked.clone(), masked.clone(), masked, vec![]]
    );
}

/// In a scroller that is a layer, the mask moves and is cut with what it
/// masks.
#[test]
fn a_mask_in_a_scroller_is_its_scrollers() {
    let painted = Painted::new(
        "<div class=m style='overflow: scroll'><div style='height: 90px'>X</div>\
           <div class='m g' style='overflow: scroll'>\
             <div style='height: 500px; background: blue'></div></div></div>",
    );
    let trees = &painted.pre.trees;
    let layers = painted.layers();
    let masking = layers.iter().find(|layer| layer.mask.is_some()).unwrap();
    let outer = masking.scroller.expect("in the outer one");
    let node = trees.scroll(outer);
    assert_eq!(masking.transform(trees), node.scroll_translation);
    assert_eq!(masking.clip(trees), node.overflow_clip);
    assert_eq!(at(trees, masking), (0.0, 90.0));
}

/// A mask that hides all it is over is a layer of no size, not none: what it
/// masks would be seen.
#[test]
fn a_mask_of_no_image_is_an_empty_layer() {
    let painted = Painted::new(
        "<div class=m style='overflow: scroll; mask-image: linear-gradient(red, blue); \
           mask-size: 0 0'><div style='height: 500px; background: blue'></div></div>",
    );
    let layers = painted.layers();
    let masking = layers.iter().find(|layer| layer.mask.is_some()).unwrap();
    assert!(masking.bounds.is_empty(), "{:?}", masking.bounds);
    let effects = paint::composited_effects(&painted.pre.trees, &layers);
    let of_box = CompositedEffect::Masked(painted.mask_effects().1);
    assert_eq!(effects.last(), Some(&vec![of_box]));
}

/// The box is filtered, then masked: its filter is an effect inside the one
/// that is masked. So it is in a layer, and with layers.
#[test]
fn a_box_is_masked_after_its_filter() {
    let painted = Painted::new("<div class='m g' style='filter: blur(2px); opacity: 0.5'></div>");
    let items = &painted.artifact.items;
    let mask = items
        .iter()
        .position(|item| item.kind == DisplayItemKind::Mask);
    let mask = mask.unwrap();
    let [of_filter, of_box] = painted.effects(mask - 1)[..] else {
        panic!("{:?}", painted.effects(mask - 1))
    };
    assert!(of_filter.filter.is_some());
    assert_eq!((of_filter.opacity, of_filter.isolated), (1.0, false));
    assert!(of_box.filter.is_none());
    assert_eq!((of_box.opacity, of_box.isolated), (0.5, true));
    let [_, around_mask] = painted.effects(mask)[..] else {
        panic!("{:?}", painted.effects(mask))
    };
    assert_eq!(around_mask, of_box);
    let list = painted.list();
    let groups: Vec<&PaintOp> = list
        .ops()
        .iter()
        .filter(|op| {
            matches!(
                op,
                PaintOp::SaveLayerAlpha { .. } | PaintOp::SaveLayer { .. }
            )
        })
        .collect();
    let [
        PaintOp::SaveLayerAlpha { alpha: 0.5, .. },
        PaintOp::SaveLayer { flags: filter, .. },
        PaintOp::SaveLayer { flags: mask, .. },
    ] = groups[..]
    else {
        panic!("{groups:#?}")
    };
    assert_eq!(
        (filter.blend_mode, mask.blend_mode),
        (BlendMode::SrcOver, BlendMode::DstIn)
    );
    assert!(filter.image_filter.is_some());

    let painted = Painted::new(
        "<div class='m g' style='filter: blur(2px); overflow: scroll'>\
           <div style='height: 500px; background: blue'></div></div>",
    );
    let trees = &painted.pre.trees;
    let (_, of_box) = painted.mask_effects();
    let filter = trees.effect.iter().position(|node| node.filter.is_some());
    let filter = CompositedEffect::Effect(EffectNodeId(filter.unwrap()));
    let of_box = CompositedEffect::Masked(of_box);
    let effects = paint::composited_effects(trees, &painted.layers());
    assert_eq!(
        effects,
        [
            vec![],
            vec![of_box, filter],
            vec![of_box, filter],
            vec![of_box]
        ]
    );
}

/// With a `backdrop-filter` Viz masks, after the filters it has all of: the
/// mask is a render surface in the box's, whatever is in layers.
#[test]
fn a_mask_of_a_backdrop_filter_is_a_surface_in_it() {
    let painted = Painted::new(
        "<div class='m g' style='backdrop-filter: blur(2px); filter: blur(1px)'>X</div>",
    );
    let trees = &painted.pre.trees;
    let (mask, of_box) = painted.mask_effects();
    let node = &trees.effect[of_box.0];
    assert!(node.filter.is_some() && node.backdrop_filter.is_some());
    let layers = painted.layers();
    let masking = layers.last().unwrap();
    assert_eq!(masking.masks(trees), Some(of_box));
    assert_eq!(masking.bounds, r(0.0, 0.0, 100.0, 50.0));
    let effects = paint::composited_effects(trees, &layers);
    let (of_box, mask) = (
        CompositedEffect::Effect(of_box),
        CompositedEffect::BackdropMask(mask),
    );
    assert_eq!(effects.last(), Some(&vec![of_box, mask]));
    assert_eq!(effects[effects.len() - 2], [of_box]);
}

/// All that a mask is over is in one render surface, the mask's, whatever some
/// of it needs around that: the clip around the box is on another for a layer
/// with a rounded one in the box. All are in what the first is.
#[test]
fn what_a_mask_is_over_is_in_one_effect() {
    // It paints nothing before what scrolls.
    let scroller = "<div class=m style='background: none; overflow: scroll; border-radius: 9px'>\
         <div style='height: 500px; background: blue'></div></div>";
    let flat = "<div class=m style='position: relative'></div>";
    for (inside, around) in [
        (format!("<div class=m></div>{scroller}"), 0),
        (format!("{scroller}{flat}"), 1),
    ] {
        let painted = Painted::new(&format!(
            "<div style='width: 200px; height: 200px; overflow: scroll; border-radius: 20px'>\
               <div class=g style='height: 400px'>{inside}</div></div>"
        ));
        let layers = painted.layers();
        let of_box: Vec<_> = layers
            .iter()
            .filter(|l| l.effect != EffectNodeId(0))
            .collect();
        let scrollers: Vec<_> = of_box.iter().map(|layer| layer.scroller).collect();
        assert!(scrollers.iter().all(Option::is_some), "{inside}");
        let masked = CompositedEffect::Masked(painted.mask_effects().1);
        let effects = paint::composited_effects(&painted.pre.trees, &layers);
        let in_box: Vec<_> = effects.iter().filter(|e| e.contains(&masked)).collect();
        assert_eq!(in_box.len(), of_box.len(), "{inside}: {effects:#?}");
        assert_eq!(in_box.len(), 3, "{inside}: {effects:#?}");
        for effects in in_box {
            assert_eq!(effects.last(), Some(&masked), "{inside}");
            assert_eq!(effects.len(), around + 1, "{inside}");
        }
    }
}

/// A mask in the layer it masks adds nothing to it, however big the box is:
/// all it does is clear.
#[test]
fn a_mask_makes_no_layer_bigger() {
    let painted = Painted::new(
        "<div style='width: 50px; height: 50px; overflow: scroll'><div style='height: 90px'>X</div>\
         </div><div class=g style='position: relative; top: -50px; height: 700px'>\
           <div style='width: 9px; height: 9px; background: blue'></div></div>",
    );
    let layers = painted.layers();
    let last = layers.last().unwrap();
    assert!(layers.len() > 1 && last.mask.is_none(), "{layers:#?}");
    let has_mask = last.chunks.clone().any(|at| {
        painted
            .pre
            .trees
            .is_mask(painted.artifact.chunks[at].state.effect)
    });
    assert!(has_mask, "{last:#?}");
    assert!(last.bounds.height < 500.0, "{last:#?}");
}

/// A layer that is a mask is as big as its box, whatever cuts the box: what is
/// in the box can be placed by one around what cuts it, and shows past that.
#[test]
fn a_mask_layer_is_as_big_as_its_box() {
    let painted = Painted::new(
        "<div style='width: 30px; height: 30px; overflow: hidden'>\
           <div class=g style='width: 100px; height: 80px'>\
             <div style='position: absolute; width: 60px; height: 60px; overflow: scroll'>\
               <div style='height: 500px; background: blue'></div></div></div></div>",
    );
    let layers = painted.layers();
    let of_mask: Vec<_> = layers.iter().filter(|layer| layer.mask.is_some()).collect();
    let [mask] = of_mask[..] else {
        panic!("{layers:#?}")
    };
    assert_eq!(mask.bounds, RectF::new(0.0, 0.0, 100.0, 80.0));
}

/// A box that has what the scrollers around it don't cut isn't grouped in
/// their clips, which its mask's layer is under, being in the inner one: it is
/// in the box's render surface all the same, not in one for the outer's
/// corners in that, where it would mask nothing.
#[test]
fn a_mask_is_right_in_what_it_masks() {
    let painted = Painted::new(
        "<div style='width: 200px; height: 200px; overflow: scroll; border-radius: 20px'>\
           <div style='height: 400px; overflow: scroll; border-radius: 9px'>\
             <div class=g style='height: 900px; background: blue'>\
               <div style='position: absolute; width: 60px; height: 60px; background: red'></div>\
             </div></div><div style='height: 300px'></div></div>",
    );
    let trees = &painted.pre.trees;
    let layers = painted.layers();
    let effects = paint::composited_effects(trees, &layers);
    let of_mask: Vec<_> = (0..layers.len())
        .filter(|&at| layers[at].mask.is_some())
        .collect();
    let [at] = of_mask[..] else {
        panic!("{layers:#?}")
    };
    assert!(layers[at].scroller.is_some());
    let masked = CompositedEffect::Masked(layers[at].masks(trees).unwrap());
    assert_eq!(effects[at], [masked]);
    // What is in the scrollers is in one for the corners, in that.
    assert!(
        effects.iter().any(|e| e.len() > 1 && e[0] == masked),
        "{effects:#?}"
    );
}
