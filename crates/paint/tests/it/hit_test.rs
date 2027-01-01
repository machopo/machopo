//! Hit testing a parsed, styled, laid-out document: which element is at a
//! point, through transforms, clips and scroll offsets, and in paint order.

use std::collections::HashMap;
use std::sync::Arc;

use dom::{ShadowRootInit, ShadowRootMode, SlotAssignmentMode};
use gfx::{NodeId, PointF, RectF, SizeF};
use layout::BoxFragment;
use paint::{HitTestResult, PrePaint, ScrollHitTestRegion, ScrollNodeId, ScrollOffsets};

use crate::page;

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);

struct Page {
    view: Arc<BoxFragment>,
    ids: HashMap<String, NodeId>,
    /// Which containers are layers, by scroll node, where a test says so
    /// rather than paint (`composited_scrollers`).
    layers: Option<Vec<bool>>,
}

fn lay_out(html: &str) -> Page {
    lay_out_with_shadows(html, &[])
}

/// [`lay_out`], with the element of each id in `shadows` given an open
/// shadow tree of its markup. Each element with a `data-wheel` attribute
/// gets a blocking `wheel` listener.
fn lay_out_with_shadows(html: &str, shadows: &[(&str, &str)]) -> Page {
    let mut page = page::Page::with(html, |cx, document| {
        for (host, markup) in shadows {
            let host = page::find(cx, document, host);
            let root = cx.attach_shadow(
                host,
                ShadowRootInit {
                    mode: ShadowRootMode::Open,
                    delegates_focus: false,
                    slot_assignment: SlotAssignmentMode::Named,
                    clonable: false,
                    serializable: false,
                },
            );
            let fragment = html::parser::parse_fragment_in(cx, host, markup, false);
            cx.append_child(root, fragment).unwrap();
        }
        page::listen_for_wheels(cx, document);
    });
    Page {
        view: page.lay_out(VIEWPORT),
        ids: page.ids(),
        layers: None,
    }
}

/// `html` laid out, with the UA shadow trees its elements have.
fn lay_out_with_ua_trees(html: &str) -> Page {
    let mut page = page::Page::with(html, page::ensure_shadow_trees);
    Page {
        view: page.lay_out(VIEWPORT),
        ids: page.ids(),
        layers: None,
    }
}

impl Page {
    /// These containers layers (by scroll node), and the others not,
    /// whatever paint would make them: a container that isn't one is
    /// hit-tested on the main thread.
    fn with_layers(mut self, layers: &[bool]) -> Self {
        self.layers = Some(layers.to_vec());
        self
    }

    /// Which containers are layers.
    fn composited(&self, trees: &paint::PropertyTrees) -> Vec<bool> {
        match &self.layers {
            Some(layers) => {
                assert_eq!(
                    layers.len(),
                    trees.scroll.len(),
                    "a layer or not for each container"
                );
                layers.clone()
            }
            None => paint::composited_scrollers(trees),
        }
    }

    fn pre(&self, scroll: &ScrollOffsets) -> PrePaint {
        paint::pre_paint(&self.view, scroll, 1.0)
    }

    fn hit_with(&self, scroll: &ScrollOffsets, x: f32, y: f32) -> HitTestResult {
        paint::hit_test(&self.view, &self.pre(scroll), PointF::new(x, y))
    }

    /// The `id` of the element at `(x, y)`, unscrolled.
    fn at(&self, x: f32, y: f32) -> Option<&str> {
        self.name(self.hit_with(&Default::default(), x, y).node)
    }

    fn name(&self, node: Option<NodeId>) -> Option<&str> {
        let node = node?;
        Some(
            self.ids
                .iter()
                .find(|(_, id)| **id == node)
                .map_or("(no id)", |(name, _)| name.as_str()),
        )
    }
}

const RESET: &str = "<style>html, body { margin: 0 }</style>";

#[test]
fn text_inline_boxes_and_blocks() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=block style='height: 100px; font: 20px/1 Ahem'>XX<span id=span style='padding-left: 30px'>XX<span id=inner>X</span></span></div>
         <div id=parent><p id=p style='height: 10px; margin: 0'></p><span id=after>X</span> text</div>"
    ));
    // Text right in the block is the block's.
    assert_eq!(page.at(5.0, 5.0), Some("block"));
    // The span's text, and its padding, which only its box covers.
    assert_eq!(page.at(95.0, 5.0), Some("span"));
    assert_eq!(page.at(45.0, 5.0), Some("span"));
    // Text in an inline element in another: the inner one, painted last.
    assert_eq!(page.at(115.0, 5.0), Some("inner"));
    // Below the line: the block's own box.
    assert_eq!(page.at(5.0, 50.0), Some("block"));
    // Past the text in the anonymous block after `<p>`: the anonymous
    // block's background, which belongs to the element around it.
    assert_eq!(page.at(5.0, 105.0), Some("p"));
    assert_eq!(page.at(700.0, 115.0), Some("parent"));
    // Below everything: no element, not even `<html>` (it ends there).
    assert_eq!(page.at(5.0, 500.0), None);
}

#[test]
fn what_text_overflow_hides_is_not_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=block style='width: 110px; height: 100px; font: 20px/1 Ahem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap'>X<span id=span>XXXXXXX</span>X</div>
         <div id=block2 style='width: 100px; height: 20px; font: 20px/1 Ahem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap'>XX<span id=ib style='display: inline-block; width: 60px; height: 20px'></span>XX</div>"
    ));
    // The visible squares: the block's, then three of the span's.
    assert_eq!(page.at(5.0, 5.0), Some("block"));
    assert_eq!(page.at(25.0, 5.0), Some("span"));
    assert_eq!(page.at(75.0, 5.0), Some("span"));
    // The ellipsis (one square in Ahem) follows the span's text and is
    // its. Past it, the span's box still covers its hidden text (its
    // geometry is as if nothing were hidden).
    assert_eq!(page.at(95.0, 5.0), Some("span"));
    assert_eq!(page.at(105.0, 5.0), Some("span"));
    // Below the line, where the hidden text would be: the block.
    assert_eq!(page.at(95.0, 50.0), Some("block"));
    // A hidden atomic inline: the ellipsis (the block's: it follows the
    // block's own text) covers its start, the block the rest.
    assert_eq!(page.at(45.0, 105.0), Some("block2"));
    assert_eq!(page.at(75.0, 105.0), Some("block2"));
}

/// An `rtl` line is cut on its left: its text is hit where it shows, on
/// the right.
#[test]
fn what_text_overflow_hides_on_the_left_is_not_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=block dir=rtl style='width: 100px; height: 100px; font: 20px/1 Ahem; overflow: hidden; text-overflow: ellipsis; white-space: nowrap'>XXXXXXXX</div>"
    ));
    // The block is under its text too: the text node is what tells the
    // run's box (its glyphs as painted) apart.
    let text = |x: f32, y: f32| page.hit_with(&Default::default(), x, y).text;
    assert!(text(50.0, 5.0).is_some(), "its text, on the right");
    assert!(text(50.0, 50.0).is_none(), "below the line");
}

/// A float is hit before the blocks around it, whose backgrounds it is
/// painted over, and before them as a whole: what is in it before the
/// block after it (CSS 2 Appendix E, backwards).
#[test]
fn floats_are_hit_before_the_blocks_around_them() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=float style='float: left; width: 100px; height: 100px'>
           <div id=inner style='margin: 25px; width: 50px; height: 50px'></div>
         </div>
         <div id=after style='width: 200px; height: 150px'></div>"
    ));
    assert_eq!(page.at(10.0, 10.0), Some("float"));
    assert_eq!(page.at(50.0, 50.0), Some("inner"));
    assert_eq!(page.at(150.0, 10.0), Some("after"));
}

/// A float in a line is hit as one beside the block is.
#[test]
fn a_float_in_a_line_is_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body><div id=para style='font: 20px/1 Ahem; width: 200px'>XX<span
           id=float style='float: left; width: 40px; height: 40px'></span></div>"
    ));
    assert_eq!(page.at(10.0, 10.0), Some("float"));
    assert_eq!(page.at(50.0, 10.0), Some("para"));
}

/// A pseudo-element's text and box are hit as its element (Blink sends
/// the events to the element).
#[test]
fn a_pseudo_element_is_hit_as_its_element() {
    let page = lay_out(&format!(
        "{RESET}<style>#text::before {{ content: 'XX' }}
           #box::before {{ content: ''; display: block; width: 50px; height: 50px }}</style>
         <body id=body><div id=text style='font: 20px/1 Ahem; width: 200px'></div><div id=box></div>"
    ));
    assert_eq!(page.at(10.0, 10.0), Some("text"));
    assert_eq!(page.at(10.0, 40.0), Some("box"));
}

/// An outside marker, out in its list's padding, is hit as its list item.
#[test]
fn a_marker_is_hit_as_its_list_item() {
    let page = lay_out(&format!(
        "{RESET}<body id=body><ol id=ol style='margin: 0; padding-left: 100px; font: 20px/1 Ahem'>
         <li id=li>X</ol>"
    ));
    // `1. ` from 40 to 100.
    assert_eq!(page.at(50.0, 10.0), Some("li"));
    assert_eq!(page.at(10.0, 10.0), Some("ol"));
}

/// An element's bounds and paint offset are its own boxes', not those of
/// the pseudo-element boxes in it, which have its node too: a block's, an
/// inline box's, and an atomic inline's in an inline element.
#[test]
fn an_elements_bounds_are_its_own_boxs() {
    let page = lay_out(&format!(
        "{RESET}<style>#d::before {{ content: ''; display: block; position: relative;
           left: 200px; width: 10px; height: 10px }}
           #i::before {{ content: 'X'; padding-left: 300px }}
           #s::before {{ content: ''; display: inline-block; width: 10px; height: 10px }}</style>
         <div id=d style='width: 100px; height: 50px; margin-left: 3px'></div>
         <div id=i style='width: 100px; height: 50px'></div>
         <div style='font: 20px/1 Ahem'>X<span id=s>Y</span></div>"
    ));
    let pre = page.pre(&Default::default());
    let (d, i, s) = (page.ids["d"], page.ids["i"], page.ids["s"]);
    assert_eq!(
        paint::element_bounds(&page.view, &pre, d),
        Some(RectF::new(3.0, 0.0, 100.0, 50.0))
    );
    assert_eq!(
        paint::paint_offset(&page.view, &pre, d),
        Some(PointF::new(3.0, 0.0))
    );
    assert_eq!(
        paint::element_bounds(&page.view, &pre, i),
        Some(RectF::new(0.0, 50.0, 100.0, 50.0))
    );
    // An inline element's boxes on the lines have no paint offset.
    assert_eq!(paint::paint_offset(&page.view, &pre, s), None);
}

#[test]
fn transforms_move_what_is_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=moved style='width: 50px; height: 50px; transform: translate(100px, 0)'></div>
         <div id=scaled style='width: 50px; height: 50px; transform: scale(2)'></div>"
    ));
    assert_eq!(page.at(120.0, 10.0), Some("moved"));
    // Where it would be untransformed is just `<body>`.
    assert_eq!(page.at(10.0, 10.0), Some("body"));
    // Scaled about its center (25, 75): from -25 to 75 across, and from
    // 25 to 125 down, over the first box's space.
    assert_eq!(page.at(70.0, 60.0), Some("scaled"));
    assert_eq!(page.at(80.0, 60.0), Some("body"));
}

/// What `clip-path` cuts away isn't hit, even in its bounds (Blink's
/// `ClipPathClipper::HitTest`), nor what it holds there; `clip` cuts an
/// absolutely positioned box to its rect.
#[test]
fn clip_paths_and_clips_cut_what_is_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=circle style='width: 100px; height: 100px; clip-path: circle(50%)'><div id=in style='height: 100px'></div></div>
         <div id=even style='width: 100px; height: 100px; clip-path: path(evenodd, \"M0 0 h100 v100 h-100 Z M25 25 h50 v50 h-50 Z\")'></div>
         <div id=clipped style='position: absolute; top: 300px; width: 100px; height: 100px; clip: rect(0, 50px, auto, auto)'></div>
         <svg style='position: absolute; top: 450px' width=100 height=100>
           <clipPath id=half><rect width=50 height=100 /></clipPath>
           <rect id=series width=100 height=100 clip-path='url(#half)' />
         </svg>"
    ));
    assert_eq!(page.at(50.0, 50.0), Some("in"));
    // In its bounds, out of the circle.
    assert_eq!(page.at(5.0, 5.0), Some("body"));
    // The hole an even-odd path leaves.
    assert_eq!(page.at(10.0, 110.0), Some("even"));
    assert_eq!(page.at(50.0, 150.0), Some("body"));
    assert_eq!(page.at(25.0, 350.0), Some("clipped"));
    // Below `<body>`: nothing.
    assert_eq!(page.at(75.0, 350.0), None);
    // An SVG element's `<clipPath>` cuts what it is hit by.
    assert_eq!(page.at(25.0, 500.0), Some("series"));
    assert_ne!(page.at(75.0, 500.0), Some("series"));
}

/// An out-of-flow box is hit where its parent places it in tree order, as
/// it is painted: under what comes after it, though its containing block
/// holds it after its in-flow boxes; in a stacking context its containing
/// block is outside, under what comes after that.
#[test]
fn out_of_flow_boxes_are_hit_where_the_tree_places_them() {
    let page = lay_out(&format!(
        "{RESET}<body id=body style='position: relative'>
         <div><div id=abs style='position: absolute; width: 100px; height: 100px'></div></div>
         <div id=translucent style='opacity: 0.5; width: 50px; height: 50px'></div>
         <div id=faded style='opacity: 0.5; height: 100px; margin-top: 50px'>
           <div><div id=escaped style='position: absolute; top: 200px; width: 100px; height: 100px'></div></div>
         </div>
         <div id=after style='position: relative; width: 50px; height: 50px'></div>"
    ));
    assert_eq!(page.at(25.0, 25.0), Some("translucent"));
    assert_eq!(page.at(75.0, 75.0), Some("abs"));
    // `#after`, at 200px, over the box escaping `#faded`.
    assert_eq!(page.at(25.0, 225.0), Some("after"));
    assert_eq!(page.at(75.0, 225.0), Some("escaped"));
}

/// A turned box is hit where it is turned to, about its origin: a 100×20
/// bar turned a quarter about its center stands from 40 to 60 across and
/// -40 to 60 down; one turned about its top left corner lies to the left
/// of it.
#[test]
fn turned_boxes_are_hit_where_they_are_turned_to() {
    let page = lay_out(&format!(
        "{RESET}<body id=body style='padding-top: 100px'>
         <div id=center style='width: 100px; height: 20px; transform: rotate(90deg)'></div>
         <div id=corner style='margin-left: 200px; width: 100px; height: 20px;
                               transform-origin: 0 0; transform: rotate(90deg)'></div>"
    ));
    // The center bar: within the turned shape, not where it was.
    assert_eq!(page.at(50.0, 70.0), Some("center"));
    assert_eq!(page.at(50.0, 155.0), Some("center"));
    assert_eq!(page.at(10.0, 110.0), Some("body"));
    // The corner one, from (200, 120): it now covers 180 to 200 across
    // and 120 to 220 down.
    assert_eq!(page.at(190.0, 200.0), Some("corner"));
    assert_eq!(page.at(250.0, 125.0), Some("body"));
}

#[test]
fn clipped_content_is_not_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=clip style='width: 50px; height: 50px; overflow: hidden'>
           <div id=big style='width: 200px; height: 200px'></div>
         </div>
         <div id=next style='height: 300px'></div>"
    ));
    assert_eq!(page.at(10.0, 10.0), Some("big"));
    // Outside the clip `big` isn't painted, so isn't hit: what is under
    // it is.
    assert_eq!(page.at(100.0, 10.0), Some("body"));
    assert_eq!(page.at(10.0, 100.0), Some("next"));
}

/// What an `overflow-clip-margin` lets show past a box is hit there, within
/// its curve.
#[test]
fn what_a_clip_margin_shows_is_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body style='height: 400px'>
         <div id=clip style='margin-left: 50px; width: 50px; height: 50px; overflow: clip;
           overflow-clip-margin: 20px'>
           <div id=big style='margin-left: -50px; width: 200px; height: 200px'></div>
         </div>
         <div id=round style='margin: 50px; width: 50px; height: 50px; border-radius: 50%;
           overflow: clip; overflow-clip-margin: 20px'>
           <div id=in style='margin-left: -50px; width: 200px; height: 200px'></div>
         </div>"
    ));
    for (x, y, name) in [
        (31.0, 10.0, "big"),
        (29.0, 10.0, "body"),
        (119.0, 69.0, "big"),
        (119.0, 71.0, "body"),
        // The circle: 45 around (75, 125).
        (31.0, 125.0, "in"),
        (35.0, 85.0, "body"),
        (75.0, 169.0, "in"),
        (75.0, 171.0, "body"),
    ] {
        assert_eq!(page.at(x, y), Some(name), "{x}, {y}");
    }
}

#[test]
fn scroll_offsets_and_scroll_containers() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=scroller style='width: 100px; height: 50px; padding: 10px; overflow: auto'>
           <div id=a style='height: 50px'></div><div id=b style='height: 50px'></div>
         </div>"
    ));
    let pre = page.pre(&Default::default());
    let scroller = pre
        .trees
        .scroll
        .iter()
        .position(|node| {
            node.as_ref()
                .is_some_and(|node| node.element == page.ids["scroller"])
        })
        .map(paint::ScrollNodeId);
    assert!(scroller.is_some());
    let hit = page.hit_with(&Default::default(), 20.0, 20.0);
    assert_eq!((page.name(hit.node), hit.scroll), (Some("a"), scroller));
    // Scrolled by 50, `b` is there.
    let scrolled: ScrollOffsets = [(page.ids["scroller"], PointF::new(0.0, 50.0))]
        .into_iter()
        .collect();
    assert_eq!(
        page.name(page.hit_with(&scrolled, 20.0, 20.0).node),
        Some("b")
    );
    // The container's own padding: still in it, so a wheel there scrolls
    // it.
    let hit = page.hit_with(&Default::default(), 5.0, 5.0);
    assert_eq!(
        (page.name(hit.node), hit.scroll),
        (Some("scroller"), scroller)
    );
    // Outside it, nothing but the viewport scrolls.
    let hit = page.hit_with(&Default::default(), 200.0, 5.0);
    assert_eq!((page.name(hit.node), hit.scroll), (Some("body"), None));
}

impl Page {
    /// Where the element `id` is, scrolled by `scroll`.
    fn bounds_with(&self, scroll: &ScrollOffsets, id: &str) -> Option<RectF> {
        paint::element_bounds(&self.view, &self.pre(scroll), self.ids[id])
    }

    fn bounds(&self, id: &str) -> Option<RectF> {
        self.bounds_with(&Default::default(), id)
    }
}

#[test]
fn an_elements_bounds_are_its_border_boxes() {
    let page = lay_out(&format!(
        "{RESET}<body id=body style='font: 20px/1 Ahem'>
         <div id=block style='margin: 10px; padding: 5px; border: 2px solid; width: 100px; height: 30px'>XXXXXXXXXXXX</div>
         <div style='width: 100px'>XX<span id=span style='padding-left: 10px'>XXX XXX</span></div>
         <div id=hidden style='display: none'>X</div>"
    ));
    // The border box, without the text overflowing it.
    assert_eq!(
        page.bounds("block"),
        Some(RectF::new(10.0, 10.0, 114.0, 44.0))
    );
    // An inline element on two lines: its box on the first (padding and
    // three glyphs after two others), and on the second.
    assert_eq!(
        page.bounds("span"),
        Some(RectF::new(0.0, 64.0, 110.0, 40.0))
    );
    assert_eq!(page.bounds("hidden"), None);
}

#[test]
fn bounds_follow_transforms_and_scroll_offsets() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=moved style='width: 50px; height: 50px; transform: translate(100px, 20px)'></div>
         <div id=scroller style='width: 100px; height: 50px; overflow: auto'>
           <div style='height: 50px'></div><div id=b style='height: 50px'></div>
         </div>"
    ));
    assert_eq!(
        page.bounds("moved"),
        Some(RectF::new(100.0, 20.0, 50.0, 50.0))
    );
    // Below the scroller's port, where it is laid out; not cut by its clip.
    assert_eq!(page.bounds("b"), Some(RectF::new(0.0, 100.0, 100.0, 50.0)));
    let scrolled: ScrollOffsets = [(page.ids["scroller"], PointF::new(0.0, 50.0))]
        .into_iter()
        .collect();
    assert_eq!(
        page.bounds_with(&scrolled, "b"),
        Some(RectF::new(0.0, 50.0, 100.0, 50.0))
    );
}

/// Text and inline boxes right in a scroll container move with its offset,
/// as its own border box doesn't.
#[test]
fn inline_bounds_in_a_scroll_container_scroll() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=lines style='width: 20px; height: 20px; overflow: auto; font: 20px/1 Ahem'>X X <span id=s>X</span></div>"
    ));
    assert_eq!(page.bounds("s"), Some(RectF::new(0.0, 40.0, 20.0, 20.0)));
    let scrolled: ScrollOffsets = [(page.ids["lines"], PointF::new(0.0, 20.0))]
        .into_iter()
        .collect();
    assert_eq!(
        page.bounds_with(&scrolled, "s"),
        Some(RectF::new(0.0, 20.0, 20.0, 20.0))
    );
    assert_eq!(
        page.bounds_with(&scrolled, "lines"),
        Some(RectF::new(0.0, 0.0, 20.0, 20.0))
    );
}

/// A box that skips its contents is found everywhere in its border box, and
/// nothing in it anywhere: no line, block, float, flex item or stacking
/// context, nor a replaced element's shapes and controls.
#[test]
fn skipped_contents_are_not_hit() {
    let html = |visibility: &str| {
        format!(
            "{RESET}<style>.s {{ content-visibility: {visibility}; height: 50px; font: 20px/1 Ahem }}
             p {{ margin: 0; width: 50px; height: 20px }}</style><body id=body>
             <div id=lines class=s>XX<span id=span>XX</span></div>
             <div id=blocks class=s><p id=block></p></div>
             <div id=floats class=s><p id=float style='float: left'></p></div>
             <div id=over class=s><p id=above style='position: relative; z-index: 1'></p></div>
             <div id=under class=s style='isolation: isolate'><p id=below style='position: relative; z-index: -1'></p></div>
             <div id=flex class=s style='display: flex'><p id=item></p></div>
             <div style='height: 50px'><svg id=svg class=s width=100 height=50>\
             <rect id=shape width=100 height=50 /></svg></div>
             <video id=video controls class=s style='width: 100px; height: 100px'></video>"
        )
    };
    for (visibility, found) in [
        (
            "visible",
            [
                "span", "block", "float", "above", "below", "item", "shape", "(no id)",
            ],
        ),
        (
            "hidden",
            [
                "lines", "blocks", "floats", "over", "under", "flex", "svg", "video",
            ],
        ),
    ] {
        let mut page = page::Page::with(&html(visibility), page::ensure_shadow_trees);
        let page = Page {
            view: page.lay_out(VIEWPORT),
            ids: page.ids(),
            layers: None,
        };
        for (row, name) in found.into_iter().enumerate() {
            let x = if name == "span" { 45.0 } else { 10.0 };
            // The button that plays, near the video's bottom.
            let down = if row == 7 { 70.0 } else { 10.0 };
            let y = 50.0 * row as f32 + down;
            assert_eq!(page.at(x, y), Some(name), "{visibility} {row}");
        }
    }
}

#[test]
fn what_paints_on_top_is_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=translucent style='height: 50px; opacity: 0.5'></div>
         <div id=under style='height: 50px; margin-top: -50px'></div>
         <div id=first style='height: 20px; opacity: 0.5'></div>
         <div id=second style='height: 20px; margin-top: -20px; opacity: 0.5'></div>
         <div style='height: 20px; font: 20px/1 Ahem'><span id=text>X</span></div>
         <div id=later style='height: 20px; margin-top: -20px'></div>"
    ));
    // A stacking context paints over the normal flow, even a later
    // sibling.
    assert_eq!(page.at(10.0, 10.0), Some("translucent"));
    // Of two stacking contexts, the later one paints on top.
    assert_eq!(page.at(10.0, 60.0), Some("second"));
    // Text paints after every block background, even a later one's.
    assert_eq!(page.at(10.0, 80.0), Some("text"));
    // Next to the text, the later block's background is on top.
    assert_eq!(page.at(50.0, 80.0), Some("later"));
}

impl Page {
    /// The region as painted with the containers scrolled by `scroll`.
    fn region(&self, scroll: &ScrollOffsets) -> ScrollHitTestRegion {
        let pre = self.pre(scroll);
        let composited = self.composited(&pre.trees);
        let size = layout::document_size(&self.view);
        let artifact = paint::paint(&self.view, &pre, size, &(), &mut Default::default());
        paint::main_thread_scroll_hit_test_region(&artifact, &pre, &composited)
    }

    /// At every point, every `step` px over `area`, with the containers
    /// scrolled by `scroll`: the compositor, given the region painted at
    /// `painted` (which differs only in what containers that are layers
    /// are scrolled by: the compositor moves those without painting), either
    /// sends a wheel to the main thread, or scrolls what the main thread
    /// would. That is, the scrollers a wheel can move from the container the
    /// compositor picks (the innermost that is a layer, by its border box
    /// cut by its clips) and those around it that are layers are those from
    /// the one hit testing picks and around it.
    fn assert_compositor_agrees(
        &self,
        painted: &ScrollOffsets,
        scroll: &ScrollOffsets,
        area: RectF,
        step: f32,
    ) {
        let region = self.region(painted);
        let pre = self.pre(scroll);
        let trees = &pre.trees;
        let composited = self.composited(trees);
        let to_root = trees.to_root();
        // Where `p` is in `space`, as the compositor maps it.
        let point_in =
            |space: paint::TransformNodeId, p: PointF| to_root[space.0].project_point_2d(p);
        // Whether the compositor picks container `i` at `p`: in its picked
        // box (its border box and its overflow clip), and in each of its
        // clips, each in its own space.
        let picked_at = |i: usize, p: PointF| {
            let Some(node) = trees.scroll[i].as_ref() else {
                return false;
            };
            if !composited[i] && !node.only_keeps_overscroll() {
                return false;
            }
            point_in(node.transform, p).is_some_and(|at| node.picked_box(trees).contains(at))
                && trees.clip_chain(node.clip).iter().all(|clip| {
                    let clip = &trees.clip[clip.0];
                    clip.rect.is_none_or(|rect| {
                        point_in(clip.transform, p).is_some_and(|at| rect.contains(at))
                    })
                })
        };
        let movable = |node: &paint::ScrollNode| {
            (node.user_scrollable_x && node.contents.width > node.container.width)
                || (node.user_scrollable_y && node.contents.height > node.container.height)
        };
        let chain = |mut from: Option<ScrollNodeId>, only_composited: bool| {
            let mut out = Vec::new();
            while let Some(node) = from {
                let n = &trees.scroll(node);
                if movable(n) && (!only_composited || composited[node.0]) {
                    out.push(node);
                }
                let known = !only_composited || composited[node.0] || n.only_keeps_overscroll();
                if known && !n.overscroll_behavior_y.propagates() {
                    break;
                }
                from = n.parent;
            }
            out
        };
        let mut y = area.y;
        while y < area.bottom() {
            let mut x = area.x;
            while x < area.right() {
                let p = PointF::new(x, y);
                let under: Vec<usize> = (0..trees.scroll.len())
                    .filter(|&i| picked_at(i, p))
                    .collect();
                let forwarded = region.root.iter().any(|r| r.contains(p))
                    || under.iter().any(|&i| {
                        let space = trees.scroll(paint::ScrollNodeId(i)).scroll_translation;
                        point_in(space, p).is_some_and(|inside| {
                            region.scrollers[i].iter().any(|r| r.contains(inside))
                        })
                    });
                if !forwarded {
                    let main = paint::hit_test(&self.view, &pre, p).scroll;
                    let compositor = under.last().map(|&i| ScrollNodeId(i));
                    assert_eq!(
                        chain(compositor, true),
                        chain(main, false),
                        "({x}, {y}): the compositor would scroll other scrollers, region {region:?}"
                    );
                }
                x += step;
            }
            y += step;
        }
    }

    fn assert_compositor_agrees_unscrolled(&self, area: RectF, step: f32) {
        self.assert_compositor_agrees(&Default::default(), &Default::default(), area, step);
    }
}

fn area(x: f32, y: f32, width: f32, height: f32) -> RectF {
    RectF::new(x, y, width, height)
}

/// A container that isn't a layer, which the user can scroll: its border
/// box, grown by 1px.
#[test]
fn the_region_covers_a_containers_border() {
    let page = lay_out(&format!(
        "{RESET}<div style='width: 100px; height: 50px; border: 10px solid; overflow: auto'>
           <div style='height: 300px'></div>
         </div>"
    ))
    .with_layers(&[false]);
    assert_eq!(
        page.region(&Default::default()).root,
        [area(-1.0, -1.0, 122.0, 72.0)]
    );
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 200.0, 120.0), 0.5);
}

/// Content is clipped to the padding box with each edge rounded, which can
/// reach past the border box by half a px; scaled up, by several. The
/// region rounds in the container's own space first.
#[test]
fn the_region_covers_a_scaled_containers_rounded_clip() {
    let page = lay_out(&format!(
        "{RESET}<div style='height: 300px'></div>
         <div style='width: 20px; height: 50.6px; transform: scale(10); overflow: auto'>
           <div style='height: 300px'></div>
         </div>"
    ));
    page.assert_compositor_agrees_unscrolled(area(-120.0, -10.0, 260.0, 620.0), 0.5);
}

/// The turned container isn't a layer; the one around it is, and the
/// compositor scrolls it without painting again: the turned one's rect
/// moves with it.
#[test]
fn the_region_in_a_container_that_is_a_layer_moves_with_it() {
    let page = lay_out(&format!(
        "{RESET}<div id=outer style='width: 200px; height: 150px; overflow: auto'>
           <div style='height: 40px'></div>
           <div id=inner style='width: 100px; height: 60px; overflow: auto;
             transform: matrix(0.866, 0.5, -0.5, 0.866, 0, 0)'>
             <div style='height: 300px'></div>
           </div>
           <div style='height: 400px'></div>
         </div>"
    ))
    .with_layers(&[true, false]);
    let outer = page.ids["outer"];
    let region = page.region(&Default::default());
    assert_eq!(region.root, []);
    assert_eq!(region.scrollers[0].len(), 1);
    for scrolled in [0.0, 30.0, 300.0] {
        let scroll: ScrollOffsets = [(outer, PointF::new(0.0, scrolled))].into_iter().collect();
        page.assert_compositor_agrees(
            &Default::default(),
            &scroll,
            area(-20.0, -20.0, 260.0, 220.0),
            0.5,
        );
    }
}

#[test]
fn the_region_is_cut_by_the_clips_outside_not_by_the_viewport() {
    // The inner container sticks out of the outer one, which clips it.
    // Neither is a layer; the outer one, `hidden`, can't be scrolled by
    // the user, and is left out.
    let page = lay_out(&format!(
        "{RESET}<div style='width: 100px; height: 50px; margin-bottom: 100px; overflow: hidden'>
           <div style='height: 100px; overflow: auto'><div style='height: 300px'></div></div>
         </div>
         <div style='height: 700px'></div>
         <div style='width: 100px; height: 50px; overflow: auto'><div style='height: 300px'></div></div>"
    ))
    .with_layers(&[false, false, false]);
    let region = page.region(&Default::default()).root;
    assert_eq!(region.len(), 2);
    // Below the outer one, where the inner one is clipped away, a wheel
    // scrolls the viewport, as hit testing finds no container there.
    assert!(!region.iter().any(|r| r.contains(PointF::new(10.0, 70.0))));
    // The container far below the viewport (600 high) is there all the
    // same: the compositor may scroll it into view.
    assert!(region.iter().any(|r| r.contains(PointF::new(10.0, 860.0))));
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 150.0, 950.0), 1.0);
}

#[test]
fn the_viewports_overflow_has_no_container_and_bodys_own_is_one() {
    // `<body>`'s `overflow` goes to the viewport: no container.
    let page = lay_out(
        "<style>html, body { margin: 0 } body { overflow: hidden }</style><div style='height: 1000px'></div>",
    );
    assert!(page.pre(&Default::default()).trees.scroll.is_empty());
    // The root's wins; `<body>` keeps its own and is a container.
    let page = lay_out(
        "<style>html { overflow: auto } body { overflow: auto; margin: 0; height: 100px }</style><div style='height: 1000px'></div>",
    );
    assert_eq!(page.pre(&Default::default()).trees.scroll.len(), 1);
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 820.0, 200.0), 2.0);
}

/// A container the user can't scroll that keeps what is scrolled over it
/// (`overscroll-behavior`) is the compositor's to pick as one that is a
/// layer is, in one and around one: no region, so nothing in it scrolls on
/// the main thread for it; but what covers it is the main thread's.
#[test]
fn a_container_that_only_keeps_what_is_scrolled_needs_no_region() {
    let html = |style: &str, after: &str| {
        format!(
            "{RESET}<div style='width: 200px; height: 200px; overflow: auto'>
               <div style='width: 150px; height: 150px; padding: 10px; overflow: hidden; {style}'>
                 <div style='width: 50px; height: 50px; overflow: auto'>
                   <div style='height: 300px'></div></div>
                 <div style='height: 300px'></div>
               </div>
               <div style='height: 300px'></div>
             </div>{after}"
        )
    };
    for style in [
        "",
        "overscroll-behavior: contain",
        "overscroll-behavior-y: none",
        "overscroll-behavior-x: none",
        "overscroll-behavior: contain; overflow: clip",
    ] {
        let page = lay_out(&html(style, ""));
        let region = page.region(&Default::default());
        assert_eq!(region.root, [], "{style}");
        assert!(region.scrollers.iter().all(Vec::is_empty), "{style}");
        page.assert_compositor_agrees_unscrolled(area(-5.0, -5.0, 230.0, 230.0), 1.0);
    }
    let cover =
        "<div style='margin-top: -200px; width: 20px; height: 20px; position: relative'></div>";
    let page = lay_out(&html("overscroll-behavior: contain", cover));
    assert!(!page.region(&Default::default()).root.is_empty());
    page.assert_compositor_agrees_unscrolled(area(-5.0, -5.0, 230.0, 230.0), 1.0);

    // By itself, covered; and one the user can scroll does more than keep:
    // without a layer, it is the main thread's.
    let one = |style: &str| {
        lay_out(&format!(
            "{RESET}<div style='width: 200px; height: 200px; {style}'>
               <div style='height: 300px'></div></div>{cover}"
        ))
        .with_layers(&[false])
    };
    let all = vec![area(-1.0, -1.0, 202.0, 202.0)];
    for (style, region) in [
        ("overflow: hidden", vec![]),
        (
            "overflow: hidden; overscroll-behavior: contain",
            all.clone(),
        ),
        ("overflow: auto; overscroll-behavior: contain", all.clone()),
    ] {
        assert_eq!(
            one(style).region(&Default::default()).root,
            region,
            "{style}"
        );
    }
    let page = lay_out(&format!(
        "{RESET}<div style='width: 200px; height: 200px; overflow: auto;
                            overscroll-behavior: contain'>
           <div style='height: 300px'></div></div>"
    ))
    .with_layers(&[false]);
    assert_eq!(
        page.region(&Default::default()).root,
        all,
        "nothing over it"
    );
}

/// A fieldset with a legend is scrolled by the box below the legend, which the
/// compositor picks as it does any container.
#[test]
fn the_region_leaves_a_fieldsets_contents_to_the_compositor() {
    let html = format!(
        "{RESET}<fieldset style='margin: 0; border: 4px solid; padding: 0; width: 100px;
                                  height: 60px; overflow: auto'>
           <legend style='padding: 0; width: 40px; height: 20px'></legend>
           <div style='height: 300px'></div></fieldset>"
    );
    for (layer, region) in [(true, vec![]), (false, vec![area(3.0, 19.0, 102.0, 46.0)])] {
        let page = lay_out(&html).with_layers(&[layer]);
        assert_eq!(page.region(&Default::default()).root, region, "{layer}");
        page.assert_compositor_agrees_unscrolled(area(-5.0, -5.0, 130.0, 90.0), 0.5);
    }
}

/// The common case: what comes after the container is below it, so the
/// compositor picks it, and the region is empty.
#[test]
fn a_container_that_is_a_layer_and_not_covered_needs_no_region() {
    let page = lay_out(&format!(
        "{RESET}<p style='font: 20px/1 Ahem'>Before</p>
         <div style='width: 100px; height: 50px; border: 5px solid; overflow: auto'>
           <div style='height: 300px; background-color: blue'>text</div>
         </div>
         <p style='font: 20px/1 Ahem'>After</p>"
    ));
    let region = page.region(&Default::default());
    assert_eq!(region.root, []);
    assert!(region.scrollers.iter().all(Vec::is_empty));
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 200.0, 150.0), 0.5);
}

/// What is painted after a container, outside it, and over it, is what the
/// main thread picks there: it goes to the main thread, whether it paints
/// anything or not.
#[test]
fn a_container_covered_by_what_is_painted_after_it_goes_to_the_main_thread() {
    for after in ["background-color: green", ""] {
        let page = lay_out(&format!(
            "{RESET}<div style='width: 100px; height: 50px; overflow: auto'>
               <div style='height: 300px'></div>
             </div>
             <div style='width: 40px; height: 20px; margin: -10px 0 0 80px; {after}'></div>"
        ));
        assert_eq!(
            page.region(&Default::default()).root,
            [area(-1.0, -1.0, 102.0, 52.0)],
            "{after:?}"
        );
        page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 150.0, 100.0), 0.5);
    }
}

/// Its own content painted after the rest of the page (a stacking context
/// in it) is in it: what the main thread picks there scrolls it.
#[test]
fn a_containers_own_content_doesnt_cover_it() {
    let page = lay_out(&format!(
        "{RESET}<div style='width: 100px; height: 50px; overflow: auto'>
           <div style='height: 30px; opacity: 0.5; background-color: blue'></div>
           <div style='height: 300px'></div>
         </div>
         <div style='height: 20px'></div>"
    ));
    let region = page.region(&Default::default());
    assert_eq!(region.root, []);
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 150.0, 100.0), 0.5);
}

/// A container with nothing to scroll isn't a layer, and is passed by: the
/// compositor scrolls the one in it, which is a layer.
#[test]
fn a_container_with_nothing_to_scroll_is_left_out() {
    let page = lay_out(&format!(
        "{RESET}<div style='overflow: auto'>
           <div id=inner style='width: 100px; height: 50px; overflow: auto'>
             <div style='height: 300px'></div>
           </div>
         </div>"
    ));
    let region = page.region(&Default::default());
    assert_eq!(region.root, []);
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 150.0, 100.0), 0.5);
}

/// The compositor may scroll the outer container, so what is painted after
/// it may come over the inner one: both go to the main thread, the inner
/// one's rect moving with the outer one.
#[test]
fn what_may_scroll_under_something_painted_after_it_is_covered() {
    let page = lay_out(&format!(
        "{RESET}<div id=outer style='width: 200px; height: 100px; overflow: auto'>
           <div style='width: 100px; height: 40px; overflow: auto'><div style='height: 300px'></div></div>
           <div style='height: 300px'></div>
         </div>
         <div style='width: 50px; height: 30px; margin-top: -40px'></div>"
    ));
    let outer = page.ids["outer"];
    let region = page.region(&Default::default());
    assert_eq!(region.root.len(), 1, "the outer one: {region:?}");
    assert_eq!(region.scrollers[0].len(), 1, "the inner one: {region:?}");
    for scrolled in [0.0, 20.0, 50.0] {
        let scroll: ScrollOffsets = [(outer, PointF::new(0.0, scrolled))].into_iter().collect();
        page.assert_compositor_agrees(
            &Default::default(),
            &scroll,
            area(0.0, 0.0, 250.0, 150.0),
            0.5,
        );
    }
}

/// What is in another container that is a layer, painted after one, may be
/// anywhere in that container once the compositor scrolls it: over the
/// first one, though painted beside it. (The other container's own box
/// isn't found: `pointer-events: none`, its content's `auto`.)
#[test]
fn what_another_layer_may_scroll_over_a_container_covers_it() {
    let page = lay_out(&format!(
        "{RESET}<div style='width: 100px; height: 50px; overflow: auto'>
           <div style='height: 300px'></div>
         </div>
         <div id=other style='width: 100px; height: 100px; margin-top: -40px; overflow: auto; pointer-events: none'>
           <div style='height: 60px'></div>
           <div style='height: 30px; pointer-events: auto'></div>
           <div style='height: 300px'></div>
         </div>"
    ));
    let other = page.ids["other"];
    let region = page.region(&Default::default());
    // The other one too: nothing picks it.
    assert_eq!(
        region.root,
        [area(-1.0, -1.0, 102.0, 52.0), area(-1.0, 9.0, 102.0, 102.0)]
    );
    for scrolled in [0.0, 30.0, 60.0] {
        let scroll: ScrollOffsets = [(other, PointF::new(0.0, scrolled))].into_iter().collect();
        page.assert_compositor_agrees(
            &Default::default(),
            &scroll,
            area(0.0, 0.0, 150.0, 150.0),
            0.5,
        );
    }
}

/// What covers a container may be further in a run of targets that starts
/// beside it: in a stacking context, a box sticking out of it after one
/// that doesn't.
#[test]
fn a_box_further_in_a_run_of_targets_covers_a_container() {
    let page = lay_out(&format!(
        "{RESET}<div style='width: 100px; height: 50px; overflow: auto'>
           <div style='height: 300px'></div>
         </div>
         <div style='display: flow-root; width: 100px; height: 20px; margin-top: 30px; opacity: 0.5'>
           <div style='height: 5px'></div>
           <div style='width: 20px; height: 10px; margin-top: -45px'></div>
         </div>"
    ));
    let region = page.region(&Default::default());
    assert_eq!(region.root, [area(-1.0, -1.0, 102.0, 52.0)]);
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 150.0, 120.0), 0.5);
}

/// A container that isn't a layer is the main thread's only where a wheel
/// can move it: `hidden` axes don't count.
#[test]
fn a_container_the_user_cant_scroll_is_left_out() {
    let page = |overflow: &str, content: &str| {
        lay_out(&format!(
            "{RESET}<div style='width: 100px; height: 50px; {overflow}'>
               <div style='{content}'></div>
             </div>"
        ))
        .with_layers(&[false])
    };
    for (overflow, content, in_region) in [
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
        let page = page(overflow, content);
        assert_eq!(
            page.region(&Default::default()).root.len(),
            usize::from(in_region),
            "{overflow}; {content}"
        );
        page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 150.0, 100.0), 1.0);
    }
}

/// A container that isn't a layer, below the port of one that is: the
/// compositor scrolls it into view without painting again. Its rect is in
/// the outer one's content space (which its offset moves: painted while
/// scrolled, the rect is where it is unscrolled), not cut by the outer
/// one's clip, which it moves within.
#[test]
fn the_region_below_a_container_layers_port_comes_into_view_with_it() {
    let page = lay_out(&format!(
        "{RESET}<div style='height: 30px'></div>
         <div id=outer style='margin-left: 20px; width: 200px; height: 100px; overflow: auto'>
           <div style='height: 150px'></div>
           <div style='width: 100px; height: 50px; overflow: auto'><div style='height: 300px'></div></div>
           <div style='height: 300px'></div>
         </div>"
    ))
    .with_layers(&[true, false]);
    let outer = page.ids["outer"];
    let at = |y: f32| -> ScrollOffsets { [(outer, PointF::new(0.0, y))].into_iter().collect() };
    for painted in [0.0, 20.0] {
        let region = page.region(&at(painted));
        assert_eq!(region.root, []);
        assert_eq!(region.scrollers[0], [area(19.0, 179.0, 102.0, 52.0)]);
        for scrolled in [0.0, 100.0, 150.0] {
            page.assert_compositor_agrees(
                &at(painted),
                &at(scrolled),
                area(0.0, 0.0, 250.0, 150.0),
                0.5,
            );
        }
    }
}

#[test]
fn flex_items_and_z_index_are_hit_as_painted() {
    let page = lay_out(&format!(
        "{RESET}<div id=c style='display: flex; font: 20px/1 Ahem'>
           <div id=a style='width: 40px; height: 40px; margin-right: -20px'><span id=text>X</span></div>
           <div id=b style='width: 40px; height: 40px'></div>
           <div id=raised style='width: 40px; height: 40px; z-index: 1'></div>
           <div id=over style='width: 40px; height: 40px; margin-left: -20px'></div>
           <div id=sunk style='width: 40px; height: 40px; z-index: -1; margin-left: -10px'></div>
         </div>"
    ));
    // `#b` paints whole after `#a`, its background over `#a`'s text.
    assert_eq!(page.at(25.0, 10.0), Some("b"));
    assert_eq!(page.at(5.0, 10.0), Some("text"));
    // `z-index: 1` over the later item.
    assert_eq!(page.at(70.0, 10.0), Some("raised"));
    assert_eq!(page.at(105.0, 10.0), Some("over"));
    // A negative `z-index` under the earlier item, and under its flex
    // container's border box where nothing else is.
    assert_eq!(page.at(115.0, 10.0), Some("over"));
    assert_eq!(page.at(130.0, 10.0), Some("c"));
}

#[test]
fn a_negative_z_index_is_hit_over_its_stacking_contexts_own_box() {
    let page = lay_out(&format!(
        "{RESET}<div id=root style='display: flex; opacity: 0.5; height: 40px'>
           <div id=negative style='width: 40px; z-index: -1'></div>
         </div>"
    ));
    assert_eq!(page.at(20.0, 20.0), Some("negative"));
    assert_eq!(page.at(60.0, 20.0), Some("root"));
}

/// A flex item is painted whole after the items before it: one that is a
/// container is over those it overlaps, not covered by them.
#[test]
fn a_flex_item_container_is_over_the_items_before_it() {
    let page = lay_out(&format!(
        "{RESET}<div style='display: flex'>
           <div style='width: 60px; height: 50px; margin-right: -20px; background-color: green'></div>
           <div style='width: 100px; height: 50px; overflow: auto'>
             <div style='height: 300px'></div>
           </div>
         </div>"
    ));
    let region = page.region(&Default::default());
    assert_eq!(region.root, []);
    assert!(region.scrollers.iter().all(Vec::is_empty));
    page.assert_compositor_agrees_unscrolled(area(0.0, 0.0, 200.0, 100.0), 0.5);
}

#[test]
fn inline_blocks_are_hit_as_painted() {
    let page = lay_out(&format!(
        "{RESET}<div id=d style='font: 20px/1 Ahem'><span id=ib style='display: inline-block;
           width: 40px; height: 40px; margin-right: -20px'><b id=in>X</b></span><b id=over>YY</b></div>"
    ));
    // Its text, and its own box below it.
    assert_eq!(page.at(5.0, 5.0), Some("in"));
    assert_eq!(page.at(30.0, 30.0), Some("ib"));
    // The text after it on the line is painted over it.
    assert_eq!(page.at(25.0, 5.0), Some("over"));
    // Past it, the block's own box.
    assert_eq!(page.at(50.0, 30.0), Some("d"));
}

#[test]
fn text_after_an_inline_block_is_hit_over_its_text() {
    let page = lay_out(&format!(
        "{RESET}<div style='font: 20px/1 Ahem'><span style='display: inline-block;
           margin-right: -20px'><b id=in>XX</b></span><b id=over>Y</b></div>"
    ));
    // `Y` over the second `X`.
    assert_eq!(page.at(25.0, 5.0), Some("over"));
    assert_eq!(page.at(5.0, 5.0), Some("in"));
}

/// An inline-block is painted whole after the inline element around it: a
/// scroll container that is one is over that element's box, not covered
/// by it.
#[test]
fn an_inline_block_container_is_over_the_inline_box_around_it() {
    let page = lay_out(&format!(
        "{RESET}<div style='font: 20px/1 Ahem'><b style='padding: 20px 0; background-color: blue'>X<span
           style='display: inline-block; width: 100px; height: 50px; overflow: auto'>
           <div style='height: 300px'></div></span></b></div>"
    ));
    let region = page.region(&Default::default());
    assert_eq!(region.root, []);
    assert!(region.scrollers.iter().all(Vec::is_empty));
}

impl Page {
    /// The wheel event handler region painted with the containers scrolled
    /// by `scroll`.
    fn wheel_region(&self, scroll: &ScrollOffsets, whole_document: bool) -> ScrollHitTestRegion {
        let pre = self.pre(scroll);
        let composited = self.composited(&pre.trees);
        let artifact = paint::paint(
            &self.view,
            &pre,
            layout::document_size(&self.view),
            &(),
            &mut Default::default(),
        );
        paint::wheel_event_handler_region(&artifact, &pre, &composited, whole_document)
    }
}

/// The wheel event handler region: the boxes of the elements in a blocking
/// listener's subtree, made whole px and grown 1px; one in a container
/// that is a layer in that container's content space (where it is
/// unscrolled, whatever it was painted at), not cut by the container's
/// clip, which it moves within; one in a container that isn't a layer cut
/// by its clip; the whole document if the window's or the document's
/// listener is blocking.
#[test]
fn the_wheel_event_handler_region() {
    let page = |listener: &str| {
        let wheel = |id: &str| if id == listener { " data-wheel" } else { "" };
        lay_out(&format!(
            "{RESET}<div id=listener style='height: 50px'{}><div id=child style='width: 100px; height: 20px'></div></div>
             <div id=other style='height: 50px'></div>
             <div style='height: 30px'></div>
             <div id=outer style='margin-left: 20px; width: 200px; height: 100px; overflow: auto'>
               <div style='height: 150px'></div>
               <div id=deep style='width: 100px; height: 50px'{}></div>
               <div style='height: 300px'></div>
             </div>
             <div style='height: 30px; overflow: hidden'><div id=tall style='height: 100px'{}></div></div>",
            wheel("listener"),
            wheel("deep"),
            wheel("tall"),
        ))
        .with_layers(&[true, false])
    };
    let region = page("listener").wheel_region(&Default::default(), false);
    assert_eq!(
        region.root,
        [area(-1.0, -1.0, 802.0, 52.0), area(-1.0, -1.0, 102.0, 22.0)]
    );
    assert_eq!(region.scrollers, [Vec::<RectF>::new(), Vec::new()]);

    let deep = page("deep");
    let outer = deep.ids["outer"];
    for painted in [0.0, 20.0] {
        let scroll: ScrollOffsets = [(outer, PointF::new(0.0, painted))].into_iter().collect();
        let region = deep.wheel_region(&scroll, false);
        assert_eq!(region.root, []);
        assert_eq!(
            region.scrollers,
            [vec![area(19.0, 279.0, 102.0, 52.0)], Vec::new()]
        );
    }

    // Cut by the clip of a container that isn't a layer.
    let region = page("tall").wheel_region(&Default::default(), false);
    assert_eq!(region.root, [area(-1.0, 229.0, 802.0, 32.0)]);

    let region = page("").wheel_region(&Default::default(), true);
    assert_eq!(region.root.len(), 1);
    assert!(region.root[0].contains(PointF::new(0.0, 100_000.0)));
}

/// A turned container that is a layer (marked one here: paint doesn't make
/// one yet) has its wheel listener's rect in its content's space, exactly:
/// the listener is turned with it, so its rect is one there; one turned
/// another way inside it is its bounds there, a rect that holds it.
#[test]
fn a_turned_container_layers_wheel_region_is_in_its_content_space() {
    let page = |inner: &str| {
        lay_out(&format!(
            "{RESET}<div id=outer style='margin-left: 20px; width: 200px; height: 100px;
               overflow: auto; transform: rotate(30deg)'>
               <div style='height: 150px'></div>
               <div id=deep style='width: 100px; height: 50px; {inner}' data-wheel></div>
               <div style='height: 300px'></div>
             </div>"
        ))
    };
    let region = |page: &Page| {
        let pre = page.pre(&Default::default());
        let outer = page.ids["outer"];
        let composited: Vec<bool> = pre
            .trees
            .scroll
            .iter()
            .map(|node| node.as_ref().is_some_and(|node| node.element == outer))
            .collect();
        let artifact = paint::paint(
            &page.view,
            &pre,
            layout::document_size(&page.view),
            &(),
            &mut Default::default(),
        );
        paint::wheel_event_handler_region(&artifact, &pre, &composited, false)
    };
    let turned = region(&page(""));
    assert_eq!(turned.root, []);
    // The container's own space starts at its box (its margin is outside
    // its transform).
    assert_eq!(turned.scrollers, [vec![area(-1.0, 149.0, 102.0, 52.0)]]);
    // Turned 90 degrees more about its middle (50, 175): still a rect
    // there, 50 wide and 100 tall.
    let quarter = region(&page("transform: rotate(90deg)"));
    assert_eq!(quarter.scrollers, [vec![area(24.0, 124.0, 52.0, 102.0)]]);
    // Moved inside, then turned: the turn after the move.
    let moved_then_turned = lay_out(&format!(
        "{RESET}<div id=outer style='margin-left: 20px; width: 200px; height: 100px;
           overflow: auto; transform: rotate(30deg)'>
           <div style='height: 150px'></div>
           <div style='transform: translateX(10px)'>
             <div style='width: 100px; height: 50px; transform: rotate(90deg)' data-wheel></div>
           </div>
           <div style='height: 300px'></div>
         </div>"
    ));
    assert_eq!(
        region(&moved_then_turned).scrollers,
        [vec![area(34.0, 124.0, 52.0, 102.0)]]
    );
    // Turned 45 more: its bounds there, about 106 on a side.
    let bounds = region(&page("transform: rotate(45deg)"));
    let [rect] = bounds.scrollers[0][..] else {
        panic!("{bounds:?}");
    };
    assert!(
        rect.contains(PointF::new(0.0, 151.0)) && rect.contains(PointF::new(99.0, 199.0)),
        "{rect:?}"
    );
    assert!(
        (105.0..=110.0).contains(&rect.width) && (105.0..=110.0).contains(&rect.height),
        "{rect:?}"
    );
}

/// A sticky box in a turned container that is a layer, which may stick
/// over a container that is a layer in it: what it has is the main
/// thread's where it is, in its own space (its bounds there: worked out in
/// the root's, turned back). Nothing else follows the inner container: in
/// the turned space, what does would cover it by its bounds first.
#[test]
fn a_sticky_box_over_a_container_in_a_turned_one_is_in_its_space() {
    let page = lay_out(&format!(
        "{RESET}<div id=outer style='margin-left: 300px; width: 200px; height: 100px;
           overflow: auto; transform: rotate(30deg)'>
           <div style='position: sticky; top: 0; height: 20px; width: 200px'></div>
           <div id=inner style='height: 150px; width: 100px; overflow: auto'><div style='height: 300px'></div></div>
         </div>"
    ));
    let pre = page.pre(&Default::default());
    assert_eq!(paint::composited_scrollers(&pre.trees), [true, true]);
    let region = page.region(&Default::default());
    let [(_, ref rects)] = region.sticky[..] else {
        panic!("{region:?}");
    };
    let [rect] = rects[..] else {
        panic!("{region:?}");
    };
    assert!(
        rect.contains(PointF::new(0.0, 0.0)) && rect.contains(PointF::new(199.0, 19.0)),
        "{rect:?}"
    );
}

/// An SVG element's targets are in the region as its style says: inside the
/// listener the `<svg>` is in.
#[test]
fn an_svgs_shapes_are_in_the_wheel_event_handler_region() {
    let page = lay_out(&format!(
        "{RESET}<div data-wheel style='width: 20px; height: 20px'>
           <svg width=10 height=10 style='display: block; overflow: visible'><rect x=50 width=10 height=10 /></svg>
         </div>"
    ));
    let region = page.wheel_region(&Default::default(), false);
    assert!(
        region
            .root
            .iter()
            .any(|r| r.contains(PointF::new(55.0, 5.0))),
        "{region:?}"
    );
}

#[test]
fn positioned_boxes_are_hit_as_painted() {
    let page = lay_out(&format!(
        "{RESET}<div style='font: 20px/1 Ahem'>
           <div id=moved style='position: relative; top: 10px; height: 20px'></div>
           <div id=next style='height: 20px'>X</div>
           <div id=low style='position: relative; z-index: 1; height: 20px'></div>
           <div id=high style='position: relative; z-index: 2; height: 20px; margin-top: -10px'></div>
         </div>"
    ));
    // Painted after the text of the box after it, which it moved over.
    assert_eq!(page.at(5.0, 25.0), Some("moved"));
    assert_eq!(page.at(5.0, 35.0), Some("next"));
    // The higher `z-index` over the lower one.
    assert_eq!(page.at(5.0, 55.0), Some("high"));
    assert_eq!(page.at(5.0, 45.0), Some("low"));
}

/// A positioned box is painted after the flow that follows it: a scroll
/// container that is one is over the block after it, not covered by it.
#[test]
fn a_positioned_container_is_over_the_flow_after_it() {
    let page = lay_out(&format!(
        "{RESET}<div style='position: relative; width: 100px; height: 50px; overflow: auto'>
           <div style='height: 300px'></div>
         </div>
         <div style='height: 50px; margin-top: -20px; background-color: green'></div>"
    ));
    let region = page.region(&Default::default());
    assert_eq!(region.root, []);
    assert!(region.scrollers.iter().all(Vec::is_empty), "{region:?}");
}

/// An absolutely positioned box is hit where its containing block placed
/// it, over the flow it was taken out of.
#[test]
fn absolute_boxes_are_hit_where_their_containing_block_puts_them() {
    let page = lay_out(&format!(
        "{RESET}<div id=cb style='position: relative; width: 200px; height: 100px'>
           <div id=flow style='height: 100px'></div>
           <div id=deep>
             <div id=abs style='position: absolute; top: 20px; left: 30px;
               width: 50px; height: 40px'></div>
           </div>
         </div>"
    ));
    // Over the in-flow block that fills the containing block.
    assert_eq!(page.at(40.0, 30.0), Some("abs"));
    assert_eq!(page.at(40.0, 70.0), Some("flow"));
    // Outside it: the box it was taken out of has no say.
    assert_eq!(page.at(20.0, 30.0), Some("flow"));
}

/// A box fixed to the viewport is hit where it shows, however far the
/// document is scrolled: the point comes in the document's coordinates,
/// and the box is painted at its layout position.
#[test]
fn fixed_boxes_are_hit_where_they_show() {
    let page = lay_out(&format!(
        "{RESET}<div id=bar style='position: fixed; top: 0; left: 0; width: 200px;
           height: 30px'></div>
         <div id=flow style='height: 2000px'></div>"
    ));
    let hit = |scroll: PointF, x: f32, y: f32| {
        let pre = paint::pre_paint_frame_tree(
            &page.view,
            &Default::default(),
            &Default::default(),
            &paint::ChildFrames::default(),
            1.0,
            scroll,
            None,
        );
        page.name(paint::hit_test(&page.view, &pre, PointF::new(x, y)).node)
    };
    // Unscrolled: the bar is at the top, the flow under it.
    assert_eq!(hit(PointF::new(0.0, 0.0), 10.0, 10.0), Some("bar"));
    assert_eq!(hit(PointF::new(0.0, 0.0), 10.0, 50.0), Some("flow"));
    // Scrolled by 500: at the top of the viewport (500 in the document)
    // the bar is still what shows.
    assert_eq!(hit(PointF::new(0.0, 500.0), 10.0, 510.0), Some("bar"));
    assert_eq!(hit(PointF::new(0.0, 500.0), 10.0, 10.0), Some("flow"));
}

#[test]
fn rounded_corners_are_not_hit_outside_their_curves() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=card style='width: 100px; height: 100px; border-radius: 50px; overflow: hidden'>
           <div id=big style='width: 100px; height: 100px'></div>
         </div>
         <div id=round style='width: 100px; height: 100px; border-radius: 20px'></div>"
    ));
    // The middle of the circle: the content, which its clip leaves.
    assert_eq!(page.at(50.0, 50.0), Some("big"));
    // Inside the box but past the curve: neither the content, cut by the
    // rounded clip, nor the box itself.
    assert_eq!(page.at(5.0, 5.0), Some("body"));
    assert_eq!(page.at(95.0, 95.0), Some("body"));
    // A box with rounded corners and no clip: its own corners miss too.
    assert_eq!(page.at(2.0, 102.0), Some("body"));
    assert_eq!(page.at(10.0, 110.0), Some("round"));
    assert_eq!(page.at(50.0, 101.0), Some("round"));
}

/// What a shadow tree lays out is hit as its elements; text is hit as its
/// parent in the flat tree: a slot for a host's text child assigned to it,
/// a `display: contents` element for its own.
#[test]
fn shadow_trees_are_hit_along_the_flat_tree() {
    let page = lay_out_with_shadows(
        &format!(
            "{RESET}<style>body {{ font: 20px/1 Ahem }}</style>\
             <div id=host style='width: 100px'>text<b id=light>light</b></div>\
             <div id=outer><span id=contents style='display: contents'>abc</span></div>"
        ),
        &[(
            "host",
            "<div id=inner style='height: 20px'></div><slot id=slot></slot>",
        )],
    );
    assert_eq!(page.at(5.0, 5.0), Some("inner"));
    assert_eq!(page.at(5.0, 25.0), Some("slot"));
    assert_eq!(page.at(85.0, 25.0), Some("light"));
    assert_eq!(page.at(5.0, 45.0), Some("contents"));
}

/// What is in a cell that layout hides (in a collapsed row, or with all its
/// columns collapsed) isn't hit, even made visible again.
#[test]
fn hidden_table_parts_are_not_hit() {
    let page = lay_out(&format!(
        "{RESET}<body id=body><table style='border-spacing: 0'>
           <col style='visibility: collapse'><col>
           <tr><td style='padding: 0'><div id=column style='width: 100px; height: 100px'></div></td>
             <td id=shown style='padding: 0; width: 10px'></td></tr>
           <tr style='visibility: collapse'><td style='padding: 0'><div id=row
             style='visibility: visible; width: 100px; height: 100px'></div></td><td></td></tr>
           </table>
         <div id=next style='height: 300px'></div>"
    ));
    assert_eq!(page.at(5.0, 50.0), Some("shown"));
    assert_eq!(page.at(50.0, 50.0), Some("body"));
    // Below the table, where the collapsed row's cell's block overflows.
    assert_eq!(page.at(50.0, 150.0), Some("next"));
}

/// A sticky box is hit where it stuck: its translation node moves it and
/// all in it, set in place as its scrollport scrolls, the boxes not walked
/// again.
#[test]
fn a_sticky_box_is_hit_where_it_stuck() {
    let page = lay_out(&format!(
        "{RESET}<body id=body>
         <div id=c style='overflow: auto; height: 100px'>
           <div id=before style='height: 200px'></div>
           <div id=s style='position: sticky; top: 0; height: 20px'><div id=in style='width: 10px; height: 10px'></div></div>
           <div id=after style='height: 1000px'></div>
         </div>
         <div style='height: 2000px'></div>"
    ));
    let positions = layout::StickyPositions::new(&page.view, VIEWPORT);
    let pre_paint = |y: f32, previous: Option<PrePaint>| {
        let mut scroll = ScrollOffsets::default();
        scroll.insert(page.ids["c"], PointF::new(0.0, y));
        let sticky = layout::StickyState {
            offsets: positions.offsets(&scroll, PointF::new(0.0, 0.0)),
            reaches: positions.reaches(),
        };
        paint::pre_paint_frame_tree(
            &page.view,
            &scroll,
            &sticky,
            &Default::default(),
            1.0,
            PointF::new(0.0, 0.0),
            previous,
        )
    };
    let pre = pre_paint(300.0, None);
    let at = |pre: &PrePaint, x: f32, y: f32| {
        page.name(paint::hit_test(&page.view, pre, PointF::new(x, y)).node)
    };
    // Scrolled 300 in its container: stuck at the top, over what
    // scrolled under it, with what is in it.
    assert_eq!(at(&pre, 5.0, 5.0), Some("in"));
    assert_eq!(at(&pre, 50.0, 15.0), Some("s"));
    assert_eq!(at(&pre, 50.0, 25.0), Some("after"));
    // Scrolled back: where it was laid out, after `before`, which is
    // all there is at the top; then, short of the top, where the flow put
    // it.
    let pre = pre_paint(0.0, Some(pre));
    assert_eq!(pre.walked_for_testing(), 0);
    assert_eq!(at(&pre, 50.0, 15.0), Some("before"));
    let pre = pre_paint(190.0, Some(pre));
    assert_eq!(at(&pre, 5.0, 15.0), Some("in"));
    assert_eq!(at(&pre, 50.0, 5.0), Some("before"));
    let pre = pre_paint(300.0, Some(pre));
    assert_eq!(at(&pre, 5.0, 5.0), Some("in"));
}

impl Page {
    /// The two regions as painted with the viewport scrolled `y` down and
    /// the sticky boxes where they stick then.
    fn stuck_regions(&self, y: f32) -> (ScrollHitTestRegion, ScrollHitTestRegion) {
        let positions = layout::StickyPositions::new(&self.view, VIEWPORT);
        let stuck = layout::StickyState {
            offsets: positions.offsets(&Default::default(), PointF::new(0.0, y)),
            reaches: positions.reaches(),
        };
        let pre = paint::pre_paint_frame_tree(
            &self.view,
            &Default::default(),
            &stuck,
            &Default::default(),
            1.0,
            PointF::new(0.0, y),
            None,
        );
        let composited = self.composited(&pre.trees);
        let artifact = paint::paint(
            &self.view,
            &pre,
            layout::document_size(&self.view),
            &(),
            &mut Default::default(),
        );
        (
            paint::main_thread_scroll_hit_test_region(&artifact, &pre, &composited),
            paint::wheel_event_handler_region(&artifact, &pre, &composited, false),
        )
    }
}

/// What a sticky box the compositor moves has in it is in the regions in
/// its translation's space, where it was laid out, however far it stuck
/// when painted: a container in it that isn't a layer, and what is in a
/// blocking `wheel` listener.
#[test]
fn a_sticky_boxs_regions_are_in_its_space() {
    let page = lay_out(&format!(
        "{RESET}<div style='height: 100px'></div>
         <div style='position: sticky; top: 0; height: 60px'>
           <div style='margin-left: 10px; width: 50px; height: 40px; overflow: auto'>
             <div style='height: 100px'></div>
           </div>
           <div data-wheel style='margin-left: 100px; width: 20px; height: 20px'></div>
         </div>
         <div style='height: 2000px'></div>"
    ))
    .with_layers(&[false]);
    for y in [0.0, 500.0] {
        let (region, wheel) = page.stuck_regions(y);
        assert_eq!(region.root, [], "scrolled {y}");
        assert_eq!(region.sticky.len(), 1, "scrolled {y}");
        // At 10, 100 (the box laid out at 100, its 1px grown around).
        assert_eq!(
            region.sticky[0].1,
            [RectF::new(9.0, 99.0, 52.0, 42.0)],
            "scrolled {y}"
        );
        assert_eq!(wheel.root, [], "scrolled {y}");
        assert_eq!(
            wheel.sticky,
            [(
                region.sticky[0].0,
                vec![RectF::new(99.0, 139.0, 22.0, 22.0)]
            )]
        );
    }
}

/// A sticky box painted after a container that is a layer, which it may
/// stick over as the viewport scrolls: what it has for hit testing is the
/// main thread's, where it is (in its space), rather than all of the
/// container. One that can't reach the container leaves it alone.
#[test]
fn a_sticky_box_over_a_container_is_the_main_threads() {
    let page = |wrapped: bool| {
        let sticky = "<div style='position: sticky; top: 0; height: 20px; width: 200px'></div>";
        let sticky = if wrapped {
            format!("<div style='height: 50px'>{sticky}</div>")
        } else {
            sticky.to_string()
        };
        lay_out(&format!(
            "{RESET}{sticky}
             <div style='height: 100px; width: 100px; overflow: auto'><div style='height: 300px'></div></div>
             <div style='height: 2000px'></div>"
        ))
    };
    // In the body, it sticks over the container as the page scrolls past.
    let (region, _) = page(false).stuck_regions(0.0);
    assert_eq!(region.scrollers, [Vec::<RectF>::new()], "not covered");
    assert_eq!(region.sticky.len(), 1);
    assert_eq!(region.sticky[0].1, [RectF::new(-1.0, -1.0, 202.0, 22.0)]);
    // In a 50px block above the container, it stops there.
    let (region, _) = page(true).stuck_regions(0.0);
    assert_eq!(region.scrollers, [Vec::<RectF>::new()]);
    assert_eq!(region.sticky, []);
}

/// 3D transforms, perspective projection, singular `scaleZ(0)`, edge-on
/// `rotateY(90deg)`, and `backface-visibility: hidden` culling in hit testing.
#[test]
fn hit_testing_3d_transforms_perspective_and_backface_visibility() {
    // `rotateY(60deg)` foreshortens a 100x100 box to [25, 75] x [0, 100].
    let page = lay_out(&format!(
        "{RESET}<div id=roty style='width: 100px; height: 100px; transform: rotateY(60deg)'></div>"
    ));
    assert_eq!(page.at(50.0, 50.0), Some("roty"));
    assert_eq!(page.at(30.0, 50.0), Some("roty"));
    assert_ne!(page.at(10.0, 50.0), Some("roty"));
    assert_ne!(page.at(90.0, 50.0), Some("roty"));

    // Edge-on `rotateY(90deg)` cannot be hit anywhere.
    let edge = lay_out(&format!(
        "{RESET}<div id=edge style='width: 100px; height: 100px; transform: rotateY(90deg)'></div>"
    ));
    assert_ne!(edge.at(50.0, 50.0), Some("edge"));

    // `scaleZ(0)` makes the 4x4 matrix non-invertible (CSS Transforms 1 §5 / 2 §2),
    // so neither the element nor its descendants can be hit.
    let flat_z = lay_out(&format!(
        "{RESET}<div id=flat style='width: 100px; height: 100px; transform: scaleZ(0)'>\
           <div id=child style='width: 100px; height: 100px; transform: translateX(0px)'></div>\
         </div>"
    ));
    assert_ne!(flat_z.at(50.0, 50.0), Some("flat"));
    assert_ne!(flat_z.at(50.0, 50.0), Some("child"));

    // `perspective: 200px` + `rotateY(45deg)` produces a trapezoid: the left
    // half rotates closer (taller than 100px), while the right half rotates
    // further (shorter than 100px).
    let persp = lay_out(&format!(
        "{RESET}<div style='margin: 50px; width: 100px; height: 100px; perspective: 200px'>\
           <div id=card style='width: 100px; height: 100px; transform: rotateY(45deg)'></div>\
         </div>"
    ));
    assert_eq!(persp.at(70.0, 45.0), Some("card"));
    assert_ne!(persp.at(130.0, 52.0), Some("card"));

    // `backface-visibility: hidden`: flipped `rotateY(180deg)` misses both
    // the card and its transformed descendants; `scaleX(-1)` is a 2D
    // reflection and still hits.
    let backface = lay_out(&format!(
        "{RESET}\
         <div id=hidden style='width: 100px; height: 100px; transform: rotateY(180deg); backface-visibility: hidden'>\
           <div id=hidden_child style='width: 100px; height: 100px; transform: translateX(0px)'></div>\
         </div>\
         <div id=mirror style='width: 100px; height: 100px; transform: scaleX(-1); backface-visibility: hidden'></div>\
         <div id=flat_parent style='width: 100px; height: 100px; transform: rotateY(180deg)'>\
           <div id=flat_child style='width: 100px; height: 100px; backface-visibility: hidden'></div>\
         </div>"
    ));
    assert_ne!(backface.at(50.0, 50.0), Some("hidden"));
    assert_ne!(backface.at(50.0, 50.0), Some("hidden_child"));
    assert_eq!(backface.at(50.0, 150.0), Some("mirror"));
    // Parent has `transform-style: flat` and `backface-visibility: visible`,
    // so its child is painted onto its flat plane and remains hittable.
    assert_eq!(backface.at(50.0, 250.0), Some("flat_child"));
}

/// 3D depth-sorted hit testing (`hit_test` and `hit_test_all`) inside
/// `transform-style: preserve-3d`: front/back z-ordering against parent,
/// intersecting X planes, coplanar paint-order tie-breaking, flat leaves,
/// hoisted abspos / block-in-inline isolation, nested 3D contexts, and
/// `backface-visibility: hidden` flip cards.
#[test]
fn hit_testing_preserve_3d_depth_order_intersecting_and_flattening() {
    // 1. Parent with `preserve-3d`: child at z=-10 sits behind parent (z=0),
    // child at z=+10 sits in front of parent (mirrors WPT `hittest-preserve-3d.html`).
    let basic = lay_out(&format!(
        "{RESET}\
         <div id=parent style='width: 300px; height: 300px; transform-style: preserve-3d'>\
           <div id=back style='width: 200px; height: 100px; transform: translateZ(-10px)'></div>\
           <div id=front style='width: 200px; height: 100px; transform: translateZ(10px)'></div>\
         </div>"
    ));
    assert_eq!(basic.at(50.0, 50.0), Some("parent"));
    assert_eq!(basic.at(50.0, 150.0), Some("front"));
    assert_eq!(basic.at(50.0, 250.0), Some("parent"));

    // `hit_test_all` orders front-to-back inside the 3D context while keeping
    // outer stacking order intact (`overlay` before 3D context, `under` after).
    let layered = lay_out(&format!(
        "{RESET}\
         <div id=under style='position: absolute; left: 0; top: 0; width: 100px; height: 100px'></div>\
         <div id=scene style='position: absolute; left: 0; top: 0; width: 100px; height: 100px; transform-style: preserve-3d'>\
           <div id=z_hi style='position: absolute; inset: 0; transform: translateZ(20px)'></div>\
           <div id=z_lo style='position: absolute; inset: 0; transform: translateZ(-20px)'></div>\
           <div id=z_co1 style='position: absolute; inset: 0'></div>\
           <div id=z_co2 style='position: absolute; inset: 0'></div>\
         </div>\
         <div id=over style='position: absolute; left: 0; top: 0; width: 100px; height: 100px'></div>"
    ));
    let pre = layered.pre(&Default::default());
    let all: Vec<&str> = paint::hit_test_all(&layered.view, &pre, PointF::new(50.0, 50.0))
        .into_iter()
        .filter_map(|id| layered.name(Some(id)))
        .filter(|n| *n != "(no id)")
        .collect();
    assert_eq!(
        all,
        vec!["over", "z_hi", "z_co2", "z_co1", "scene", "z_lo", "under"]
    );

    // 2. Intersecting X planes (`rotateY(45deg)` vs `rotateY(-45deg)`): left
    // half hits `pos`, right half hits `neg` regardless of DOM order.
    let cross = lay_out(&format!(
        "{RESET}\
         <div id=scene style='position: relative; width: 200px; height: 100px; transform-style: preserve-3d'>\
           <div id=pos style='position: absolute; inset: 0; transform: rotateY(45deg)'></div>\
           <div id=neg style='position: absolute; inset: 0; transform: rotateY(-45deg)'></div>\
         </div>"
    ));
    assert_eq!(cross.at(60.0, 50.0), Some("pos"));
    assert_eq!(cross.at(140.0, 50.0), Some("neg"));

    // 3. Flat leaf inside `preserve-3d`: a child's `translateZ(50px)` inside a
    // flat leaf stays on the leaf's plane (z=0) and loses to a sibling at z=+10,
    // while beating a sibling at z=-20 (mirrors `preserve3d-and-flattening-z-order-006`).
    let flattened = lay_out(&format!(
        "{RESET}\
         <div id=outer style='position: relative; width: 100px; height: 100px; transform-style: preserve-3d'>\
           <div id=flattener style='position: absolute; inset: 0'>\
             <div id=trapped style='position: absolute; inset: 0; transform: translateZ(50px)'></div>\
           </div>\
           <div id=front_sib style='position: absolute; left: 0; top: 0; width: 50px; height: 100px; transform: translateZ(10px)'></div>\
           <div id=back_sib style='position: absolute; left: 50px; top: 0; width: 50px; height: 100px; transform: translateZ(-20px)'></div>\
         </div>"
    ));
    assert_eq!(flattened.at(25.0, 50.0), Some("front_sib"));
    assert_eq!(flattened.at(75.0, 50.0), Some("trapped"));

    // 4. Hoisted abspos across a flat intermediate DOM parent cannot participate
    // in the outer 3D rendering context (mirrors `3d-rendering-context-and-abspos`).
    let abspos = lay_out(&format!(
        "{RESET}\
         <div style='position: relative; width: 100px; height: 100px; transform-style: preserve-3d'>\
           <div>\
             <div id=hoisted style='position: absolute; inset: 0; transform: translateZ(20px)'></div>\
           </div>\
           <div id=direct style='position: absolute; inset: 0; transform: translateZ(10px)'></div>\
         </div>"
    ));
    assert_eq!(abspos.at(50.0, 50.0), Some("direct"));

    // 5. Flip card: `preserve-3d` container rotated -180deg, front face rotated
    // +180deg (`backface-visibility: hidden`) is hit while back face is culled.
    let flip = lay_out(&format!(
        "{RESET}\
         <div style='position: absolute; left: 50px; top: 50px; width: 200px; height: 200px; perspective: 600px'>\
           <div style='width: 100%; height: 100%; transform-style: preserve-3d; transform: rotateY(-180deg)'>\
             <div id=front_face style='position: absolute; inset: 0; backface-visibility: hidden; transform: rotateY(180deg)'></div>\
             <div id=back_face style='position: absolute; inset: 0; backface-visibility: hidden'></div>\
           </div>\
         </div>"
    ));
    assert_eq!(flip.at(150.0, 150.0), Some("front_face"));

    // 6. Nested `preserve-3d` inside a flat leaf resolves its own 3D order
    // internally, then competes in the outer 3D context at the flat leaf's depth.
    let nested = lay_out(&format!(
        "{RESET}\
         <div id=outer_root style='position: relative; width: 100px; height: 100px; transform-style: preserve-3d'>\
           <div id=flat_leaf style='position: absolute; inset: 0; transform: translateZ(5px)'>\
             <div style='position: absolute; inset: 0; transform-style: preserve-3d'>\
               <div id=inner_front style='position: absolute; inset: 0; transform: translateZ(50px)'></div>\
               <div id=inner_back style='position: absolute; inset: 0; transform: translateZ(-50px)'></div>\
             </div>\
           </div>\
           <div id=outer_front style='position: absolute; left: 0; top: 0; width: 50px; height: 100px; transform: translateZ(10px)'></div>\
           <div id=outer_mid style='position: absolute; left: 50px; top: 0; width: 50px; height: 100px; transform: translateZ(2px)'></div>\
         </div>"
    ));
    // On the left half, `outer_front` (z=+10) beats `flat_leaf` (z=+5) even
    // though `inner_front` has local translateZ(50px). On the right half,
    // `flat_leaf` (z=+5) beats `outer_mid` (z=+2) and selects `inner_front`.
    assert_eq!(nested.at(25.0, 50.0), Some("outer_front"));
    assert_eq!(nested.at(75.0, 50.0), Some("inner_front"));

    // 7. Incremental PrePaint reuse with `previous` verifies `sorting_context_id`
    // bijection against fresh pre-paint in debug builds.
    let pre1 = paint::pre_paint_frame_tree(
        &nested.view,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        1.0,
        PointF::new(0.0, 0.0),
        None,
    );
    let pre2 = paint::pre_paint_frame_tree(
        &nested.view,
        &Default::default(),
        &Default::default(),
        &Default::default(),
        1.0,
        PointF::new(0.0, 0.0),
        Some(pre1),
    );
    assert_eq!(
        nested.name(paint::hit_test(&nested.view, &pre2, PointF::new(75.0, 50.0)).node),
        Some("inner_front")
    );

    // 8. `backface-visibility: hidden` on a `preserve-3d` parent rotated 180deg
    // hides the parent's own plane while keeping its visible child hittable.
    let bf_parent = lay_out(&format!(
        "{RESET}\
         <div id=outer style='width: 100px; height: 100px; transform: rotateY(180deg); backface-visibility: hidden; transform-style: preserve-3d'>\
           <div id=child style='width: 50px; height: 100px'></div>\
         </div>"
    ));
    // Flipped across x = 50: `child` (local x in [0, 50]) lands on screen x in [50, 100];
    // screen x in [0, 50] hits only `outer`, which is backface-culled.
    assert_eq!(bf_parent.at(75.0, 50.0), Some("child"));
    assert_ne!(bf_parent.at(25.0, 50.0), Some("outer"));

    // 9. Nested `preserve-3d` under a flat `perspective` leaf starts its own 3D
    // context and depth-sorts inner children before flattening onto the leaf.
    let nested_persp = lay_out(&format!(
        "{RESET}\
         <div style='position: relative; width: 100px; height: 100px; transform-style: preserve-3d'>\
           <div style='position: absolute; inset: 0; transform: translateZ(5px); perspective: 500px'>\
             <div style='position: absolute; inset: 0; transform-style: preserve-3d'>\
               <div id=inner_front style='position: absolute; inset: 0; transform: translateZ(30px)'></div>\
               <div id=inner_back style='position: absolute; inset: 0; transform: translateZ(-30px)'></div>\
             </div>\
           </div>\
           <div id=outer_front style='position: absolute; left: 0; top: 0; width: 50px; height: 100px; transform: translateZ(10px)'></div>\
         </div>"
    ));
    assert_eq!(nested_persp.at(25.0, 50.0), Some("outer_front"));
    assert_eq!(nested_persp.at(75.0, 50.0), Some("inner_front"));
}

/// A video's controls are hit over the video, under what comes after it, though
/// that isn't positioned and they are; and where the video is.
#[test]
fn a_videos_controls_are_hit_where_the_video_is() {
    let mut page = page::Page::with(
        "<style>html, body { margin: 0; line-height: 0 }
           video, .over { display: inline-block; width: 200px; height: 200px }
           .over { margin-left: -200px }</style>
         <body id=body><div><div id=under class=over style='margin-left: 0'></div>\
         <video id=above class=over controls></video></div>
         <div><video id=below controls></video><div id=over class=over></div></div>
         <div style='width: 200px; height: 60px; overflow: hidden'>\
         <video id=cut controls style='margin-top: -100px'></video></div>",
        page::ensure_shadow_trees,
    );
    let page = Page {
        view: page.lay_out(VIEWPORT),
        ids: page.ids(),
        layers: None,
    };
    // Its button that plays, no element of the page's.
    assert_eq!(page.at(24.0, 152.0), Some("(no id)"));
    assert_eq!(page.at(24.0, 352.0), Some("over"));
    assert_eq!(page.at(24.0, 452.0), Some("(no id)"));
    // Its timeline is clipped with it.
    assert_eq!(page.at(100.0, 188.0), Some("(no id)"));
    assert_eq!(page.at(100.0, 488.0), None);
}

/// The text an `<img>` shows without its image is hit as any text is, but in
/// a frame only the image is: there is no text to select in it.
#[test]
fn a_broken_images_frame_is_hit_as_the_image() {
    let page = lay_out_with_ua_trees(&format!(
        "<!DOCTYPE html>{RESET}<div id=box style='font: 20px/1 Ahem'><img id=text src='' alt=XX>\
         </div><img id=frame src='' title=XX style='display: block; width: 100px; height: 40px; \
         font: 20px/1 Ahem'>"
    ));
    // The text's part has no id.
    assert_eq!(page.at(30.0, 10.0), Some("(no id)"));
    assert_eq!(page.at(30.0, 30.0), Some("frame"));
    assert_eq!(page.at(5.0, 25.0), Some("frame"));
}
