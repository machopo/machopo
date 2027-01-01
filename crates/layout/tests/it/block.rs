//! Block layout on parsed, styled documents: where each box ends up.

use std::sync::Arc;

use computed_style::Overflow;
use dom::{Dom, NodeKind};
use gfx::SizeF;
use layout::{BoxFragment, BoxTree, TextContext};

use crate::page::{Laid, Page, VIEWPORT, attach_shadow, each_node, find, lay_out, parse, r, style};

/// `html` and `body` without the margins the UA stylesheet gives them.
const RESET: &str = "<style>html, body { margin: 0 }</style>";

#[test]
fn auto_width_fills_and_auto_height_sums() {
    let l = lay_out(&format!(
        "{RESET}<div id=outer style='margin: 0 30px 0 20px'>
           <div id=a style='height: 30px'></div>
           <div id=b style='height: 70px; margin-left: 10px'></div>
         </div>"
    ));
    assert_eq!(l.rect("outer"), r(20.0, 0.0, 750.0, 100.0));
    assert_eq!(l.rect("a"), r(20.0, 0.0, 750.0, 30.0));
    assert_eq!(l.rect("b"), r(30.0, 30.0, 740.0, 70.0));
}

#[test]
fn padding_percentages_and_min_max() {
    let l = lay_out(&format!(
        "{RESET}<div id=outer style='width: 400px; padding: 10px 20px'>
           <div id=half style='width: 50%; height: 1px'></div>
           <div id=min style='width: 10%; min-width: 100px; height: 1px'></div>
           <div id=max style='width: 90%; max-width: 150px; height: 1px'></div>
           <div id=border-box style='width: 100px; padding: 5px; box-sizing: border-box'></div>
           <div id=content-box style='width: 100px; padding: 5px'></div>
         </div>"
    ));
    // Padding adds to the content box; percentages resolve against it.
    assert_eq!(l.rect("outer").width, 440.0);
    assert_eq!(l.rect("half"), r(20.0, 10.0, 200.0, 1.0));
    assert_eq!(l.rect("min").width, 100.0);
    assert_eq!(l.rect("max").width, 150.0);
    assert_eq!(l.rect("border-box").width, 100.0);
    assert_eq!(l.rect("content-box").width, 110.0);
}

/// Percentages of the top and bottom padding and border are of the
/// containing block's width too, not its height (CSS 2 § 8.4).
#[test]
fn vertical_padding_percentages_are_of_the_width() {
    let l = lay_out(&format!(
        "{RESET}<div style='width: 200px; height: 50px'>
           <div id=padded style='padding: 10% 0 5%'></div>
         </div>"
    ));
    assert_eq!(l.rect("padded"), r(0.0, 0.0, 200.0, 30.0));
}

#[test]
fn margins_collapse() {
    let l = lay_out(&format!(
        "{RESET}<div id=a style='height: 10px; margin-bottom: 20px'></div>
         <div id=b style='height: 10px; margin-top: 30px'></div>
         <div id=parent style='margin-top: 5px'>
           <div id=child style='height: 10px; margin-top: 40px'></div>
         </div>
         <div id=padded style='padding-top: 1px; margin-top: 5px'>
           <div id=inner style='height: 10px; margin-top: 40px'></div>
         </div>"
    ));
    assert_eq!(l.rect("a").y, 0.0);
    // Adjacent siblings: the larger margin wins.
    assert_eq!(l.rect("b").y, 40.0);
    // Parent and first child: 5px and 40px collapse to 40px, above the
    // parent.
    assert_eq!(l.rect("parent").y, 90.0);
    assert_eq!(l.rect("child").y, 90.0);
    // Padding separates them.
    assert_eq!(l.rect("padded").y, 105.0);
    assert_eq!(l.rect("inner").y, 146.0);
}

#[test]
fn root_margins_do_not_collapse_with_the_viewport() {
    // Nor with its children's (CSS 2.2 §8.3.1): `<body>`'s margin stays
    // inside the root's box, as in Chrome. The empty body's own top and
    // bottom margins collapse through it into one.
    let l = lay_out("<html id=html style='margin: 0'><body id=body style='margin: 25px'>");
    assert_eq!(l.rect("html"), r(0.0, 0.0, 800.0, 25.0));
    assert_eq!(l.rect("body"), r(25.0, 25.0, 750.0, 0.0));
}

#[test]
fn what_generates_no_box() {
    let l = lay_out(&format!(
        "{RESET}<div id=a style='height: 10px'></div>
         <div id=hidden style='display: none; height: 100px'><div id=in-hidden></div></div>
         <span id=inline style='font: 20px/1 Ahem'>X<div id=in-inline style='height: 50px'></div></span>
         <div id=b style='height: 10px'></div>"
    ));
    assert!(!l.rects.contains_key("hidden"));
    assert!(!l.rects.contains_key("in-hidden"));
    // An inline element has no box of its own; the block inside it splits
    // it, and its text goes into an anonymous block before the block.
    assert!(!l.rects.contains_key("inline"));
    assert_eq!(l.rect("in-inline"), r(0.0, 30.0, 800.0, 50.0));
    assert_eq!(l.rect("b").y, 80.0);
}

#[test]
fn document_size_covers_overflow() {
    let l = lay_out(&format!(
        "{RESET}<div style='height: 1000px'></div><div style='width: 1200px; height: 10px'></div>"
    ));
    assert_eq!(l.view.size, VIEWPORT);
    assert_eq!(layout::document_size(&l.view), SizeF::new(1200.0, 1010.0));
    let small = lay_out(&format!("{RESET}<div style='height: 10px'></div>"));
    assert_eq!(layout::document_size(&small.view), VIEWPORT);
}

/// What overflows reaches the document through every box on the way up
/// that doesn't clip it, from where each of them is: a box, a line, and
/// what is in a box with no area of its own. A box with no area reaches
/// nowhere itself, wherever it is.
#[test]
fn document_size_covers_overflow_from_deep_boxes() {
    let nested = |inner: &str| {
        lay_out(&format!(
            "{RESET}<div style='display: flow-root; margin: 100px 0 0 30px; width: 200px; height: 50px'>
               <div style='display: flow-root; margin: 20px 0 0 10px; width: 100px; height: 10px'>{inner}</div>
             </div>"
        ))
    };
    // A box 40px from the left and 120px from the top, through two boxes
    // (each a formatting context: the margins don't collapse through).
    let l = nested("<div style='width: 900px; height: 700px'></div>");
    assert_eq!(layout::document_size(&l.view), SizeF::new(940.0, 820.0));
    // A line, where its box's padding puts it: 43 glyphs of 20px that
    // don't wrap, 30px tall, in a box 5px tall under 40px of padding.
    let l = nested(
        "<div style='font: 20px/30px Ahem; white-space: nowrap; width: 5px; height: 5px;
           padding: 40px 0 0 50px; margin-top: 600px'>
           xxxxxxxxxx xxxxxxxxxx xxxxxxxxxx xxxxxxxxxx</div>",
    );
    assert_eq!(
        layout::document_size(&l.view),
        SizeF::new(40.0 + 50.0 + 860.0, 720.0 + 40.0 + 30.0)
    );
    // Layout containment keeps what overflows as ink overflow.
    let l = nested(
        "<div style='contain: layout; height: 5px'>
           <div style='width: 900px; height: 700px'></div></div>",
    );
    assert_eq!(layout::document_size(&l.view), VIEWPORT);
    // A box with no area holds one that has.
    let l = nested(
        "<div style='width: 0; height: 0; margin-left: 500px'>
           <div style='width: 400px; height: 700px'></div>
         </div>",
    );
    assert_eq!(layout::document_size(&l.view), SizeF::new(940.0, 820.0));
    // One with no area and nothing in it, past the viewport's edges.
    let l = nested("<div style='width: 0; height: 0; margin: 900px 0 0 900px'></div>");
    assert_eq!(layout::document_size(&l.view), VIEWPORT);
    // Flat on one axis, it still reaches along the other.
    let l = nested("<div style='width: 900px; height: 0; margin-top: 700px'></div>");
    assert_eq!(layout::document_size(&l.view), SizeF::new(940.0, 820.0));
}

#[test]
fn borders_take_space() {
    let l = lay_out(&format!(
        "{RESET}<div id=outer style='width: 100px; border: solid; border-width: 1px 2px 3px 4px'>
           <div id=inner style='height: 10px'></div>
         </div>
         <div id=border-box style='width: 100px; height: 50px; border: 10px solid; box-sizing: border-box'></div>
         <div id=no-style style='width: 100px; height: 5px; border-width: 30px'></div>"
    ));
    assert_eq!(l.rect("outer"), r(0.0, 0.0, 106.0, 14.0));
    assert_eq!(l.rect("inner"), r(4.0, 1.0, 100.0, 10.0));
    assert_eq!(l.rect("border-box"), r(0.0, 14.0, 100.0, 50.0));
    // No style, no width.
    assert_eq!(l.rect("no-style"), r(0.0, 64.0, 100.0, 5.0));
}

#[test]
fn overflow_hidden_is_a_block_formatting_context() {
    let l = lay_out(&format!(
        "{RESET}<div id=clip style='overflow: hidden; height: 50px'>
           <div id=child style='margin-top: 20px; height: 500px'></div>
         </div>"
    ));
    // The child's margin stays inside instead of collapsing through.
    assert_eq!(l.rect("clip").y, 0.0);
    assert_eq!(l.rect("child").y, 20.0);
    // And its overflow doesn't grow the document.
    assert_eq!(layout::document_size(&l.view), VIEWPORT);
}

/// `overflow: clip` clips without being a scroll container: no block
/// formatting context of its own, so its child's margin collapses through
/// it (css-overflow 3), but its overflow doesn't grow the document either.
#[test]
fn overflow_clip_is_not_a_block_formatting_context() {
    let l = lay_out(&format!(
        "{RESET}<div id=clip style='overflow: clip; height: 50px'>
           <div id=child style='margin-top: 20px; height: 500px'></div>
         </div>"
    ));
    assert_eq!(l.rect("clip").y, 20.0);
    assert_eq!(l.rect("child").y, 20.0);
    assert_eq!(layout::document_size(&l.view), VIEWPORT);
}

#[test]
fn scrollable_overflow_of_a_scroll_container() {
    // A 100x50 box with 10px padding and a 2px border holds a 300px-high
    // child: from the padding box's top, 10px of padding, the child to
    // 310px, then 10px of end padding.
    let laid = lay_out(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 100px; height: 50px; padding: 10px; border: 2px solid; overflow: auto'>
           <div style='height: 300px'></div>
         </div>",
    );
    let scroller = &laid.view.children[0].fragment.children[0].fragment.children[0].fragment;
    assert_eq!(scroller.size, SizeF::new(124.0, 74.0));
    assert_eq!(
        layout::scrollable_overflow(scroller).size(),
        SizeF::new(120.0, 320.0)
    );
    // Content that fits: just the padding box.
    let laid = lay_out(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 100px; height: 50px; overflow: auto'><div style='height: 10px'></div></div>",
    );
    let scroller = &laid.view.children[0].fragment.children[0].fragment.children[0].fragment;
    assert_eq!(
        layout::scrollable_overflow(scroller).size(),
        SizeF::new(100.0, 50.0)
    );
}

/// How far a box that clips lets what is in it scroll the container around
/// it, in Chrome 159: nowhere past its border box; with an
/// `overflow-clip-margin`, to there; an axis it leaves `visible`, all the way,
/// and the margin does nothing then; nor with layout containment, or if it
/// scrolls itself.
#[test]
fn a_clip_margin_is_how_far_a_boxs_contents_can_be_scrolled_to() {
    let scrolls = |style: &str, child: &str| {
        let laid = lay_out(&format!(
            "<style>html, body {{ margin: 0 }}</style>\
             <div id=o style='overflow: hidden; width: 150px; height: 150px'>\
             <div style='width: 100px; height: 100px; padding: 10px; border: 5px solid; {style}'>\
             <div style='{child}'></div></div></div>"
        ));
        let size = layout::scrollable_overflow(laid.fragment("o")).size();
        (size.width, size.height)
    };
    let big = "width: 300px; height: 400px";
    let margin = "overflow-clip-margin:";
    for (style, expected) in [
        ("", (315.0, 415.0)),
        ("overflow: clip", (150.0, 150.0)),
        ("overflow: clip; M 60px", (185.0, 185.0)),
        ("overflow: clip; M -60px", (150.0, 150.0)),
        ("overflow: clip; M content-box 60px", (175.0, 175.0)),
        ("overflow: clip; M border-box 60px", (190.0, 190.0)),
        ("overflow: clip; M 1000px", (315.0, 415.0)),
        ("overflow-x: clip", (150.0, 415.0)),
        ("overflow-y: clip", (315.0, 150.0)),
        ("overflow-x: clip; M 60px", (150.0, 415.0)),
        ("contain: paint", (150.0, 150.0)),
        ("contain: paint; M 60px", (185.0, 185.0)),
        ("contain: layout; M 60px", (150.0, 150.0)),
        ("contain: layout paint; M 60px", (150.0, 150.0)),
        ("overflow-x: clip; contain: paint; M 60px", (185.0, 185.0)),
        ("overflow: hidden; M 60px", (150.0, 150.0)),
        ("overflow: hidden; contain: paint; M 60px", (150.0, 150.0)),
        ("display: grid; overflow: clip; M 60px", (185.0, 185.0)),
    ] {
        let style = style.replace("M", margin);
        assert_eq!(scrolls(&style, big), expected, "{style}");
    }
    // Only as far as the contents go, with the box itself; above it and left
    // of it, nowhere.
    let style = format!("overflow: clip; {margin} 60px");
    // Contents the clip hides whole count as far as it is.
    let far = "width: 10px; height: 10px; margin: 500px 0 0 500px";
    assert_eq!(scrolls(&style, far), (185.0, 185.0));
    let small = "width: 160px; height: 20px";
    assert_eq!(scrolls(&style, small), (175.0, 150.0));
    let before = "width: 20px; height: 20px; margin: -80px 0 0 -80px";
    assert_eq!(scrolls(&style, before), (150.0, 150.0));
}

/// An axis whose scroll origin is at its end (an `rtl` box's horizontal
/// one, a flex container's reversed axes) has its content overflow toward
/// its start, with the start padding around it, and the scroll origin
/// past it; what is past an axis's start (its end if reversed) can't be
/// scrolled to and isn't counted.
#[test]
fn scrollable_overflow_toward_the_start() {
    let laid = lay_out(
        "<style>html, body { margin: 0 } .s { width: 100px; height: 50px; overflow: auto }
           i { display: block; flex: none; width: 300px; height: 80px }</style>
         <div id=rtl class=s style='direction: rtl; padding: 0 10px'><i></i></div>
         <div id=row class=s style='display: flex; flex-direction: row-reverse'><i></i></div>
         <div id=rtl_row class=s style='display: flex; direction: rtl'><i></i></div>
         <div id=column class=s style='display: flex; flex-direction: column-reverse'><i></i></div>
         <div id=wrap class=s style='display: flex; flex-flow: column wrap-reverse'><i></i></div>
         <div id=ltr class=s><i style='margin-left: -50px'></i></div>
         <div id=rtl_past class=s style='direction: rtl'><i style='width: 50px;
           margin-right: -80px'></i></div>
         <div id=box class=s style='display: -webkit-box; -webkit-box-direction: reverse'><i></i></div>
         <div id=column_padded class=s style='display: flex; flex-direction: column-reverse;
           padding-top: 5px'><i></i></div>
         <div id=rtl_margin class=s style='direction: rtl'><i style='margin-left: 20px'></i></div>
         <div id=column_past class=s style='display: flex; flex-direction: column-reverse'><i
           style='position: relative; top: 100px'></i></div>
         <div id=row_wrap class=s style='display: flex; flex-wrap: wrap-reverse'><i></i></div>
         <div id=column_margin class=s style='display: flex; flex-direction: column-reverse'><i
           style='margin-top: 10px'></i></div>
         <div id=above class=s><i style='position: relative; top: -60px'></i></div>
         <div id=column_deep class=s style='display: flex; flex-direction: column-reverse'><i><i
           style='position: relative; top: -100px; height: 10px'></i></i></div>",
    );
    let overflow = |id: &str| layout::scrollable_overflow(laid.fragment(id));
    let origin = |id: &str| layout::scroll_origin(laid.fragment(id));
    // The child's 300px from 110px left of the content box's right, then
    // the 10px start padding.
    assert_eq!(overflow("rtl"), r(-200.0, 0.0, 320.0, 80.0));
    assert_eq!(origin("rtl"), gfx::PointF::new(200.0, 0.0));
    assert_eq!(overflow("row"), r(-200.0, 0.0, 300.0, 80.0));
    assert_eq!(overflow("rtl_row"), r(-200.0, 0.0, 300.0, 80.0));
    assert_eq!(overflow("column"), r(0.0, -30.0, 300.0, 80.0));
    assert_eq!(origin("column"), gfx::PointF::new(0.0, 30.0));
    assert_eq!(overflow("wrap"), r(-200.0, 0.0, 300.0, 80.0));
    // Past the start, and past an rtl box's end: not counted.
    assert_eq!(overflow("ltr"), r(0.0, 0.0, 250.0, 80.0));
    assert_eq!(origin("ltr"), gfx::PointF::new(0.0, 0.0));
    assert_eq!(overflow("rtl_past"), r(0.0, 0.0, 100.0, 80.0));
    assert_eq!(overflow("box"), r(-200.0, 0.0, 300.0, 80.0));
    // The item from 25px above the padding box (its bottom at the content
    // box's), and the 5px of start padding above it.
    assert_eq!(overflow("column_padded"), r(0.0, -30.0, 300.0, 85.0));
    // A start margin (the left in rtl) is in-flow content too.
    assert_eq!(overflow("rtl_margin"), r(-220.0, 0.0, 320.0, 80.0));
    // Moved down past the end of a reversed axis: not counted.
    assert_eq!(overflow("column_past"), r(0.0, 0.0, 300.0, 50.0));
    // A row wrapped in reverse: its lines from the bottom up.
    assert_eq!(overflow("row_wrap"), r(0.0, -30.0, 300.0, 80.0));
    assert_eq!(overflow("column_margin"), r(0.0, -40.0, 300.0, 90.0));
    // Above the top of an axis from the top: not counted.
    assert_eq!(overflow("above"), r(0.0, 0.0, 300.0, 50.0));
    // What is in the item reaches from where the item is: 100px above it,
    // itself 30px above the padding box.
    assert_eq!(overflow("column_deep"), r(0.0, -130.0, 300.0, 180.0));
}

/// An `rtl` document reaches left of the viewport's origin, its scroll
/// origin past what is there; an `ltr` one's left of it isn't counted, nor
/// an `rtl` one's right of the viewport.
#[test]
fn an_rtl_document_reaches_left() {
    let rtl = lay_out(
        "<html dir=rtl><body style='margin: 0'><div style='width: 2000px; height: 10px'></div>
         <div style='width: 10px; margin-right: -500px'></div>",
    );
    let past = 2000.0 - VIEWPORT.width;
    assert_eq!(
        layout::document_origin(&rtl.view),
        gfx::PointF::new(past, 0.0)
    );
    assert_eq!(
        layout::document_size(&rtl.view),
        SizeF::new(2000.0, VIEWPORT.height)
    );
    // The root element wider than the viewport: placed from its right, as
    // the viewport takes the root's direction.
    let wide = lay_out("<html id=html_root dir=rtl style='width: 2000px'><body style='margin: 0'>");
    assert_eq!(wide.rect("html_root").x, VIEWPORT.width - 2000.0);
    assert_eq!(
        layout::document_origin(&wide.view),
        gfx::PointF::new(1200.0, 0.0)
    );
    let ltr = lay_out(
        "<body style='margin: 0'><div style='width: 2000px; height: 10px; margin-left: -300px'>",
    );
    assert_eq!(
        layout::document_origin(&ltr.view),
        gfx::PointF::new(0.0, 0.0)
    );
    assert_eq!(
        layout::document_size(&ltr.view),
        SizeF::new(1700.0, VIEWPORT.height)
    );
}

/// The end padding goes around the children's margin boxes (Blink's
/// in-flow bounds), not their border boxes: a negative margin takes it in,
/// a positive one adds to it; the border boxes count as they are. A last
/// child's margin that collapsed through its parent is outside it.
#[test]
fn scrollable_overflow_pads_the_margin_boxes() {
    let first = |laid: &Laid| -> Arc<BoxFragment> {
        laid.view.children[0].fragment.children[0].fragment.children[0]
            .fragment
            .clone()
    };
    // 10px of padding around four 20px flex items (whose margins don't
    // collapse), each pulled in by 5px at both ends (40px of content): the last box's border box ends at 55,
    // its margin box at 50, padded to 60; sideways the boxes stick out
    // 7px past the 20px content, padded inside the 60px padding box.
    let negative = "<style>html, body { margin: 0 } #t > div { margin: -5px -7px }
         #t > div > div { width: 20px; height: 20px }</style>
         <div id=t style='display: flex; flex-direction: column; width: 20px; padding: 10px 20px; OVERFLOW'>
           <div><div></div></div><div><div></div></div><div><div></div></div><div><div></div></div>
         </div>";
    for overflow in ["", "overflow: hidden"] {
        let box_ = first(&lay_out(&negative.replace("OVERFLOW", overflow)));
        assert_eq!(box_.size, SizeF::new(60.0, 60.0), "{overflow}");
        assert_eq!(
            layout::scrollable_overflow(&box_).size(),
            SizeF::new(60.0, 60.0),
            "{overflow}"
        );
    }
    // A 30px bottom margin inside a scroll container with 10px of padding:
    // 10 + 100 + 30 + 10.
    let box_ = first(&lay_out(
        "<style>html, body { margin: 0 }</style>
         <div style='height: 50px; padding: 10px; overflow: auto'>
           <div style='height: 100px; margin-bottom: 30px'></div>
         </div>",
    ));
    assert_eq!(layout::scrollable_overflow(&box_).height, 150.0);
    // The child's 20px bottom margin collapses through a block of auto
    // height: the block ends with the child, and so does its overflow.
    // With a bottom padding it stays inside, padded. Past a fixed height,
    // it overflows.
    let collapsing = "<style>html, body { margin: 0 }</style>
         <div style='PADDING'><div style='height: 100px; margin-bottom: 20px'></div></div>";
    let box_ = first(&lay_out(&collapsing.replace("PADDING", "")));
    assert_eq!(box_.size.height, 100.0);
    assert_eq!(layout::scrollable_overflow(&box_).height, 100.0);
    let box_ = first(&lay_out(
        &collapsing.replace("PADDING", "padding-bottom: 5px"),
    ));
    assert_eq!(box_.size.height, 125.0);
    assert_eq!(layout::scrollable_overflow(&box_).height, 125.0);
    // Lines of text are in-flow content too: three 20px lines in 20px.
    let box_ = first(&lay_out(
        "<style>html, body { margin: 0 }</style>
         <div style='width: 40px; height: 20px; padding: 0 5px 5px 0; overflow: auto;
           font: 20px/1 Ahem'>XX XX XX</div>",
    ));
    assert_eq!(
        layout::scrollable_overflow(&box_).size(),
        SizeF::new(45.0, 65.0)
    );
    // A fixed height the child overflows: its margin is in the overflow.
    let box_ = first(&lay_out(&collapsing.replace("PADDING", "height: 50px")));
    assert_eq!(layout::scrollable_overflow(&box_).height, 120.0);
}

/// An absolutely positioned box reaches as far as its border box (and
/// its own margin and the end padding don't count): it isn't in-flow
/// content, which the end padding goes around. An in-flow box after it is
/// padded as before; so is a float, which is in-flow content.
#[test]
fn scrollable_overflow_doesnt_pad_an_absolute_box() {
    let first = |laid: &Laid| -> Arc<BoxFragment> {
        laid.view.children[0].fragment.children[0].fragment.children[0]
            .fragment
            .clone()
    };
    let page = "<style>html, body { margin: 0 }</style>
         <div style='position: relative; width: 100px; height: 50px; padding: 10px; overflow: auto'>
           <div style='height: 20px'></div>
           <div style='position: absolute; top: 300px; left: 150px; width: 10px; height: 10px; margin: 0 7px 7px 0'></div>
           CHILD
         </div>";
    // The absolute box's border box ends at 310 down and 160 across.
    let box_ = first(&lay_out(&page.replace("CHILD", "")));
    assert_eq!(
        layout::scrollable_overflow(&box_).size(),
        SizeF::new(160.0, 310.0)
    );
    // An in-flow box further down: 10 + 20 + 400, padded.
    let box_ = first(&lay_out(
        &page.replace("CHILD", "<div style='height: 400px'></div>"),
    ));
    assert_eq!(layout::scrollable_overflow(&box_).height, 440.0);
    // A float further down too.
    let box_ = first(&lay_out(&page.replace(
        "CHILD",
        "<div style='float: left; width: 10px; height: 400px'></div>",
    )));
    assert_eq!(layout::scrollable_overflow(&box_).height, 440.0);
}

/// A `flow-root` establishes a block formatting context: it holds its
/// floats, and its children's margins don't collapse through it.
#[test]
fn a_flow_root_establishes_a_block_formatting_context() {
    let laid = lay_out(&format!(
        "{RESET}<div id=root style='display: flow-root'><div style='float: left; width: 10px; height: 50px'></div></div>
         <div id=margins style='display: flow-root'><div style='margin-top: 20px; height: 10px'></div></div>"
    ));
    assert_eq!(laid.rect("root").height, 50.0);
    assert_eq!(laid.rect("margins"), r(0.0, 50.0, 800.0, 30.0));
}

#[test]
fn intrinsic_size_keywords_size_a_block_to_its_content() {
    // Ahem: each glyph a 20px square.
    let laid = lay_out(
        "<style>body { margin: 0; font: 20px/1 Ahem }</style>
         <div id=max style='width: max-content'>XX XXX</div>
         <div id=min style='width: min-content'>XX XXX</div>
         <div id=fit style='width: fit-content'>XX XXX</div>
         <div style='width: 100px'><div id=fit-narrow style='width: fit-content'>XX XXX</div></div>
         <div style='width: 100px'><div id=max-wide style='width: max-content'>XX XXX</div></div>
         <div style='width: 30px'><div id=fit-tight style='width: fit-content'>XX XXX</div></div>
         <div id=edges style='width: max-content; padding: 0 5px; border: 1px solid;
           box-sizing: border-box'>XX</div>
         <div id=height style='height: min-content'>XX</div>",
    );
    assert_eq!(laid.rect("max").width, 120.0);
    assert_eq!(laid.rect("min").width, 60.0);
    // As much as there is room for, up to its max-content width.
    assert_eq!(laid.rect("fit").width, 120.0);
    assert_eq!(laid.rect("fit-narrow").width, 100.0);
    assert_eq!(laid.rect("fit-narrow").height, 40.0);
    // No narrower than its min-content width, even past the room.
    assert_eq!(laid.rect("fit-tight").width, 60.0);
    // Its max-content width whatever the room: it overflows.
    assert_eq!(laid.rect("max-wide").width, 120.0);
    // The content's, plus the padding and border.
    assert_eq!(laid.rect("edges").width, 52.0);
    // In the block axis, the keywords are `auto`.
    assert_eq!(laid.rect("height").height, 20.0);
}

#[test]
fn building_clears_the_layout_tree_flags() {
    let (mut dom, document) = parse("<!doctype html><div><p>a<b>b</b></p></div>", false);
    let (token, _) = style(&mut dom, &document);
    let flagged = |dom: &Dom| {
        dom.read(|cx| {
            let mut flagged = 0;
            each_node(cx, document.get(cx.gc), &mut |node| {
                flagged += usize::from(
                    cx.kind(node) == NodeKind::Element && !cx.layout_tree_flags(node).is_clean(),
                );
            });
            flagged
        })
    };
    assert!(flagged(&dom) > 0, "the parser's insertions flag them");
    dom.read(|cx| {
        BoxTree::build(
            cx,
            &token,
            document.get(cx.gc),
            &mut TextContext::new(true),
            1.0,
        )
    });
    assert_eq!(flagged(&dom), 0);
}

#[test]
fn a_body_under_another_root_isnt_the_body() {
    let mut page = Page::build_with(
        "<!doctype html><body id=b style='overflow: hidden'>a",
        |cx, document| {
            let html = cx
                .first_child(document)
                .and_then(|doctype| cx.next_sibling(doctype));
            let html = html.expect("the root element");
            let body = cx.last_child(html).expect("the body");
            let root = cx.create_element(document, crate::page::html("div"));
            cx.remove(html);
            cx.append_child(document, root).unwrap();
            cx.append_child(root, body).unwrap();
        },
    );
    assert_eq!(
        page.tree.viewport_overflow(),
        (Overflow::Visible, Overflow::Visible)
    );
    let laid = page.lay_out();
    let view = &laid.view;
    let root = &view.children[0].fragment;
    let body = &root.children[0].fragment;
    assert_eq!(body.node, Some(laid.node("b")));
    assert_eq!(body.role, layout::BoxRole::Other, "{}", view.dump());
}

/// Sizing keywords (`min-content`, `max-content`, `fit-content(<lp>)`,
/// `stretch`, `-webkit-fill-available`) across blocks, inline formatting
/// contexts, floats, abspos, flexbox, and grid.
#[test]
fn sizing_keywords_on_blocks_flex_grid_abspos_and_floats() {
    let l = lay_out(&format!(
        "{RESET}<style>div {{ font: 20px/1 Ahem }}</style>
         <div style='width: 300px'>
           <div id=fit-block style='width: fit-content(80px)'>XX XXX X</div>
           <div id=fit-short style='width: fit-content(150px); text-align: right'>X</div>
           <div id=fit-pct style='width: fit-content(50%)'>XX XXX XX XXX</div>
           <div id=min-max style='width: 20px; min-width: max-content'>XX XXX</div>
           <div id=max-min style='width: 250px; max-width: min-content'>XX XXX</div>
           <div id=stretch style='width: stretch; margin: 0 15px 0 25px; height: 10px'></div>
           <div id=webkit-stretch style='width: -webkit-fill-available; margin: 0 10px; height: 10px'></div>
           <div id=float-max style='float: left; max-width: min-content'>XX XXX</div>
         </div>
         <div style='clear: both; width: 200px; height: 120px; padding: 1px 0; position: relative'>
           <div id=min-h-stretch style='min-height: stretch; margin: 10px 0'>X</div>
           <div id=abs-fit style='position: absolute; top: 0; left: 0; width: 180px; max-width: fit-content(80px)'>XX XXX X</div>
         </div>
         <div style='width: 200px; height: 120px'>
           <div id=max-h-min style='height: 100px; max-height: min-content'>X</div>
         </div>
         <div style='display: flex; width: 50px'>
           <div id=flex-min style='overflow: hidden; min-width: min-content; width: 10px'>XXX X</div>
         </div>
         <div style='display: flex; flex-direction: column; width: 200px; min-height: 100px'>
           <div id=flex-indef-min style='min-height: stretch; flex-basis: 0'>XX</div>
         </div>
         <div style='display: grid; width: 300px; grid-template-columns: auto'>
           <div id=grid-fit style='width: 250px; max-width: fit-content(80px)'>XX XXX X</div>
         </div>"
    ));
    // `XX`(40) `XXX`(60) `X`(20): min=60, max=160; fit-content(80px) wraps at 80px.
    assert_eq!(l.rect("fit-block").size(), SizeF::new(80.0, 60.0));
    assert_eq!(l.rect("fit-short").size(), SizeF::new(20.0, 20.0));
    assert_eq!(l.fragment("fit-short").lines[0].runs[0].x, 0.0);
    assert_eq!(l.rect("fit-pct").width, 150.0);
    assert_eq!(l.rect("min-max").width, 120.0);
    assert_eq!(l.rect("max-min").size(), SizeF::new(60.0, 40.0));
    assert_eq!(l.rect("stretch").width, 260.0);
    assert_eq!(l.rect("webkit-stretch").width, 280.0);
    assert_eq!(l.rect("float-max").size(), SizeF::new(60.0, 40.0));
    assert_eq!(l.rect("min-h-stretch").height, 100.0);
    assert_eq!(l.rect("abs-fit").width, 80.0);
    assert_eq!(l.rect("max-h-min").height, 20.0);
    assert_eq!(l.rect("flex-min").width, 60.0);
    assert_eq!(l.rect("flex-indef-min").height, 0.0);
    assert_eq!(l.rect("grid-fit").width, 80.0);
}

/// `aspect-ratio` across blocks (content-box, border-box, `auto <ratio>`
/// forced content-box, CSS Sizing 4 §4.3 automatic minimum height), floats,
/// abspos shrink-to-fit / stretched content-box, degenerate ratios, and
/// dynamic style updates.
#[test]
fn aspect_ratio_blocks_oof_and_auto_min_height() {
    let mut page = Page::new(&format!(
        "{RESET}
         <div style='width: 240px'>
           <div id=cb-stretch style='padding: 20px; aspect-ratio: 2 / 1'></div>
           <div id=bb-plain style='width: 100px; border: 20px solid; box-sizing: border-box; aspect-ratio: 2 / 1'></div>
           <div id=bb-auto style='width: 100px; border: 20px solid; box-sizing: border-box; aspect-ratio: auto 2 / 1'></div>
           <div id=min-vis style='width: 100px; aspect-ratio: 2 / 1'><div style='height: 120px'></div></div>
           <div id=min-hid style='width: 100px; aspect-ratio: 2 / 1; overflow: hidden'><div style='height: 120px'></div></div>
           <div id=min-zero style='width: 100px; min-height: 0; aspect-ratio: 2 / 1'><div style='height: 120px'></div></div>
           <div id=min-cap style='width: 100px; max-height: 80px; aspect-ratio: 2 / 1'><div style='height: 120px'></div></div>
           <div id=float-stf style='float: left; aspect-ratio: 1 / 1'><div style='width: 90px'></div></div>
           <div id=degen style='clear: both; width: 100px; aspect-ratio: 0 / 1'></div>
           <div id=dyn style='width: 100px; aspect-ratio: 2 / 1'></div>
         </div>
         <div style='position: relative; width: 240px; height: 240px'>
           <div id=abs-cb style='position: absolute; left: 0; right: 0; padding: 20px; aspect-ratio: 2 / 1'></div>
           <div id=abs-stf style='position: absolute; aspect-ratio: 1 / 1'><div style='width: 75px'></div></div>
         </div>"
    ));
    let l = page.lay_out();
    assert_eq!(l.rect("cb-stretch").size(), SizeF::new(240.0, 140.0));
    assert_eq!(l.rect("bb-plain").size(), SizeF::new(100.0, 50.0));
    assert_eq!(l.rect("bb-auto").size(), SizeF::new(100.0, 70.0));
    assert_eq!(l.rect("min-vis").size(), SizeF::new(100.0, 120.0));
    assert_eq!(l.rect("min-hid").size(), SizeF::new(100.0, 50.0));
    assert_eq!(l.rect("min-zero").size(), SizeF::new(100.0, 50.0));
    assert_eq!(l.rect("min-cap").size(), SizeF::new(100.0, 80.0));
    assert_eq!(l.rect("float-stf").size(), SizeF::new(90.0, 90.0));
    assert_eq!(l.rect("degen").size(), SizeF::new(100.0, 0.0));
    assert_eq!(l.rect("dyn").size(), SizeF::new(100.0, 50.0));
    assert_eq!(l.rect("abs-cb").size(), SizeF::new(240.0, 140.0));
    assert_eq!(l.rect("abs-stf").size(), SizeF::new(75.0, 75.0));

    // Mutating `aspect-ratio` triggers relayout through `StyleDifference`.
    page.change(|cx, document| {
        cx.set_attribute(
            crate::page::find(cx, document, "dyn"),
            "style",
            "width: 100px; aspect-ratio: 1 / 1",
        );
    });
    let updated = page.lay_out();
    assert_eq!(updated.rect("dyn").size(), SizeF::new(100.0, 100.0));
}

#[test]
fn contain_intrinsic_size_blocks_grids_replaced_and_bounds() {
    let mut page = Page::new(&format!(
        "{RESET}
         <div id=wrap style='width: max-content; border: 1px solid black'>
           <div id=empty style='contain: size; contain-intrinsic-size: 111px 222px'></div>
         </div>
         <div id=clamped style='display: inline-block; contain: size; padding: 10px; box-sizing: border-box; contain-intrinsic-size: 100px 80px; max-width: 90px; min-height: 120px'></div>
         <div id=clamped-h style='contain: size; contain-intrinsic-height: 80px; max-height: 50px'></div>
         <div id=floor style='display: inline-block; contain: size; padding: 10px; box-sizing: border-box; contain-intrinsic-size: 100px 80px; max-width: 10px'></div>
         <div id=floor-h style='contain: size; padding: 10px; box-sizing: border-box; contain-intrinsic-height: 80px; max-height: 10px'></div>
         <div id=overflow style='display: inline-block; contain: size; contain-intrinsic-size: 50px 60px'>
           <div style='width: 300px; height: 400px'></div>
         </div>
         <div id=inline-only style='display: inline-block; contain: inline-size; contain-intrinsic-size: 100px 50px'>
           <div style='width: 40px; height: 20px'></div>
         </div>
         <div id=auto-fb style='display: inline-block; contain: size; contain-intrinsic-size: auto 70px auto 90px'></div>
         <div id=auto-none style='display: inline-block; contain: size; contain-intrinsic-size: auto none'>
           <div style='width: 40px; height: 20px'></div>
         </div>
         <div id=grid-fr style='display: grid; width: max-content; contain: size; contain-intrinsic-size: 70px 90px; grid-template: 1fr 2fr / 3fr 4fr'>
           <div id=g0></div><div id=g1></div><div id=g2></div><div id=g3></div>
         </div>
         <div id=grid-def style='display: grid; width: max-content; contain: size; contain-intrinsic-size: 200px 300px; grid-template: 50px / 60px'>
           <div></div>
         </div>
         <div id=grid-none style='display: grid; width: max-content; contain: size; contain-intrinsic-size: none; grid-template: 50px / 60px'>
           <div></div>
         </div>
         <div style='width: 100px'>
           <div id=with-ar style='contain: size; aspect-ratio: 2 / 1; contain-intrinsic-size: 50px 80px'></div>
         </div>
         <canvas id=cv-block width=60 height=60 style='display: block; contain: size; aspect-ratio: auto; contain-intrinsic-size: 50px 100px; width: 100px'></canvas>
         <div style='display: flex'>
           <canvas id=cv-flex width=60 height=60 style='min-width: 0; contain: size; aspect-ratio: auto; contain-intrinsic-size: 50px 100px; width: 100px'></canvas>
         </div>
         <canvas id=cv-inline width=60 height=60 style='contain: inline-size; contain-intrinsic-width: 90px'></canvas>
         <canvas id=cv-minmax width=60 height=60 style='contain: size; contain-intrinsic-size: 50px 80px; width: 120px; max-width: min-content; height: 20px; min-height: max-content'></canvas>
         <div id=dyn style='display: inline-block; contain: size; contain-intrinsic-size: 40px 50px'></div>",
    ));
    let l = page.lay_out();
    assert_eq!(l.rect("empty").size(), SizeF::new(111.0, 222.0));
    // Non-zero intrinsic height prevents margins collapsing through the empty block.
    assert_eq!(l.rect("wrap").size(), SizeF::new(113.0, 224.0));
    assert_eq!(l.rect("clamped").size(), SizeF::new(90.0, 120.0));
    assert_eq!(l.rect("clamped-h").height, 50.0);
    assert_eq!(l.rect("floor").size(), SizeF::new(20.0, 100.0));
    assert_eq!(l.rect("floor-h").height, 20.0);
    assert_eq!(l.rect("overflow").size(), SizeF::new(50.0, 60.0));
    assert_eq!(l.rect("inline-only").size(), SizeF::new(100.0, 20.0));
    assert_eq!(l.rect("auto-fb").size(), SizeF::new(70.0, 90.0));
    assert_eq!(l.rect("auto-none").size(), SizeF::new(0.0, 0.0));
    assert_eq!(l.rect("grid-fr").size(), SizeF::new(70.0, 90.0));
    assert_eq!(l.rect("g0").size(), SizeF::new(30.0, 30.0));
    assert_eq!(l.rect("g3").size(), SizeF::new(40.0, 60.0));
    assert_eq!(l.rect("grid-def").size(), SizeF::new(200.0, 300.0));
    assert_eq!(l.rect("grid-none").size(), SizeF::new(60.0, 50.0));
    assert_eq!(l.rect("with-ar").size(), SizeF::new(100.0, 50.0));
    assert_eq!(l.rect("cv-block").size(), SizeF::new(100.0, 100.0));
    assert_eq!(l.rect("cv-flex").size(), SizeF::new(100.0, 100.0));
    assert_eq!(l.rect("cv-inline").size(), SizeF::new(90.0, 60.0));
    assert_eq!(l.rect("cv-minmax").size(), SizeF::new(50.0, 80.0));
    assert_eq!(l.rect("dyn").size(), SizeF::new(40.0, 50.0));

    // Mutating `contain-intrinsic-size` invalidates layout via `rare_layout_equal`.
    page.change(|cx, document| {
        cx.set_attribute(
            crate::page::find(cx, document, "dyn"),
            "style",
            "display: inline-block; contain: size; contain-intrinsic-size: 85px 95px",
        );
    });
    let updated = page.lay_out();
    assert_eq!(updated.rect("dyn").size(), SizeF::new(85.0, 95.0));
}

/// A block container's `justify-items` is for its child elements: text next
/// to one, in an anonymous block, still starts at its left and wraps at its
/// width, and a block in an inline element fills it, also once that element
/// was no inline one; its own `justify-self` counts.
#[test]
fn justify_items_is_for_child_elements_only() {
    let mut page = Page::new(
        "<style>body { margin: 0; font: 20px/1 Ahem } #c { width: 200px; justify-items: right }
           i { display: block; height: 10px }</style>
         <div id=c><i id=child style='min-width: 50px'></i><b id=text style='display: inline-block'>XX</b><i></i>
           <span id=span><i id=inside style='min-width: 50px'></i>
             <i id=own style='width: 30px; justify-self: center'></i></span></div>",
    );
    let edges = |page: &mut Page, id: &str| {
        let rect = page.lay_out().rect(id);
        (rect.x, rect.x + rect.width)
    };
    assert_eq!(edges(&mut page, "child"), (150.0, 200.0));
    assert_eq!(edges(&mut page, "text"), (0.0, 40.0));
    assert_eq!(edges(&mut page, "inside"), (0.0, 200.0));
    assert_eq!(edges(&mut page, "own"), (85.0, 115.0));
    for (display, inside) in [("contents", (150.0, 200.0)), ("inline", (0.0, 200.0))] {
        page.change(|cx, document| {
            cx.set_attribute(
                find(cx, document, "span"),
                "style",
                &format!("display: {display}"),
            )
        });
        page.check();
        assert_eq!(edges(&mut page, "inside"), inside, "{display}");
    }
    page.change(|cx, document| {
        cx.set_attribute(find(cx, document, "inside"), "style", "min-width: 60px")
    });
    page.check();
    assert_eq!(edges(&mut page, "inside"), (0.0, 200.0));
}

/// An element that goes from a slot in an inline element to one that isn't,
/// and back, goes by the `justify-items` around it in the latter only.
#[test]
fn justify_items_follows_an_element_between_slots() {
    let mut page = Page::new(
        "<style>body { margin: 0 } #host { width: 200px; justify-items: right }
           #light { display: block; height: 10px; min-width: 50px }</style>
         <div id=host><i id=light slot=in></i></div>",
    );
    page.change(|cx, document| {
        let host = find(cx, document, "host");
        attach_shadow(
            cx,
            host,
            "<b><slot name=in></slot></b><slot name=out></slot>",
        );
    });
    let mut x = |slot: &str| {
        page.change(|cx, document| cx.set_attribute(find(cx, document, "light"), "slot", slot));
        page.check();
        page.lay_out().rect("light").x
    };
    assert_eq!(x("in"), 0.0);
    assert_eq!(x("out"), 150.0);
    assert_eq!(x("in"), 0.0);
    assert_eq!(x("out"), 150.0);
}

/// A block container's content that overflows it starts at its start unless
/// `unsafe` says otherwise, where a flex or grid container's goes both ways
/// (css-align 3 § 4.4.1.3 and § 5.1.1).
#[test]
fn a_blocks_content_is_aligned_safely() {
    let at = |container: &str, height: f32| {
        let laid = lay_out(&format!(
            "{RESET}<div style='width: 100px; height: 100px; {container}'>
               <p id=i style='margin: 0; height: {height}px'></p></div>"
        ));
        laid.rect("i").y
    };
    for (container, overflowing, fitting) in [
        ("align-content: center", 0.0, 30.0),
        ("align-content: end", 0.0, 60.0),
        ("align-content: flex-end", 0.0, 60.0),
        ("align-content: safe center", 0.0, 30.0),
        ("align-content: unsafe center", -20.0, 30.0),
        ("align-content: unsafe end", -40.0, 60.0),
        ("align-content: center; overflow: hidden", 0.0, 30.0),
        ("align-content: center; display: flow-root", 0.0, 30.0),
        ("align-content: center; display: inline-block", 0.0, 30.0),
        ("align-content: center; display: list-item", 0.0, 30.0),
        (
            "align-content: center; display: grid; grid-template-rows: max-content",
            -20.0,
            30.0,
        ),
        (
            "align-content: center; display: flex; flex-wrap: wrap",
            -20.0,
            30.0,
        ),
    ] {
        assert_eq!(at(container, 140.0), overflowing, "{container}");
        assert_eq!(at(container, 40.0), fitting, "{container}");
    }
}
