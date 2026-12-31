//! `mix-blend-mode`, the groups it is mixed in (the root element's, with the
//! canvas, among them), and `background-blend-mode`.

use std::collections::HashMap;
use std::slice::from_ref;
use std::sync::Arc;

use compositor_paint::{BlendMode, DisplayItemList, PaintOp};
use gfx::{Color, NodeId, PointF, RectF, SizeF, Transform};
use layout::BoxFragment;
use paint::{
    ChildFrames, CompositedEffect, DisplayItem, DisplayItemKind, EffectNode, PaintArtifact,
    PendingLayer, PrePaint, PropertyTreeState,
};

use crate::page::{Frames, lay_out};

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);
const RED: Color = Color::rgb(255, 0, 0);
const BLUE: Color = Color::rgb(0, 0, 255);
const LIME: Color = Color::rgb(0, 255, 0);
/// Boxes of 100x50.
const STYLE: &str = "<style>html, body { margin: 0 } body { font: 20px/1 Ahem }\
     svg { display: block } .b { width: 100px; height: 50px; background-color: red }</style>";

struct Painted {
    view: Arc<BoxFragment>,
    ids: HashMap<String, NodeId>,
    pre: PrePaint,
    artifact: PaintArtifact,
}

impl Painted {
    fn new(html: &str) -> Self {
        let (view, ids) = lay_out(&format!("{STYLE}{html}"), VIEWPORT);
        let pre = paint::pre_paint(&view, &Default::default(), 1.0);
        Self::of(view, ids, pre)
    }

    fn of(view: Arc<BoxFragment>, ids: HashMap<String, NodeId>, pre: PrePaint) -> Self {
        let artifact = paint::paint(
            &view,
            &pre,
            layout::document_size(&view),
            &(),
            &mut Default::default(),
        );
        Self {
            view,
            ids,
            pre,
            artifact,
        }
    }

    fn items(&self, kind: DisplayItemKind) -> Vec<(&DisplayItem, PropertyTreeState)> {
        let mut found = Vec::new();
        for chunk in &self.artifact.chunks {
            let items = &self.artifact.items[chunk.items.clone()];
            let of_kind = items.iter().filter(|item| item.kind == kind);
            found.extend(of_kind.map(|item| (item, chunk.state)));
        }
        found
    }

    /// The canvas's background, and its state.
    fn canvas(&self) -> (&DisplayItem, PropertyTreeState) {
        self.items(DisplayItemKind::DocumentBackground)[0]
    }

    /// The state of the item `#id` paints of `kind`.
    fn state(&self, id: &str, kind: DisplayItemKind) -> PropertyTreeState {
        let node = Some(self.ids[id]);
        let mut items = self.items(kind).into_iter();
        items.find(|(item, _)| item.client == node).unwrap().1
    }

    /// The effects `state` is in, the innermost first, without the root.
    fn effects(&self, state: PropertyTreeState) -> Vec<&EffectNode> {
        let effects = &self.pre.trees.effect;
        let mut chain = vec![&effects[state.effect.0]];
        while let Some(parent) = chain.last().unwrap().parent {
            chain.push(&effects[parent.0]);
        }
        chain.pop();
        chain
    }

    /// Those of `#id`'s background, each its blend mode and whether it is
    /// isolated.
    fn groups(&self, id: &str) -> Vec<(BlendMode, bool)> {
        let state = self.state(id, DisplayItemKind::BoxDecorationBackground);
        let effects = self.effects(state).into_iter();
        effects.map(|e| (e.blend_mode, e.isolated)).collect()
    }

    fn layers(&self) -> Vec<PendingLayer> {
        let document = layout::document_size(&self.view);
        paint::layerize(&self.artifact, &self.pre.trees, document)
    }

    /// The document's layer's display list.
    fn list(&self) -> DisplayItemList {
        self.layers()[0].display_list(&self.artifact, &self.pre.trees)
    }

    /// For each layer, the effects the compositor draws it in, the outermost
    /// first, and what it plays of its own (no groups of a layer's own for
    /// what is the compositor's).
    fn composited(&self) -> Vec<(String, Vec<Op>)> {
        let trees = &self.pre.trees;
        let layers = self.layers();
        let name = |effect: &CompositedEffect| match *effect {
            CompositedEffect::Mixed(e) => format!("around {:?}", trees.effect[e.0].blend_mode),
            CompositedEffect::RoundedCorner(_) => "rounded".into(),
            CompositedEffect::ClipPath(_) => "clip-path".into(),
            CompositedEffect::AxisAlignment(_) => "axis".into(),
            CompositedEffect::BackdropScope(e) if trees.effect[e.0].mixes() => {
                format!("scope {:?}", trees.effect[e.0].blend_mode)
            }
            CompositedEffect::BackdropScope(_) => "scope".into(),
            CompositedEffect::Effect(e) => format!("{:?}", trees.effect[e.0].blend_mode),
            effect => format!("{effect:?}"),
        };
        let effects = paint::composited_effects(trees, &layers);
        let drawn = layers.iter().zip(effects).map(|(layer, effects)| {
            let names: Vec<_> = effects.iter().map(name).collect();
            let list = layer.display_list(&self.artifact, trees);
            (names.join(" > "), played(list.ops()))
        });
        drawn.collect()
    }
}

impl Frames {
    /// `page` painted, `child` 200x100 in its `#f`.
    fn paint(&mut self, page: Arc<BoxFragment>, child: &str) -> Painted {
        let child = self.lay_out(child, SizeF::new(200.0, 100.0));
        let origin = PointF::new(0.0, 0.0);
        let child_frames =
            ChildFrames::from_iter([(self.id("f"), self.child_frame(&child, origin))]);
        let pre = paint::pre_paint_frame_tree(
            &page,
            &Default::default(),
            &Default::default(),
            &child_frames,
            1.0,
            origin,
            None,
        );
        Painted::of(page, HashMap::new(), pre)
    }
}

fn r(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

/// What a list plays, in short: each group, fill and end of a group.
#[derive(Clone, Debug, PartialEq)]
enum Op {
    /// `SaveLayerAlpha`, or a `SaveLayer` of a blend mode.
    Group(f32, BlendMode),
    End,
    Fill(Color, BlendMode),
    Image(BlendMode),
    Record(Vec<Op>),
    Glyphs,
}

fn played(ops: &[PaintOp]) -> Vec<Op> {
    let mut saves = Vec::new();
    let mut played = Vec::new();
    for op in ops {
        match op {
            PaintOp::Save => saves.push(false),
            PaintOp::SaveLayerAlpha { alpha, .. } => {
                saves.push(true);
                played.push(Op::Group(*alpha, BlendMode::SrcOver));
            }
            PaintOp::SaveLayer { flags, .. } => {
                saves.push(true);
                played.push(Op::Group(flags.alpha, flags.blend_mode));
            }
            PaintOp::Restore if saves.pop().unwrap() => played.push(Op::End),
            PaintOp::DrawRect { flags, .. } | PaintOp::DrawRRect { flags, .. } => {
                played.push(match flags.shader {
                    Some(_) => Op::Image(flags.blend_mode),
                    None => Op::Fill(flags.color, flags.blend_mode),
                });
            }
            PaintOp::DrawRecord { record, .. } => {
                played.push(Op::Record(self::played(record.ops())))
            }
            PaintOp::DrawPath { flags, .. } => played.push(Op::Fill(flags.color, flags.blend_mode)),
            PaintOp::DrawGlyphs { .. } => played.push(Op::Glyphs),
            _ => {}
        }
    }
    assert_eq!(saves, [false; 0]);
    played
}

const OVER: BlendMode = BlendMode::SrcOver;
/// The page's effect, for the compositor alone: no group to paint.
const PAGE: (BlendMode, bool) = (OVER, false);

/// What a box with `mix-blend-mode` and all in it draw is put together, then
/// mixed with what is under it, with its opacity and its filter at once.
#[test]
fn a_mixed_box_is_a_layer_put_back_with_its_mode() {
    let of = |style: &str| {
        let painted = Painted::new(&format!(
            "<div class=b id=b style='mix-blend-mode: multiply; {style}'>\
             <p class=b style='background: lime'></p></div>"
        ));
        let state = painted.state("b", DisplayItemKind::BoxDecorationBackground);
        if let [effect, page] = painted.effects(state)[..] {
            assert!(effect.is_backdrop_root && !page.is_backdrop_root);
        }
        (played(painted.list().ops()), painted.groups("b"))
    };
    let whole = |alpha| {
        vec![
            Op::Group(alpha, BlendMode::Multiply),
            Op::Fill(RED, OVER),
            Op::Fill(LIME, OVER),
            Op::End,
        ]
    };
    let groups = vec![(BlendMode::Multiply, false), PAGE];
    assert_eq!(of(""), (whole(1.0), groups));
    assert_eq!(of("opacity: 0.5").0, whole(0.5));
    assert_eq!(of("filter: blur(1px)").0, whole(1.0));
    assert_eq!(of("mix-blend-mode: normal").0.len(), 2);
}

/// Each mode is raster's of that name.
#[test]
fn each_mode_is_its_own() {
    for (name, mode) in [
        ("multiply", BlendMode::Multiply),
        ("screen", BlendMode::Screen),
        ("overlay", BlendMode::Overlay),
        ("darken", BlendMode::Darken),
        ("lighten", BlendMode::Lighten),
        ("color-dodge", BlendMode::ColorDodge),
        ("color-burn", BlendMode::ColorBurn),
        ("hard-light", BlendMode::HardLight),
        ("soft-light", BlendMode::SoftLight),
        ("difference", BlendMode::Difference),
        ("exclusion", BlendMode::Exclusion),
        ("hue", BlendMode::Hue),
        ("saturation", BlendMode::Saturation),
        ("color", BlendMode::Color),
        ("luminosity", BlendMode::Luminosity),
        ("plus-lighter", BlendMode::Plus),
    ] {
        let html = format!("<div class=b id=b style='mix-blend-mode: {name}'></div>");
        let groups = Painted::new(&html).groups("b");
        assert_eq!(groups, [(mode, false), PAGE], "{name}");
    }
}

/// A stacking context with something mixed in it is a group of its own, for
/// that to be mixed with what it has and not with what is under it; not one
/// that has nothing such, nor for more than that: it is no Backdrop Root.
#[test]
fn a_stacking_context_isolates_what_is_mixed_in_it() {
    let painted = Painted::new(
        "<div class=b id=under></div>\
         <div class=b id=around style='isolation: isolate'>\
           <div class=b id=mixed style='mix-blend-mode: hue'></div></div>\
         <div class=b id=alone style='isolation: isolate'></div>",
    );
    let isolated = (OVER, true);
    assert_eq!(painted.groups("under"), []);
    assert_eq!(painted.groups("around"), [isolated]);
    assert_eq!(painted.groups("mixed"), [(BlendMode::Hue, false), isolated]);
    assert_eq!(painted.groups("alone"), []);
    let state = painted.state("around", DisplayItemKind::BoxDecorationBackground);
    let effect = painted.effects(state)[0];
    assert!(!effect.is_backdrop_root && !effect.masked);
    assert_eq!(
        played(painted.list().ops())[1..5],
        [
            Op::Group(1.0, OVER),
            Op::Fill(RED, OVER),
            Op::Group(1.0, BlendMode::Hue),
            Op::Fill(RED, OVER),
        ]
    );
    // Faded, it is one group and not two.
    let faded = Painted::new(
        "<div class=b id=around style='opacity: 0.5'>\
         <div class=b style='mix-blend-mode: hue'></div></div>",
    );
    assert_eq!(faded.groups("around"), [isolated]);
}

/// The page is a group with nothing before it: none is made for what is
/// mixed in it, and what is, is with its canvas.
#[test]
fn what_is_mixed_in_the_page_is_mixed_with_its_canvas() {
    for style in ["", "isolation: isolate"] {
        let painted = Painted::new(&format!(
            "<style>html {{ background: lime; {style} }}</style>\
             <div class=b style='mix-blend-mode: hue'></div>"
        ));
        assert_eq!(
            played(painted.list().ops()),
            [
                Op::Fill(LIME, OVER),
                Op::Group(1.0, BlendMode::Hue),
                Op::Fill(RED, OVER),
                Op::End,
            ],
            "{style}"
        );
    }
}

/// A scroller, a layer: 100x50 of its own background, lime in it. It is
/// painted with what is mixed, in the page's order.
const SCROLLER: &str = "<div class=b style='overflow: scroll; position: relative'>\
     <div style='height: 500px; background: lime'></div></div>";

/// What is mixed is the compositor's to mix, with the group it is in, if what
/// that has before it isn't all in its layer. Else it is painted.
#[test]
fn what_is_mixed_with_other_layers_is_the_compositors() {
    let hue = "<div class=b style='mix-blend-mode: hue; background: blue'></div>";
    let of = |html: String| {
        let canvas = "<style>html { background: white }</style>";
        Painted::new(&format!("{canvas}{html}")).composited()
    };
    let white = Op::Fill(Color::WHITE, OVER);
    let red = Op::Fill(RED, OVER);
    let blue = Op::Fill(BLUE, OVER);
    let lime = Op::Fill(LIME, OVER);
    let painted_in = |ops: Vec<Op>| {
        let mut group = vec![Op::Group(1.0, BlendMode::Hue)];
        group.extend(ops);
        group.push(Op::End);
        group
    };
    let layer = |effects: &str, ops: &[&[Op]]| (effects.to_owned(), ops.concat());

    // After a scroller. The document's layer has nothing then.
    let page = [
        layer("", &[]),
        layer("scope", &[&[white.clone(), red.clone()]]),
        layer("scope", &[from_ref(&lime)]),
        layer("scope > Hue", &[from_ref(&blue)]),
    ];
    assert_eq!(of(format!("{SCROLLER}{hue}")), page);
    // Before it, all that it is mixed with is in its layer.
    let mixed = painted_in(vec![blue.clone()]);
    assert_eq!(
        of(format!("{hue}{SCROLLER}")),
        [
            layer("", &[from_ref(&white), &mixed, from_ref(&red)]),
            layer("", &[from_ref(&lime)]),
        ]
    );
    // In a group all in a layer, whatever is before that.
    let isolated = "<div class=b style='isolation: isolate'>";
    let in_group = of(format!("{SCROLLER}{isolated}{hue}</div>"));
    let last = layer(
        "",
        &[&[Op::Group(1.0, OVER), red.clone()], &mixed, &[Op::End]],
    );
    assert_eq!(in_group.last(), Some(&last));
    assert_eq!(in_group.len(), 3);
    // The first in its group is mixed with nothing.
    let first = of(format!(
        "{SCROLLER}<div style='isolation: isolate'>{hue}</div>"
    ));
    assert_eq!(
        first.last(),
        Some(&layer("", &[&[Op::Group(1.0, OVER)], &mixed, &[Op::End]]))
    );

    // With layers in it, first or not.
    let around = "<div class=b style='mix-blend-mode: hue; background: blue'>";
    let scroller = of(format!("{around}{SCROLLER}</div>"));
    assert_eq!(
        scroller,
        [
            layer("", &[]),
            layer("scope", &[from_ref(&white)]),
            layer("scope > Hue", &[&[blue.clone(), red.clone()]]),
            layer("scope > Hue", &[from_ref(&lime)]),
        ]
    );

    // The first in a scroller of its group's, whose background isn't in that
    // layer.
    let in_scroller = of(SCROLLER
        .replace("relative'", "relative; isolation: isolate'")
        .replace("background: lime", "background: blue; mix-blend-mode: hue"));
    assert_eq!(
        in_scroller,
        [
            layer("", &[from_ref(&white)]),
            layer("scope", &[from_ref(&red)]),
            layer("scope > Hue", &[from_ref(&blue)]),
        ]
    );

    // What is after one that is the compositor's is in another layer.
    let two = of(format!("{SCROLLER}{hue}{hue}"));
    assert_eq!(two[..4], page);
    assert_eq!(two[4..], page[3..]);
    // One whose layer is split by another effect of the compositor's.
    let glass = "<div class=b style='backdrop-filter: blur(1px)'></div>";
    let after = of(format!("{glass}{hue}"));
    let effects: Vec<_> = after.iter().map(|(effects, _)| &effects[..]).collect();
    assert_eq!(effects, ["", "scope", "scope > SrcOver", "scope > Hue"]);
    // One that ends in its group, before: nothing of that is split.
    let before = of(format!("{hue}{glass}"));
    let effects: Vec<_> = before.iter().map(|(effects, _)| &effects[..]).collect();
    assert_eq!(effects, ["", "SrcOver", "SrcOver > SrcOver"]);
    let own = painted_in(vec![blue]);
    assert_eq!(before[1].1, [&[white][..], &own].concat());
}

/// One mixed in one that is mixed: each with its own group.
#[test]
fn what_is_mixed_in_what_is_mixed_is_in_its_group() {
    let html = format!(
        "{SCROLLER}<div class=b style='mix-blend-mode: hue'>{SCROLLER}\
           <div class=b style='mix-blend-mode: screen'></div></div>"
    );
    let layers = Painted::new(&html).composited();
    let effects: Vec<_> = layers.iter().map(|(effects, _)| &effects[..]).collect();
    assert_eq!(
        effects,
        [
            "",
            "scope",
            "scope",
            "scope > scope Hue",
            "scope > scope Hue",
            "scope > scope Hue > Screen",
        ]
    );
    // The inner one alone: the outer has all it is over in its layer.
    let html = format!(
        "<div class=b style='mix-blend-mode: hue'>{SCROLLER}\
           <div class=b style='mix-blend-mode: screen'></div></div>"
    );
    let layers = Painted::new(&html).composited();
    assert_eq!(layers.last().unwrap().0, "scope > scope Hue > Screen");
}

/// What the clips around a layer need an effect of their own for, between
/// what is mixed and its group, would keep the two apart: the mode is on one
/// around those. What isn't mixed there is in others.
#[test]
fn what_is_mixed_in_a_clips_effect_is_mixed_around_that() {
    let effects = |around: &str, inner: &str, scrollers: usize| {
        let scroller = "<div style='overflow: scroll; border-radius: 5px; height: 40px'>\
             <div style='height: 500px; background: lime'></div></div>";
        let html = format!(
            "<div style='{around}'>{SCROLLER}<div style='{inner}'>{}</div></div>",
            scroller.repeat(scrollers)
        );
        let layers = Painted::new(&html).composited();
        let effects = layers.into_iter().map(|(effects, _)| effects);
        effects.collect::<Vec<_>>()
    };
    let hue = "mix-blend-mode: hue";
    let rounded = "overflow: hidden; border-radius: 9px; position: relative";
    let around = "scope > around Hue > rounded > Hue";
    assert_eq!(effects(rounded, hue, 1), ["", "scope", "scope", around]);
    let apart = "position: relative";
    assert_eq!(effects(rounded, apart, 1), ["", "", "rounded"]);
    // Its layers are all in one, mixed once, as the first of them has it: with
    // none around it for what is painted before the scroller.
    assert_eq!(
        effects(rounded, hue, 2),
        ["", "scope", "scope", around, around]
    );
    let with_own = format!("{hue}; background: blue");
    assert_eq!(
        effects(rounded, &with_own, 1),
        ["", "scope", "scope", "scope > Hue", "scope > Hue > rounded"]
    );
    // Turned, it is what the scroller's clip is drawn in, straight there.
    let turned = format!("{hue}; transform: rotate(9deg)");
    assert_eq!(
        effects(apart, &turned, 1),
        ["", "scope", "scope", "scope > Hue"]
    );
    // In a group that isn't the page's, inside it.
    let path = "clip-path: polygon(0 0, 100px 0, 50px 90px)";
    assert_eq!(
        effects(path, hue, 1),
        [
            "",
            "scope",
            "scope > clip-path",
            "scope > around Hue > clip-path > Hue",
        ]
    );
}

/// In the root element's own group, and in a child frame's document.
#[test]
fn what_is_mixed_with_layers_is_in_its_documents_group() {
    let hue = "<div class=b style='mix-blend-mode: hue'></div>";
    let faded = Painted::new(&format!(
        "<style>html {{ opacity: 0.5 }}</style>{SCROLLER}{hue}"
    ));
    let effects: Vec<_> = faded.composited().into_iter().map(|(e, _)| e).collect();
    assert_eq!(effects, ["", "scope", "scope", "scope > Hue"]);

    let mut frames = Frames::new();
    let page = frames.lay_out(
        &format!("{STYLE}<iframe id=f style='border: 0; width: 200px; height: 100px'></iframe>"),
        VIEWPORT,
    );
    let painted = frames.paint(page, &format!("{STYLE}{SCROLLER}{hue}"));
    let effects: Vec<_> = painted.composited().into_iter().map(|(e, _)| e).collect();
    let last = effects.last().unwrap();
    assert!(last.ends_with("scope > Hue"), "{effects:?}");
    // The page itself has nothing mixed in it: no effect.
    assert_eq!(
        painted
            .pre
            .trees
            .effect_chain(painted.layers().last().unwrap().effect)
            .len(),
        2,
        "{effects:?}"
    );
}

/// What is mixed in the top layer is with the page, all of it, and with the
/// `::backdrop`, a fixed box.
#[test]
fn what_is_mixed_in_the_top_layer_is_mixed_with_the_page() {
    let html =
        format!("{STYLE}{SCROLLER}<dialog open id=top style='mix-blend-mode: hue'></dialog>");
    let mut page = crate::page::Page::with(&html, |cx, document| {
        let dialog = crate::page::find(cx, document, "top");
        cx.add_to_top_layer(document, dialog);
    });
    let view = page.lay_out(VIEWPORT);
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let painted = Painted::of(view, page.ids(), pre);
    let effects: Vec<_> = painted.composited().into_iter().map(|(e, _)| e).collect();
    assert_eq!(effects, ["", "scope", "scope", "scope", "scope > Hue"]);
}

/// The canvas's background is in the root element's group, whatever makes it
/// one, whichever element it is from: its effects and its `clip-path` are the
/// canvas's too. Not its transform.
#[test]
fn the_canvas_is_in_the_root_elements_group() {
    for style in [
        "opacity: 0.5",
        "filter: invert(1)",
        "mix-blend-mode: hue",
        "clip-path: inset(10px)",
        "mask: linear-gradient(red, red)",
        "will-change: opacity",
    ] {
        for source in ["html", "body"] {
            let painted = Painted::new(&format!(
                "<style>html {{ {style}; transform: translate(5px) }} \
                 {source} {{ background: lime }}</style><div class=b id=b></div>"
            ));
            let (canvas, state) = painted.canvas();
            assert_eq!(canvas.visual_rect, r(0.0, 0.0, 800.0, 600.0));
            let of_box = painted.state("b", DisplayItemKind::BoxDecorationBackground);
            assert_eq!((state.effect, state.clip), (of_box.effect, of_box.clip));
            let effect = painted.effects(state);
            assert!(!effect.is_empty(), "{style}");
            let to_root = painted.pre.trees.to_root();
            assert_eq!(to_root[state.transform.0], Transform::IDENTITY);
            assert_ne!(to_root[of_box.transform.0], Transform::IDENTITY);
        }
    }
    // Fixed to the viewport too.
    let painted = Painted::new(
        "<style>html { opacity: 0.5; background: lime linear-gradient(red, blue) fixed }</style>\
         <div style='height: 2000px'></div>",
    );
    let items = painted.items(DisplayItemKind::DocumentBackground);
    let [(_, color), (_, image)] = items[..] else {
        panic!("{items:?}")
    };
    assert_eq!(color.effect, image.effect);
    assert_ne!(color.transform, image.transform);
    assert_eq!(painted.effects(image)[0].opacity, 0.5);
}

/// The root element's mask is the canvas's: there to hide that though nothing
/// else is painted, and, not clipped to its box, all over it.
#[test]
fn the_root_elements_mask_hides_the_canvas() {
    let of = |style: &str| {
        let painted = Painted::new(&format!(
            "<style>html {{ background: lime; height: 50px; \
             mask: linear-gradient(red, red) {style} }}</style>"
        ));
        let kinds: Vec<_> = painted.artifact.items.iter().map(|i| i.kind).collect();
        assert_eq!(
            kinds,
            [DisplayItemKind::DocumentBackground, DisplayItemKind::Mask]
        );
        painted.artifact.items[1].visual_rect
    };
    assert_eq!(of("no-clip"), r(0.0, 0.0, 800.0, 600.0));
    assert_eq!(of(""), r(0.0, 0.0, 800.0, 50.0));
}

/// A child frame's canvas, painted between, isn't taken for the page's.
#[test]
fn the_root_elements_mask_hides_the_canvas_of_a_page_with_a_child_frame() {
    let mut frames = Frames::new();
    let page = frames.lay_out(
        &format!(
            "{STYLE}<style>html {{ background: lime; height: 50px; \
             mask: linear-gradient(red, red) no-clip }}</style>\
             <iframe id=f style='border: 0; width: 200px; height: 100px'></iframe>"
        ),
        VIEWPORT,
    );
    let child = "<style>html { background: red }</style>";
    let painted = frames.paint(page, child);
    let mut items = painted.artifact.items.iter();
    let mask = items.find(|item| item.kind == DisplayItemKind::Mask);
    assert_eq!(mask.unwrap().visual_rect, r(0.0, 0.0, 800.0, 600.0));
}

/// A document in an iframe is a group with its canvas, if something is mixed
/// in it.
#[test]
fn a_child_frames_document_is_a_group() {
    let groups = |child: &str| {
        let mut frames = Frames::new();
        let page = frames.lay_out(
            &format!(
                "{STYLE}<iframe id=f style='border: 0; width: 200px; height: 100px'></iframe>"
            ),
            VIEWPORT,
        );
        let child = format!("{STYLE}<style>html {{ background: lime }}</style>{child}");
        let painted = frames.paint(page, &child);
        played(painted.list().ops())
    };
    let hue = "<div class=b style='mix-blend-mode: hue'></div>";
    let mixed = [
        Op::Group(1.0, OVER),
        Op::Fill(LIME, OVER),
        Op::Group(1.0, BlendMode::Hue),
        Op::Fill(RED, OVER),
        Op::End,
        Op::End,
    ];
    assert_eq!(groups(hue), mixed);
    // Its root element is the group if it is a stacking context: there is
    // something under it, unlike the page's.
    let isolated = format!("<style>html {{ isolation: isolate }}</style>{hue}");
    assert_eq!(groups(&isolated), mixed);
    assert_eq!(
        groups("<div class=b></div>"),
        [Op::Fill(LIME, OVER), Op::Fill(RED, OVER)]
    );
}

/// The same in an `<svg>`: a shape mixed with what is under it, up to the
/// first container that is a group, or the `<svg>`.
#[test]
fn what_is_in_an_svg_is_mixed() {
    let of = |inside: &str| {
        let painted = Painted::new(&format!(
            "<svg width=100 height=100 style='isolation: isolate'>{inside}</svg>"
        ));
        played(painted.list().ops())
    };
    let red = "<rect width=9 height=9 fill=red />";
    let hue = "<rect width=9 height=9 fill=blue style='mix-blend-mode: hue'/>";
    let mixed = [
        Op::Fill(RED, OVER),
        Op::Group(1.0, BlendMode::Hue),
        Op::Fill(BLUE, OVER),
        Op::End,
    ];
    let isolated = |group: Op, inner: [Op; 4]| {
        let mut ops = vec![group];
        ops.extend(inner);
        ops.push(Op::End);
        ops
    };
    let got = of(&format!("<g>{red}{hue}</g>"));
    assert_eq!(got, isolated(Op::Group(1.0, OVER), mixed));
    let [a, b, c, d] = [
        Op::Fill(RED, OVER),
        Op::Group(1.0, BlendMode::Hue),
        Op::Fill(BLUE, OVER),
        Op::End,
    ];
    let got = of(&format!("<g style='isolation: isolate'>{red}{hue}</g>"));
    assert_eq!(got, isolated(Op::Group(1.0, OVER), [a, b, c, d]));
    // What makes it a group doesn't make one with nothing mixed in it.
    let got = of(&format!("<g style='isolation: isolate'>{red}</g>"));
    assert_eq!(got, [Op::Fill(RED, OVER)]);
}

/// A list drawn as an image is a group, if something in it is mixed: that
/// isn't with what the image is drawn on.
#[test]
fn an_images_list_is_a_group() {
    let of = |style: &str| {
        let painted = Painted::new(&format!("<div class=b style='{style}'></div>"));
        let list = paint::to_display_list(&painted.artifact, &painted.pre.trees);
        played(list.ops())
    };
    assert_eq!(
        of("mix-blend-mode: hue"),
        [
            Op::Group(1.0, OVER),
            Op::Group(1.0, BlendMode::Hue),
            Op::Fill(RED, OVER),
            Op::End,
            Op::End,
        ]
    );
    // Not for a mask, which is in a group already.
    let masked = of("mask: linear-gradient(red, red)");
    assert_eq!(masked[..2], [Op::Group(1.0, OVER), Op::Fill(RED, OVER)]);
    assert_eq!(of(""), [Op::Fill(RED, OVER)]);
}

/// The items `style` gives a box's background, and what they play.
fn background(style: &str) -> Vec<(DisplayItemKind, RectF, Op)> {
    let painted = Painted::new(&format!("<div class=b style='{style}'>X</div>"));
    let items = painted.artifact.items.iter();
    let of_background = items.filter(|item| item.kind != DisplayItemKind::Text);
    of_background
        .map(|item| {
            let mut ops = played(from_ref(&item.op));
            (item.kind, item.visual_rect, ops.remove(0))
        })
        .collect()
}

const G: &str = "linear-gradient(red, blue)";
const DECORATION: DisplayItemKind = DisplayItemKind::BoxDecorationBackground;

/// A box's background layers are mixed with those under them and the color, in
/// a group of their own: one item, as far as they all reach.
#[test]
fn background_layers_are_mixed_with_one_another() {
    let got = background(&format!(
        "background: {G} 0 0 / 200px 20px no-repeat, {G}, {G} red; \
         background-blend-mode: hue, normal, screen"
    ));
    let all = r(0.0, 0.0, 100.0, 50.0);
    let mixed = Op::Record(vec![
        Op::Group(1.0, OVER),
        Op::Fill(RED, OVER),
        Op::Image(BlendMode::Screen),
        Op::Image(OVER),
        Op::Image(BlendMode::Hue),
        Op::End,
    ]);
    assert_eq!(got, [(DECORATION, all, mixed)]);
    // The modes start over where there are fewer than layers.
    let got = background(&format!(
        "background-image: {G}, {G}, {G}; background-blend-mode: hue, screen"
    ));
    let mixed = Op::Record(vec![
        Op::Group(1.0, OVER),
        Op::Fill(RED, OVER),
        Op::Image(BlendMode::Hue),
        Op::Image(BlendMode::Screen),
        Op::Image(BlendMode::Hue),
        Op::End,
    ]);
    assert_eq!(got, [(DECORATION, all, mixed)]);
    // As far as they all reach, not the bottom one alone.
    let got = background(&format!(
        "background: {G}, {G} 0 0 / 9px 9px no-repeat; background-blend-mode: hue"
    ));
    let mixed = Op::Record(vec![
        Op::Group(1.0, OVER),
        Op::Image(OVER),
        Op::Image(BlendMode::Hue),
        Op::End,
    ]);
    assert_eq!(got, [(DECORATION, all, mixed)]);
    // Rounded, each fills the rounded box.
    let got = background(&format!(
        "border-radius: 9px; background-image: {G}; background-blend-mode: hue"
    ));
    let mixed = Op::Record(vec![
        Op::Group(1.0, OVER),
        Op::Fill(RED, OVER),
        Op::Image(BlendMode::Hue),
        Op::End,
    ]);
    assert_eq!(got, [(DECORATION, all, mixed)]);
}

/// The bottom one has nothing to be mixed with, and one with a mode of no
/// layer's isn't mixed: each is its own item then.
#[test]
fn a_background_with_nothing_mixed_is_drawn_as_it_is() {
    let all = r(0.0, 0.0, 100.0, 50.0);
    let image = (DECORATION, all, Op::Image(OVER));
    let bottom = background(&format!("background: {G}; background-blend-mode: hue"));
    assert_eq!(bottom, from_ref(&image));
    let bottom = background(&format!(
        "background: {G}, {G}; background-blend-mode: normal, hue"
    ));
    assert_eq!(bottom, [image.clone(), image.clone()]);
    let color = (DECORATION, all, Op::Fill(RED, OVER));
    let past = background(&format!(
        "background-image: {G}; background-blend-mode: normal, hue"
    ));
    assert_eq!(past, [color, image]);
    let alone = background("background-blend-mode: hue");
    assert_eq!(alone, [(DECORATION, all, Op::Fill(RED, OVER))]);
}

/// One clipped to the text is mixed with the color it is over, both then cut;
/// with the layers under it, if it is over those, cut.
#[test]
fn a_background_clipped_to_the_text_is_mixed() {
    let cut = |inside: Vec<Op>| {
        let mut ops = vec![Op::Group(1.0, OVER)];
        ops.extend(inside);
        ops.extend([
            Op::Group(1.0, BlendMode::DstIn),
            Op::Glyphs,
            Op::End,
            Op::End,
        ]);
        Op::Record(ops)
    };
    let got = background(&format!(
        "background: {G} red text; background-blend-mode: hue"
    ));
    let mixed = cut(vec![Op::Fill(RED, OVER), Op::Image(BlendMode::Hue)]);
    let [(DECORATION, _, op)] = &got[..] else {
        panic!("{got:?}")
    };
    assert_eq!(*op, mixed);
    let got = background(&format!(
        "background: {G} text, {G}; background-blend-mode: hue"
    ));
    let [(DECORATION, _, op)] = &got[..] else {
        panic!("{got:?}")
    };
    let mixed = Op::Record(vec![
        Op::Group(1.0, OVER),
        Op::Image(OVER),
        Op::Group(1.0, BlendMode::Hue),
        cut(vec![Op::Image(OVER)]),
        Op::End,
        Op::End,
    ]);
    assert_eq!(*op, mixed);
}

/// A fixed background is mixed with its color, which is then where it is: all
/// over the viewport, cut to the box as it is. One that scrolls otherwise than
/// the one under it is not mixed with that.
#[test]
fn a_fixed_background_is_mixed_with_its_color() {
    const FIXED: DisplayItemKind = DisplayItemKind::FixedAttachmentBackground;
    let got = background(&format!(
        "background: {G} red fixed; background-blend-mode: hue"
    ));
    let mixed = Op::Record(vec![
        Op::Group(1.0, OVER),
        Op::Fill(RED, OVER),
        Op::Image(BlendMode::Hue),
        Op::End,
    ]);
    assert_eq!(got, [(FIXED, r(0.0, 0.0, 800.0, 600.0), mixed)]);
    let got = background(&format!(
        "background: {G} fixed, {G}; background-blend-mode: hue"
    ));
    let kinds: Vec<_> = got.iter().map(|(kind, _, op)| (*kind, op)).collect();
    let image = Op::Image(OVER);
    assert_eq!(kinds, [(DECORATION, &image), (FIXED, &image)]);
}

/// The canvas's are mixed too, not with what is under the page.
#[test]
fn the_canvass_background_layers_are_mixed() {
    let painted = Painted::new(&format!(
        "<style>html {{ height: 50px; background: {G} red; background-blend-mode: hue }}</style>"
    ));
    let (canvas, _) = painted.canvas();
    let PaintOp::DrawRecord { record, dst, .. } = &canvas.op else {
        panic!("{:?}", canvas.op)
    };
    assert_eq!(*dst, r(0.0, 0.0, 800.0, 600.0));
    let flags = |op: &PaintOp| match op {
        PaintOp::DrawRect { flags, .. } => flags.blend_mode,
        op => panic!("{op:?}"),
    };
    let [
        PaintOp::Translate { .. },
        PaintOp::SaveLayerAlpha { bounds, alpha: 1.0 },
        color,
        image,
        PaintOp::Restore,
    ] = record.ops()
    else {
        panic!("{:?}", record.ops())
    };
    assert_eq!(*bounds, Some(*dst));
    assert_eq!((flags(color), flags(image)), (OVER, BlendMode::Hue));
    // One that stays as the page scrolls isn't mixed with one that doesn't.
    let painted = Painted::new(&format!(
        "<style>html {{ height: 900px; background: {G} fixed, {G}; \
         background-blend-mode: hue }}</style>"
    ));
    let items = painted.items(DisplayItemKind::DocumentBackground);
    let ops: Vec<_> = items.iter().map(|(item, _)| flags(&item.op)).collect();
    assert_eq!(ops, [OVER, OVER]);
    assert_ne!(items[0].1, items[1].1);
}
