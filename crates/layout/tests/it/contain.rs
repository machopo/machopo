//! `contain`: size containment's sizes, layout containment's baseline and
//! formatting context, the containing blocks `transform` and containment
//! make, and which fixed boxes are fixed to the viewport.

use gfx::{PointF, RectF, SizeF};

use crate::page::{Page, find, has_fragment, lay_out};

const AHEM: &str = "<style>body { margin: 0; font: 20px/1 Ahem }</style>";

/// Size containment: what is in the box counts for nothing in its size. A
/// shrink-to-fit box is as wide as its padding and border, any box with an
/// `auto` height as tall; what it holds is laid out, overflowing. A size
/// or `min-*` of its own holds, and a block in flow keeps its width.
/// `inline-size` contains the width only; tables don't take it.
#[test]
fn size_containment() {
    let laid = lay_out(&format!(
        "{AHEM}<div><span id=a style='display: inline-block; contain: size; padding: 5px'>XX XX</span></div>
         <div id=b style='contain: size'>XX XX</div>
         <div id=c style='contain: size; height: 30px; width: 50px'>XX</div>
         <div id=d style='contain: size; min-height: 15px; box-sizing: border-box; padding: 2px'>XX</div>
         <div><span id=e style='display: inline-block; contain: inline-size'>XX XX</span></div>
         <div style='display: flex; flex-direction: column; align-items: start'><div id=f style='contain: size'>XX</div></div>
         <div><span id=g style='display: inline-table; contain: size'><span style='display: table-cell'>XX</span></span></div>
         <canvas id=h style='contain: size'></canvas><canvas id=i style='contain: size; width: 30px'></canvas>
         <canvas id=j style='contain: inline-size'></canvas><canvas id=k style='contain: inline-size; height: 50px'></canvas>
         <div><span id=l style='display: inline-block; contain: size; width: 30px; height: 20px'>XX XX</span></div>"
    ));
    assert_eq!(laid.rect("a").size(), SizeF::new(10.0, 10.0));
    assert_eq!(laid.rect("b").size(), SizeF::new(800.0, 0.0));
    assert_eq!(laid.rect("c").size(), SizeF::new(50.0, 30.0));
    assert_eq!(laid.rect("d").height, 15.0);
    // As tall as its text broken at width 0: a line a word.
    assert_eq!(laid.rect("e").size(), SizeF::new(0.0, 40.0));
    assert_eq!(laid.rect("f").size(), SizeF::new(0.0, 0.0));
    assert_eq!(laid.rect("g").size(), SizeF::new(40.0, 20.0));
    // A replaced element has no natural size or ratio.
    assert_eq!(laid.rect("h").size(), SizeF::new(0.0, 0.0));
    assert_eq!(laid.rect("i").size(), SizeF::new(30.0, 0.0));
    // With inline-size containment, no natural width, nor a ratio to
    // take one from its height.
    assert_eq!(laid.rect("j").size(), SizeF::new(0.0, 150.0));
    assert_eq!(laid.rect("k").size(), SizeF::new(0.0, 50.0));
    // Its own size, given as an atomic inline's isn't.
    assert_eq!(laid.rect("l").size(), SizeF::new(30.0, 20.0));
}

/// What `min-content` and the like are of a contained box: nothing, or its
/// `contain-intrinsic-size`, whatever size of its own it has.
#[test]
fn size_containments_content_sizes() {
    let laid = lay_out(&format!(
        "{AHEM}<style>div {{ min-width: min-content; min-height: min-content; width: 5px; height: 1px }}</style>
         <div id=a style='contain: size'>XX XX</div>
         <div id=b style='contain: inline-size'>XX XX</div>
         <div id=c style='contain: size; contain-intrinsic-size: 30px 40px'>XX XX</div>
         <div id=d style='contain: size; display: grid; contain-intrinsic-size: 30px 40px'>XX XX</div>
         <div id=e style='contain: size; display: grid; grid: 15px / 25px'>XX XX</div>
         <div id=f>XX XX</div>
         <div id=g style='contain: size'><p style='width: 40px; height: 20px'></p></div>"
    ));
    assert_eq!(laid.rect("a").size(), SizeF::new(5.0, 1.0));
    assert_eq!(laid.rect("b").size(), SizeF::new(5.0, 40.0));
    assert_eq!(laid.rect("c").size(), SizeF::new(30.0, 40.0));
    assert_eq!(laid.rect("d").size(), SizeF::new(30.0, 40.0));
    assert_eq!(laid.rect("e").size(), SizeF::new(25.0, 15.0));
    assert_eq!(laid.rect("f").size(), SizeF::new(40.0, 40.0));
    assert_eq!(laid.rect("g").size(), SizeF::new(5.0, 1.0));
}

/// Layout containment: the box has no baseline, so an inline-block's is
/// its bottom margin edge, and one around it takes its baseline from the
/// line before; it holds its floats (an independent formatting context).
#[test]
fn layout_containment() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=line>X<span id=a style='display: inline-block; contain: layout; height: 40px'>X</span></div>
         <div id=b style='contain: layout'><div style='float: left; width: 10px; height: 50px'></div></div>
         <div id=line2><span style='display: inline-block; height: 100px'></span><span id=c style='display: inline-block'>X<div style='contain: layout'>X</div></span></div>"
    ));
    // `c`'s baseline is its first line's (16 down), on the line's, which
    // the empty inline-block before it puts 100 down.
    assert_eq!(laid.rect("c").y, laid.rect("line2").y + 84.0);
    // The inline-block's bottom on the line's baseline: the line is 40 +
    // the descent tall, the `X` before it 40 - 16 down.
    assert_eq!(laid.rect("a").y, 0.0);
    assert_eq!(laid.rect("line").height, 44.0);
    assert_eq!(laid.rect("b").height, 50.0);
}

/// A box with a `transform`, or layout or paint containment, is the
/// containing block of the absolute and fixed boxes in it, static or not;
/// a fixed box no box around contains is fixed to the viewport.
#[test]
fn containing_blocks_for_out_of_flow_boxes() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='margin-top: 50px; height: 10px; transform: translateX(0)'><div id=a style='position: absolute; top: 0'>X</div><div id=b style='position: fixed; top: 0'>X</div></div>
         <div style='margin-top: 50px; height: 10px; contain: paint'><div id=c style='position: fixed; top: 0'>X</div></div>
         <div style='margin-top: 50px; height: 10px; contain: layout'><div id=d style='position: absolute; top: 0'>X</div></div>
         <div style='margin-top: 50px; height: 10px; contain: style size'><div id=e style='position: fixed; top: 0'>X</div></div>
         <table style='margin-top: 50px'><tr style='contain: paint'><td><div id=f style='position: fixed; top: 0'>X</div></td></tr></table>
         <div style='margin-top: 50px; height: 10px; filter: opacity(1)'><div id=g style='position: fixed; top: 0'>X</div></div>"
    ));
    assert_eq!(laid.rect("a").y, 50.0);
    assert_eq!(laid.rect("b").y, 50.0);
    assert_eq!(laid.rect("c").y, 110.0);
    assert_eq!(laid.rect("d").y, 170.0);
    // Style and size containment contain neither.
    assert_eq!(laid.rect("e").y, 0.0);
    let fixed = |id: &str| laid.fragment(id).fixed_to_viewport;
    assert!(!fixed("b"));
    assert!(!fixed("c"));
    assert!(fixed("e"));
    // Nor does a row's, which doesn't apply.
    assert_eq!(laid.rect("f").y, 0.0);
    assert!(fixed("f"));
    // A filter contains them (filter-effects 1), a no-op one too.
    assert!(!fixed("g"));
}

/// The root element's filter contains no out-of-flow box (Blink's
/// `ComputeIsFixedContainer` leaves out the document element).
#[test]
fn a_filtered_root_contains_nothing() {
    let laid = lay_out(
        "<html style='filter: blur(1px)'><body style='margin: 0'>
         <div style='height: 50px'></div><div id=f style='position: fixed; top: 10px'>X</div>",
    );
    assert!(laid.fragment("f").fixed_to_viewport);
    assert_eq!(laid.rect("f").y, 10.0);
}

/// Non-`none` `backdrop-filter` contains absolute and fixed descendants unless
/// it is set on the document root element (filter-effects 2).
#[test]
fn backdrop_filter_contains_out_of_flow_except_root() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='margin-top: 50px; height: 10px; backdrop-filter: opacity(1)'>
          <div id=a style='position: absolute; top: 0'>X</div>
          <div id=f style='position: fixed; top: 0'>X</div>
         </div>
         <div style='margin-top: 50px; height: 10px; backdrop-filter: none'>
          <div id=n style='position: fixed; top: 0'>X</div>
         </div>"
    ));
    assert_eq!(laid.rect("a").y, 50.0);
    assert_eq!(laid.rect("f").y, 50.0);
    assert!(!laid.fragment("f").fixed_to_viewport);
    assert_eq!(laid.rect("n").y, 0.0);
    assert!(laid.fragment("n").fixed_to_viewport);

    let root = lay_out(
        "<html style='backdrop-filter: blur(1px)'><body style='margin: 0'>
         <div style='height: 50px'></div><div id=f style='position: fixed; top: 10px'>X</div>",
    );
    assert!(root.fragment("f").fixed_to_viewport);
    assert_eq!(root.rect("f").y, 10.0);
}

/// `will-change` contains the out-of-flow boxes that the property it names
/// would (css-will-change 1): `position` the absolute ones only.
#[test]
fn will_change_contains_what_its_property_would() {
    for (value, absolute, fixed) in [
        ("transform", true, true),
        ("perspective", true, true),
        ("offset-path", true, true),
        ("backdrop-filter", true, true),
        ("contain", true, true),
        ("color, position", true, false),
        ("opacity", false, false),
        ("top, z-index", false, false),
        ("contents", false, false),
    ] {
        let laid = lay_out(&format!(
            "{AHEM}<div style='margin-top: 50px; height: 10px; will-change: {value}'><div>
              <div id=a style='position: absolute; top: 0'>X</div>
              <div id=f style='position: fixed; top: 0'>X</div>
             </div></div>"
        ));
        let y = |contained| if contained { 50.0 } else { 0.0 };
        assert_eq!(laid.rect("a").y, y(absolute), "{value}");
        assert_eq!(laid.rect("f").y, y(fixed), "{value}");
        assert_eq!(laid.fragment("f").fixed_to_viewport, !fixed, "{value}");
    }
    // The root element's filter contains none; its transform does.
    for (value, fixed_to_viewport) in [("filter", true), ("transform", false)] {
        let laid = lay_out(&format!(
            "<html style='will-change: {value}'><body style='margin: 0'>
             <div style='height: 50px'></div><div id=f style='position: fixed; top: 10px'>X</div>"
        ));
        assert_eq!(
            laid.fragment("f").fixed_to_viewport,
            fixed_to_viewport,
            "{value}"
        );
    }
}

/// What paint containment clips, and a fixed box fixed to the viewport,
/// reach nowhere in the document's size; a fixed box a box around
/// contains does, there and in a scroll container's overflow; and that
/// one's rect is moved by the page's scroll, the other's not.
#[test]
fn contained_overflow_and_fixed_boxes() {
    let laid = lay_out(
        "<style>body { margin: 0 }</style>
         <div style='contain: paint; height: 10px'><div style='height: 3000px'></div></div>
         <div style='transform: translate(0); height: 10px'><div id=c style='position: fixed; top: 2000px; height: 10px'></div></div>
         <div id=v style='position: fixed; top: 5000px; height: 10px'></div>
         <div id=s style='overflow: auto; height: 100px; transform: translate(0)'><div style='position: fixed; top: 500px; height: 10px'></div></div>",
    );
    assert_eq!(layout::document_size(&laid.view).height, 2020.0);
    // A scroll container that contains a fixed box scrolls to it.
    assert_eq!(
        layout::scrollable_overflow(laid.fragment("s")).height,
        510.0
    );
    let top = |id: &str| {
        let scrolled = PointF::new(0.0, 100.0);
        let (none, node) = (Default::default(), laid.node(id));
        layout::client_rects(&laid.view, scrolled, &none, &Default::default(), node)[0].y
    };
    assert_eq!((top("c"), top("v")), (1910.0, 5000.0));
}

/// The page's scroll moves every box, line and text in the viewport but
/// those in a box fixed to it, across as down, in every query script has;
/// a rect keeps its size however far it is scrolled.
#[test]
fn the_pages_scroll_moves_what_isnt_in_a_fixed_box() {
    let mut page = Page::new(&format!(
        "{AHEM}<style>#b::before, #n::before {{ content: ''; display: block; height: 5px }}
           #i::after, #ni::after {{ content: 'Y' }}</style>
         <div id=f style='position: fixed; left: 10px; top: 10px; width: 100px'><div id=b style='height: 20.3px'></div><span id=i>X X</span><div id=a style='position: absolute; top: 90px; height: 5px'></div><div id=in_f style='position: fixed; top: 200px'><div id=deep style='height: 5px'></div></div></div>
         <table id=t style='position: fixed; top: 300px'><tr><td id=cell>X</td></tr></table>
         <div id=n style='margin-top: 0.3px; height: 20.3px'></div>
         <div><span id=ni>X X</span></div>
         <div style='transform: translate(3px)'><div id=c style='position: fixed'><div id=in_c style='height: 5px'></div></div></div>"
    ));
    let view = page.lay_out().view;
    // Far enough that adding it to each corner would round a rect's size.
    let by = PointF::new(30.0, 1_000_000.0);
    let zero = PointF::new(0.0, 0.0);
    let (none, unstuck) = (layout::ScrollOffsets::default(), Default::default());
    let texts = page.read(|cx, document| {
        ["i", "ni"].map(|id| {
            let span = crate::page::find(cx, document, id);
            let mut text = cx.first_child(span).expect("its text");
            while cx.kind(text) != dom::NodeKind::Text {
                text = cx.next_sibling(text).expect("its text");
            }
            cx.node_id(text)
        })
    });
    for (id, fixed) in [
        ("f", true),
        ("b", true),
        ("i", true),
        ("a", true),
        ("in_f", true),
        ("deep", true),
        ("t", true),
        ("cell", true),
        ("n", false),
        ("ni", false),
        ("c", false),
        ("in_c", false),
    ] {
        let node = page.id(id);
        let moved = if fixed { zero } else { by };
        let point = |p: PointF| PointF::new(p.x - moved.x, p.y - moved.y);
        let rect = |r: RectF| r.offset(-moved.x, -moved.y);

        let rects = |at| layout::client_rects(&view, at, &none, &unstuck, node);
        assert!(!rects(zero).is_empty(), "#{id}");
        let expected: Vec<_> = rects(zero).into_iter().map(rect).collect();
        assert_eq!(rects(by), expected, "#{id}'s rects");

        let quads = |at| layout::border_quads(&view, at, &none, &unstuck, node);
        let expected: Vec<_> = quads(zero).into_iter().map(|q| q.map(point)).collect();
        assert_eq!(quads(by), expected, "#{id}'s quads");

        for pseudo in [
            None,
            Some(computed_style::PseudoId::Before),
            Some(computed_style::PseudoId::After),
        ] {
            let model = |at| match pseudo {
                None => layout::box_quads(&view, at, &none, &unstuck, node),
                _ => layout::pseudo_box_quads(&view, at, &none, &unstuck, node, pseudo),
            };
            let has = matches!(
                (id, pseudo),
                (_, None)
                    | ("b" | "n", Some(computed_style::PseudoId::Before))
                    | ("i" | "ni", Some(computed_style::PseudoId::After))
            );
            assert_eq!(model(zero).is_some(), has, "#{id}'s {pseudo:?}");
            if pseudo.is_none() {
                // Each has one box or line, only translated.
                let (border, first) = (model(zero).expect("its box").border, rects(zero)[0]);
                assert_eq!(border[0], PointF::new(first.x, first.y), "#{id}'s place");
            }
            let expected = model(zero).map(|q| layout::BoxQuads {
                content: q.content.map(point),
                padding: q.padding.map(point),
                border: q.border.map(point),
                margin: q.margin.map(point),
            });
            assert_eq!(model(by), expected, "#{id}'s {pseudo:?} box model");
        }
    }
    for (text, moved) in texts.into_iter().zip([zero, by]) {
        // Two of them, and a caret at the end.
        for (start, end) in [(0, 3), (3, 3)] {
            let rects = |at| layout::text_rects(&view, at, &none, &unstuck, text, start, end);
            assert!(!rects(zero).is_empty());
            let expected: Vec<_> = rects(zero)
                .into_iter()
                .map(|rect| rect.offset(-moved.x, -moved.y))
                .collect();
            assert_eq!(rects(by), expected, "{start}..{end}");
        }
    }
}

/// A fixed root element is fixed to the viewport, with all in it; the
/// root element's transform contains fixed boxes, which the page scrolls.
#[test]
fn the_pages_scroll_and_the_root_element() {
    for (root, top) in [
        ("position: fixed", 10.0),
        ("transform: translate(0)", -90.0),
    ] {
        let laid = lay_out(&format!(
            "<html style='{root}'><body style='margin: 0'>
             <div id=x style='position: fixed; top: 10px; width: 5px; height: 5px'></div>"
        ));
        let rects = layout::client_rects(
            &laid.view,
            PointF::new(0.0, 100.0),
            &Default::default(),
            &Default::default(),
            laid.node("x"),
        );
        assert_eq!(rects[0].y, top, "{root}");
    }
}

/// Containment on the root element or `<body>` keeps `<body>`'s
/// `overflow` from the viewport: style containment on any box, the others
/// on one they apply to (not a non-atomic inline box).
#[test]
fn containment_keeps_the_bodys_overflow_to_itself() {
    use computed_style::Overflow::{Hidden, Visible};
    let viewport = |html: &str| Page::build(html).tree.viewport_overflow();
    assert_eq!(
        viewport("<body style='overflow: hidden'>"),
        (Hidden, Hidden)
    );
    assert_eq!(
        viewport("<body style='overflow: hidden; contain: paint'>"),
        (Visible, Visible)
    );
    assert_eq!(
        viewport("<html style='contain: size'><body style='overflow: hidden'>"),
        (Visible, Visible)
    );
    let inline = "<body style='overflow: hidden; display: inline; contain:";
    assert_eq!(viewport(&format!("{inline} style'>")), (Visible, Visible));
    assert_eq!(viewport(&format!("{inline} paint'>")), (Hidden, Hidden));
}

/// A table cell that contains the out-of-flow boxes in it lays them out
/// against its height in the row, not its content's.
#[test]
fn a_containing_cell_lays_out_against_the_rows_height() {
    for containing in ["contain: layout", "will-change: position"] {
        let laid = lay_out(&format!(
            "<table style='border-spacing: 0'><tr><td style='height: 100px; padding: 0'></td>
               <td id=cell style='{containing}; padding: 0'><div id=x style='position: absolute; bottom: 0; width: 10px; height: 10px'></div></td></tr></table>",
        ));
        let (cell, x) = (laid.rect("cell"), laid.rect("x"));
        assert_eq!(cell.height, 100.0);
        assert_eq!(x.y + x.height, cell.y + cell.height, "{containing}");
    }
}

/// Individual transform properties (`translate`, `scale`, `rotate`) and
/// `perspective` (including on the root element) establish containing blocks
/// for both `position: absolute` and `position: fixed` descendants.
#[test]
fn individual_transforms_and_perspective_contain_out_of_flow() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='margin-top: 50px; height: 10px; translate: 0px'><div id=a style='position: fixed; top: 0'>X</div></div>
         <div style='margin-top: 50px; height: 10px; scale: 1'><div id=b style='position: fixed; top: 0'>X</div></div>
         <div style='margin-top: 50px; height: 10px; rotate: 0deg'><div id=c style='position: fixed; top: 0'>X</div></div>
         <div style='margin-top: 50px; height: 10px; perspective: 500px'><div id=d style='position: fixed; top: 0'>X</div></div>
         <div style='margin-top: 50px; height: 10px; perspective: none; translate: none'><div id=e style='position: fixed; top: 0'>X</div></div>"
    ));
    assert!(!laid.fragment("a").fixed_to_viewport);
    assert!(!laid.fragment("b").fixed_to_viewport);
    assert!(!laid.fragment("c").fixed_to_viewport);
    assert!(!laid.fragment("d").fixed_to_viewport);
    assert!(laid.fragment("e").fixed_to_viewport);
    assert_eq!(laid.rect("a").y, 50.0);
    assert_eq!(laid.rect("b").y, 110.0);
    assert_eq!(laid.rect("c").y, 170.0);
    assert_eq!(laid.rect("d").y, 230.0);
    assert_eq!(laid.rect("e").y, 0.0);

    // `perspective` on the root element also contains fixed descendants.
    let root = lay_out(
        "<html style='perspective: 500px'><body style='margin: 0'>
         <div style='height: 50px'></div><div id=f style='position: fixed; top: 10px'>X</div>",
    );
    assert!(!root.fragment("f").fixed_to_viewport);
}

/// Computed `transform-style: preserve-3d` establishes a containing block for
/// absolute and fixed descendants even when a grouping property flattens its
/// used value to `flat`, while non-atomic inline elements do not.
#[test]
fn transform_style_preserve_3d_contains_out_of_flow_even_when_grouped() {
    let laid = lay_out(&format!(
        "{AHEM}\
         <div style='margin-top: 50px; height: 10px; transform-style: preserve-3d'>\
           <div id=a style='position: absolute; top: 0'>X</div>\
           <div id=f style='position: fixed; top: 0'>X</div>\
         </div>\
         <div style='margin-top: 50px; height: 10px; transform-style: preserve-3d; overflow: hidden'>\
           <div id=ga style='position: absolute; top: 0'>X</div>\
           <div id=gf style='position: fixed; top: 0'>X</div>\
         </div>\
         <div style='margin-top: 50px; height: 10px; transform-style: flat'>\
           <div id=flat_f style='position: fixed; top: 0'>X</div>\
         </div>"
    ));
    assert!(!laid.fragment("f").fixed_to_viewport);
    assert!(!laid.fragment("gf").fixed_to_viewport);
    assert!(laid.fragment("flat_f").fixed_to_viewport);
    assert_eq!(laid.rect("a").y, 50.0);
    assert_eq!(laid.rect("f").y, 50.0);
    assert_eq!(laid.rect("ga").y, 110.0);
    assert_eq!(laid.rect("gf").y, 110.0);
    assert_eq!(laid.rect("flat_f").y, 0.0);
}

/// `container-type: inline-size` and `size` imply inline-size/size containment,
/// style containment (counter scoping), and an independent formatting context
/// (float containment), while NOT implying layout containment (abspos/fixedpos
/// containing blocks, baseline suppression, or scrollable overflow containment).
#[test]
fn container_type_implicit_containment() {
    let laid = lay_out(&format!(
        "{AHEM}\
         <div><span id=is_ib style='display: inline-block; container-type: inline-size; padding: 5px'>XX XX</span></div>\
         <div><span id=sz_ib style='display: inline-block; container-type: size; padding: 5px'>XX XX</span></div>\
         <div id=bfc style='container-type: inline-size'><div style='float: left; width: 10px; height: 50px'></div></div>\
         <div style='margin-top: 50px; height: 10px; container-type: size'>\
           <div id=abs style='position: absolute; top: 0'>X</div>\
           <div id=fix style='position: fixed; top: 0'>X</div>\
         </div>\
         <div id=bline>X<span id=ib_base style='display: inline-block; container-type: inline-size; height: 40px'>X</span></div>\
         <div id=scroll style='overflow: auto; width: 100px; height: 100px'>\
           <div style='container-type: inline-size; height: 10px'><div style='height: 300px'></div></div>\
         </div>"
    ));
    // Inline-size containment ignores child inline width (5+5 padding) while keeping block height (2 lines = 40 + 10 padding).
    assert_eq!(laid.rect("is_ib").size(), SizeF::new(10.0, 50.0));
    // Size containment ignores both axes (5+5 padding only).
    assert_eq!(laid.rect("sz_ib").size(), SizeF::new(10.0, 10.0));
    // Independent formatting context encloses floats.
    assert_eq!(laid.rect("bfc").height, 50.0);
    // No layout containment: abspos & fixedpos escape to outer containing block / viewport.
    assert_eq!(laid.rect("abs").y, 0.0);
    assert_eq!(laid.rect("fix").y, 0.0);
    assert!(laid.fragment("fix").fixed_to_viewport);
    // No layout containment: inline-block baseline is preserved (first line's baseline, not bottom edge).
    assert_eq!(laid.rect("bline").height, 40.0);
    // No layout containment: descendant overflow propagates to ancestor scroll container.
    assert_eq!(
        layout::scrollable_overflow(laid.fragment("scroll")).height,
        300.0
    );

    // Style containment scopes CSS counters inside `container-type: inline-size` without altering `contain`.
    let mut counter_page = Page::build(
        "<style>\
           body { counter-reset: c 0; }\
           .inc::before { counter-increment: c 1; content: counter(c); }\
         </style>\
         <div id=c1 class=inc></div>\
         <div id=cq style='container-type: inline-size'><div class=inc></div></div>\
         <div id=c2 class=inc></div>",
    );
    let counters = counter_page.lay_out();
    let text_of = |id: &str| {
        counter_page
            .tree
            .counter_text_for_testing(counters.node(id), computed_style::PseudoId::Before)
            .expect("before text")
    };
    assert_eq!(text_of("c1"), "1");
    assert_eq!(
        text_of("c2"),
        "2",
        "counter-increment inside size container must not leak"
    );
    assert_eq!(
        counters.fragment("cq").style.rare.contain,
        computed_style::Contain::NONE
    );
}

/// Single-pass interleaved container layout: `inline-size` auto-height adapts in
/// one pass, content-box sizing excludes border+padding, nested containers
/// propagate through fixed-size wrappers, and non-breakpoint resizes hit the
/// O(1) evaluator skip while matching from-scratch `BoxTree::build`.
#[test]
fn container_query_interleaved_single_pass_and_nested() {
    let mut page = Page::new(
        "<style>\
           body { margin: 0; }\
           #card { container-type: inline-size; width: 340px; padding: 20px; box-sizing: border-box; }\
           #body_child { height: 40px; width: 50cqw; }\
           @container (width >= 300px) { #body_child { height: 120px; } }\
           @container (width >= 301px) { #body_child { height: 200px; } }\
           #outer { container: outer / inline-size; width: 500px; }\
           #wrapper { width: 200px; }\
           #inner { container: inner / inline-size; }\
           #deep { height: 20px; width: 25cqw; }\
           @container outer (width >= 400px) { #deep { height: 60px; } }\
           @container inner (width = 200px) { #deep { margin-left: 10px; } }\
         </style>\
         <div id=card><div id=body_child></div></div>\
         <div id=outer><div id=wrapper><div id=inner><div id=deep></div></div></div></div>",
    );
    assert_eq!(
        page.tree.container_layout_retries_for_testing(),
        0,
        "border-box padded container must resolve exact content-box width on first try without retry"
    );
    let laid = page.lay_out();
    // `#card` border-box 340px - 40px padding = 300px content-box: matches `>= 300px`
    // (120px) and NOT `>= 301px`; `#card` auto-height = 120px + 40px padding = 160px.
    assert_eq!(laid.rect("body_child").size(), SizeF::new(150.0, 120.0));
    assert_eq!(laid.rect("card").size(), SizeF::new(340.0, 160.0));
    // Nested `#deep` inside fixed-width `#wrapper` (200px) matches BOTH `outer >= 400px`
    // and `inner = 200px`, with `25cqw` = 50px.
    assert_eq!(laid.rect("deep").size(), SizeF::new(50.0, 60.0));
    assert_eq!(laid.rect("deep").x, 10.0);

    // Non-breakpoint resize of `#outer` (500px -> 450px, still >= 400px) hits O(1) evaluator skip.
    let skips_before = page.engine.container_evaluator_skips_for_testing();
    page.change(|cx, doc| {
        cx.set_attribute(find(cx, doc, "outer"), "style", "width: 450px");
    });
    assert!(
        page.engine.container_evaluator_skips_for_testing() > skips_before,
        "non-breakpoint resize of `#outer` must skip in O(1)"
    );
    assert_eq!(page.lay_out().rect("deep").height, 60.0);

    // Cross `#outer` breakpoint (450px -> 350px < 400px): must penetrate fixed `#wrapper`
    // and restyle `#deep` inside `#inner` in the same single pass (`Page::change` runs `check()`).
    page.change(|cx, doc| {
        cx.set_attribute(find(cx, doc, "outer"), "style", "width: 350px");
    });
    let laid = page.lay_out();
    assert_eq!(laid.rect("deep").size(), SizeF::new(50.0, 20.0));
    assert_eq!(laid.rect("deep").x, 10.0);
}

/// Flex item, grid item, and float size containers resolve their children in one
/// pass, and dynamically toggling `display: contents` or `container-type: normal`
/// updates boxes and styles cleanly.
#[test]
fn container_query_flex_grid_float_and_dynamic_eligibility() {
    let mut page = Page::new(
        "<style>\
           body { margin: 0; }\
           #flex { display: flex; width: 500px; }\
           #sib { width: 100px; flex: none; }\
           #flex_c { container-type: inline-size; flex: 1; }\
           #flex_child { height: 30px; }\
           @container (width >= 350px) { #flex_child { height: 90px; } }\
           #grid { display: grid; grid-template-columns: 250px; }\
           #grid_c { container-type: inline-size; }\
           #grid_child { height: 20px; width: 40cqw; }\
           @container (width >= 200px) { #grid_child { height: 70px; } }\
           #toggle { container-type: inline-size; width: 300px; }\
           #toggle_child { height: 15px; }\
           @container (width >= 250px) { #toggle_child { height: 55px; } }\
         </style>\
         <div id=flex><div id=sib></div><div id=flex_c><div id=flex_child></div></div></div>\
         <div id=grid><div id=grid_c><div id=grid_child></div></div></div>\
         <div id=toggle><div id=toggle_child></div></div>",
    );
    let laid = page.lay_out();
    // Flex container gives `#flex_c` 400px (>= 350px) -> child 90px -> flex row height 90px!
    assert_eq!(laid.rect("flex_c").size(), SizeF::new(400.0, 90.0));
    assert_eq!(laid.rect("flex").height, 90.0);
    // Grid item gives `#grid_c` 250px (>= 200px) -> child 100x70.
    assert_eq!(laid.rect("grid_child").size(), SizeF::new(100.0, 70.0));
    assert_eq!(laid.rect("toggle_child").height, 55.0);

    // Growing `#sib` to 200px shrinks `#flex_c` to 300px (< 350px) -> child & row shrink to 30px!
    page.change(|cx, doc| {
        cx.set_attribute(find(cx, doc, "sib"), "style", "width: 200px; flex: none");
    });
    let laid = page.lay_out();
    assert_eq!(laid.rect("flex_c").size(), SizeF::new(300.0, 30.0));
    assert_eq!(laid.rect("flex").height, 30.0);

    // Switching `#toggle` to `display: contents` makes it ineligible -> `@container` yields unknown.
    page.change(|cx, doc| {
        cx.set_attribute(find(cx, doc, "toggle"), "style", "display: contents");
    });
    assert_eq!(page.lay_out().rect("toggle_child").height, 15.0);

    // Restoring `display: block` makes it eligible again -> back to 55px.
    page.change(|cx, doc| {
        cx.remove_attribute(find(cx, doc, "toggle"), "style");
    });
    assert_eq!(page.lay_out().rect("toggle_child").height, 55.0);

    // Switching `container-type: normal` removes container -> back to 15px.
    page.change(|cx, doc| {
        cx.set_attribute(find(cx, doc, "toggle"), "style", "container-type: normal");
    });
    assert_eq!(page.lay_out().rect("toggle_child").height, 15.0);
}

/// A top-layer `<dialog>` inside a size container refreshes its top-layer box
/// and `::backdrop` in place under `LAYOUT_VIEW` in the same layout pass.
#[test]
fn container_query_top_layer_dialog_inside_container() {
    let mut page = Page::build_with(
        "<style>\
           body { margin: 0; }\
           #c { container-type: inline-size; width: 500px; }\
           dialog { margin: 0; padding: 0; border: 0; width: 100px; height: 40px; }\
           dialog::backdrop { display: none; }\
           @container (width >= 400px) {\
             dialog { width: 50cqw; height: 80px; }\
             dialog::backdrop { display: block; background: rgba(0, 0, 0, 0.5); }\
           }\
         </style>\
         <div id=c><dialog id=d open></dialog></div>",
        |cx, doc| {
            let dialog = find(cx, doc, "d");
            cx.add_to_top_layer(doc, dialog);
        },
    );
    page.check();
    let laid = page.lay_out();
    assert_eq!(laid.rect("d").size(), SizeF::new(250.0, 80.0));
    assert!(
        laid.view
            .top_layer
            .iter()
            .any(|f| f.pseudo == Some(computed_style::PseudoId::Backdrop)),
        "expected `::backdrop` box under LAYOUT_VIEW when container >= 400px"
    );

    // Shrink `#c` to 300px (< 400px): dialog shrinks to 100x40 and backdrop disappears in one pass.
    page.change(|cx, doc| {
        cx.set_attribute(find(cx, doc, "c"), "style", "width: 300px");
    });
    let laid = page.lay_out();
    assert_eq!(laid.rect("d").size(), SizeF::new(100.0, 40.0));
    assert!(
        laid.view
            .top_layer
            .iter()
            .all(|f| f.pseudo != Some(computed_style::PseudoId::Backdrop)),
        "`::backdrop` box must be removed when `@container` stops matching"
    );
}

/// `content-visibility: hidden`: the box is contained in every way, as if it
/// had nothing in it, but what is in it is laid out, where it would show; an
/// inline box and a table's cell don't take it. A table is contained in the
/// ways one can be: what is in it, placed too.
#[test]
fn skipped_contents() {
    let mut page = Page::build(&format!(
        "{AHEM}<style>.s {{ content-visibility: hidden }}</style>\
         <div id=a>XX<p id=in style='margin: 0'>XX</p>\
         <div id=f style='position: fixed; top: 5px; width: 10px; height: 10px'></div></div>\
         <div id=b class=s style='contain-intrinsic-size: 30px 40px'>XX</div>\
         <div id=line>X<span id=c class=s style='display: inline-block; width: 10px; height: 30px'>X</span></div>\
         <div>X<span class=s>X<b id=e>XX</b></span></div>\
         <div style='display: table'><div id=d class=s style='display: table-cell'>XX</div></div>\
         <div id=t class=s style='display: table; width: 60px; height: 50px'>XX\
         <div id=g style='position: absolute; top: 1px; left: 2px; right: 3px'>X</div></div>"
    ));
    let laid = page.lay_out();
    assert_eq!(laid.rect("a"), RectF::new(0.0, 0.0, 800.0, 40.0));
    assert_eq!(laid.origin("f"), PointF::new(0.0, 5.0));
    assert_eq!(laid.rect("b").size(), SizeF::new(800.0, 40.0));
    // Without a baseline, its bottom edge is on the line's.
    assert_eq!(laid.rect("c").height, 30.0);
    assert_eq!(laid.rect("line").height, 34.0);
    assert_eq!(laid.rect("d").size(), SizeF::new(40.0, 20.0));
    let table = laid.rect("t");
    assert_eq!(table.size(), SizeF::new(60.0, 50.0));
    assert_eq!(laid.rect("g"), RectF::new(2.0, table.y + 1.0, 55.0, 20.0));

    page.change(|cx, document| {
        cx.set_attribute(find(cx, document, "a"), "class", "s");
    });
    let laid = page.lay_out();
    assert_eq!(laid.rect("a").size(), SizeF::new(800.0, 0.0));
    assert_eq!(laid.rect("in"), RectF::new(0.0, 20.0, 800.0, 20.0));
    assert_eq!(laid.rect("b").y, 0.0);
    page.change(|cx, document| {
        cx.remove_attribute(find(cx, document, "a"), "class");
    });
    assert_eq!(page.lay_out().rect("a").height, 40.0);
    // Without a box out of the flow in it, too.
    page.change(|cx, document| {
        cx.remove_attribute(find(cx, document, "b"), "class");
    });
    assert_eq!(page.lay_out().rect("b").height, 20.0);
}

/// An element in the top layer has no box while what it is in skips its
/// contents, as if it were `display: none`: the page changes back and forth.
#[test]
fn the_top_layer_from_skipped_contents() {
    let mut page = Page::build_with(
        "<style>dialog { width: 100px; height: 40px }</style>\
         <div id=a><p><dialog id=d open></dialog></p></div>\
         <div id=b style='content-visibility: hidden'><dialog id=e open></dialog></div>\
         <dialog id=f open style='content-visibility: hidden'></dialog>",
        |cx, document| {
            for id in ["d", "e", "f"] {
                cx.add_to_top_layer(document, find(cx, document, id));
            }
        },
    );
    let shown = |page: &Page| {
        let view = page.view();
        ["d", "e", "f"].map(|id| has_fragment(&view, page.id(id)))
    };
    page.check();
    assert_eq!(shown(&page), [true, false, true]);
    for (a, d) in [("hidden", false), ("visible", true)] {
        page.change(|cx, document| {
            let style = format!("content-visibility: {a}");
            cx.set_attribute(find(cx, document, "a"), "style", &style);
        });
        assert_eq!(shown(&page), [d, false, true], "{a}");
    }
}
