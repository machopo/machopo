//! Which paint chunks go into which compositor layer
//! (`PaintArtifactCompositor`): only scroll containers that are merely
//! translated, under no opacity, with something to scroll, become layers,
//! and the chunks go into layers in paint order.

use std::collections::HashMap;

use compositor_paint::PaintOp;
use gfx::{Affine, NodeId, RectF, SizeF, Transform};
use layout::BoxFragment;
use paint::{
    ClipNodeId, EffectNodeId, PaintArtifact, PendingLayer, PrePaint, ScrollNodeId, TransformNodeId,
};

use crate::page;

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);

struct Painted {
    view: std::sync::Arc<BoxFragment>,
    pre: PrePaint,
    artifact: PaintArtifact,
    /// Each element with an `id`.
    ids: HashMap<String, NodeId>,
}

fn paint_html(html: &str) -> Painted {
    paint_html_at(html, 1.0)
}

/// `html` painted on `dsf` device pixels per CSS px.
fn paint_html_at(html: &str, dsf: f32) -> Painted {
    paint_html_with(html, dsf, &())
}

/// `html` painted on `dsf` device pixels per CSS px, with `images`.
fn paint_html_with(html: &str, dsf: f32, images: &dyn paint::PaintImages) -> Painted {
    let (view, ids) = page::lay_out(html, VIEWPORT);
    let pre = paint::pre_paint(&view, &Default::default(), dsf);
    let artifact = paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        images,
        &mut Default::default(),
    );
    Painted {
        view,
        pre,
        artifact,
        ids,
    }
}

const SCROLLER: &str = "<style>html, body { margin: 0 } div { width: 100px }</style>
     <div style='height: 50px; background-color: red'></div>
     <div style='height: 100px; overflow: auto; STYLE'>
       <div style='height: 300px; background-color: green'></div>
     </div>
     <div style='height: 50px; background-color: blue'></div>";

fn scroller(style: &str) -> Painted {
    paint_html(&SCROLLER.replace("STYLE", style))
}

#[test]
fn a_translated_scroller_is_a_layer_between_what_is_before_and_after_it() {
    let p = scroller("");
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [true]);
    let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
    let scrollers: Vec<_> = layers.iter().map(|l| l.scroller).collect();
    assert_eq!(scrollers, [None, Some(ScrollNodeId(0)), None]);
    // Every chunk once, in order.
    let mut next = 0;
    for layer in &layers {
        assert_eq!(layer.chunks.start, next);
        next = layer.chunks.end;
    }
    assert_eq!(next, p.artifact.chunks.len());
    // The scroller's layer is its padding box, as big as what scrolls.
    let document = layout::document_size(&p.view);
    assert_eq!(layers[1].bounds, RectF::new(0.0, 50.0, 100.0, 300.0));
    assert_eq!(
        layers[0].bounds,
        RectF::new(0.0, 0.0, document.width, document.height)
    );
}

/// A scroller with nothing to scroll, or scaled to nothing (drawn
/// nowhere), stays painted.
#[test]
fn scrollers_with_nothing_to_scroll_or_scaled_to_nothing_stay_painted() {
    for style in ["height: 400px", "transform: scale(0, 1)"] {
        let p = scroller(style);
        assert_eq!(
            paint::composited_scrollers(&p.pre.trees),
            [false],
            "{style}"
        );
        let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
        let document = layout::document_size(&p.view);
        assert_eq!(
            layers,
            [PendingLayer {
                scroller: None,
                sticky: None,
                perspective: None,
                perspective_clip: None,
                fixed: false,
                background_clip: None,
                chunks: 0..p.artifact.chunks.len(),
                effect: EffectNodeId(0),
                bounds: RectF::new(0.0, 0.0, document.width, document.height),
                foreign: None,
                mask: None,
            }],
            "{style}"
        );
    }
    // Moved is fine.
    let p = scroller("transform: translate(10px, 20px)");
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [true]);
}

/// Only a container a wheel can move is a layer: on an axis the user may
/// scroll, with something to scroll on that axis. One only script scrolls
/// (`hidden` where it overflows) stays painted in the layer it is in, cut
/// by its own clip.
#[test]
fn only_a_scroller_the_user_can_scroll_is_a_layer() {
    for (overflow, content, layer) in [
        ("overflow: auto", "width: 300px; height: 300px", true),
        ("overflow: hidden", "width: 300px; height: 300px", false),
        (
            "overflow-x: auto; overflow-y: hidden",
            "height: 300px",
            false,
        ),
        (
            "overflow-x: auto; overflow-y: hidden",
            "width: 300px; height: 10px",
            true,
        ),
        (
            "overflow-x: hidden; overflow-y: auto",
            "width: 300px; height: 10px",
            false,
        ),
        (
            "overflow-x: hidden; overflow-y: auto",
            "height: 300px",
            true,
        ),
    ] {
        let p = paint_html(&format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div style='width: 100px; height: 50px; {overflow}'>
               <div style='{content}; background-color: green'></div>
             </div>"
        ));
        let case = format!("{overflow}; {content}");
        assert_eq!(paint::composited_scrollers(&p.pre.trees), [layer], "{case}");
        let layers = layers_of(&p);
        let scrollers: Vec<_> = layers.iter().filter_map(|l| l.scroller).collect();
        if layer {
            assert_eq!(scrollers, [ScrollNodeId(0)], "{case}");
        } else {
            // All of it in the document's layer, the content under the
            // container's clip there.
            assert_eq!(layers.len(), 1, "{case}");
            assert!(scrollers.is_empty(), "{case}");
            let clip = p.pre.trees.scroll(ScrollNodeId(0)).overflow_clip;
            assert!(
                p.artifact.chunks[layers[0].chunks.clone()]
                    .iter()
                    .any(|chunk| chunk.state.clip == clip),
                "{case}"
            );
        }
    }
}

/// A scroller under a `clip-path` of a path (a polygon) is a layer, in an
/// effect synthesized at the clip (its render surface cut to the path's
/// bounds, a mask layer of its paths in it); under one of a rounded rect
/// alone (`circle()`), the clip is a rounded clip, its quads' (none
/// synthesized at it, the innermost).
#[test]
fn a_scroller_under_a_clip_path_is_a_layer() {
    let p = scroller("clip-path: polygon(0 0, 100% 0, 0 100%)");
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [true]);
    let layers = layers_of(&p);
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    let clip = p
        .pre
        .trees
        .clip
        .iter()
        .position(|c| c.paths.is_some())
        .map(ClipNodeId)
        .expect("the path clip");
    for (at, effects) in effects.iter().enumerate().skip(1) {
        assert_eq!(effects, &[paint::CompositedEffect::ClipPath(clip)], "{at}");
    }
    let p = scroller("clip-path: circle(40px)");
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [true]);
    let layers = layers_of(&p);
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    assert!(effects.iter().all(Vec::is_empty), "{effects:?}");
}

/// A scroller under a filter is a layer in it: the filter, its chunks in
/// two layers (the scroller's background and border, and what scrolls),
/// is handed to the compositor, which draws them into its render surface.
#[test]
fn a_scroller_under_a_filter_is_a_layer_in_it() {
    for style in [
        "filter: blur(2px)",
        "filter: grayscale(1) drop-shadow(red 2px 2px)",
    ] {
        let p = scroller(&format!("{style}; background-color: green"));
        assert_eq!(paint::composited_scrollers(&p.pre.trees), [true], "{style}");
        let trees = &p.pre.trees;
        let filter = EffectNodeId(
            trees
                .effect
                .iter()
                .position(|node| node.filter.is_some())
                .expect("the filter's effect"),
        );
        let layers = layers_of(&p);
        // The page's, the scroller's background, what scrolls.
        let in_filter: Vec<bool> = layers.iter().map(|l| l.effect == filter).collect();
        assert_eq!(in_filter, [false, true, true], "{style}");
        assert_eq!(layers[2].scroller, Some(ScrollNodeId(0)), "{style}");
        let effects = paint::composited_effects(trees, &layers);
        for at in [1, 2] {
            assert_eq!(
                effects[at],
                [paint::CompositedEffect::Effect(filter)],
                "{style}"
            );
        }
    }
}

/// The document's layer stays first, with nothing in the effect it has
/// first, which the compositor draws (it has the document's background,
/// under everything): empty, as big as the document, the effect's layers
/// after it as big as what they paint.
#[test]
fn the_documents_layer_stays_first_out_of_an_effect_handed() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='position: absolute; left: 50px; top: 50px; width: 200px; height: 100px;
                     overflow: auto; background-color: yellow; filter: blur(2px)'>
           <div style='height: 300px; background-color: green'></div>
         </div>",
    );
    let layers = layers_of(&p);
    assert_eq!(layers[0].effect, EffectNodeId(0));
    assert!(layers[0].chunks.is_empty());
    assert_eq!(
        layers[0].bounds,
        RectF::new(0.0, 0.0, VIEWPORT.width, VIEWPORT.height)
    );
    assert!(layers[1..].iter().all(|l| l.effect != EffectNodeId(0)));
    assert!(layers[1].bounds.width <= 256.0, "{:?}", layers[1].bounds);
}

/// A filter on a scroller with nothing painted but what scrolls: all its
/// chunks are in the scroller's layer, which the compositor cuts to the
/// scroller's clip, inside the filter's output clip; painted in, what it
/// spreads past the scroller would be cut. It is handed to the compositor
/// all the same (an opacity, which spreads nothing, is painted in).
#[test]
fn a_filter_outside_its_layers_clip_is_handed() {
    for (style, handed) in [("filter: blur(2px)", true), ("opacity: 0.5", false)] {
        let p = paint_html(&format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div style='width: 100px; height: 100px; overflow: auto; {style}'>
               <div style='height: 300px; background-color: green'></div>
             </div>"
        ));
        let layers = layers_of(&p);
        let scroller = layers
            .iter()
            .find(|l| l.scroller.is_some())
            .expect("the scroller's layer");
        assert_eq!(scroller.effect != EffectNodeId(0), handed, "{style}");
    }
}

/// A scroller scaled, turned or skewed is a layer (its clip in its own
/// space, around its content, where the compositor cuts its quads), as big
/// as what scrolls, in its own space; flattened, it isn't (it is drawn
/// nowhere). Turned with rounded corners, it isn't: its corners would
/// need a render surface; scaled, it is (they stay on the axes).
#[test]
fn a_scroller_turned_or_scaled_is_a_layer() {
    for style in [
        "transform: scale(2)",
        "transform: rotate(30deg)",
        "transform: skewX(20deg)",
        "transform: scale(1.5) rotate(90deg); border-radius: 10px",
        "transform: scale(2); border-radius: 10px",
        // Its rounded clip off the root's axes: drawn in a render surface
        // of its space (an effect synthesized at it).
        "transform: rotate(30deg); border-radius: 10px",
    ] {
        let p = scroller(style);
        assert_eq!(paint::composited_scrollers(&p.pre.trees), [true], "{style}");
        // Painted after what follows it (its transform makes it a stacking
        // context): the page's layer, then its.
        let layers = layers_of(&p);
        let scrollers: Vec<_> = layers.iter().map(|l| l.scroller).collect();
        assert_eq!(scrollers, [None, Some(ScrollNodeId(0))], "{style}");
        assert_eq!(
            layers[1].bounds,
            RectF::new(0.0, 0.0, 100.0, 300.0),
            "{style}"
        );
    }
    let p = scroller("transform: scale(0, 1)");
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [false]);
}

/// A scroller showing its back with `backface-visibility: hidden`, or in a
/// box scaled to nothing in depth, is drawn nowhere and isn't a layer,
/// though its own transform to the root can be inverted (flattened by its
/// own transform, for the second). Facing the viewer, or in a box scaled
/// to something, it is.
#[test]
fn a_scroller_turned_away_or_in_a_box_scaled_flat_isnt_a_layer() {
    for (style, layer) in [
        ("transform: rotateY(180deg)", true),
        (
            "transform: rotateY(180deg); backface-visibility: hidden",
            false,
        ),
    ] {
        let p = scroller(style);
        assert_eq!(
            paint::composited_scrollers(&p.pre.trees),
            [layer],
            "{style}"
        );
    }
    for (outer, layer) in [("scaleZ(2)", true), ("scaleZ(0)", false)] {
        let p = paint_html(&format!(
            "<style>html, body {{ margin: 0 }} div {{ width: 100px }}</style>
             <div style='transform: {outer}'>
               <div style='height: 100px; overflow: auto; transform: translateX(1px)'>
                 <div style='height: 300px; background-color: green'></div>
               </div>
             </div>"
        ));
        assert_eq!(
            paint::composited_scrollers(&p.pre.trees),
            [layer],
            "{outer}"
        );
    }
}

/// A scroller in a turned scroller is a layer: turned with it, the outer
/// one's clip is on its axes too (its quads cut to it); turned another
/// way, neither the outer clip's axes nor the root's are its, and the
/// clip is drawn in a render surface of its own space, an effect
/// synthesized at it.
#[test]
fn a_scroller_in_a_turned_one_is_a_layer_turned_with_it() {
    let page = |inner: &str| {
        paint_html(&format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div style='width: 200px; height: 150px; overflow: auto; transform: rotate(30deg)'>
               <div style='width: 100px; height: 100px; overflow: auto; {inner}'>
                 <div style='height: 300px; background: blue'></div>
               </div>
               <div style='height: 300px'></div>
             </div>"
        ))
    };
    let effects = |p: &Painted| {
        let layers = layers_of(p);
        let inner = layers
            .iter()
            .position(|l| l.scroller == Some(ScrollNodeId(1)))
            .unwrap_or_else(|| panic!("the inner scroller's layer: {layers:#?}"));
        paint::composited_effects(&p.pre.trees, &layers)[inner].clone()
    };
    let with = page("");
    assert_eq!(paint::composited_scrollers(&with.pre.trees), [true, true]);
    assert_eq!(effects(&with), []);
    let other = page("transform: rotate(15deg)");
    assert_eq!(paint::composited_scrollers(&other.pre.trees), [true, true]);
    let outer_clip = other.pre.trees.scroll(ScrollNodeId(0)).overflow_clip;
    assert_eq!(
        effects(&other),
        [paint::CompositedEffect::AxisAlignment(outer_clip)]
    );
}

#[test]
fn the_documents_layer_comes_first_even_with_nothing_in_it() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 100px; height: 100px; overflow: auto'>
           <div style='height: 300px; background-color: green'></div>
         </div>",
    );
    let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
    assert_eq!(layers[0].scroller, None);
    assert!(layers[0].chunks.is_empty());
    assert_eq!(layers[1].scroller, Some(ScrollNodeId(0)));
    let p = paint_html("<div></div>");
    assert_eq!(
        paint::layerize(&p.artifact, &p.pre.trees, VIEWPORT),
        [PendingLayer {
            scroller: None,
            sticky: None,
            perspective: None,
            perspective_clip: None,
            fixed: false,
            background_clip: None,
            chunks: 0..0,
            effect: EffectNodeId(0),
            bounds: RectF::new(0.0, 0.0, VIEWPORT.width, VIEWPORT.height),
            foreign: None,
            mask: None,
        }]
    );
}

/// The scroller's content is in its own space with the origin at the
/// padding box's top left, and unscrolled: its display list doesn't depend
/// on the offset, which the compositor applies.
#[test]
fn a_scroller_layers_content_is_in_its_own_space() {
    let p = scroller("border-top: 10px solid");
    let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
    let layer = &layers[1];
    assert_eq!(layer.bounds.y, 60.0, "under the border");
    let list = layer.display_list(&p.artifact, &p.pre.trees);
    // The green content, at 60 in the scroller's space, drawn moved up by
    // the layer's origin: at the layer's top, whatever the offset.
    let ops = list.ops();
    let at = ops
        .iter()
        .position(|op| matches!(op, PaintOp::DrawRect { rect, .. } if *rect == RectF::new(0.0, 60.0, 100.0, 300.0)))
        .expect("the content");
    let matrix = ops[..at].iter().rev().find_map(|op| match op {
        PaintOp::SetMatrix { transform } => Some(*transform),
        _ => None,
    });
    assert_eq!(matrix, Some(Affine::translate(0.0, -60.0)), "{ops:?}");
}

/// A scroller at a fractional position: its layer's origin is on the
/// device pixel grid too, so its content, snapped in the document's space,
/// lands on whole device pixels in the layer as well.
#[test]
fn a_scroller_layer_is_on_the_device_pixel_grid() {
    let html = SCROLLER.replace("STYLE", "margin-top: 0.25px");
    for (dsf, y) in [(1.0, 50.0), (2.0, 50.5)] {
        let p = paint_html_at(&html, dsf);
        let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
        let bounds = layers[1].bounds;
        assert_eq!(bounds.y, y, "at {dsf}x");
        assert_eq!(bounds.bottom(), y + 300.0, "at {dsf}x");
    }
}

/// The bounds of the layer of what is painted after a container, in CSS
/// px: `html` painted at `dsf`.
fn after_bounds(html: &str, dsf: f32) -> RectF {
    let p = paint_html_at(html, dsf);
    let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
    assert_eq!(layers.len(), 3, "before, the scroller, after");
    layers[2].bounds
}

/// What is painted after a container is a layer as big as it, out to the
/// layer grid of device pixels: not the whole document.
#[test]
fn the_layer_after_a_scroller_is_as_big_as_what_it_paints() {
    let html = SCROLLER.replace("STYLE", "");
    // The blue box, 0,150 100x50, out to 64 device px.
    assert_eq!(
        after_bounds(&html, 1.0),
        RectF::new(0.0, 128.0, 128.0, 128.0)
    );
    assert_eq!(
        after_bounds(&html, 2.0),
        RectF::new(0.0, 128.0, 128.0, 96.0)
    );
    // Off the grid on the left too: 300 to 400.
    let right = html.replace(
        "height: 50px; background-color: blue",
        "height: 50px; margin-left: 300px; background-color: blue",
    );
    assert_eq!(
        after_bounds(&right, 1.0),
        RectF::new(256.0, 128.0, 192.0, 128.0)
    );
    // Growing between two lines, it stays as it is; past them, it grows.
    let taller = html.replace(
        "height: 50px; background-color: blue",
        "height: 100px; background-color: blue",
    );
    assert_eq!(
        after_bounds(&taller, 1.0),
        RectF::new(0.0, 128.0, 128.0, 128.0)
    );
    let tallest = html.replace(
        "height: 50px; background-color: blue",
        "height: 200px; background-color: blue",
    );
    assert_eq!(
        after_bounds(&tallest, 1.0),
        RectF::new(0.0, 128.0, 128.0, 256.0)
    );
}

/// What is painted is cut by its clips, and taken through its transforms.
#[test]
fn the_layer_after_a_scroller_is_what_its_clips_and_transforms_leave() {
    let after = |style: &str| {
        after_bounds(
            &SCROLLER.replace(
                "<div style='height: 50px; background-color: blue'></div>",
                // The second box is all clipped away: nothing of it counts.
                &format!(
                    "<div style='{style}'><div style='height: 2000px; background-color: blue'></div>\
                     <div style='height: 50px; background-color: red'></div></div>"
                ),
            ),
            1.0,
        )
    };
    // Clipped to 100px: the 2000px inside doesn't count. (By `clip`, so it
    // isn't a scroller of its own.)
    let clipped = "height: 100px; overflow: clip";
    assert_eq!(after(clipped), RectF::new(0.0, 128.0, 128.0, 128.0));
    // Moved down, and its origin with it.
    let moved = after(&format!("{clipped}; transform: translate(0, 300px)"));
    assert_eq!(moved, RectF::new(0.0, 448.0, 128.0, 128.0));
}

/// What is painted outside the document isn't seen: the layer stops at it.
#[test]
fn the_layer_after_a_scroller_stays_in_the_document() {
    let html = SCROLLER.replace(
        "<div style='height: 50px; background-color: blue'></div>",
        "<div style='height: 50px; margin-left: -300px; width: 400px; background-color: blue'></div>",
    );
    assert_eq!(after_bounds(&html, 1.0).x, 0.0);
}

/// Anti-aliasing reaches a pixel past what isn't drawn on whole pixels: a
/// scaled box ending on a line of the grid goes on to the next.
#[test]
fn the_layer_after_a_scroller_takes_the_pixel_anti_aliasing_reaches() {
    // At 181 (after the 150 above), 50px high, scaled 2x about its center:
    // 156 to 256.
    let html = SCROLLER.replace(
        "<div style='height: 50px; background-color: blue'></div>",
        "<div style='margin-top: 31px; height: 50px; background-color: blue; transform: scale(2)'></div>",
    );
    assert_eq!(
        after_bounds(&html, 1.0),
        RectF::new(0.0, 128.0, 192.0, 192.0)
    );
}

/// The layer holds everything after the container, each side taken from
/// another box: the first painted is in the middle, one further right and
/// down, and the last (a stacking context, so painted after) moved up to
/// the left.
#[test]
fn the_layer_after_a_scroller_holds_all_it_paints() {
    let html = SCROLLER.replace(
        "<div style='height: 50px; background-color: blue'></div>",
        "<div style='margin: 120px 0 0 300px; height: 50px; background-color: blue'></div>\
         <div style='height: 50px; background-color: blue; transform: translate(0, -300px)'></div>\
         <div style='margin: 100px 0 0 450px; height: 50px; background-color: blue'></div>",
    );
    // 300,270 to 400,320; 450,470 to 550,520; 0,20 to 100,70.
    assert_eq!(after_bounds(&html, 1.0), RectF::new(0.0, 0.0, 576.0, 576.0));
}

/// Content fixed to the main frame's viewport is a layer of its own, as
/// big as what it paints, so the compositor can keep it where it is while
/// it scrolls the rest.
#[test]
fn fixed_content_is_a_layer_of_its_own() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='height: 50px; background-color: red'></div>
         <div id=bar style='position: fixed; top: 0; left: 0; width: 200px; height: 30px;
           background-color: green'>
           <div style='transform: translate(5px); width: 10px; height: 10px;
             background-color: red'></div>
         </div>
         <div style='height: 2000px; background-color: blue'></div>",
    );
    let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
    let fixed: Vec<&PendingLayer> = layers.iter().filter(|layer| layer.fixed).collect();
    // One layer for all of it: what is under the fixed box is fixed too,
    // transform of its own or not.
    assert_eq!(fixed.len(), 1, "one fixed layer: {layers:?}");
    assert_eq!(fixed[0].chunks.len(), 2, "the box and the transformed one");
    // What it paints, grown to the layer grid, as any layer that isn't a
    // scroller's is.
    assert_eq!(fixed[0].bounds, RectF::new(0.0, 0.0, 256.0, 64.0));
    // The document's own layer is still the whole document, and the flow
    // around the fixed box stays in it.
    assert!(!layers[0].fixed);
    assert_eq!(
        layers[0].bounds,
        RectF::new(0.0, 0.0, 800.0, layout::document_size(&p.view).height)
    );
}

/// A scroller is a layer under rounded clips: its quads cut to the
/// innermost; each one around it the quad of a render surface of an effect
/// synthesized at it (a quad takes one).
#[test]
fn a_scroller_is_a_layer_under_rounded_clips() {
    // Its own rounded clip: Viz cuts its quads to it.
    let p = scroller("border-radius: 10px");
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [true]);
    let layers = layers_of(&p);
    assert!(
        paint::composited_effects(&p.pre.trees, &layers)
            .iter()
            .all(|effects| effects.is_empty())
    );
    // In another rounded clip as well: an effect at that one.
    let p = paint_html(
        "<div style='width: 200px; height: 200px; overflow: hidden; border-radius: 20px'>
           <div style='height: 100px; overflow: auto; border-radius: 10px'>
             <div style='height: 300px; background: blue'></div>
           </div>
         </div>",
    );
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [false, true]);
    let layers = layers_of(&p);
    let content = layers
        .iter()
        .position(|l| l.scroller == Some(ScrollNodeId(1)))
        .expect("the scroller's layer");
    let outer = p
        .pre
        .trees
        .clip_chain(p.pre.trees.scroll(ScrollNodeId(1)).overflow_clip)
        .into_iter()
        .find(|&c| p.pre.trees.clip[c.0].is_rounded())
        .expect("the outer rounded clip");
    assert_eq!(
        paint::composited_effects(&p.pre.trees, &layers)[content],
        [paint::CompositedEffect::RoundedCorner(outer)]
    );
    // A rounded clip around a square scroller is the one.
    let p = paint_html(
        "<div style='width: 200px; height: 200px; overflow: hidden; border-radius: 20px'>
           <div style='height: 100px; overflow: auto'>
             <div style='height: 300px'></div>
           </div>
         </div>",
    );
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [false, true]);
}

/// Every canvas shows a 1×1 snapshot.
struct Snapshots;

impl paint::PaintImages for Snapshots {
    fn canvas(&self, _: NodeId) -> Option<gfx::ImageData> {
        Some(gfx::ImageData::decoded(gfx::Size::new(1, 1), vec![0; 4]))
    }
}

/// `html` painted with every canvas showing a snapshot.
fn paint_canvases(html: &str) -> Painted {
    paint_html_with(html, 1.0, &Snapshots)
}

fn layers_of(p: &Painted) -> Vec<PendingLayer> {
    paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view))
}

/// A canvas in `style`, with something before and after it.
fn canvas(style: &str) -> Painted {
    paint_canvases(&format!(
        "<style>html, body {{ margin: 0 }}</style>
         <div style='height: 10px; background: red'></div>
         <div style='{style}'><canvas width=20 height=10 style='display: block; border: 1px solid'></canvas></div>
         <div>after</div>"
    ))
}

/// The chunk of the canvas's item.
fn canvas_chunk(p: &Painted) -> usize {
    p.artifact
        .chunks
        .iter()
        .position(|chunk| {
            p.artifact.items[chunk.items.start].kind == paint::DisplayItemKind::Canvas
        })
        .expect("a canvas's chunk")
}

/// A canvas is painted into the layer it is in, with what is before and
/// after it (Blink's canvas drawn on the CPU while Viz composites on the
/// GPU: not composited), under an effect, a transform, a rounded clip or
/// none: no layer of its own, and no effect handed to the compositor for
/// it.
#[test]
fn a_canvas_is_painted_into_the_layer_it_is_in() {
    for style in [
        "",
        "opacity: 0.5",
        "filter: blur(1px)",
        "transform: translate(5px, 5px)",
        "transform: matrix(1, 0.2, 0, 1, 0, 0)",
        "transform: scale(2)",
        "transform: scale(0)",
        "overflow: hidden; border-radius: 5px",
    ] {
        let p = canvas(style);
        let layers = layers_of(&p);
        assert_eq!(layers.len(), 1, "{style}: {layers:?}");
        assert!(layers[0].chunks.contains(&canvas_chunk(&p)), "{style}");
        assert_eq!(layers[0].effect, EffectNodeId(0), "{style}");
        assert_eq!(
            layers[0].transform(&p.pre.trees),
            TransformNodeId(0),
            "{style}"
        );
    }
    // On the canvas alone, under its own opacity: painted in all the same.
    let alone =
        paint_canvases("<canvas width=20 height=10 style='display: block; opacity: 0.5'></canvas>");
    let layers = layers_of(&alone);
    assert_eq!(layers.len(), 1, "{layers:?}");
    assert_eq!(layers[0].effect, EffectNodeId(0));
}

/// In a scroller that is a layer, a canvas is painted into the scroller's
/// layer, and so moves with it.
#[test]
fn a_canvas_in_a_scroller_layer_is_painted_into_it() {
    let p = paint_canvases(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 100px; height: 50px; overflow: auto'>
           <canvas width=20 height=10 style='display: block'></canvas>
           <div style='height: 300px'></div>
         </div>",
    );
    assert_eq!(paint::composited_scrollers(&p.pre.trees), [true]);
    let chunk = canvas_chunk(&p);
    let layer = layers_of(&p)
        .into_iter()
        .find(|layer| layer.chunks.contains(&chunk))
        .expect("the canvas's layer");
    assert_eq!(layer.scroller, Some(ScrollNodeId(0)));
}

/// A fixed box a `transform` around it contains scrolls with it: it is
/// no fixed layer, nor is anything else.
#[test]
fn a_contained_fixed_box_is_no_fixed_layer() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='transform: translate(0); height: 50px'>
           <div style='position: fixed; top: 0; width: 200px; height: 30px; background-color: green'></div>
         </div>
         <div style='height: 2000px; background-color: blue'></div>",
    );
    let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
    assert!(layers.iter().all(|layer| !layer.fixed), "{layers:?}");
}

/// The keys of the sticky boxes of `p`, by their `id`s, and whether the
/// compositor moves each.
fn sticky_moved(p: &Painted) -> Vec<(String, bool)> {
    let trees = &p.pre.trees;
    let moved = paint::composited_sticky(trees, &paint::composited_scrollers(trees));
    let names = names(&p.ids);
    trees
        .transform
        .iter()
        .zip(moved)
        .filter_map(|(node, moved)| {
            let key = node.sticky?.key;
            Some((names[&key.0].clone(), moved))
        })
        .collect()
}

/// Each element's `id` by its node.
fn names(ids: &HashMap<String, NodeId>) -> HashMap<NodeId, String> {
    ids.iter().map(|(name, &id)| (id, name.clone())).collect()
}

const STICKY: &str = "<style>html, body { margin: 0 } .s { position: sticky; top: 0; height: 20px }
       .c { height: 100px; overflow: auto } .tall { height: 300px }</style>
     <div class=s id=viewport></div>
     <div class=c><div class=s id=layer></div><div class=tall></div></div>
     <div class=c style='opacity: 0.5'><div class=s id=painted></div><div class=tall></div></div>
     <div class=c><div class=s id=still></div></div>
     <div style='transform: scale(0, 1); height: 1000px'><div class=s id=flattened></div></div>
     <div style='position: fixed; top: 0; height: 50px; width: 50px'><div class=s id=fixed></div></div>
     <div style='filter: opacity(0.5); height: 500px'><div class=s id=filtered></div></div>
     <div style='height: 2000px'></div>";

/// The compositor moves a sticky box in the main frame's viewport or in a
/// container that is a layer (under an opacity or a filter too, which are
/// handed to it), if what is in it can be a layer; not one in a container
/// painted with what is around it (with nothing to scroll), scaled to
/// nothing, or in a box fixed to the viewport.
#[test]
fn the_compositor_moves_the_sticky_boxes_that_can_be_layers() {
    let p = paint_html(STICKY);
    assert_eq!(
        sticky_moved(&p),
        [
            ("viewport".into(), true),
            ("layer".into(), true),
            ("painted".into(), true),
            ("still".into(), false),
            ("flattened".into(), false),
            ("filtered".into(), true),
            ("fixed".into(), false),
        ]
    );
}

/// A sticky box the compositor moves is a layer of its own, in its
/// translation's space, as big as what it paints there: not cut by the
/// clips around it (the compositor's, where it is drawn), but by those in
/// it. It is stacked: painted after the content around it, in flow.
#[test]
fn a_sticky_box_the_compositor_moves_is_a_layer() {
    let html = "<style>html, body { margin: 0 }</style>
        <div style='height: 100px; width: 100px; overflow: auto'>
          <div style='height: 200px'></div>
          <div style='position: sticky; bottom: 0; height: 20px; overflow: clip; background: green'>
            <div style='height: 50px; width: 300px; background: blue'></div>
          </div>
          <div style='height: 100px; background: red'></div>
        </div>
        <div style='position: sticky; top: 0; height: 20px; background: green'></div>
        <div style='height: 2000px; background: red'></div>";
    let p = paint_html(html);
    let layers = paint::layerize(&p.artifact, &p.pre.trees, layout::document_size(&p.view));
    let owners: Vec<_> = layers
        .iter()
        .map(|l| (l.scroller, l.sticky.is_some()))
        .collect();
    assert_eq!(
        owners,
        [
            (None, false),
            (Some(ScrollNodeId(0)), false),
            (None, false),
            (Some(ScrollNodeId(0)), true),
            (None, true),
        ]
    );
    // The bottom one is laid out at 200, below its container's 100: what
    // it paints, cut to its own 100x20, out to the layer grid.
    let bottom = &layers[3];
    assert_eq!(bottom.bounds, RectF::new(0.0, 192.0, 128.0, 64.0));
    assert_eq!(bottom.transform(&p.pre.trees), bottom.sticky.unwrap());
    assert_eq!(
        bottom.clip(&p.pre.trees),
        p.pre.trees.scroll(ScrollNodeId(0)).overflow_clip
    );
    // The top one, 800px wide at 100.
    let top = &layers[4];
    assert_eq!(top.bounds, RectF::new(0.0, 64.0, 832.0, 64.0));
    assert_eq!(top.clip(&p.pre.trees), ClipNodeId(0));
}

/// A sticky box in a turned container that is a layer is a layer too, as
/// big as what it paints in its own space (turned with it), not where it
/// is in the root's.
#[test]
fn a_sticky_box_in_a_turned_container_is_a_layer_in_its_space() {
    let html = "<style>html, body { margin: 0 }</style>
        <div style='margin-left: 600px; width: 200px; height: 100px; overflow: auto; transform: rotate(30deg)'>
          <div style='position: sticky; top: 0; height: 20px; background: green'></div>
          <div style='height: 300px'></div>
        </div>";
    let p = paint_html(html);
    let sticky = layers_of(&p)
        .into_iter()
        .find(|layer| layer.sticky.is_some())
        .expect("a sticky layer");
    // Its 200x20 at its space's origin, out to the layer grid.
    assert_eq!(sticky.bounds, RectF::new(0.0, 0.0, 256.0, 64.0));
}

/// A container in a sticky box the compositor moves is a layer moved by
/// both: its content in its own layer, in its scroll translation's space
/// under the box's translation.
#[test]
fn a_container_in_a_sticky_box_moves_with_it() {
    let html = "<style>html, body { margin: 0 }</style>
        <div style='position: sticky; top: 0; background: green'>
          <div style='height: 100px; width: 100px; overflow: auto'>
            <div style='height: 300px; background: blue'></div>
          </div>
        </div>
        <div style='height: 2000px'></div>";
    let p = paint_html(html);
    let trees = &p.pre.trees;
    let layers = paint::layerize(&p.artifact, trees, layout::document_size(&p.view));
    let owners: Vec<_> = layers
        .iter()
        .map(|l| (l.scroller, l.sticky.is_some()))
        .collect();
    assert_eq!(
        owners,
        [(None, false), (None, true), (Some(ScrollNodeId(0)), false)]
    );
    let sticky = layers[1].sticky.unwrap();
    let mut node = Some(layers[2].transform(trees));
    let mut chain = Vec::new();
    while let Some(n) = node {
        chain.push(n);
        node = trees.transform[n.0].parent;
    }
    assert!(chain.contains(&sticky));
}

/// What paint paints with: the sticky boxes the compositor moves where
/// they were laid out, those it doesn't where they stick.
#[test]
fn unscrolled_unmoves_the_sticky_boxes_the_compositor_moves() {
    let (view, ids) = page::lay_out(STICKY, VIEWPORT);
    let positions = layout::StickyPositions::new(&view, VIEWPORT);
    let stuck = layout::StickyState {
        offsets: positions.offsets(&Default::default(), gfx::PointF::new(0.0, 500.0)),
        reaches: positions.reaches(),
    };
    let pre = paint::pre_paint_frame_tree(
        &view,
        &Default::default(),
        &stuck,
        &Default::default(),
        1.0,
        gfx::PointF::new(0.0, 500.0),
        None,
    );
    let names = names(&ids);
    let index = |pre: &PrePaint, id: &str| {
        pre.trees
            .transform
            .iter()
            .position(|node| {
                node.sticky
                    .is_some_and(|s| names.get(&s.key.0).is_some_and(|name| name == id))
            })
            .unwrap()
    };
    let matrix = |pre: &PrePaint, id: &str| pre.trees.transform[index(pre, id)].matrix;
    // The box's transform to the root and its parent's.
    let to_root = |pre: &PrePaint, id: &str| {
        let node = index(pre, id);
        let parent = pre.trees.transform[node].parent.unwrap();
        (pre.trees.to_root()[node], pre.trees.to_root()[parent.0])
    };
    // Scrolled 500: the first at 0 moves 500 down, the flattened one at
    // 320 (after 20 and three 100px containers) 180.
    assert_eq!(matrix(&pre, "viewport"), Transform::translate(0.0, 500.0));
    assert_eq!(matrix(&pre, "flattened"), Transform::translate(0.0, 180.0));
    let unscrolled = pre.unscrolled(&Default::default());
    assert_eq!(matrix(&unscrolled, "viewport"), Transform::IDENTITY);
    assert_eq!(matrix(&unscrolled, "flattened"), matrix(&pre, "flattened"));
    // What the nodes come to follows them: unmoved, the box is where its
    // parent is.
    let (moved, parent) = to_root(&pre, "viewport");
    assert_ne!(moved, parent);
    let (unmoved, parent) = to_root(&unscrolled, "viewport");
    assert_eq!(unmoved, parent);
}

/// What paint paints with: a container the compositor scrolls at its
/// scroll origin, and what is in it follows; at the origin already,
/// nothing moves.
#[test]
fn unscrolled_unscrolls_the_containers_the_compositor_scrolls() {
    let (view, ids) = page::lay_out(
        "<style>html, body { margin: 0 }</style>
         <div id=c style='height: 100px; overflow: auto'><div style='height: 300px'></div></div>",
        VIEWPORT,
    );
    let pre_paint = |by: f32| {
        let scroll: paint::ScrollOffsets = [(ids["c"], gfx::PointF::new(0.0, by))]
            .into_iter()
            .collect();
        paint::pre_paint_frame_tree(
            &view,
            &scroll,
            &Default::default(),
            &Default::default(),
            1.0,
            gfx::PointF::new(0.0, 0.0),
            None,
        )
    };
    let composited: gfx::NodeIdHashSet = [ids["c"]].into_iter().collect();
    let translation = |pre: &PrePaint| {
        pre.trees
            .scroll_nodes()
            .find(|(_, node)| node.element == ids["c"])
            .unwrap()
            .1
            .scroll_translation
    };
    let scrolled = pre_paint(50.0);
    let node = translation(&scrolled).0;
    assert_eq!(
        scrolled.trees.to_root()[node],
        Transform::translate(0.0, -50.0)
    );
    let unscrolled = scrolled.unscrolled(&composited);
    assert_eq!(unscrolled.trees.to_root()[node], Transform::IDENTITY);
    let at_origin = pre_paint(0.0);
    let unscrolled = at_origin.unscrolled(&composited);
    assert_eq!(unscrolled.trees.to_root(), at_origin.trees.to_root());
}

/// What the transform nodes come to is worked out once a pre-paint, and
/// read many times: a node changed after it and read through is caught on
/// the read (debug builds).
#[cfg(debug_assertions)]
#[test]
#[should_panic(expected = "a transform node changed since `update_transforms`")]
fn a_transform_node_changed_after_pre_paint_is_caught_on_the_read() {
    let mut p = paint_html("<div style='transform: translateX(5px)'></div>");
    let last = p.pre.trees.transform.len() - 1;
    p.pre.trees.transform[last].matrix = Transform::translate(6.0, 0.0);
    let _ = p.pre.trees.to_root();
}

/// `id`'s box in `p`'s tree: its own transform node and its content's.
fn transform_nodes(p: &Painted, id: &str) -> (usize, usize) {
    fn box_of(fragment: &std::sync::Arc<BoxFragment>, node: NodeId) -> Option<&BoxFragment> {
        if fragment.node == Some(node) && fragment.pseudo.is_none() {
            return Some(fragment);
        }
        fragment
            .children
            .iter()
            .find_map(|child| box_of(&child.fragment, node))
    }
    let properties = p.pre.properties(box_of(&p.view, p.ids[id]).unwrap());
    (
        properties.local.transform.0,
        properties.contents.transform.0,
    )
}

/// A box turned edge-on (`rotateX(90deg)`, a matrix that can be inverted)
/// flattens what is in it onto a line: their transform to the root can't
/// be inverted, and they are hidden as under `scale(0)`.
#[test]
fn what_is_flattened_onto_a_line_is_singular() {
    let p = paint_html(
        "<div id=outer style='transform: rotateX(90deg)'>
           <div id=inner style='transform: translateX(1px)'>a</div>
         </div>",
    );
    let (outer, _) = transform_nodes(&p, "outer");
    let (inner, _) = transform_nodes(&p, "inner");
    let singular = p.pre.trees.singular_transforms();
    assert!(!singular[outer]);
    assert!(p.pre.trees.transform[inner].matrix.is_invertible());
    assert!(singular[inner]);
}

/// A box in a flat leaf of a 3D rendering context is on the leaf's plane:
/// whether it faces away is by its own transform there, not by the
/// context's turn (a leaf turned around with it shows the box's front).
#[test]
fn a_box_in_a_flat_leaf_faces_away_by_its_own_transform() {
    let p = paint_html(
        "<div style='transform-style: preserve-3d; transform: rotateY(180deg)'>
           <div style='transform: translateX(1px)'>
             <div id=box style='backface-visibility: hidden; transform: translateX(2px)'>a</div>
           </div>
         </div>",
    );
    let (node, _) = transform_nodes(&p, "box");
    assert!(p.pre.trees.transform[node].backface_hidden);
    assert!(p.pre.trees.to_root()[node].is_back_face_visible());
    assert!(!p.pre.trees.backface_culled()[node]);
}

/// A 3D rendering context in a flat leaf of another, under the leaf's
/// `perspective`: on the leaf's plane (its transform flattened), then
/// through the perspective and its own transform, its depth kept.
#[test]
fn a_3d_context_in_a_flat_leaf_keeps_its_depth_on_the_leafs_plane() {
    let p = paint_html(
        "<div style='transform-style: preserve-3d; perspective: 500px'>
           <div id=leaf style='transform: rotateY(40deg); perspective: 300px'>
             <div id=nested style='transform-style: preserve-3d; transform: rotateX(30deg)'>a</div>
           </div>
         </div>",
    );
    let (leaf, perspective) = transform_nodes(&p, "leaf");
    let (nested, _) = transform_nodes(&p, "nested");
    let trees = &p.pre.trees;
    assert_eq!(
        trees.transform[nested].parent.map(|n| n.0),
        Some(perspective)
    );
    assert_eq!(
        trees.to_root()[nested],
        trees.to_root()[leaf]
            .flatten()
            .then(&trees.transform[perspective].matrix)
            .then(&trees.transform[nested].matrix)
    );
}

/// A sticky box's layer is under the clips around the box, which don't move
/// with it: an `overflow: clip` ancestor's, not only its scroller's.
#[test]
fn a_sticky_layer_is_under_the_clips_around_it() {
    let html = "<style>html, body { margin: 0 }</style>
        <div style='height: 300px; overflow: clip'>
          <div style='position: sticky; top: 0; height: 20px; background: green'></div>
        </div>
        <div style='height: 2000px'></div>";
    let p = paint_html(html);
    let trees = &p.pre.trees;
    let layers = paint::layerize(&p.artifact, trees, layout::document_size(&p.view));
    let sticky = layers
        .iter()
        .find(|l| l.sticky.is_some())
        .expect("a sticky layer");
    let clip = sticky.clip(trees);
    assert_ne!(clip, ClipNodeId(0));
    assert_eq!(
        trees.clip[clip.0].rect,
        Some(RectF::new(0.0, 0.0, 800.0, 300.0))
    );
}

/// A fixed box under a filter isn't a layer of its own (the filter is its
/// containing block): with nothing else of its own under it, the filter,
/// and an opacity in it, are in one layer, painted there (Blink
/// decomposites it), not handed to the compositor.
#[test]
fn a_filter_over_one_layer_is_painted_into_it() {
    for style in ["filter: blur(1px)", "filter: blur(1px); opacity: 0.5"] {
        let p = paint_html(&format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div style='{style}'>
               <div style='height: 20px; background: yellow'></div>
               <div style='opacity: 0.5'>
                 <div style='height: 20px; background: blue'></div>
                 <div style='position: fixed; top: 0; width: 20px; height: 20px; background: green'></div>
               </div>
             </div>"
        ));
        let layers = layers_of(&p);
        assert!(!layers.iter().any(|l| l.fixed), "{style}");
        assert!(
            layers.iter().all(|l| l.effect == EffectNodeId(0)),
            "{style}: {layers:?}"
        );
    }
}

/// A layer in an effect handed to the compositor doesn't paint it: its
/// display list has no layer for its opacity (the compositor's), but for
/// an effect inside it.
#[test]
fn a_layer_doesnt_paint_the_effect_it_is_handed() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='opacity: 0.5'>
           <div style='height: 20px; background: yellow'></div>
           <div style='height: 50px; overflow: auto'>
             <div style='height: 300px; background: green; opacity: 0.25'></div>
           </div>
         </div>",
    );
    let layers = layers_of(&p);
    let content = layers
        .iter()
        .find(|l| l.scroller.is_some())
        .expect("the scroller's layer");
    assert_ne!(content.effect, EffectNodeId(0));
    let alphas: Vec<f32> = content
        .display_list(&p.artifact, &p.pre.trees)
        .ops()
        .iter()
        .filter_map(|op| match op {
            compositor_paint::PaintOp::SaveLayerAlpha { alpha, .. } => Some(*alpha),
            _ => None,
        })
        .collect();
    assert_eq!(alphas, [0.25], "the inner one's only");
}

/// Under an opacity handed to the compositor, a clip may be drawn into its
/// render surface or (over one layer) into the one around: one on the
/// root's axes but not the opacity's, which the layer it is around doesn't
/// share either, keeps the axes of neither for sure, and gets an effect of
/// its own space (Blink's `EffectStateMayBe2dAxisMisalignedToRenderSurface`).
#[test]
fn a_clip_under_an_opacity_that_may_be_drawn_off_its_axes_gets_its_space() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='position: absolute; left: 50px; top: 50px; width: 200px; opacity: 0.5; transform: rotate(30deg)'>
           <div style='height: 10px; background: yellow'></div>
           <div style='width: 100px; height: 100px; overflow: hidden; transform: rotate(-30deg)'>
             <div style='width: 60px; height: 40px; overflow: auto; transform: rotate(10deg)'>
               <div style='height: 300px; background: blue'></div>
             </div>
           </div>
         </div>",
    );
    let layers = layers_of(&p);
    let index = layers
        .iter()
        .position(|l| l.scroller.is_some())
        .expect("a scroller's layer");
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    assert!(
        matches!(
            effects[index][..],
            [
                paint::CompositedEffect::Effect(_),
                paint::CompositedEffect::AxisAlignment(_)
            ]
        ),
        "{:?}",
        effects[index]
    );
}

/// A clip around an opacity handed to the compositor may be on the
/// opacity's render surface's quad (over two layers) or on the layer's
/// (over one): one on the layer's axes but not the opacity's keeps the axes
/// of neither for sure, and gets an effect of its own space. (The opacity's
/// layers are scrollers under the clip: a layer of other content has the
/// root's clip, the clip painted in it, and the opacity's group is around
/// that, the clip on the layers' quads.)
#[test]
fn a_clip_over_an_opacity_that_may_bear_it_off_its_axes_gets_its_space() {
    let p = paint_html(
        "<style>html, body { margin: 0 }
                .s { width: 60px; height: 40px; overflow: auto; transform: rotate(30deg) }</style>
         <div style='position: absolute; left: 100px; top: 50px; width: 200px; height: 150px;
                     overflow: hidden; transform: rotate(30deg)'>
           <div style='opacity: 0.5; transform: rotate(-30deg)'>
             <div class='s'><div style='height: 300px; background: blue'></div></div>
             <div class='s'><div style='height: 300px; background: blue'></div></div>
           </div>
         </div>",
    );
    let layers = layers_of(&p);
    let index = layers
        .iter()
        .position(|l| l.scroller.is_some())
        .expect("a scroller's layer");
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    assert!(
        matches!(
            effects[index][..],
            [
                paint::CompositedEffect::AxisAlignment(_),
                paint::CompositedEffect::Effect(_)
            ]
        ),
        "{:?}",
        effects[index]
    );
}

/// A filter's render surface is sure to be one, a path clip's too (an
/// opacity's the compositor may drop): a clip on a turned filter's or
/// path clip's axes is drawn into it, and needs no effect of its own; on a
/// turned opacity's, it may be drawn into the root's pass, off its axes,
/// and gets one (the scroller in it, turned again, can't bear it).
#[test]
fn a_clip_on_a_filters_axes_is_drawn_into_its_render_surface() {
    for (style, synthesized) in [
        ("filter: grayscale(1)", false),
        (
            "clip-path: polygon(0 0, 100% 0, 100% 100%, 0 100%, 0 50%)",
            false,
        ),
        ("opacity: 0.5", true),
    ] {
        let p = paint_html(&format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div style='position: absolute; left: 50px; top: 50px; width: 200px; {style}; transform: rotate(30deg)'>
               <div style='height: 10px; background: yellow'></div>
               <div style='width: 100px; height: 100px; overflow: hidden'>
                 <div style='width: 60px; height: 40px; overflow: auto; transform: rotate(10deg)'>
                   <div style='height: 300px; background: blue'></div>
                 </div>
               </div>
             </div>"
        ));
        let layers = layers_of(&p);
        let index = layers
            .iter()
            .position(|l| l.scroller.is_some())
            .expect("a scroller's layer");
        let effects = paint::composited_effects(&p.pre.trees, &layers);
        let axis_aligned = effects[index]
            .iter()
            .any(|e| matches!(e, paint::CompositedEffect::AxisAlignment(_)));
        assert_eq!(axis_aligned, synthesized, "{style}: {:?}", effects[index]);
        assert!(
            matches!(
                effects[index][0],
                paint::CompositedEffect::Effect(_) | paint::CompositedEffect::ClipPath(_)
            ),
            "{style}"
        );
    }
}

/// A layer is split where the effect handed to the compositor its chunks
/// are in changes: what is painted before the group, in the same layer
/// otherwise, is a layer of its own, out of it.
#[test]
fn a_layer_is_split_at_an_effect_handed() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='height: 10px; background: red'></div>
         <div style='opacity: 0.5'>
           <div style='height: 10px; background: yellow'></div>
           <div style='height: 50px; overflow: auto'><div style='height: 300px; background: green'></div></div>
         </div>",
    );
    let layers = layers_of(&p);
    let of = |color: gfx::Color| {
        layers
            .iter()
            .find(|l| {
                p.artifact.chunks[l.chunks.clone()].iter().any(|chunk| {
                    p.artifact.items[chunk.items.clone()].iter().any(|item| {
                        matches!(&item.op, compositor_paint::PaintOp::DrawRect { flags, .. } if flags.color == color)
                    })
                })
            })
            .expect("a layer painting it")
    };
    let red = of(gfx::Color::rgb(255, 0, 0));
    let yellow = of(gfx::Color::rgb(255, 255, 0));
    assert_eq!(red.effect, EffectNodeId(0));
    assert_ne!(yellow.effect, EffectNodeId(0));
    assert_ne!(red.chunks, yellow.chunks);
}

/// An effect handed to the compositor is grouped around all its layers'
/// clips, as the compositor groups it: a layer of other content than a
/// scroller has the root's clip (what clips its content painted in it),
/// so the group is out there, and a turned clip around a scroller in it is
/// on the scroller's quads, which are on its axes: no effect is
/// synthesized.
#[test]
fn an_effects_group_is_around_its_layers_clips() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='position: absolute; left: 100px; top: 50px; width: 200px; height: 150px;
                     overflow: hidden; transform: rotate(30deg)'>
           <div style='opacity: 0.5; transform: rotate(-30deg)'>
             <div style='height: 10px; background: yellow'></div>
             <div style='width: 60px; height: 40px; overflow: auto; transform: rotate(30deg)'>
               <div style='height: 300px; background: blue'></div>
             </div>
           </div>
         </div>",
    );
    let layers = layers_of(&p);
    let index = layers
        .iter()
        .position(|l| l.scroller.is_some())
        .expect("a scroller's layer");
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    assert!(
        matches!(effects[index][..], [paint::CompositedEffect::Effect(_)]),
        "{:?}",
        effects[index]
    );
}

struct RemoteFrames(gfx::NodeIdHashMap<paint::RemoteFramePaint>);

impl paint::PaintImages for RemoteFrames {
    fn remote_frame(&self, element: gfx::NodeId) -> Option<paint::RemoteFramePaint> {
        self.0.get(&element).copied()
    }
}

fn paint_remote_frames(
    html: &str,
    states: &[(&str, paint::RemoteFramePaint)],
) -> (Painted, gfx::NodeIdHashMap<paint::RemoteFramePaint>) {
    let (view, ids) = page::lay_out(html, VIEWPORT);
    let mut map = gfx::NodeIdHashMap::default();
    for &(id, state) in states {
        map.insert(ids[id], state);
    }
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let images = RemoteFrames(map.clone());
    let artifact = paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        &images,
        &mut Default::default(),
    );
    (
        Painted {
            view,
            pre,
            artifact,
            ids,
        },
        map,
    )
}

#[test]
fn remote_frame_becomes_a_layer_with_inner_clip_and_handed_effects() {
    let (p, map) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <div style='opacity: 0.5; filter: blur(2px)'>
           <iframe id='f' style='display: block; width: 200px; height: 100px;
                                 border: 4px solid black; padding: 6px; border-radius: 12px;
                                 transform: rotate(15deg)'></iframe>
         </div>",
        &[("f", paint::RemoteFramePaint::Live)],
    );
    let iframe_node = *map.keys().next().unwrap();
    let layers = layers_of(&p);
    let remote = layers
        .iter()
        .find(|l| l.foreign.is_some())
        .expect("a remote frame layer");
    let rf = remote.foreign.unwrap();
    assert_eq!(rf.element, iframe_node);
    let content = paint::ForeignContent::RemoteFrame { hittable: true };
    assert_eq!(rf.content, content);
    // Bounds match the snapped content box (200x100 inside border 4 + padding 6).
    assert_eq!(remote.bounds, RectF::new(10.0, 10.0, 200.0, 100.0));
    // Ancestor opacity + filter are handed to the compositor.
    assert_ne!(remote.effect, EffectNodeId(0));
    // `border-radius` on the replaced `<iframe>` creates a rounded inner clip.
    let clip = remote.clip(&p.pre.trees);
    assert!(
        p.pre
            .trees
            .clip_chain(clip)
            .iter()
            .any(|c| p.pre.trees.clip[c.0].is_rounded()),
        "remote iframe must keep its rounded overflow clip"
    );
}

#[test]
fn borderless_remote_frame_with_own_opacity_hands_effect_to_compositor() {
    let (p, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <iframe id='f' style='display: block; width: 100px; height: 80px; border: 0; opacity: 0.5'></iframe>",
        &[("f", paint::RemoteFramePaint::Live)],
    );
    let layers = layers_of(&p);
    let remote = layers
        .iter()
        .find(|l| l.foreign.is_some())
        .expect("a remote frame layer");
    // Only the remote frame layer sits under `opacity: 0.5`: `handed_effects`
    // must still hand the effect to the compositor since a surface layer has
    // no display list to paint opacity into.
    assert_ne!(remote.effect, EffectNodeId(0));
}

#[test]
fn remote_frame_under_turned_clip_synthesizes_axis_alignment_effect() {
    let (p, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <div style='position: absolute; left: 100px; top: 50px; width: 200px; height: 150px;
                     overflow: hidden; transform: rotate(30deg)'>
           <div style='opacity: 0.5; transform: rotate(-30deg)'>
             <div style='height: 10px; background: yellow'></div>
             <iframe id='f' style='display: block; width: 80px; height: 60px; border: 0;
                                   transform: rotate(30deg)'></iframe>
           </div>
         </div>",
        &[("f", paint::RemoteFramePaint::Live)],
    );
    let layers = layers_of(&p);
    let index = layers
        .iter()
        .position(|l| l.foreign.is_some())
        .expect("a remote frame layer");
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    assert!(
        effects[index]
            .iter()
            .any(|e| matches!(e, paint::CompositedEffect::AxisAlignment(_))),
        "remote frame cannot bear a non-axis-aligned clip in layer space: {:?}",
        effects[index]
    );
}

#[test]
fn remote_frame_crashed_paints_sad_frame_and_skips_icon_when_too_small() {
    let (p, map) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <iframe id='big' style='display: block; width: 120px; height: 100px; border: 0'></iframe>
         <iframe id='tiny' style='display: block; width: 40px; height: 40px; border: 0'></iframe>",
        &[
            ("big", paint::RemoteFramePaint::Crashed),
            ("tiny", paint::RemoteFramePaint::Crashed),
        ],
    );
    let layers = layers_of(&p);
    assert!(
        layers.iter().all(|l| l.foreign.is_none()),
        "crashed remote frames paint into picture layers, not surface layers"
    );
    let big_items: Vec<_> = p
        .artifact
        .items
        .iter()
        .filter(|i| i.client == Some(p.ids["big"]) && i.kind == paint::DisplayItemKind::SadFrame)
        .collect();
    assert_eq!(big_items.len(), 2, "background + sad face icon");
    assert!(matches!(
        &big_items[0].op,
        compositor_paint::PaintOp::DrawRect { flags, .. }
            if flags.color == gfx::Color::rgb(248, 249, 250)
    ));
    assert!(matches!(
        &big_items[1].op,
        compositor_paint::PaintOp::DrawPath { .. }
    ));

    let tiny_items: Vec<_> = p
        .artifact
        .items
        .iter()
        .filter(|i| i.client == Some(p.ids["tiny"]) && i.kind == paint::DisplayItemKind::SadFrame)
        .collect();
    assert_eq!(tiny_items.len(), 1, "tiny box skips icon to avoid overflow");
    assert!(matches!(
        &tiny_items[0].op,
        compositor_paint::PaintOp::DrawRect { .. }
    ));
    let _ = map;
}

#[test]
fn remote_frame_live_to_crashed_updates_through_paint_controller() {
    let (view, ids) = page::lay_out(
        "<style>html, body { margin: 0 }</style>
         <iframe id='f' style='display: block; width: 100px; height: 80px; border: 0'></iframe>",
        VIEWPORT,
    );
    let iframe = ids["f"];
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let doc_size = layout::document_size(&view);
    let mut controller = paint::PaintController::default();

    let live = RemoteFrames(gfx::NodeIdHashMap::from_iter([(
        iframe,
        paint::RemoteFramePaint::Live,
    )]));
    let first = controller.paint(&view, &pre, doc_size, &live, &mut Default::default());
    assert!(first.items.iter().any(|i| matches!(
        i.kind,
        paint::DisplayItemKind::RemoteFrame { hittable: true }
    )));

    controller.invalidate([iframe]);
    let crashed = RemoteFrames(gfx::NodeIdHashMap::from_iter([(
        iframe,
        paint::RemoteFramePaint::Crashed,
    )]));
    let second = controller.paint(&view, &pre, doc_size, &crashed, &mut Default::default());
    assert!(
        second
            .items
            .iter()
            .all(|i| !matches!(i.kind, paint::DisplayItemKind::RemoteFrame { .. }))
    );
    assert_eq!(
        second
            .items
            .iter()
            .filter(|i| i.kind == paint::DisplayItemKind::SadFrame)
            .count(),
        2
    );
}

#[test]
fn plain_remote_frame_gets_its_own_chunk_and_layer_between_siblings() {
    let (p, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <div style='height: 20px; background: red'></div>
         <iframe id='f' style='display: block; width: 100px; height: 80px; border: 0'></iframe>
         <div style='position: relative; height: 20px; background: blue'></div>",
        &[("f", paint::RemoteFramePaint::Live)],
    );
    let layers = layers_of(&p);
    assert_eq!(layers.len(), 3, "before, remote frame, after: {layers:?}");
    assert!(layers[0].foreign.is_none());
    assert!(layers[1].foreign.is_some());
    assert!(layers[2].foreign.is_none());
    assert_eq!(
        p.artifact.chunks[layers[1].chunks.start].items.len(),
        1,
        "remote frame occupies its own paint chunk"
    );
}

#[test]
fn remote_frame_geometries_computes_content_box_clips_and_nested_parent_intersection() {
    let viewport = SizeF::new(400.0, 300.0);
    let (view, ids) = page::lay_out(
        "<style>html, body { margin: 0 }</style>
         <iframe id='visible' style='display: block; margin-top: 20px; width: 200px; height: 150px; border: 5px solid black; padding: 10px'></iframe>
         <iframe id='partial' style='position: absolute; left: 0; top: 250px; width: 100px; height: 100px; border: 0'></iframe>
         <iframe id='offscreen' style='position: absolute; left: 0; top: 800px; width: 100px; height: 100px; border: 0'></iframe>
         <iframe id='hidden' style='visibility: hidden; width: 100px; height: 80px; border: 0'></iframe>
         <iframe id='none' style='display: none; width: 100px; height: 80px; border: 0'></iframe>
         <iframe id='skips' style='content-visibility: hidden; position: absolute; top: 0; width: 100px; height: 80px; border: 0'></iframe>
         <div style='content-visibility: hidden; position: absolute; top: 0; width: 100px; height: 80px'>
         <iframe id='skipped' style='width: 100px; height: 80px; border: 0'></iframe></div>",
        viewport,
    );
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    // In contents that are skipped, or its own: laid out, but not visible.
    let skipped = [ids["skips"], ids["skipped"]];
    for geometry in paint::remote_frame_geometries(&view, &pre, viewport, None, &skipped) {
        assert_eq!(geometry.size, SizeF::new(100.0, 80.0));
        assert!(!geometry.visible);
        assert!(geometry.viewport_intersection.is_empty());
    }
    let owners = [
        ids["visible"],
        ids["partial"],
        ids["offscreen"],
        ids["hidden"],
        ids["none"],
    ];

    // Top-level main frame (no parent viewport_intersection).
    let geoms = paint::remote_frame_geometries(&view, &pre, viewport, None, &owners);
    assert_eq!(geoms.len(), 5);
    // Content box excludes 5px border + 10px padding on each side.
    assert_eq!(geoms[0].size, SizeF::new(200.0, 150.0));
    assert!(geoms[0].visible);
    assert_eq!(
        geoms[0].viewport_intersection,
        RectF::new(0.0, 0.0, 200.0, 150.0)
    );
    // Starts at y=250 in 300px tall viewport -> bottom 50px clipped out.
    assert_eq!(geoms[1].size, SizeF::new(100.0, 100.0));
    assert!(geoms[1].visible);
    assert_eq!(
        geoms[1].viewport_intersection,
        RectF::new(0.0, 0.0, 100.0, 50.0)
    );
    // Completely below 300px viewport -> visible=true, empty intersection.
    assert_eq!(geoms[2].size, SizeF::new(100.0, 100.0));
    assert!(geoms[2].visible);
    assert!(geoms[2].viewport_intersection.is_empty());
    // visibility: hidden -> visible=false, empty intersection.
    assert!(!geoms[3].visible);
    assert!(geoms[3].viewport_intersection.is_empty());
    // display: none -> unboxed, 0x0, visible=false.
    assert_eq!(geoms[4].size, SizeF::new(0.0, 0.0));
    assert!(!geoms[4].visible);
    assert!(geoms[4].viewport_intersection.is_empty());

    // Nested OOPIF (parent clipped to top 80px of its own viewport):
    // `visible` content box starts at y = 20 + 5 + 10 = 35, so only 45px tall
    // slice shows; `partial` at y = 250 becomes completely offscreen.
    let nested = paint::remote_frame_geometries(
        &view,
        &pre,
        viewport,
        Some(RectF::new(0.0, 0.0, 400.0, 80.0)),
        &owners[..2],
    );
    assert_eq!(
        nested[0].viewport_intersection,
        RectF::new(0.0, 0.0, 200.0, 45.0)
    );
    assert!(nested[1].viewport_intersection.is_empty());
}

fn remote_ask_of(p: &Painted) -> gfx::NodeIdHashSet {
    let composited = paint::composited_scrollers(&p.pre.trees);
    paint::remote_frame_hit_test_ask(&p.view, &p.artifact, &p.pre, &composited)
}

#[test]
fn remote_frame_hittable_and_opacity_zero() {
    let (p, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <iframe id='plain' style='display: block; width: 100px; height: 80px; border: 0'></iframe>
         <iframe id='none' style='display: block; width: 100px; height: 80px; border: 0; pointer-events: none'></iframe>
         <iframe id='zero' style='display: block; width: 100px; height: 80px; border: 0; opacity: 0'></iframe>",
        &[
            ("plain", paint::RemoteFramePaint::Live),
            ("none", paint::RemoteFramePaint::Live),
            ("zero", paint::RemoteFramePaint::Live),
        ],
    );
    let layers = layers_of(&p);
    let remote = |id: &str| {
        let node = p.ids[id];
        layers
            .iter()
            .find_map(|l| l.foreign.filter(|rf| rf.element == node))
            .expect("remote frame layer")
    };
    let content = |hittable| paint::ForeignContent::RemoteFrame { hittable };
    assert_eq!(remote("plain").content, content(true));
    assert_eq!(remote("none").content, content(false));
    assert_eq!(remote("zero").content, content(true));
    assert!(remote_ask_of(&p).is_empty());
}

#[test]
fn remote_frame_irregular_clips_set_ask_and_clean_rotation_stays_fast() {
    let (p, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <iframe id='rounded' style='display: block; width: 100px; height: 80px; border: 0; border-radius: 30px'></iframe>
         <iframe id='clipped' style='display: block; width: 100px; height: 80px; border: 0; clip-path: polygon(0 0, 100% 0, 50% 100%)'></iframe>
         <iframe id='rotated' style='display: block; margin-top: 120px; width: 100px; height: 80px; border: 0; transform: rotate(45deg) scale(2)'></iframe>
         <div style='overflow: hidden; width: 60px; height: 60px; margin-top: 160px'>
           <iframe id='rot_cut' style='display: block; width: 100px; height: 80px; border: 0; transform: rotate(45deg)'></iframe>
         </div>
         <div style='transform: rotate(30deg); overflow: hidden; width: 80px; height: 60px; margin-top: 160px'>
           <iframe id='same_rot_clip' style='display: block; width: 120px; height: 80px; border: 0'></iframe>
         </div>",
        &[
            ("rounded", paint::RemoteFramePaint::Live),
            ("clipped", paint::RemoteFramePaint::Live),
            ("rotated", paint::RemoteFramePaint::Live),
            ("rot_cut", paint::RemoteFramePaint::Live),
            ("same_rot_clip", paint::RemoteFramePaint::Live),
        ],
    );
    let layers = layers_of(&p);
    let rounded_rf = layers
        .iter()
        .find_map(|l| l.foreign.filter(|rf| rf.element == p.ids["rounded"]))
        .expect("rounded layer");
    assert!(
        p.pre
            .trees
            .clip_chain(rounded_rf.state.clip)
            .iter()
            .any(|c| p.pre.trees.clip[c.0].is_rounded()),
        "border-radius on remote iframe rounds its overflow clip, the UA stylesheet's"
    );

    let ask = remote_ask_of(&p);
    assert!(ask.contains(&p.ids["rounded"]), "border-radius needs ASK");
    assert!(ask.contains(&p.ids["clipped"]), "clip-path needs ASK");
    assert!(
        !ask.contains(&p.ids["rotated"]),
        "clean rotated iframe stays on fast path"
    );
    assert!(
        ask.contains(&p.ids["rot_cut"]),
        "axis-aligned ancestor clip cutting a rotated iframe needs ASK"
    );
    assert!(
        !ask.contains(&p.ids["same_rot_clip"]),
        "clip in the same rotated space as iframe stays on fast path"
    );
}

#[test]
fn remote_frame_overlay_and_mover_rules_for_ask() {
    let (p, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <div style='position: relative; width: 400px; height: 400px'>
           <div style='position: absolute; left: 0; top: 0; width: 100px; height: 80px; background: red'></div>
           <iframe id='clean' style='position: absolute; left: 0; top: 0; width: 100px; height: 80px; border: 0'></iframe>
           <div style='position: absolute; left: 0; top: 0; width: 50px; height: 50px; pointer-events: none'></div>
           <div style='position: absolute; left: 150px; top: 0; width: 50px; height: 50px'></div>

           <iframe id='covered' style='position: absolute; left: 0; top: 120px; width: 100px; height: 80px; border: 0'></iframe>
           <div style='position: absolute; left: 50px; top: 120px; width: 60px; height: 60px'></div>

           <div style='position: absolute; left: 220px; top: 0; width: 80px; height: 80px; overflow: auto'>
             <div style='height: 300px'></div>
           </div>
         </div>",
        &[
            ("clean", paint::RemoteFramePaint::Live),
            ("covered", paint::RemoteFramePaint::Live),
        ],
    );
    let ask = remote_ask_of(&p);
    assert!(
        !ask.contains(&p.ids["clean"]),
        "behind element, pointer-events: none overlay, disjoint sibling, and disjoint scroller do not trigger ASK"
    );
    assert!(
        ask.contains(&p.ids["covered"]),
        "transparent backgroundless div painted after iframe overlapping it triggers ASK"
    );

    // A later position: fixed element can overlap the iframe when the viewport
    // scrolls in the compositor without a repaint.
    let (p_fixed, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <iframe id='f' style='display: block; margin-top: 200px; width: 100px; height: 80px; border: 0'></iframe>
         <div style='position: fixed; left: 0; top: 0; width: 100%; height: 40px'></div>",
        &[("f", paint::RemoteFramePaint::Live)],
    );
    assert!(
        remote_ask_of(&p_fixed).contains(&p_fixed.ids["f"]),
        "position: fixed overlay painted after iframe triggers ASK"
    );

    // Symmetrically, a fixed iframe with a non-fixed later stacking context can
    // also overlap when the viewport scrolls.
    let (p_fixed_iframe, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <iframe id='f' style='position: fixed; left: 0; top: 0; width: 100px; height: 80px; border: 0'></iframe>
         <div style='position: relative; margin-top: 200px; width: 100px; height: 40px'></div>",
        &[("f", paint::RemoteFramePaint::Live)],
    );
    assert!(
        remote_ask_of(&p_fixed_iframe).contains(&p_fixed_iframe.ids["f"]),
        "non-fixed stacking context painted after fixed iframe triggers ASK"
    );
}

#[test]
fn hit_test_remote_frame_checks_content_box_clips_overlays_and_transforms() {
    let (p, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <div style='position: relative; width: 400px; height: 400px'>
           <iframe id='bordered' style='position: absolute; left: 10px; top: 10px; width: 100px; height: 80px; border: 10px solid black; padding: 10px'></iframe>
           <div style='position: absolute; left: 80px; top: 10px; width: 60px; height: 120px'></div>

           <iframe id='rounded' style='position: absolute; left: 200px; top: 10px; width: 100px; height: 100px; border: 0; border-radius: 50%'></iframe>
           <iframe id='rounded_padded' style='position: absolute; left: 200px; top: 280px; width: 100px; height: 100px; border: 0; padding: 10px; border-radius: 40px; box-sizing: content-box'></iframe>
           <iframe id='tri' style='position: absolute; left: 10px; top: 160px; width: 100px; height: 100px; border: 0; clip-path: polygon(0 0, 100% 0, 50% 100%)'></iframe>
           <iframe id='none' style='position: absolute; left: 200px; top: 160px; width: 100px; height: 100px; border: 0; pointer-events: none'></iframe>
         </div>",
        &[
            ("bordered", paint::RemoteFramePaint::Live),
            ("rounded", paint::RemoteFramePaint::Live),
            ("rounded_padded", paint::RemoteFramePaint::Live),
            ("tri", paint::RemoteFramePaint::Live),
            ("none", paint::RemoteFramePaint::Live),
        ],
    );
    let owners: gfx::NodeIdHashSet = ["bordered", "rounded", "rounded_padded", "tri", "none"]
        .into_iter()
        .map(|id| p.ids[id])
        .collect();

    // `bordered` content box starts at (10+10+10, 10+10+10) = (30, 30), size 100x80.
    // Border (15, 50) and padding (25, 50) return None (local iframe element).
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(15.0, 50.0), &owners),
        None
    );
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(25.0, 50.0), &owners),
        None
    );
    // Uncovered content box (50, 60) -> child (20, 30).
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(50.0, 60.0), &owners),
        Some((p.ids["bordered"], gfx::PointF::new(20.0, 30.0)))
    );
    // Transparent overlay covers x=80..140 -> returns None.
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(90.0, 60.0), &owners),
        None
    );

    // `rounded` circle at (200..300, 10..110): corner (203, 13) outside curve -> None,
    // center (250, 60) inside -> child (50, 50).
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(203.0, 13.0), &owners),
        None
    );
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(250.0, 60.0), &owners),
        Some((p.ids["rounded"], gfx::PointF::new(50.0, 50.0)))
    );

    // `tri` triangle (0,0)-(100,0)-(50,100) at (10, 160): bottom-left corner (15, 250) outside -> None,
    // upper center (60, 180) inside -> child (50, 20).
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(15.0, 250.0), &owners),
        None
    );
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(60.0, 180.0), &owners),
        Some((p.ids["tri"], gfx::PointF::new(50.0, 20.0)))
    );

    // `pointer-events: none` iframe never hits remote frame.
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(250.0, 210.0), &owners),
        None
    );

    // `rounded_padded` at (200, 280), outer 120x120 (radius 40), content box
    // (210..310, 290..390) with inner radius 30 (its overflow clip, on `contents`):
    // (212, 292) is inside both outer radius and rectangular content box yet
    // outside that clip -> must return None; center (260, 340) -> (50, 50).
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(212.0, 292.0), &owners),
        None
    );
    assert_eq!(
        paint::hit_test_remote_frame(&p.view, &p.pre, gfx::PointF::new(260.0, 340.0), &owners),
        Some((p.ids["rounded_padded"], gfx::PointF::new(50.0, 50.0)))
    );
}

#[test]
fn backdrop_filter_empty_element_gets_zero_bounds_layer_and_skips_display_list() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div id='glass' style='margin: 40px; width: 80px; height: 40px; border-radius: 10px;
              transform: rotate(15deg); backdrop-filter: blur(6px)'></div>",
    );
    assert_eq!(
        p.artifact
            .items
            .iter()
            .filter(|i| i.client == Some(p.ids["glass"])
                && i.kind == paint::DisplayItemKind::BackdropFilter)
            .count(),
        1
    );
    let layers = layers_of(&p);
    let glass = layers
        .iter()
        .find(|layer| p.pre.trees.effect[layer.effect.0].backdrop_filter.is_some())
        .expect("empty backdrop-filter element gets its own pending layer");
    assert!(
        glass.bounds.is_empty(),
        "placeholder must not trigger tile bounds even when rotated: {:?}",
        glass.bounds
    );
    let ops = glass.display_list(&p.artifact, &p.pre.trees);
    assert!(
        !ops.ops()
            .iter()
            .any(|op| matches!(op, PaintOp::DrawRect { .. })),
        "placeholder item must be skipped during display-list recording: {:?}",
        ops.ops()
    );
    let effect = &p.pre.trees.effect[glass.effect.0];
    assert_eq!(
        effect.backdrop_filter,
        Some(compositor_paint::ImageFilter::Blur { sigma: 6.0 })
    );
    assert_eq!(
        effect.backdrop_filter_bounds,
        Some(gfx::RRectF::uniform(RectF::new(0.0, 0.0, 80.0, 40.0), 10.0))
    );
}

#[test]
fn backdrop_filter_with_zero_size_root_or_visibility_hidden_emits_no_active_filter() {
    let p = paint_html(
        "<html style='backdrop-filter: blur(5px)'><body style='margin: 0'>
         <div id='zero' style='width: 0; height: 40px; backdrop-filter: blur(6px)'></div>
         <div id='hidden' style='width: 80px; height: 40px; visibility: hidden; backdrop-filter: blur(7px)'>
           <div id='child' style='width: 40px; height: 20px; visibility: visible; backdrop-filter: blur(2px)'></div>
         </div>",
    );
    assert!(
        p.artifact
            .items
            .iter()
            .all(|i| i.client != Some(p.ids["zero"])),
        "zero-area element emits no BackdropFilter placeholder"
    );
    assert_eq!(
        p.artifact
            .items
            .iter()
            .filter(|i| i.kind == paint::DisplayItemKind::BackdropFilter)
            .count(),
        1,
        "only the visible non-root non-empty child emits a BackdropFilter placeholder"
    );
    assert!(
        p.pre.trees.effect.iter().all(|e| {
            e.backdrop_filter != Some(compositor_paint::ImageFilter::Blur { sigma: 5.0 })
                && e.backdrop_filter != Some(compositor_paint::ImageFilter::Blur { sigma: 6.0 })
                && e.backdrop_filter != Some(compositor_paint::ImageFilter::Blur { sigma: 7.0 })
        }),
        "root, zero-size, and visibility: hidden boxes must not keep an active backdrop-filter"
    );
    let layers = layers_of(&p);
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    assert!(
        effects
            .iter()
            .flatten()
            .any(|e| matches!(e, paint::CompositedEffect::BackdropScope(_))),
        "visibility: hidden backdrop-filter box still acts as a Backdrop Root: {effects:?}"
    );
}

#[test]
fn backdrop_filter_shares_effect_node_with_own_filter_and_keeps_ancestor_clip() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 60px; height: 40px; overflow: hidden'>
           <div style='width: 100px; height: 60px; opacity: 0.5;
                backdrop-filter: blur(6px); filter: sepia(1)'></div>
         </div>",
    );
    let layers = layers_of(&p);
    let layer = layers
        .iter()
        .find(|layer| p.pre.trees.effect[layer.effect.0].backdrop_filter.is_some())
        .expect("backdrop-filter node is handed to compositor");
    let node = &p.pre.trees.effect[layer.effect.0];
    assert_eq!(node.opacity, 0.5);
    assert!(node.filter.is_some());
    assert_eq!(
        node.backdrop_filter,
        Some(compositor_paint::ImageFilter::Blur { sigma: 6.0 })
    );
    assert_eq!(node.parent, Some(EffectNodeId(0)));
    assert_ne!(
        layer.clip(&p.pre.trees),
        ClipNodeId(0),
        "non-composited overflow: hidden ancestor clip must stay on the backdrop-filter layer"
    );
    assert_eq!(layer.clip(&p.pre.trees), node.output_clip);
}

#[test]
fn backdrop_root_promotes_only_nearest_ancestor_with_backdrop_descendant() {
    // Without a backdrop-filter descendant, none of the triggers promote; a
    // plain `clip-path` wrapper emits no `SaveLayerAlpha(1.0)` and does not
    // split scrollers into a handed effect; `isolation: isolate` is not a
    // Backdrop Root (Filter Effects Level 2 §4.1).
    let plain = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='clip-path: inset(0px)'>
           <div style='height: 40px; overflow: auto'><div style='height: 120px; background: red'></div></div>
           <div style='height: 40px; overflow: auto'><div style='height: 120px; background: blue'></div></div>
         </div>
         <div style='opacity: 0.5; width: 40px; height: 40px; background: green'></div>
         <div style='isolation: isolate; will-change: isolation, transform, contain'>
           <div style='width: 40px; height: 40px; backdrop-filter: blur(4px)'></div>
         </div>",
    );
    let plain_layers = layers_of(&plain);
    let plain_effects = paint::composited_effects(&plain.pre.trees, &plain_layers);
    assert!(
        plain_effects
            .iter()
            .flatten()
            .all(|e| !matches!(e, paint::CompositedEffect::BackdropScope(_))),
        "isolation: isolate and triggers without a backdrop-filter descendant must not promote: {plain_effects:?}"
    );
    assert!(
        plain_layers
            .iter()
            .filter(|l| plain.pre.trees.effect[l.effect.0].backdrop_filter.is_none())
            .all(|l| l.effect == EffectNodeId(0)),
        "plain clip-path wrapper must not force unrelated layers into a handed effect: {plain_layers:?}"
    );
    let flat = paint::to_display_list(&plain.artifact, &plain.pre.trees);
    assert!(
        !flat
            .ops()
            .iter()
            .any(|op| matches!(op, PaintOp::SaveLayerAlpha { alpha, .. } if *alpha >= 1.0)),
        "plain Backdrop Root must not emit SaveLayerAlpha(1.0)"
    );

    // Each non-filter Backdrop Root trigger promotes when wrapping a backdrop-filter.
    for trigger in [
        "opacity: 0.5",
        "clip-path: inset(4px)",
        "will-change: opacity",
        "will-change: mix-blend-mode",
    ] {
        let p = paint_html(&format!(
            "<style>html, body {{ margin: 0 }}</style>
             <div style='{trigger}'>
               <div style='width: 50px; height: 50px; backdrop-filter: blur(4px)'></div>
             </div>"
        ));
        let layers = layers_of(&p);
        let effects = paint::composited_effects(&p.pre.trees, &layers);
        let promoted = effects
            .iter()
            .flatten()
            .filter(|e| matches!(e, paint::CompositedEffect::BackdropScope(_)))
            .count();
        assert_eq!(
            promoted, 1,
            "expected BackdropScope for `{trigger}`: {effects:?}"
        );
    }

    // Nested triggers promote only the nearest Backdrop Root ancestor.
    let nested = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='clip-path: inset(2px)'>
           <div style='opacity: 0.5'>
             <div style='width: 50px; height: 50px; backdrop-filter: blur(4px)'></div>
           </div>
         </div>",
    );
    let nested_layers = layers_of(&nested);
    let nested_effects = paint::composited_effects(&nested.pre.trees, &nested_layers);
    let chain = nested_effects
        .iter()
        .find(|chain| {
            chain.iter().any(|e| {
                matches!(
                    e,
                    paint::CompositedEffect::Effect(id)
                        if nested.pre.trees.effect[id.0].backdrop_filter.is_some()
                )
            })
        })
        .expect("backdrop-filter layer chain");
    assert_eq!(
        chain.len(),
        3,
        "outer effect, inner BackdropScope, backdrop-filter: {chain:?}"
    );
    assert!(matches!(chain[0], paint::CompositedEffect::Effect(_)));
    match chain[1] {
        paint::CompositedEffect::BackdropScope(id) => {
            assert_eq!(nested.pre.trees.effect[id.0].opacity, 0.5);
        }
        other => panic!("expected inner opacity node promoted to BackdropScope, got {other:?}"),
    }
    assert!(matches!(chain[2], paint::CompositedEffect::Effect(_)));

    // Same-process iframe promotes its FrameEffect only when a descendant uses backdrop-filter.
    for (child_html, expected_promoted) in [
        (
            "<div style='width: 40px; height: 40px; background: red'></div>",
            0,
        ),
        (
            "<div style='width: 40px; height: 40px; backdrop-filter: blur(4px)'></div>",
            1,
        ),
    ] {
        let (parent_view, parent_ids) = page::lay_out(
            "<style>html, body { margin: 0 }</style>
             <iframe id='f' style='display: block; width: 100px; height: 100px; border: 0'></iframe>",
            VIEWPORT,
        );
        let (child_view, _) = page::lay_out(
            &format!("<style>html, body {{ margin: 0 }}</style>{child_html}"),
            SizeF::new(100.0, 100.0),
        );
        let frames = paint::ChildFrames::from_iter([(
            parent_ids["f"],
            paint::ChildFrame {
                document_size: layout::document_size(&child_view),
                layout_view: child_view,
                document: NodeId::from_raw(99_999),
                viewport_scroll: gfx::PointF::default(),
                user_scrollable_x: false,
                user_scrollable_y: false,
                scroll: Default::default(),
            },
        )]);
        let pre = paint::pre_paint_frame_tree(
            &parent_view,
            &Default::default(),
            &Default::default(),
            &frames,
            1.0,
            gfx::PointF::default(),
            None,
        );
        let artifact = paint::paint(
            &parent_view,
            &pre,
            layout::document_size(&parent_view),
            &(),
            &mut Default::default(),
        );
        let layers = paint::layerize(&artifact, &pre.trees, layout::document_size(&parent_view));
        let effects = paint::composited_effects(&pre.trees, &layers);
        let promoted = effects
            .iter()
            .flatten()
            .filter(|e| matches!(e, paint::CompositedEffect::BackdropScope(_)))
            .count();
        assert_eq!(
            promoted, expected_promoted,
            "child_html={child_html}: {effects:?}"
        );
    }
}

#[test]
fn backdrop_filter_placeholder_matches_fresh_paint_on_cached_reuse() {
    let (view, _) = page::lay_out(
        "<style>html, body { margin: 0 }</style>
         <div id='glass' style='width: 60px; height: 30px; backdrop-filter: blur(5px)'></div>",
        VIEWPORT,
    );
    let doc_size = layout::document_size(&view);
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let mut controller = paint::PaintController::default();
    let first = controller.paint(&view, &pre, doc_size, &(), &mut Default::default());
    let second = controller.paint(&view, &pre, doc_size, &(), &mut Default::default());
    let fresh = paint::paint(&view, &pre, doc_size, &(), &mut Default::default());
    assert_eq!(first.items, fresh.items);
    assert_eq!(second.items, fresh.items);
    assert_eq!(second.chunks, fresh.chunks);
}

#[test]
fn perspective_3d_promotes_only_projective_subtrees_and_hands_outer_clips_and_filters() {
    // 1. Non-perspective 3D rotateY(45deg) and perspective + translateZ(100px) outside a
    // scroller stay on the document's 2D fast path (1 layer total).
    for html in [
        "<style>html, body { margin: 0 }</style>
         <div style='width: 80px; height: 80px; background: blue; transform: rotateY(45deg)'></div>",
        "<style>html, body { margin: 0 }</style>
         <div style='perspective: 400px'>
           <div style='width: 80px; height: 80px; background: blue; transform: translateZ(100px)'></div>
         </div>",
    ] {
        let p = paint_html(html);
        let layers = paint::layerize(&p.artifact, &p.pre.trees, VIEWPORT);
        assert_eq!(layers.len(), 1, "should not promote: {html}");
        assert_eq!(layers[0].perspective, None);
    }

    // 2. Perspective + rotateY(45deg) promotes to a tight layer; a 2D-transformed child
    // stays inside that layer while a nested perspective grandchild promotes to its own layer.
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 200px; height: 200px; overflow: hidden; border-radius: 12px; perspective: 400px'>
           <div id='card' style='width: 100px; height: 80px; background: red; overflow: hidden; transform: rotateY(45deg)'>
             <div style='width: 40px; height: 40px; background: green; transform: translate(10px, 10px)'></div>
             <div id='nested' style='width: 30px; height: 30px; background: blue; transform: perspective(200px) rotateX(30deg)'></div>
           </div>
         </div>",
    );
    let layers = paint::layerize(&p.artifact, &p.pre.trees, VIEWPORT);
    let promoted: Vec<&PendingLayer> = layers.iter().filter(|l| l.perspective.is_some()).collect();
    assert_eq!(
        promoted.len(),
        2,
        "card and nested perspective grandchild promote, 2D child stays in card: {layers:?}"
    );
    let card_layer = promoted[0];
    let nested_layer = promoted[1];
    assert_eq!(
        card_layer.bounds,
        RectF::new(0.0, 0.0, 100.0, 80.0),
        "promoted perspective layer has tight local bounds"
    );
    // Outer rounded overflow clip is handed to the compositor via `perspective_clip`,
    // whereas the card's own `overflow: hidden` stays inside the card's flat display list.
    let outer_clip = card_layer.clip(&p.pre.trees);
    assert_ne!(outer_clip, ClipNodeId(0));
    assert!(
        p.pre.trees.clip[outer_clip.0].is_rounded(),
        "ancestor rounded clip must be applied by the compositor"
    );
    let card_dl = card_layer.display_list(&p.artifact, &p.pre.trees);
    assert!(
        card_dl
            .ops()
            .iter()
            .any(|op| matches!(op, compositor_paint::PaintOp::ClipRect { .. })),
        "card's own local overflow clip stays inside its flat display list"
    );
    // Nested perspective grandchild inherits the card's clip via its own `perspective_clip`,
    // which triggers an AxisAlignment render surface in `composited_effects`.
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    let nested_idx = layers
        .iter()
        .position(|l| std::ptr::eq(l, nested_layer))
        .unwrap();
    assert!(
        effects[nested_idx]
            .iter()
            .any(|e| matches!(e, paint::CompositedEffect::AxisAlignment(_))),
        "nested perspective layer under rotated card clip synthesizes AxisAlignment: {:?}",
        effects[nested_idx]
    );

    // 3. A filter on or wrapping a promoted perspective layer is handed to the compositor.
    let filtered = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='filter: blur(3px)'>
           <div style='width: 80px; height: 80px; background: orange; transform: perspective(400px) rotateY(45deg)'></div>
         </div>",
    );
    let flayers = paint::layerize(&filtered.artifact, &filtered.pre.trees, VIEWPORT);
    let card = flayers
        .iter()
        .find(|l| l.perspective.is_some())
        .expect("promoted perspective layer");
    assert_ne!(
        card.effect,
        EffectNodeId(0),
        "filter around perspective layer must be handed to compositor"
    );
    assert!(filtered.pre.trees.effect[card.effect.0].filter.is_some());

    // 4. `backface-visibility: hidden` rotated 180deg with perspective does not promote.
    let culled = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='perspective: 400px'>
           <div style='width: 80px; height: 80px; background: red; backface-visibility: hidden; transform: rotateY(180deg)'></div>
         </div>",
    );
    let clayers = paint::layerize(&culled.artifact, &culled.pre.trees, VIEWPORT);
    assert!(
        clayers.iter().all(|l| l.perspective.is_none()),
        "backface-culled perspective element must not promote"
    );
}

#[test]
fn perspective_scroll_container_promotes_translate_z_child_and_scale_z_zero_is_singular() {
    // 1. `scaleZ(0)` has a non-invertible 4x4 matrix (CSS Transforms 1 §5 / 2 §2),
    // so it is hidden and does not become a composited scroll layer.
    let p_sz = scroller("transform: scaleZ(0)");
    assert_eq!(paint::composited_scrollers(&p_sz.pre.trees), [false]);

    // 2. Inside a composited `overflow: auto; perspective: 1000px` scroll container, a
    // `translateZ(550px)` child promotes to its own layer so compositor scrolling preserves
    // 3D parallax, whereas a plain 2D child stays in the scroller layer.
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 200px; height: 200px; overflow: auto; perspective: 1000px'>
           <div style='width: 60px; height: 60px; background: lime; transform: translateZ(550px)'></div>
           <div style='width: 60px; height: 400px; background: gray'></div>
         </div>",
    );
    let layers = paint::layerize(&p.artifact, &p.pre.trees, VIEWPORT);
    let persp_layers: Vec<&PendingLayer> = layers
        .iter()
        .filter(|l| l.scroller.is_some() && l.perspective.is_some())
        .collect();
    assert_eq!(
        persp_layers.len(),
        1,
        "only the translateZ child under perspective scroller promotes: {layers:?}"
    );
    assert_eq!(persp_layers[0].bounds, RectF::new(0.0, 0.0, 60.0, 60.0));
}

#[test]
fn behind_camera_chunk_is_skipped_in_unlayered_display_list() {
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 80px; height: 80px; background: red; transform: perspective(200px) translateZ(300px)'></div>",
    );
    let dl = paint::to_display_list(&p.artifact, &p.pre.trees);
    let draws_red = dl.ops().iter().any(|op| {
        matches!(
            op,
            compositor_paint::PaintOp::DrawRect { flags, .. }
                if flags.color == gfx::Color::rgb(255, 0, 0)
        )
    });
    assert!(
        !draws_red,
        "behind-camera chunk must be skipped instead of falling back to identity"
    );
}

#[test]
fn perspective_applies_only_to_direct_dom_children_and_scale_z_zero_hides_descendants() {
    // Direct DOM children (including direct abspos) inherit `perspective`;
    // grandchildren, hoisted abspos from an inner wrapper, and children inside
    // an inline `<span>` must flatten `perspective` in both paint and layout.
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='position: relative; width: 200px; height: 200px; perspective: 400px'>
           <div id='direct' style='width: 50px; height: 50px; background: green; transform: translateZ(200px)'></div>
           <div id='direct-abs' style='position: absolute; top: 0; left: 0; width: 50px; height: 50px; background: teal; transform: translateZ(200px)'></div>
           <div id='wrapper'>
             <div id='grandchild' style='width: 50px; height: 50px; background: blue; transform: translateZ(200px)'></div>
             <div id='hoisted-abs' style='position: absolute; top: 0; left: 0; width: 50px; height: 50px; background: orange; transform: translateZ(200px)'></div>
           </div>
           <span><div id='inline-child' style='width: 50px; height: 50px; background: purple; transform: translateZ(200px)'></div></span>
         </div>",
    );
    let to_root = p.pre.trees.to_root();
    let box_rect = |id: &str| {
        let node = p.ids[id];
        layout::bounding_rect(&layout::client_rects(
            &p.view,
            Default::default(),
            &Default::default(),
            &Default::default(),
            node,
        ))
    };
    let paint_scale_x = |id: &str| {
        let node = p.ids[id];
        let chunk = p
            .artifact
            .chunks
            .iter()
            .find(|c| {
                p.artifact.items[c.items.clone()]
                    .iter()
                    .any(|it| it.client == Some(node))
            })
            .expect("chunk for element");
        let m = to_root[chunk.state.transform.0];
        let a = m.to_2d_affine().expect("uniform w on translateZ");
        a.0[0]
    };

    // Direct children scale by 400 / (400 - 200) = 2x in both layout and paint.
    assert!((box_rect("direct").width - 100.0).abs() < 0.1);
    assert!((box_rect("direct-abs").width - 100.0).abs() < 0.1);
    assert!((paint_scale_x("direct") - 2.0).abs() < 1e-3);
    assert!((paint_scale_x("direct-abs") - 2.0).abs() < 1e-3);

    // Grandchild, hoisted abspos, and block-in-inline flatten perspective (1x).
    assert!((box_rect("grandchild").width - 50.0).abs() < 0.1);
    assert!((box_rect("hoisted-abs").width - 50.0).abs() < 0.1);
    assert!((box_rect("inline-child").width - 50.0).abs() < 0.1);
    assert!((paint_scale_x("grandchild") - 1.0).abs() < 1e-3);
    assert!((paint_scale_x("hoisted-abs") - 1.0).abs() < 1e-3);
    assert!((paint_scale_x("inline-child") - 1.0).abs() < 1e-3);

    // Non-invertible `scaleZ(0)` hides its child even when the child flattens.
    let singular = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='transform: scaleZ(0)'>
           <div id='child' style='width: 50px; height: 50px; background: red; transform: translateX(10px)'></div>
         </div>",
    );
    let dl = paint::to_display_list(&singular.artifact, &singular.pre.trees);
    let has_zero_matrix = dl
        .ops()
        .iter()
        .any(|op| matches!(op, compositor_paint::PaintOp::SetMatrix { transform } if *transform == Affine([0.0; 6])));
    assert!(
        has_zero_matrix,
        "child under scaleZ(0) must collapse via singular zero matrix: {:?}",
        dl.ops()
    );
}

#[test]
fn identity_transform_under_perspective_preserves_subpixel_snapping() {
    let transformed = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='position: relative; top: 0.6px; left: 0.4px; width: 200px; height: 200px; perspective: 1000px; overflow: hidden'>
           <div style='width: 100px; height: 100px; transform: translateZ(0); border: 1px solid black'></div>
         </div>",
    );
    let plain = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='padding: 0.6px 0.4px'>
           <div style='width: 100px; height: 100px; border: 1px solid black'></div>
         </div>",
    );
    let dl_t = paint::to_display_list(&transformed.artifact, &transformed.pre.trees);
    let dl_p = paint::to_display_list(&plain.artifact, &plain.pre.trees);
    let draws = |dl: &compositor_paint::DisplayItemList| {
        dl.ops()
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    compositor_paint::PaintOp::DrawPath { .. }
                        | compositor_paint::PaintOp::DrawRect { .. }
                )
            })
            .cloned()
            .collect::<Vec<_>>()
    };
    let matrices = |dl: &compositor_paint::DisplayItemList| {
        dl.ops()
            .iter()
            .filter_map(|op| match op {
                compositor_paint::PaintOp::SetMatrix { transform } if !transform.is_identity() => {
                    Some(*transform)
                }
                _ => None,
            })
            .collect::<Vec<_>>()
    };
    assert_eq!(draws(&dl_t), draws(&dl_p));
    assert!(
        matrices(&dl_t).is_empty(),
        "translateZ(0) must not bake subpixel offset into a fractional SetMatrix: {:?}",
        matrices(&dl_t)
    );
}

#[test]
fn preserve_3d_layerizes_distinct_planes_merges_coplanar_and_flattens_nested_3d() {
    // 1. Inside `preserve-3d` (even without `perspective`), distinct 3D planes
    // (`z = 0`, `translateZ(-20px)`, `rotateY(45deg)`) promote to separate
    // layers sharing the same non-zero `sorting_context_id`, while coplanar
    // 2D content inside one plane stays merged into a single layer.
    let p = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='transform-style: preserve-3d; width: 100px; height: 100px; background: gray'>
           <div style='width: 40px; height: 40px; background: red; transform: translateZ(-20px)'>
             <div style='width: 10px; height: 10px; background: pink'></div>
             <div style='width: 10px; height: 10px; background: white; transform: translate(5px, 5px) rotate(15deg)'></div>
           </div>
           <div style='width: 40px; height: 40px; background: green; transform: rotateY(45deg)'></div>
         </div>",
    );
    let layers = paint::layerize(&p.artifact, &p.pre.trees, VIEWPORT);
    let planes: Vec<&PendingLayer> = layers.iter().filter(|l| l.perspective.is_some()).collect();
    assert_eq!(
        planes.len(),
        3,
        "expected exactly 3 3D planes (base z=0, translateZ(-20), rotateY(45)); coplanar 2D children must stay merged: {planes:?}"
    );
    let ctx_ids: Vec<u32> = planes
        .iter()
        .map(|l| p.pre.trees.transform[l.transform(&p.pre.trees).0].sorting_context_id)
        .collect();
    assert_ne!(ctx_ids[0], 0);
    assert_eq!(ctx_ids[0], ctx_ids[1]);
    assert_eq!(ctx_ids[1], ctx_ids[2]);

    // 2. Grouping property (`filter`) on a flat leaf inside `preserve-3d`
    // flattens its 3D descendant onto its own plane and hands the filter to
    // the compositor.
    let grouped = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='transform-style: preserve-3d'>
           <div style='transform-style: preserve-3d; filter: blur(2px); transform: translateZ(10px); width: 60px; height: 60px; background: blue'>
             <div style='width: 20px; height: 20px; background: yellow; transform: translateZ(30px)'></div>
           </div>
         </div>",
    );
    let glayers = paint::layerize(&grouped.artifact, &grouped.pre.trees, VIEWPORT);
    let gplanes: Vec<&PendingLayer> = glayers.iter().filter(|l| l.perspective.is_some()).collect();
    assert_eq!(
        gplanes.len(),
        1,
        "filter-flattened leaf and its translateZ child stay on one plane: {gplanes:?}"
    );
    assert_ne!(gplanes[0].effect, EffectNodeId(0));
    assert!(
        grouped.pre.trees.effect[gplanes[0].effect.0]
            .filter
            .is_some()
    );

    // 3. Nested `preserve-3d` context inside a flat leaf synthesizes
    // `CompositedEffect::Flatten3d` on the enclosing flat leaf's transform.
    let nested = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='transform-style: preserve-3d; transform: rotateY(30deg)'>
           <div style='transform: translateZ(20px)'>
             <div style='transform-style: preserve-3d'>
               <div style='width: 30px; height: 30px; background: red; transform: translateZ(-10px)'></div>
               <div style='width: 30px; height: 30px; background: green; transform: translateZ(10px)'></div>
             </div>
           </div>
         </div>",
    );
    let nlayers = paint::layerize(&nested.artifact, &nested.pre.trees, VIEWPORT);
    let neffects = paint::composited_effects(&nested.pre.trees, &nlayers);
    let flatten_layers: Vec<usize> = neffects
        .iter()
        .enumerate()
        .filter(|(_, chain)| {
            chain
                .iter()
                .any(|e| matches!(e, paint::CompositedEffect::Flatten3d(_, _)))
        })
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        flatten_layers.len(),
        2,
        "both inner 3D planes must share a Flatten3d render surface boundary: {neffects:?}"
    );
    assert_eq!(neffects[flatten_layers[0]], neffects[flatten_layers[1]]);

    // 4. `backface-visibility: hidden` on a `preserve-3d` container rotated
    // 180deg hides its own plane while keeping its 3D-participating child
    // visible and promoted.
    let bf_p3d = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 100px; height: 100px; background: red; transform: rotateY(180deg); backface-visibility: hidden; transform-style: preserve-3d'>
           <div style='width: 100px; height: 100px; background: green'></div>
         </div>",
    );
    let bf_culled = bf_p3d.pre.trees.backface_culled();
    let bf_layers = paint::layerize(&bf_p3d.artifact, &bf_p3d.pre.trees, VIEWPORT);
    let draws_color = |color: gfx::Color| {
        bf_layers.iter().any(|l| {
            let t = l.transform(&bf_p3d.pre.trees);
            !bf_culled[t.0]
                && l.display_list(&bf_p3d.artifact, &bf_p3d.pre.trees)
                    .ops()
                    .iter()
                    .any(|op| {
                        matches!(
                            op,
                            compositor_paint::PaintOp::DrawRect { flags, .. }
                                if flags.color == color
                        )
                    })
        })
    };
    assert!(
        draws_color(gfx::Color::rgb(0, 128, 0)),
        "child of backface-hidden preserve-3d container must stay visible"
    );
    assert!(
        !draws_color(gfx::Color::rgb(255, 0, 0)),
        "backface-hidden preserve-3d container's own background must stay culled"
    );

    // 5. Nested `preserve-3d` inside a flat `perspective` leaf starts a new
    // `sorting_context_id` and anchors `Flatten3d` on the outer flat leaf's
    // transform so the perspective stays inside the flattened pass.
    let nested_persp = paint_html(
        "<style>html, body { margin: 0 }</style>
         <div style='transform-style: preserve-3d; transform: rotateY(20deg)'>
           <div style='transform: translateZ(20px); perspective: 500px'>
             <div style='transform-style: preserve-3d; transform: rotateY(-15deg)'>
               <div style='width: 40px; height: 40px; background: red; transform: translateZ(-10px)'></div>
               <div style='width: 40px; height: 40px; background: green; transform: translateZ(10px)'></div>
             </div>
           </div>
         </div>",
    );
    let np_layers = paint::layerize(&nested_persp.artifact, &nested_persp.pre.trees, VIEWPORT);
    let np_effects = paint::composited_effects(&nested_persp.pre.trees, &np_layers);
    let np_flat_transforms: Vec<TransformNodeId> = np_effects
        .iter()
        .flatten()
        .filter_map(|e| match *e {
            paint::CompositedEffect::Flatten3d(t, _) => Some(t),
            _ => None,
        })
        .collect();
    assert_eq!(
        np_flat_transforms.len(),
        2,
        "both nested 3D planes under flat perspective must flatten via Flatten3d: {np_effects:?}"
    );
    assert!(
        !nested_persp.pre.trees.transform[np_flat_transforms[0].0]
            .matrix
            .has_perspective(),
        "Flatten3d must anchor above the flattening perspective node so perspective applies inside the surface"
    );

    // 6. Inside `preserve-3d`, an earlier-painted overlapping sibling can sit
    // in front of a remote `<iframe>` in 3D, so `remote_frame_hit_test_ask`
    // must mark the iframe `ASK`; outside `preserve-3d` it stays fast-path.
    let (rf_3d, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <div style='position: relative; width: 100px; height: 100px; transform-style: preserve-3d'>
           <div style='position: absolute; inset: 0; background: red; transform: translateZ(20px)'></div>
           <iframe id='rf3d' style='position: absolute; inset: 0; width: 100px; height: 100px; border: 0'></iframe>
         </div>",
        &[("rf3d", paint::RemoteFramePaint::Live)],
    );
    assert!(
        remote_ask_of(&rf_3d).contains(&rf_3d.ids["rf3d"]),
        "earlier-painted sibling in same 3D rendering context must force ASK on remote iframe"
    );
    let (rf_2d, _) = paint_remote_frames(
        "<style>html, body { margin: 0 }</style>
         <div style='position: relative; width: 100px; height: 100px'>
           <div style='position: absolute; inset: 0; background: red'></div>
           <iframe id='rf2d' style='position: absolute; inset: 0; width: 100px; height: 100px; border: 0'></iframe>
         </div>",
        &[("rf2d", paint::RemoteFramePaint::Live)],
    );
    assert!(
        !remote_ask_of(&rf_2d).contains(&rf_2d.ids["rf2d"]),
        "earlier-painted sibling outside 3D context must not force ASK"
    );
}

/// Those that would have something that shows their pictures, if they were videos, and that
/// the GPU would draw, if they were canvases.
struct Shown(Vec<gfx::NodeId>);

impl paint::PaintImages for Shown {
    fn video(&self, element: gfx::NodeId) -> bool {
        self.0.contains(&element)
    }

    fn canvas_layer(&self, element: gfx::NodeId) -> bool {
        self.0.contains(&element)
    }
}

/// `html` painted with the videos that have an `id` shown by something, and the GPU drawing
/// the canvases that have.
fn paint_video(html: &str) -> Painted {
    let html = format!(
        "<style>html, body {{ margin: 0 }} video, canvas {{ display: block }}</style>{html}"
    );
    let (view, ids) = page::lay_out(&html, VIEWPORT);
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let images = Shown(ids.values().copied().collect());
    let artifact = paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        &images,
        &mut Default::default(),
    );
    Painted {
        view,
        pre,
        artifact,
        ids,
    }
}

/// A video that something shows is a layer of its own, between those of what is before
/// and after it: where its pictures are, cut by its box.
#[test]
fn a_video_is_a_layer_of_its_own() {
    let p = paint_video(
        "<div style='height: 10px; background: red'></div>
         <video id=v style='width: 90.4px; height: 60px; border: 2px solid; padding: 3px;
                            background: black'></video>
         <div id=after style='position: relative; top: -20px; height: 40px; background: blue'></div>
         <video style='width: 50px; height: 50px'></video>",
    );
    let layers = layers_of(&p);
    let [before, video, after] = &layers[..] else {
        panic!("{layers:?}");
    };
    assert!(before.foreign.is_none() && after.foreign.is_none());
    let foreign = video.foreign.expect("the video's");
    assert_eq!(foreign.element, p.ids["v"]);
    assert_eq!(foreign.content, paint::ForeignContent::Video);
    // At whole pixels.
    assert_eq!(video.bounds, RectF::new(5.0, 15.0, 90.0, 60.0));
    assert_eq!(video.chunks.len(), 1);
    let chunk = &p.artifact.chunks[video.chunks.start];
    let items = &p.artifact.items[chunk.items.clone()];
    assert_eq!(items.len(), 1);
    assert_eq!(items[0].kind, paint::DisplayItemKind::Video);
}

/// A canvas that the GPU draws is one, too; another is painted with what is around it.
#[test]
fn a_canvas_the_gpu_draws_is_a_layer_of_its_own() {
    let p = paint_video(
        "<p>Before</p><canvas id=c width=20 height=10
           style='width: 80px; height: 60px; border: 2px solid; background: red'></canvas>
         <p>After</p><canvas width=20 height=10></canvas><video></video>
         <canvas id=hidden style='visibility: hidden'></canvas>",
    );
    let layers = layers_of(&p);
    let [before, canvas, after] = &layers[..] else {
        panic!("{layers:?}");
    };
    assert!(before.foreign.is_none() && after.foreign.is_none());
    let foreign = canvas.foreign.expect("the canvas'");
    assert_eq!(foreign.element, p.ids["c"]);
    let smooth = paint::ForeignContent::Canvas {
        nearest_neighbor: false,
    };
    assert_eq!(foreign.content, smooth);
    assert_eq!((canvas.bounds.width, canvas.bounds.height), (80.0, 60.0));
    let chunk = &p.artifact.chunks[canvas.chunks.start];
    let items = &p.artifact.items[chunk.items.clone()];
    let [item] = items else { panic!("{items:?}") };
    assert!(matches!(
        item.kind,
        paint::DisplayItemKind::CanvasLayer { .. }
    ));
}

/// And one whose pixels are to be seen as they are says so.
#[test]
fn a_pixelated_canvass_layer_has_nothing_between_its_pixels() {
    let content = |rendering: &str| {
        let p = paint_video(&format!(
            "<canvas id=c width=20 height=10 style='image-rendering: {rendering}'></canvas>"
        ));
        let layers = layers_of(&p);
        let foreign = layers.iter().find_map(|layer| layer.foreign);
        foreign.expect("the canvas'").content
    };
    let canvas = |nearest_neighbor| paint::ForeignContent::Canvas { nearest_neighbor };
    assert_eq!(content("pixelated"), canvas(true));
    assert_eq!(content("auto"), canvas(false));
}

/// The mask of one can't be painted in its layer: it is another, over it, in
/// its box's effect.
#[test]
fn a_masked_video_is_two_layers() {
    for html in [
        "<video id=v style='width: 90px; height: 60px; mask-image: linear-gradient(red, blue)'>\
           </video>",
        "<canvas id=c width=20 height=10 \
           style='width: 90px; height: 60px; mask-image: linear-gradient(red, blue)'></canvas>",
    ] {
        let p = paint_video(html);
        let layers = layers_of(&p);
        let [page, picture, mask] = &layers[..] else {
            panic!("{layers:?}");
        };
        assert!(page.foreign.is_none() && page.chunks.is_empty());
        assert!(picture.foreign.is_some() && mask.foreign.is_none());
        let masked = mask.masks(&p.pre.trees).expect("a mask");
        assert_eq!(picture.effect, masked);
        assert_eq!(mask.bounds, RectF::new(0.0, 0.0, 90.0, 60.0));
        let of_both = [paint::CompositedEffect::Masked(masked)];
        let effects = paint::composited_effects(&p.pre.trees, &layers);
        assert_eq!(effects[1..], [of_both, of_both]);
    }
}

/// Nothing is left out for one that isn't seen.
#[test]
fn a_video_that_isnt_seen_is_no_layer() {
    for (style, is_layer) in [
        ("", true),
        ("visibility: hidden", false),
        ("width: 0", false),
        ("height: 0", false),
    ] {
        let p = paint_video(&format!("<video id=v style='{style}'></video><p>Text</p>"));
        let layers = layers_of(&p);
        let is_there = layers.iter().any(|l| l.foreign.is_some());
        assert_eq!(is_there, is_layer, "{style}");
    }
}

/// What is wider than its box is cut by it, and what is over it by its corners.
#[test]
fn a_video_is_cut_by_its_box() {
    let p =
        paint_video("<video id=v style='width: 100px; height: 60px; border-radius: 12px'></video>");
    let layers = layers_of(&p);
    let video = layers.iter().find(|l| l.foreign.is_some()).unwrap();
    let chain = p.pre.trees.clip_chain(video.clip(&p.pre.trees));
    assert!(chain.iter().any(|c| p.pre.trees.clip[c.0].is_rounded()));
}

/// A turned clip in the layer's space can be a video's own, whose quad can be cut: unlike
/// a remote frame it needs no surface for it.
#[test]
fn a_video_bears_a_turned_clip() {
    let p = paint_video(
        "<div style='position: absolute; left: 100px; top: 50px; width: 200px; height: 150px;
                     overflow: hidden; transform: rotate(30deg)'>
           <div style='opacity: 0.5; transform: rotate(-30deg)'>
             <div style='height: 10px; background: yellow'></div>
             <video id=v style='width: 80px; height: 60px; transform: rotate(30deg)'></video>
           </div>
         </div>",
    );
    let layers = layers_of(&p);
    let index = layers.iter().position(|l| l.foreign.is_some()).unwrap();
    let effects = paint::composited_effects(&p.pre.trees, &layers);
    let is_axis =
        |e: &paint::CompositedEffect| matches!(e, paint::CompositedEffect::AxisAlignment(_));
    assert!(!effects[index].iter().any(is_axis), "{:?}", effects[index]);
}
