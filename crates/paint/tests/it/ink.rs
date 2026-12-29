//! What paint records for a box is in the box's ink (layout's
//! `BoxFragment::ink`), give or take what snapping to device pixels adds:
//! debug builds check each item as they record it.

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;

use gfx::{NodeId, RectF, SizeF};
use layout::BoxFragment;

use crate::page::Page;

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);

/// `fragment`'s tree with `node`'s box's ink `ink`.
fn with_ink(fragment: &Arc<BoxFragment>, node: NodeId, ink: RectF) -> Arc<BoxFragment> {
    let mut fragment = BoxFragment::clone(fragment);
    if fragment.node == Some(node) {
        fragment.ink = ink;
    }
    for child in &mut fragment.children {
        child.fragment = with_ink(&child.fragment, node, ink);
    }
    Arc::new(fragment)
}

/// What painting `view` at `dsf` device pixels per CSS px panics with;
/// `None` if it doesn't.
fn painting_fails(view: &Arc<BoxFragment>, dsf: f32) -> Option<String> {
    let pre = paint::pre_paint(view, &Default::default(), dsf);
    catch_unwind(AssertUnwindSafe(|| {
        paint::paint(
            view,
            &pre,
            layout::document_size(view),
            &(),
            &mut Default::default(),
        );
    }))
    .err()
    .map(|panic| match panic.downcast::<String>() {
        Ok(message) => *message,
        Err(_) => String::new(),
    })
}

/// What a box records past its ink on any side by more than snapping may
/// add (3 device pixels) is caught; by less, it isn't, in CSS px a third
/// as much at 3 device pixels per CSS px. Each phase that records for a
/// box: its background, its outline, a table's collapsed borders, its
/// lines' text.
#[cfg(debug_assertions)]
#[test]
fn an_item_past_its_boxs_ink_is_caught() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 } body { padding: 30px 40px }</style>\
         <div id=background style='width: 100px; height: 50px; background: green'></div>\
         <div id=outline style='width: 100px; height: 50px; margin-top: 20px; \
         outline: 5px solid'></div>\
         <table id=table style='border-collapse: collapse; margin-top: 20px'><tr>\
         <td style='border: 4px solid; padding: 0; width: 10px; height: 10px'></td></tr></table>\
         <div id=text style='font: 20px/1 Ahem; width: 100px'>XXXXX</div>",
    );
    let view = page.lay_out(VIEWPORT);
    assert_eq!(painting_fails(&view, 1.0), None);
    let inside = |ink: RectF, d: f32, side: usize| match side {
        0 => RectF::new(ink.x + d, ink.y, ink.width - d, ink.height),
        1 => RectF::new(ink.x, ink.y + d, ink.width, ink.height - d),
        2 => RectF::new(ink.x, ink.y, ink.width - d, ink.height),
        _ => RectF::new(ink.x, ink.y, ink.width, ink.height - d),
    };
    // The text's right is past its line's end: where a selection draws
    // the newline's box, not drawn here.
    for (id, sides) in [
        ("background", &[0, 1, 2, 3][..]),
        ("outline", &[0, 1, 2, 3]),
        ("table", &[0, 1, 2, 3]),
        ("text", &[0, 1, 3]),
    ] {
        let node = page.id(id);
        let ink = box_of(&view, node).ink;
        for &side in sides {
            let past = with_ink(&view, node, inside(ink, 3.2, side));
            let message = painting_fails(&past, 1.0);
            assert!(
                message
                    .as_ref()
                    .is_some_and(|m| m.contains("outside its ink")),
                "#{id}, side {side}: {message:?}"
            );
            let within = with_ink(&view, node, inside(ink, 2.9, side));
            assert_eq!(painting_fails(&within, 1.0), None, "#{id}, side {side}");
        }
    }
    let node = page.id("background");
    let ink = box_of(&view, node).ink;
    let within = with_ink(&view, node, inside(ink, 2.9, 0));
    assert!(painting_fails(&within, 3.0).is_some());
}

/// What a box records for a line past the line's ink in the block
/// direction by more than snapping may add is caught; by less, it isn't,
/// above it and below. (Across, a line draws past its ink: a selection
/// over its end.)
#[cfg(debug_assertions)]
#[test]
fn an_item_past_its_lines_ink_is_caught() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 } body { padding: 30px 40px }</style>\
         <div id=text style='font: 20px/1 Ahem; width: 100px'>XXXXX<br>XX</div>",
    );
    let view = page.lay_out(VIEWPORT);
    let node = page.id("text");
    for line in [0, 1] {
        for (top, bottom) in [(3.2, 0.0), (0.0, 3.2)] {
            let past = with_line_ink(&view, node, line, top, bottom);
            let message = painting_fails(&past, 1.0);
            assert!(
                message
                    .as_ref()
                    .is_some_and(|m| m.contains("outside the line's ink")),
                "line {line}, {top} and {bottom} in: {message:?}"
            );
        }
        for (top, bottom) in [(2.9, 0.0), (0.0, 2.9)] {
            let within = with_line_ink(&view, node, line, top, bottom);
            assert_eq!(painting_fails(&within, 1.0), None, "line {line}");
        }
    }
}

/// `fragment`'s tree with line `line` of `node`'s box reaching `top` less
/// far up and `bottom` less far down.
fn with_line_ink(
    fragment: &Arc<BoxFragment>,
    node: NodeId,
    line: usize,
    top: f32,
    bottom: f32,
) -> Arc<BoxFragment> {
    let mut fragment = BoxFragment::clone(fragment);
    if fragment.node == Some(node) {
        let line = &mut fragment.lines[line];
        (line.ink_top, line.ink_bottom) = (line.ink_top + top, line.ink_bottom - bottom);
    }
    for child in &mut fragment.children {
        child.fragment = with_line_ink(&child.fragment, node, line, top, bottom);
    }
    Arc::new(fragment)
}

/// `node`'s box in `fragment`'s tree.
fn box_of(fragment: &Arc<BoxFragment>, node: NodeId) -> &Arc<BoxFragment> {
    fn find(fragment: &Arc<BoxFragment>, node: NodeId) -> Option<&Arc<BoxFragment>> {
        if fragment.node == Some(node) {
            return Some(fragment);
        }
        fragment
            .children
            .iter()
            .find_map(|child| find(&child.fragment, node))
    }
    find(fragment, node).expect("a box for the node")
}

/// What a clip between an item and its box hides isn't checked: a box's
/// text past its `overflow: hidden` isn't in its ink, nor text it hides
/// whole.
#[cfg(debug_assertions)]
#[test]
fn what_a_clip_hides_is_not_checked() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 } body { padding: 30px 40px }\
         div { width: 50px; overflow: hidden; white-space: nowrap; font: 20px/1 Ahem }</style>\
         <div id=d>XXXXXXXX</div><div id=away style='text-indent: 100px'>XX</div>",
    );
    let view = page.lay_out(VIEWPORT);
    let ink = RectF::new(0.0, 0.0, 50.0, 20.0);
    for id in ["d", "away"] {
        let node = page.id(id);
        assert_eq!(box_of(&view, node).ink, ink, "#{id}");
    }
    assert_eq!(painting_fails(&view, 1.0), None);
    // Without the clip, the text is past it.
    let mut unclipped = Page::new(
        "<style>html, body { margin: 0 } body { padding: 30px 40px }</style>\
         <div id=d style='width: 50px; white-space: nowrap; font: 20px/1 Ahem'>XXXXXXXX</div>",
    );
    let view = unclipped.lay_out(VIEWPORT);
    let d = unclipped.id("d");
    assert!(painting_fails(&with_ink(&view, d, ink), 1.0).is_some());
}

/// A stroke is in its `<svg>`'s ink as far as paint takes it to reach: a
/// miter's `stroke-miterlimit` times half its width past a rect's
/// corners, which it doesn't go past half its width.
#[cfg(debug_assertions)]
#[test]
fn a_rects_stroke_is_in_the_ink_as_far_as_paint_takes_it() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 } body { padding: 100px }</style>\
         <svg id=s width=100 height=100 style='display: block; overflow: visible'>\
         <rect width=100 height=100 fill=none stroke=black stroke-width=20 /></svg>",
    );
    let view = page.lay_out(VIEWPORT);
    let svg = box_of(&view, page.id("s"));
    assert_eq!(svg.ink, RectF::new(-40.0, -40.0, 180.0, 180.0));
    assert_eq!(painting_fails(&view, 1.0), None);
}

/// What draws nothing isn't checked: a `<line>`'s fill, recorded with its
/// path's bounds, which have no area, past the `<svg>`'s border box and
/// so not in its ink, though a rotation gives the rect around it some.
#[cfg(debug_assertions)]
#[test]
fn an_empty_item_is_not_checked() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 } body { padding: 200px }</style>\
         <svg id=s width=100 height=100 style='display: block; overflow: visible; \
         transform: rotate(30deg)'><line x1=-100 y1=-50 x2=-50 y2=-50 /></svg>",
    );
    let view = page.lay_out(VIEWPORT);
    let svg = box_of(&view, page.id("s"));
    assert_eq!(svg.ink, RectF::new(0.0, 0.0, 100.0, 100.0));
    assert_eq!(painting_fails(&view, 1.0), None);
}

/// A caret, drawn where the selection puts it, isn't checked: its place
/// isn't layout's. In an empty editable element it is as tall as a line
/// would be, past the element's border box if that is shorter: painted,
/// not caught.
#[cfg(debug_assertions)]
#[test]
fn a_caret_is_not_checked() {
    struct Caret(paint::Caret);
    impl paint::PaintImages for Caret {
        fn caret(&self) -> Option<paint::Caret> {
            Some(self.0)
        }
    }
    let mut page = Page::new(
        "<style>html, body { margin: 0 }</style>\
         <div id=e contenteditable style='width: 100px; height: 0'></div>",
    );
    let view = page.lay_out(VIEWPORT);
    let e = page.id("e");
    let caret = Caret(paint::Caret {
        at: paint::CaretPosition::Empty {
            element: e,
            ascent: 16.0,
            descent: 4.0,
            line_height: 20.0,
            color: None,
            allow_lines: false,
        },
        block: e,
    });
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let artifact = paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        &caret,
        &mut Default::default(),
    );
    let drawn: Vec<RectF> = artifact
        .items
        .iter()
        .filter(|item| item.kind == paint::DisplayItemKind::Caret)
        .map(|item| item.visual_rect)
        .collect();
    assert_eq!(drawn, [RectF::new(0.0, 0.0, 1.0, 20.0)]);
}

/// What snapping to device pixels adds to what layout placed in CSS px
/// stays in the 3 device pixels the check allows, at whole and fractional
/// device pixels per CSS px: boxes at fractional places; outlines (their
/// rect, offset and width each rounded) and decorations (their place and
/// thickness) at the edge of their box's ink, past its border box.
#[cfg(debug_assertions)]
#[test]
fn snapping_stays_in_what_the_check_allows_at_any_scale() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 } div { margin: 3.3px 0 0 0.7px; width: 50.3px; \
         font: 13.3px/1 Ahem; text-decoration-skip-ink: none }</style>\
         <div style='outline: 1.3px solid; outline-offset: 0.4px'>X</div>\
         <div style='outline: 0.5px dashed; outline-offset: -2.7px'>X</div>\
         <div style='outline: auto; outline-offset: 0.6px'>X</div>\
         <div>X<span style='padding: 0.3px; border: 0.7px solid; \
         outline: 1.3px solid'>X</span></div>\
         <div style='text-decoration: underline; text-underline-offset: 5.7px'>X</div>\
         <div style='text-decoration: underline double; text-decoration-thickness: 1.3px'>X</div>\
         <div style='text-decoration: overline wavy; text-decoration-thickness: 0.6px'>X</div>\
         <div style='text-decoration: line-through dotted 20px'>X</div>\
         <div style='text-decoration: underline; text-underline-position: under'>X</div>\
         <div style='text-decoration: underline; text-underline-position: from-font; \
         text-decoration-thickness: from-font'>X</div>\
         <div style='box-shadow: 0.3px 0.6px 1.3px 0.2px; border: 1.3px solid'>X</div>",
    );
    let view = page.lay_out(VIEWPORT);
    for dsf in [1.0, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0] {
        assert_eq!(painting_fails(&view, dsf), None, "at {dsf}");
    }
}
