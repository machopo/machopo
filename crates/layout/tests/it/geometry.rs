//! Geometry found from the element (`BoxTree::geometry`): each check of a
//! `Page` holds every query of every node against the walk from the root,
//! so these are pages with what the way down to a box goes through, and
//! changes that move a box, give it another containing block or reuse its
//! room.

use dom::{Cx, NodeRef};
use gfx::PointF;
use layout::{Geometry, ScrollOffsets, StickyOffsets};

use crate::page::{Page, assert_texts_found_from_boxes, find, html};

/// `query` of the geometry of `page`'s last check, unscrolled.
fn with_geometry<R>(page: &Page, query: impl FnOnce(&Geometry<'_>) -> R) -> R {
    let view = page.view();
    let (scroll, sticky) = (ScrollOffsets::default(), StickyOffsets::default());
    query(
        &page
            .tree
            .geometry(&view, PointF::new(0.0, 0.0), &scroll, &sticky),
    )
}

/// The ids of `page`'s elements each have a box the geometry finds.
fn assert_found(page: &Page, ids: &[&str]) {
    with_geometry(page, |geometry| {
        for id in ids {
            assert!(
                !geometry.client_rects(page.id(id)).is_empty(),
                "no rects of #{id}"
            );
        }
    });
}

/// A `local` element of `style`.
fn element<'gc>(
    cx: &Cx<'_, 'gc>,
    document: NodeRef<'gc>,
    local: &str,
    style: &str,
) -> NodeRef<'gc> {
    let element = cx.create_element(document, html(local));
    cx.set_attribute(element, "style", style);
    element
}

/// Through what each step down applies (a transform, how far a sticky box
/// sticks, a scroll container's offset, nested), and to the boxes that
/// aren't their parents' children in the fragments: out-of-flow boxes,
/// held by their containing blocks, and outside markers, added last.
#[test]
fn boxes_are_found_through_what_moves_them() {
    let page = Page::new(
        "<style>.s { overflow: scroll; height: 60px } p { margin: 0 }</style>\
         <div id=t style='transform: translate(5px, 7px) rotate(10deg)'>\
           <div class=s id=s1><div class=s id=s2><p id=deep>deep</p></div></div>\
           <div style='position: sticky; top: 4px' id=sticky><b id=b>stuck</b></div>\
         </div>\
         <div style='position: relative' id=cb>\
           <div><div><i id=abs style='position: absolute; top: 3px'>abs</i></div></div>\
           <span><em id=fixed style='position: fixed; left: 2px'>fixed</em></span>\
         </div>\
         <ul><li id=li>item</li></ul>\
         <ol style='list-style-position: inside'><li id=inside>inside</li></ol>",
    );
    assert_found(
        &page,
        &[
            "t", "s1", "s2", "deep", "sticky", "b", "cb", "abs", "fixed", "li", "inside",
        ],
    );
}

/// Where the fragments' order isn't the tree's: a flex container's `order`,
/// floats after the atomic inlines of the lines beside them; an inline
/// element split by blocks and over several lines (its boxes in several
/// blocks' lines); a table's caption, and its columns, which have no
/// fragments.
#[test]
fn boxes_are_found_where_the_fragments_order_them() {
    let page = Page::new(
        "<div style='display: flex'><p id=second style='order: 2'>b</p>\
           <p id=first style='order: 1'>a</p></div>\
         <div style='width: 120px'>x <span id=atomic style='display: inline-block'>atomic</span>\
           <i id=float style='float: left'>float</i> y</div>\
         <div style='width: 60px'><span id=split>a long line <div id=block>block</div>\
           after the block, over lines</span></div>\
         <table><caption id=caption>caption</caption><col id=col>\
           <tr><td id=cell>cell</td></tr></table>",
    );
    assert_found(
        &page,
        &[
            "second", "first", "atomic", "float", "split", "block", "caption", "cell",
        ],
    );
    with_geometry(&page, |geometry| {
        let lines = geometry.client_rects(page.id("split")).len();
        assert!(lines > 2, "split, over lines");
        assert_eq!(geometry.element_box(page.id("col")), None, "no fragment");
    });
}

/// As the DOM changes: an out-of-flow box whose containing block becomes
/// another, an element moved, a block splitting an inline element, an
/// order changed, and boxes taken out and their room reused by new ones,
/// whose old links mustn't find them.
#[test]
fn boxes_are_found_after_changes() {
    let mut page = Page::new(
        "<div id=outer><div id=inner><b id=abs style='position: absolute'>abs</b></div></div>\
         <div id=flex style='display: flex'><p id=one>1</p><p id=two>2</p></div>\
         <p><span id=span>some text</span></p>\
         <div id=gone><p>a</p><p>b</p><p>c</p></div><div id=to></div>",
    );
    page.change(|cx, document| {
        cx.set_attribute(find(cx, document, "inner"), "style", "position: relative");
    });
    page.change(|cx, document| {
        cx.set_attribute(find(cx, document, "inner"), "style", "");
        cx.set_attribute(find(cx, document, "outer"), "style", "transform: scale(2)");
    });
    page.change(|cx, document| {
        cx.set_attribute(find(cx, document, "abs"), "style", "position: fixed");
    });
    page.change(|cx, document| {
        let span = find(cx, document, "span");
        let block = element(cx, document, "div", "");
        cx.append_child(span, block).unwrap();
        cx.set_attribute(find(cx, document, "two"), "style", "order: -1");
    });
    page.change(|cx, document| {
        let (abs, to) = (find(cx, document, "abs"), find(cx, document, "to"));
        cx.append_child(to, abs).unwrap();
    });
    let room = page.tree.capacity_for_testing();
    page.change(|cx, document| {
        cx.remove(find(cx, document, "gone"));
    });
    page.change(|cx, document| {
        let to = find(cx, document, "to");
        for _ in 0..3 {
            let new = element(cx, document, "p", "position: relative");
            cx.append_child(to, new).unwrap();
        }
    });
    assert_eq!(page.tree.capacity_for_testing(), room, "the room reused");
    assert_found(
        &page,
        &["outer", "inner", "abs", "one", "two", "span", "to"],
    );
    // The texts too, on the tree changed (each check holds them on one
    // built afresh, to leave what the changed one laid out as it was).
    assert_texts_found_from_boxes(&page.tree, &page.view(), page.viewport);
}

/// A query goes into the fragments on the way to the box, not into its
/// siblings: ten times as many leaves it the same. A text's from the box
/// its lines are in; an SVG element's from its outermost `<svg>`'s.
#[test]
fn a_query_goes_down_only_to_the_box() {
    let entered = |rows: usize| {
        let mut html = String::from("<div><section>");
        for i in 0..rows {
            if i == rows / 2 {
                html.push_str(
                    "<p id=middle>middle <span id=span>span</span></p>\
                     <svg id=svg width=50 height=50><g><rect id=rect width=10 height=10 />\
                     <text id=text y=20>svg</text></g></svg>",
                );
            } else {
                html.push_str("<p>row</p>");
            }
        }
        html.push_str("</section></div>");
        let page = Page::new(&html);
        with_geometry(&page, |geometry| {
            for id in ["middle", "span"] {
                let node = page.id(id);
                assert!(geometry.element_box(node).is_some());
                assert!(!geometry.client_rects(node).is_empty());
                assert!(!geometry.border_quads(node).is_empty());
                assert!(geometry.box_quads(node).is_some());
            }
            assert!(geometry.scroll_size(page.id("middle")).is_some());
            let text = text_in(&page, "middle");
            assert!(!geometry.text_rects(text, 0, u32::MAX).is_empty());
            page.read(|cx, document| {
                let svg = |id| layout::svg_element(cx, &page.token, find(cx, document, id));
                for id in ["svg", "rect", "text"] {
                    assert!(geometry.svg_geometry(svg(id)).is_some(), "#{id}");
                }
                assert!(geometry.svg_node(svg("rect")).is_some());
                assert!(geometry.svg_shape_path(svg("rect")).is_some());
                assert!(!geometry.svg_text_chars(svg("text")).is_empty());
            });
            geometry.entered_for_testing()
        })
    };
    let few = entered(20);
    assert!(few > 0);
    assert_eq!(entered(200), few);
}

/// The first text node in the element whose `id` is `id`.
fn text_in(page: &Page, id: &str) -> gfx::NodeId {
    page.read(|cx, document| {
        let mut child = cx.first_child(find(cx, document, id));
        while let Some(c) = child.filter(|c| cx.kind(*c) != dom::NodeKind::Text) {
            child = cx.next_sibling(c);
        }
        cx.node_id(child.expect("a text"))
    })
}

/// A query of an inline element looks at the lines it has boxes on, not
/// at all of its paragraph's: ten times as many elements around it leave
/// it the same; and an element over lines looks at each of them once. A
/// text's at the lines it has runs on, the same.
#[test]
fn a_query_looks_only_at_the_elements_lines() {
    let looked_at = |spans: usize| {
        let mut html = String::from("<p style='width: 200px'>");
        for i in 0..spans {
            if i == spans / 2 {
                html.push_str("<span id=middle>middle</span> ");
            } else {
                html.push_str(&format!("<span>w{i}</span> "));
            }
        }
        html.push_str("</p>");
        let page = Page::new(&html);
        with_geometry(&page, |geometry| {
            let node = page.id("middle");
            assert!(geometry.element_box(node).is_some());
            assert_eq!(geometry.client_rects(node).len(), 1);
            assert_eq!(geometry.border_quads(node).len(), 1);
            assert!(geometry.box_quads(node).is_some());
            let text = text_in(&page, "middle");
            assert_eq!(geometry.text_rects(text, 0, u32::MAX).len(), 1);
            assert_eq!(geometry.text_rects(text, 2, 2).len(), 1);
            geometry.lines_for_testing()
        })
    };
    let few = looked_at(20);
    assert!(few > 0);
    assert_eq!(looked_at(200), few);

    let page = Page::new(
        "<p style='width: 60px'>before <span id=over>a span over several lines</span> after</p>",
    );
    with_geometry(&page, |geometry| {
        let rects = geometry.client_rects(page.id("over")).len();
        assert!(rects > 2, "over lines");
        assert_eq!(geometry.lines_for_testing(), rects);
    });
    with_geometry(&page, |geometry| {
        let rects = geometry
            .text_rects(text_in(&page, "over"), 0, u32::MAX)
            .len();
        assert!(rects > 2, "over lines");
        assert_eq!(geometry.lines_for_testing(), rects);
    });
}

/// `transform-style: preserve-3d` accumulates 3D transforms across nested boxes
/// in both `BoxTree::geometry` and `layout::geometry::walk`, while every
/// CSS Transforms 2 §6.2 grouping property, flat grandparent boundary, and
/// hoisted out-of-flow boundary flattens as specified.
#[test]
fn preserve_3d_accumulates_transforms_and_grouping_properties_flatten() {
    let page = Page::new(
        "<style>\
          body { margin: 0 }\
          .box { width: 200px; height: 100px }\
          .p3d { transform-style: preserve-3d; transform: rotateY(45deg) }\
          .child { transform: rotateY(45deg) }\
        </style>\
        <div class='box p3d'><div id=nonflat class='box child'></div></div>\
        <div class='box p3d' style='opacity: 0.5'><div id=opacity class='box child'></div></div>\
        <div class='box p3d' style='overflow: hidden'><div id=overflow class='box child'></div></div>\
        <div class='box p3d' style='filter: blur(1px)'><div id=filter class='box child'></div></div>\
        <div class='box p3d' style='backdrop-filter: blur(1px)'><div id=backdrop class='box child'></div></div>\
        <div class='box p3d' style='clip: rect(0px, 50px, 50px, 0px); position: absolute'><div id=cssclip class='box child'></div></div>\
        <div class='box p3d' style='clip-path: inset(0px)'><div id=clippath class='box child'></div></div>\
        <div class='box p3d' style='isolation: isolate'><div id=isolation class='box child'></div></div>\
        <div class='box p3d' style='contain: paint'><div id=contain class='box child'></div></div>\
        <div class='box' style='transform: rotateY(45deg)'>\
          <div class='box' style='transform-style: preserve-3d'>\
            <div id=flat_gp class='box child'></div>\
          </div>\
        </div>\
        <div class='box p3d' style='perspective: 500px'>\
          <div id=persp_p3d class='box child'></div>\
        </div>\
        <div class='box p3d' style='position: relative'>\
          <div class='box'>\
            <div id=hoisted class='box child' style='position: absolute; top: 0; left: 0'></div>\
          </div>\
        </div>",
    );
    let width_of = |id: &str| -> f32 {
        with_geometry(&page, |geometry| {
            let rects = geometry.client_rects(page.id(id));
            assert_eq!(rects.len(), 1, "#{id}");
            rects[0].width
        })
    };
    // 45deg + 45deg = 90deg edge-on -> width collapses to ~0.
    assert!(
        width_of("nonflat") < 1e-2,
        "preserve-3d child rotates to 90deg: {}",
        width_of("nonflat")
    );
    // Every grouping property flattens: 200 * cos(45) * cos(45) = 100px.
    for id in [
        "opacity",
        "overflow",
        "filter",
        "backdrop",
        "cssclip",
        "clippath",
        "isolation",
        "contain",
    ] {
        let w = width_of(id);
        assert!(
            (w - 100.0).abs() < 1e-2,
            "grouping property #{id} should flatten to 100px, got {w}"
        );
    }
    // Flat grandparent with rotateY(45deg) must stay flattened even when an
    // untransformed `preserve-3d` parent sits between it and the child.
    let fg_w = width_of("flat_gp");
    assert!(
        (fg_w - 100.0).abs() < 1e-2,
        "flat grandparent must flatten before child preserve-3d: got {fg_w}"
    );
    // `perspective` + `preserve-3d` on the same box must NOT flatten the box's
    // own rotateY(45deg): 45 + 45 = 90deg edge-on (width ~0).
    let pp_w = width_of("persp_p3d");
    assert!(
        pp_w < 1e-2,
        "perspective + preserve-3d on same element keeps 3D rotation: got {pp_w}"
    );
    // Hoisted abspos across a flat intermediate DOM parent flattens against CB.
    let h_w = width_of("hoisted");
    assert!(
        (h_w - 100.0).abs() < 1e-2,
        "hoisted abspos across flat parent must flatten: got {h_w}"
    );
}
