//! `float` and `clear`: block-level floats placed by taffy's block layout
//! (CSS 2 § 9.5), what clears them, and the boxes and lines that avoid
//! them.

use gfx::{RectF, SizeF};

use crate::page::{Page, find, lay_out};

const RESET: &str = "<style>body { margin: 0 } div { box-sizing: border-box }</style>";

/// Left floats go left, each to the right of the one before, right floats
/// right; one that doesn't fit beside them goes lower, as high as it fits
/// (CSS 2 § 9.5.1).
#[test]
fn floats_go_left_and_right() {
    let laid = lay_out(&format!(
        "{RESET}<div style='width: 300px'>
           <div id=a style='float: left; width: 100px; height: 50px'></div>
           <div id=b style='float: right; width: 80px; height: 40px'></div>
           <div id=c style='float: left; width: 50px; height: 30px'></div>
           <div id=d style='float: left; width: 100px; height: 20px'></div>
         </div>"
    ));
    assert_eq!(laid.rect("a"), RectF::new(0.0, 0.0, 100.0, 50.0));
    assert_eq!(laid.rect("b"), RectF::new(220.0, 0.0, 80.0, 40.0));
    assert_eq!(laid.rect("c"), RectF::new(100.0, 0.0, 50.0, 30.0));
    // 100px wide: no room between `c` and `b`, but below `c`, beside `a`,
    // there is: as high as it can go (rule 8).
    assert_eq!(laid.rect("d"), RectF::new(100.0, 30.0, 100.0, 20.0));
    for id in ["a", "b", "c", "d"] {
        assert!(laid.fragments[id].floating, "{id}");
    }
}

/// A float takes no room in the flow; `clear` puts a block below the
/// floats on its side, and a box that establishes a block formatting
/// context is beside them, not over them (CSS 2 § 9.5).
#[test]
fn clearing_and_avoiding_floats() {
    let laid = lay_out(&format!(
        "{RESET}<div style='width: 300px'>
           <div id=left style='float: left; width: 100px; height: 50px'></div>
           <div id=right style='float: right; width: 50px; height: 80px'></div>
           <div id=flow style='height: 10px'></div>
           <div id=bfc style='overflow: hidden; height: 10px'></div>
           <div id=clear-left style='clear: left; height: 10px'></div>
           <div id=clear-both style='clear: both; height: 10px'></div>
         </div>"
    ));
    // Under the floats, from the left edge: they took no room.
    assert_eq!(laid.rect("flow"), RectF::new(0.0, 0.0, 300.0, 10.0));
    // Between them.
    assert_eq!(laid.rect("bfc"), RectF::new(100.0, 10.0, 150.0, 10.0));
    assert_eq!(laid.rect("clear-left").y, 50.0);
    assert_eq!(laid.rect("clear-both").y, 80.0);
}

/// A float in a flex container is a flex item: its `float` does nothing.
#[test]
fn a_flex_item_does_not_float() {
    let laid = lay_out(&format!(
        "{RESET}<div style='display: flex; width: 300px'>
           <div id=first style='width: 50px; height: 10px'></div>
           <div id=item style='float: right; width: 50px; height: 10px'></div>
         </div>"
    ));
    assert_eq!(laid.rect("item"), RectF::new(50.0, 0.0, 50.0, 10.0));
    assert!(!laid.fragments["item"].floating);
}

/// A block that holds only floats is as tall as its flow, which they take
/// no room in; the block formatting context's root grows to hold them.
#[test]
fn floats_take_no_room_but_their_root_holds_them() {
    let laid = lay_out(&format!(
        "{RESET}<div id=root style='overflow: hidden; width: 300px'>
           <div id=holder><div style='float: left; width: 50px; height: 40px'></div></div>
         </div>"
    ));
    assert_eq!(laid.rect("holder").height, 0.0);
    assert_eq!(laid.rect("root").height, 40.0);
}

const AHEM: &str = "<style>body { margin: 0 } div, p { font: 20px/1 Ahem; margin: 0 }</style>";

/// Lines beside a float are as wide as the room it leaves, and start past
/// it; below it they are the whole width again (CSS 2 § 9.5).
#[test]
fn lines_go_around_floats() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>
           <div style='float: left; width: 100px; height: 40px'></div>
           <p id=left>XX XX XX XX XX XX XX</p>
         </div>
         <div style='width: 200px'>
           <div style='float: right; width: 60px; height: 20px'></div>
           <p id=right>XX XX XX XX XX XX</p>
         </div>"
    ));
    let lines = laid.lines("left");
    // Two words beside the float (100px of room), four below it.
    assert_eq!(lines[0], RectF::new(100.0, 0.0, 100.0, 20.0));
    assert_eq!(lines[1], RectF::new(100.0, 20.0, 100.0, 20.0));
    assert_eq!(lines[2], RectF::new(0.0, 40.0, 160.0, 20.0));
    // The paragraph is as tall as its lines: in the flow, under the float.
    assert_eq!(laid.rect("left"), RectF::new(0.0, 0.0, 200.0, 60.0));
    let top = laid.rect("right").y;
    let lines = laid.lines("right");
    assert_eq!(lines[0], RectF::new(0.0, top, 100.0, 20.0));
    assert_eq!(lines[1], RectF::new(0.0, top + 20.0, 160.0, 20.0));
}

/// A line whose first word doesn't fit beside the floats goes down to
/// where it does (Blink's next layout opportunity), not over them.
#[test]
fn a_line_that_doesnt_fit_goes_below() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>
           <div style='float: left; width: 100px; height: 40px'></div>
           <p id=para>XXXXXX XX</p>
         </div>"
    ));
    let lines = laid.lines("para");
    assert_eq!(lines[0], RectF::new(0.0, 40.0, 180.0, 20.0));
    assert_eq!(laid.rect("para").height, 60.0);
}

/// A line reaching down into a float lower than where it starts is in the
/// room that float leaves too: broken again, narrower.
#[test]
fn a_line_reaching_a_lower_float_is_narrower() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>
           <div style='height: 0'><div style='height: 15px'></div><div style='float: right;
             width: 100px; height: 50px'></div></div>
           <p id=para>XX XX XX XX XX XX</p>
         </div>"
    ));
    let lines = laid.lines("para");
    // From 0 to 20 the line reaches the float, from 15: two words.
    assert_eq!(lines[0], RectF::new(0.0, 0.0, 100.0, 20.0));
}

/// The room beside a float is in the content box: padding wider than the
/// float keeps the lines where they were.
#[test]
fn lines_beside_floats_keep_to_their_content_box() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 300px'>
           <div style='float: left; width: 100px; height: 20px'></div>
           <p id=padded style='padding-left: 150px'>XX</p>
         </div>"
    ));
    assert_eq!(laid.lines("padded")[0].x, 150.0);
}

/// A line that doesn't wrap and is too wide for the room beside a float
/// goes below it, where it has the whole width (Blink tries the next
/// layout opportunity for a line that overflows one).
#[test]
fn a_line_that_doesnt_wrap_goes_below_a_float() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>
           <div style='float: right; width: 100px; height: 20px'></div>
           <p id=nowrap style='white-space: nowrap'>XXXXXXXX</p>
         </div>"
    ));
    assert_eq!(laid.lines("nowrap")[0], RectF::new(0.0, 20.0, 160.0, 20.0));
}

/// Beside floats, the content ends at its last line's bottom, but for a
/// last line with nothing on it: the white space after an atomic inline
/// too wide for any room, which inline layout's own height leaves out too.
#[test]
fn a_last_empty_line_beside_floats_takes_no_room() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>
           <div style='float: left; width: 100px; height: 40px'></div>
           <p id=para><span style='display: inline-block; width: 250px; height: 20px'></span> </p>
         </div>"
    ));
    assert_eq!(laid.lines("para")[0].y, 40.0);
    // The inline-block on the baseline and the strut's 4px descent.
    assert_eq!(laid.rect("para").height, 64.0);
}

/// A float after inline content goes beside the line it comes in, at its
/// top, and that line and those beside it are as wide as the room it
/// leaves, the content before it on the line too (CSS 2 § 9.5.1). Its
/// containing block is the content box.
#[test]
fn a_float_in_a_line_goes_beside_it() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=para style='width: 200px; padding: 5px 0 0 7px'>XX <span id=float
           style='float: left; width: 40px; height: 40px'></span>XX XX XX</div>"
    ));
    assert_eq!(laid.rect("float"), RectF::new(7.0, 5.0, 40.0, 40.0));
    assert!(laid.fragments["float"].floating);
    let lines = laid.lines("para");
    assert_eq!(lines[0], RectF::new(47.0, 5.0, 160.0, 20.0));
    assert_eq!(lines[1], RectF::new(47.0, 25.0, 40.0, 20.0));
    // Its lines, not its float: the block formatting context's root holds
    // that.
    assert_eq!(laid.rect("para").height, 45.0);
}

/// A float too wide for what is left of its line goes below it (Blink's
/// `ShouldPushFloatAfterLine`), and so does one after it on the line,
/// even one that would fit; the next line goes beside them.
#[test]
fn a_float_that_doesnt_fit_goes_below_its_line() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=para style='width: 200px'>XXXXXXXX<span id=float
           style='float: left; width: 100px; height: 20px'></span><span id=next
           style='float: left; width: 20px; height: 20px'></span> XX</div>"
    ));
    assert_eq!(laid.rect("float"), RectF::new(0.0, 20.0, 100.0, 20.0));
    assert_eq!(laid.rect("next"), RectF::new(100.0, 20.0, 20.0, 20.0));
    let lines = laid.lines("para");
    assert_eq!(lines[0], RectF::new(0.0, 0.0, 160.0, 20.0));
    assert_eq!(lines[1], RectF::new(120.0, 20.0, 40.0, 20.0));
}

/// A float too wide for its line, where the line then breaks before it,
/// goes below the next line, the one it is on.
#[test]
fn a_float_below_a_line_that_breaks_before_it_goes_below_the_next() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=para style='width: 200px'>XX XXXXXX<span id=float
           style='float: left; width: 100px; height: 20px'></span>XX</div>"
    ));
    assert_eq!(laid.rect("float"), RectF::new(0.0, 40.0, 100.0, 20.0));
}

/// A float that fit in its line, where the line then breaks before it,
/// is on the next line: it takes no room from this one, and goes beside
/// the next (Blink's `RewindFloats`).
#[test]
fn a_float_the_line_breaks_before_goes_beside_the_next() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=para style='width: 200px'>XX XXXX<span id=float
           style='float: left; width: 40px; height: 40px'></span>XXXX</div>"
    ));
    let lines = laid.lines("para");
    assert_eq!(lines[0], RectF::new(0.0, 0.0, 40.0, 20.0));
    assert_eq!(laid.rect("float"), RectF::new(0.0, 20.0, 40.0, 40.0));
    assert_eq!(lines[1], RectF::new(40.0, 20.0, 160.0, 20.0));
}

/// A float that fits beside what comes before it on the line, but leaves
/// too little room for what comes after it that the line can't break
/// before, stays at the line's top: the line goes down past it, to where
/// it fits (CSS 2 § 9.5: a line box too short for any content is shifted
/// down).
#[test]
fn a_line_too_long_beside_its_float_goes_below_it() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=para style='width: 200px'>XX<span id=float
           style='float: left; width: 100px; height: 20px'></span>XXXXXX</div>"
    ));
    assert_eq!(laid.rect("float"), RectF::new(0.0, 0.0, 100.0, 20.0));
    let lines = laid.lines("para");
    assert_eq!(lines[0], RectF::new(0.0, 20.0, 160.0, 20.0));
}

/// Beside a float placed before, a line too long for the room its own
/// float leaves goes down past both, its float staying at its top, beside
/// the first (Blink places a float that fits where it comes, then tries
/// the line in the next layout opportunity).
#[test]
fn a_line_too_long_beside_its_float_goes_past_the_floats_before_too() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>
           <div style='float: left; width: 100px; height: 20px'></div>
           <div id=para><span id=float style='float: left; width: 40px; height: 40px'></span>XXXXXX</div>
         </div>"
    ));
    assert_eq!(laid.rect("float"), RectF::new(100.0, 0.0, 40.0, 40.0));
    assert_eq!(laid.lines("para")[0], RectF::new(0.0, 40.0, 120.0, 20.0));
}

/// The floats in a line are in the block formatting context the lines are
/// in: a box after them that establishes one is beside them, and one that
/// establishes its own holds them (CSS 2 § 10.6.7).
#[test]
fn floats_in_lines_are_in_their_block_formatting_context() {
    let laid = lay_out(&format!(
        "{AHEM}<div style='width: 200px'>
           <div>XX<span style='float: right; width: 40px; height: 60px'></span></div>
           <div id=beside style='overflow: hidden; height: 10px'></div>
         </div>
         <div id=root style='overflow: hidden; width: 200px'>XX<span id=held
           style='float: left; width: 40px; height: 60px'></span></div>"
    ));
    assert_eq!(laid.rect("beside"), RectF::new(0.0, 20.0, 160.0, 10.0));
    let root = laid.rect("root");
    assert_eq!(root.height, 60.0);
    assert_eq!(laid.rect("held").y, root.y);
    assert_eq!(laid.lines("root")[0].x, 40.0);
}

/// A shrink-to-fit box is as wide as its lines with the floats in them
/// beside them (Blink's `InlineNode::ComputeMinMaxSizes`): a float and an
/// inline-block side by side, in the box or in an inline-block in it. At
/// its narrowest, as wide as its widest float.
#[test]
fn floats_in_lines_widen_a_shrink_to_fit_box() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=outer style='float: left'><div id=float
           style='float: right; width: 100px; height: 20px'></div><span id=atomic
           style='display: inline-block; width: 100px; height: 20px'></span></div>
         <div style='clear: both'></div>
         <div id=nested style='float: left'><span style='display: inline-block'>XX<span
           style='float: left; width: 60px; height: 20px'></span></span></div>
         <div style='clear: both; width: 10px'><div id=narrow style='float: left'>XX XX<span
           style='float: left; width: 60px; height: 10px'></span></div></div>"
    ));
    assert_eq!(laid.rect("outer").width, 200.0);
    assert_eq!(laid.rect("float").x, 100.0);
    assert_eq!(laid.rect("atomic").x, 0.0);
    assert_eq!(laid.rect("nested").width, 100.0);
    assert_eq!(laid.rect("narrow").width, 60.0);
}

/// Each layout puts the floats in the lines into the block formatting
/// context again, which is a new one each time: the lines aren't taken
/// from the last layout as they are.
#[test]
fn floats_in_lines_are_placed_at_every_layout() {
    let mut page = Page::build(&format!(
        "{AHEM}<div style='width: 200px'>
           <div>XX<span style='float: right; width: 40px; height: 60px'></span></div>
           <div id=beside style='overflow: hidden; height: 10px'></div>
         </div>"
    ));
    let tree = &mut page.tree;
    tree.layout(SizeF::new(800.0, 600.0), &mut page.text);
    // Another height only: the paragraph is laid out at the same width.
    let view = tree.layout(SizeF::new(800.0, 500.0), &mut page.text);
    let html = &view.children[0].fragment;
    let body = &html.children[0].fragment;
    let outer = &body.children[0].fragment;
    let beside = &outer.children[1];
    assert_eq!(beside.fragment.size.width, 160.0);
}

/// Negative margins can make a float's margin box narrower than nothing:
/// it takes no room from its line, which is no wider than its room.
#[test]
fn a_float_narrower_than_nothing_takes_no_room() {
    let laid = lay_out(&format!(
        "{AHEM}<div id=para style='width: 200px'>XX <span
           style='float: left; width: 40px; height: 20px; margin-left: -60px'></span>XX</div>"
    ));
    assert_eq!(laid.lines("para")[0], RectF::new(0.0, 0.0, 100.0, 20.0));
}

/// A line that doesn't fit goes down only for more room below, as Chrome
/// lays these out: beside floats that take none of its room, over those
/// lower down and where it has no room at all, it stays and overflows.
#[test]
fn a_line_that_doesnt_fit_stays_without_more_room_below() {
    let float = |side: &str, width: f32, height: f32, below: f32| {
        format!(
            "<div style='height: 0'><div style='height: {below}px'></div>\
             <i style='float: {side}; width: {width}px; height: {height}px'></i></div>"
        )
    };
    let small = float("left", 5.0, 5.0, 0.0);
    let gap = float("left", 10.0, 10.0, 0.0) + &float("left", 10.0, 10.0, 40.0);
    let same_then_wider = float("left", 10.0, 10.0, 0.0) + &float("left", 10.0, 20.0, 10.0);
    let less_then_wider = float("left", 10.0, 10.0, 0.0) + &float("left", 15.0, 20.0, 10.0);
    let two_steps = float("left", 10.0, 30.0, 0.0) + &float("left", 10.0, 10.0, 0.0);
    let lay_out_line = |floats: &str, style: &str, content: f32| {
        lay_out(&format!(
            "{RESET}<div style='display: flow-root; width: 100px; font: 10px/10px Ahem'>{floats}\
             <p style='margin: 0; {style}'><b id=line style='display: inline-block; \
             vertical-align: top; width: {content}px; height: 10px'></b></p></div>"
        ))
    };
    for (floats, style, content, top) in [
        // Outside its content box, to either side.
        (small.clone(), "width: 4px; margin-left: 20px", 10.0, 0.0),
        (float("right", 5.0, 5.0, 0.0), "width: 4px", 10.0, 0.0),
        (
            small.clone(),
            "width: 4px; margin-left: 20px; direction: rtl",
            10.0,
            0.0,
        ),
        // Its padding is no room of the line's.
        (
            small.clone(),
            "width: 4px; margin-left: 20px; padding-right: 40px",
            10.0,
            0.0,
        ),
        (small.clone(), "width: 0; padding-right: 40px", 10.0, 0.0),
        // As wide as its content, past the room it is put in.
        (
            small.clone(),
            "width: fit-content; margin-left: 20px; margin-right: 76px",
            10.0,
            0.0,
        ),
        (
            small.clone(),
            "width: fit-content; margin-right: 92px",
            10.0,
            5.0,
        ),
        // No room in it, nor below.
        (small.clone(), "width: 0", 10.0, 0.0),
        (small.clone(), "width: 0; padding-left: 40px", 10.0, 0.0),
        // Less than a layout unit in it, and more.
        (float("left", 0.01, 5.0, 0.0), "width: 8px", 10.0, 0.0),
        (float("left", 0.5, 5.0, 0.0), "width: 8px", 10.0, 5.0),
        (small.clone(), "width: 8px", 10.0, 5.0),
        // All the room where it starts, less lower down.
        (float("left", 10.0, 20.0, 30.0), "width: 20px", 30.0, 0.0),
        (gap, "width: 20px", 30.0, 10.0),
        // Where the line reaches, though: past it.
        (float("left", 10.0, 20.0, 5.0), "width: 20px", 30.0, 25.0),
        // No more room in the next band, more past it.
        (same_then_wider, "width: 20px", 25.0, 30.0),
        (less_then_wider, "width: 20px", 25.0, 30.0),
        // More in the next, enough or not.
        (two_steps.clone(), "width: 30px", 18.0, 10.0),
        (two_steps, "width: 30px", 25.0, 30.0),
    ] {
        let laid = lay_out_line(&floats, style, content);
        assert_eq!(laid.rect("line").y, top, "{floats} {style} {content}");
    }
    // Shrunk to fit, its padding a percentage of that: it is measured
    // wider than the room it is given, which gets no wider below.
    let shrunk = lay_out(&format!(
        "{RESET}<div style='float: left; font: 10px/10px Ahem'>\
         <p style='margin: 0; padding: 0 33%'><b id=line style='display: inline-block; \
         vertical-align: top; width: 20px; height: 10px'></b>\
         <i style='float: left; width: 5px; height: 5px'></i></p></div>"
    ));
    assert_eq!(shrunk.rect("line").y, 0.0);
    // It is broken once, where it stays.
    let stays = lay_out_line(&small, "width: 4px; margin-left: 20px", 10.0);
    assert_eq!(stays.layout.lines_broken_again_beside_floats, 0);
}

/// A box given less room than its padding has a content box 0 wide, not
/// narrower (css-sizing 3): its lines and floats are laid out as with
/// `width: 0`, and beside a float don't panic in the line breaker.
#[test]
fn a_box_narrower_than_its_padding_has_no_room_for_lines() {
    let left = "<i style='float: left; width: 5px; height: 5px'></i>";
    let right = "<i style='float: right; width: 5px; height: 5px'></i>";
    let nothing_wide = "<i style='float: left; width: 0; height: 5px'></i>";
    let flow_root = "display: flow-root;";
    let centered = "text-align: center;";
    let rtl = "direction: rtl;";
    for (narrow, style, before, inside) in [
        // Auto, as wide as the 12px it is in.
        ("", "", left, ""),
        ("", rtl, left, ""),
        ("", centered, right, ""),
        ("", "", "", left),
        ("", "", "", nothing_wide),
        // A block formatting context of its own, for its floats.
        ("", flow_root, "", left),
        ("", flow_root, "", right),
        // Given 12px, and held to 12px.
        ("width: 12px; box-sizing: border-box;", "", left, ""),
        ("max-width: 12px; box-sizing: border-box;", "", left, ""),
    ] {
        let lay_out_in = |width: &str| {
            lay_out(&format!(
                "{AHEM}<div style='width: 12px'>{before}\
                 <p id=p style='padding-left: 40px; {style} {width}'>{inside}X</p></div>"
            ))
        };
        let (squeezed, empty) = (lay_out_in(narrow), lay_out_in("width: 0"));
        let case = format!("{narrow} {style} {before} {inside}");
        assert_eq!(squeezed.rect("p"), empty.rect("p"), "{case}");
        assert_eq!(squeezed.lines("p"), empty.lines("p"), "{case}");
    }
    // Without a float too, the lines are broken at the width the fragments
    // are made at.
    let plain = lay_out(&format!(
        "{AHEM}<div style='width: 12px'><p style='padding-left: 40px'>X</p></div>"
    ));
    assert_eq!(plain.layout.lines_broken_for_fragments, 0);
}

/// Lists in lists until the innermost has less room than its padding,
/// beside a float: laid out, and the same when the page is narrowed to it
/// by its style or by its viewport (an iframe's).
#[test]
fn lists_squeezed_beside_a_float_are_laid_out() {
    let html = |style: &str| {
        format!(
            "<!doctype html><html id=html {style}><body><ul><ul>\
             <fieldset style='min-width:0'>\
             <div style='float:left'>x</div><ol id=ol>x"
        )
    };
    let narrow = SizeF::new(140.0, 600.0);
    let mut page = Page::build(&html("style='width:140px'"));
    page.viewport = narrow;
    // Its 40px of padding, and no content box.
    let laid = page.lay_out();
    assert_eq!(laid.rect("ol").width, 40.0);
    // Its line stays beside the float, which there is no more room below.
    assert_eq!(laid.lines("ol")[0].y, laid.rect("ol").y);
    // A thread has one page's style at a time.
    drop(page);

    let mut page = Page::build(&html("style='width:800px'"));
    page.lay_out();
    // Checked against the page built afresh.
    page.change(|cx, document| {
        cx.set_attribute(find(cx, document, "html"), "style", "width:140px");
    });
    drop(page);

    let mut page = Page::build(&html(""));
    page.lay_out();
    page.viewport = narrow;
    page.check();
}

/// A box beside floats, or putting its own floats into the block
/// formatting context it shares, is laid out without taffy's cache, which
/// keys on the box's inputs alone: one beside each float here.
#[test]
fn boxes_beside_floats_are_laid_out_without_the_cache() {
    let beside = |html: &str| {
        lay_out(&format!(
            "{AHEM}<div style='width: 200px'>{html}<p>XX</p><p>XX</p></div>"
        ))
        .layout
        .laid_out_beside_floats
    };
    assert_eq!(beside(""), 0);
    assert_eq!(
        beside("<div style='float: left; width: 100px; height: 40px'></div>"),
        2
    );
    assert_eq!(
        beside("<div style='float: left; width: 100px; height: 20px'></div>"),
        1
    );
}

/// One whose float has gone has the cache again.
#[test]
fn a_box_without_its_float_is_laid_out_with_the_cache() {
    let mut page = Page::build(&format!(
        "{AHEM}<div style='width: 200px'><div><b id=float style='float: left'>X</b>XX</div>
           <p id=after>XX</p></div>"
    ));
    page.lay_out();
    let mut again = |float: &str, after: &str| {
        for (id, style) in [("float", float), ("after", after)] {
            page.change(|cx, document| {
                cx.set_attribute(find(cx, document, id), "style", style);
            });
            page.lay_out();
        }
        page.layout.laid_out_beside_floats
    };
    // Its block, and those around that share its formatting context.
    assert_eq!(again("float: left; color: red", "width: 100px"), 3);
    assert_eq!(again("", "width: 50px"), 0);
}

/// A line beside floats is broken again from its start: lower down, where
/// a band has room for its content; in less room once it turns out taller
/// than its band; without a float that turned out on the next line; and
/// beside the floats it placed at its top.
#[test]
fn lines_beside_floats_are_broken_again() {
    let again = |html: &str| {
        lay_out(&format!("{AHEM}{html}"))
            .layout
            .lines_broken_again_beside_floats
    };
    let float = "<div style='float: left; width: 100px; height: 40px'></div>";
    assert_eq!(again("<div style='width: 200px'><p>XX XX</p></div>"), 0);
    assert_eq!(
        again(&format!("<div style='width: 200px'>{float}<p>XX</p></div>")),
        0
    );
    // Lower down.
    assert_eq!(
        again(&format!(
            "<div style='width: 200px'>{float}<p>XXXXXX XX</p></div>"
        )),
        1
    );
    // In less room.
    assert_eq!(
        again(
            "<div style='width: 200px'><div style='height: 0'><div style='height: 15px'></div>\
             <div style='float: right; width: 100px; height: 50px'></div></div>\
             <p>XX XX XX XX XX XX</p></div>"
        ),
        1
    );
    // Without the float the line breaks before, then beside it at the
    // next line's top.
    assert_eq!(
        again(
            "<div style='width: 200px'>XX XXXX<span style='float: left; width: 40px; \
             height: 40px'></span>XXXX</div>"
        ),
        2
    );
    // Beside the float it placed.
    assert_eq!(
        again(
            "<div style='width: 200px'>XX <span style='float: left; width: 40px; \
             height: 40px'></span>XX XX XX</div>"
        ),
        1
    );
}

/// `inline-start` and `inline-end`: the side is the containing block's, the
/// block the float is in, whatever its own `direction` or that of an inline
/// element around it; among blocks, in a line, and as `clear`
/// (css-logical 1 § 2.2).
#[test]
fn flow_relative_floats_go_by_their_containing_block() {
    let laid = lay_out(&format!(
        "{RESET}<style>.c {{ width: 300px; display: flow-root }} i {{ width: 50px; height: 20px }}
           .s {{ float: inline-start }} .e {{ float: inline-end }} .rtl {{ direction: rtl }}
           .ltr {{ direction: ltr }}</style>
         <div class=c><i id=ls class='s rtl'></i><i id=le class='e rtl'></i></div>
         <div class='c rtl'><i id=rs class='s ltr'></i><i id=re class='e ltr'></i></div>
         <div class=c>x<b class=rtl><i id=lis class=s></i><i id=lie class=e></i></b></div>
         <div class='c rtl'>x<b class=ltr><i id=ris class=s></i><i id=rie class=e></i></b></div>
         <div class='c rtl'><table id=table class='s ltr'><tr><td><i style='display: block'>
           </i></table></div>"
    ));
    for (id, x) in [
        ("ls", 0.0),
        ("le", 250.0),
        ("rs", 250.0),
        ("re", 0.0),
        ("lis", 0.0),
        ("lie", 250.0),
        ("ris", 250.0),
        ("rie", 0.0),
    ] {
        assert_eq!(laid.rect(id).x, x, "{id}");
    }
    let table = laid.rect("table");
    assert_eq!(table.x + table.width, 300.0);

    // Their own direction is the other one.
    let clears = |direction: &str, clear: &str| {
        let own = if direction == "ltr" { "rtl" } else { "ltr" };
        let laid = lay_out(&format!(
            "{RESET}<div style='width: 300px; direction: {direction}'>
               <div style='float: left; width: 50px; height: 20px'></div>
               <div style='float: right; width: 50px; height: 40px'></div>
               <div id=block style='clear: {clear}; direction: {own}; height: 10px'></div>
               <div id=float style='clear: {clear}; direction: {own}; float: left; width: 10px;
                 height: 10px'></div></div>"
        ));
        (laid.rect("block").y, laid.rect("float").y)
    };
    assert_eq!(clears("ltr", "inline-start").0, 20.0);
    assert_eq!(clears("ltr", "inline-end"), (40.0, 50.0));
    assert_eq!(clears("rtl", "inline-start"), (40.0, 50.0));
    assert_eq!(clears("rtl", "inline-end").0, 20.0);

    // As its container's width is measured, a table that clears the float
    // before it goes under it.
    let width = |clear: &str| {
        lay_out(&format!(
            "{RESET}<div id=c style='display: inline-block; direction: rtl'>
               <div style='float: left; width: 50px; height: 20px'></div>
               <table style='float: left; clear: {clear}; direction: ltr; width: 60px'>
                 <tr><td></table></div>"
        ))
        .rect("c")
        .width
    };
    assert_eq!(width("inline-start"), 110.0);
    assert_eq!(width("inline-end"), 60.0);
}

/// A container whose `direction` changes puts its flow-relative floats on
/// the other side, though their own style is as it was; so does a float
/// whose own style changes stay by its container's.
#[test]
fn flow_relative_floats_change_sides_with_their_containers_direction() {
    let mut page = Page::new(&format!(
        "{RESET}<style>i {{ direction: ltr; float: inline-start; width: 50px; height: 20px }}
           div {{ display: flow-root }}</style><div id=blocks style='width: 300px'><i id=block></i><p></p></div>
         <div id=line style='width: 300px'>x<i id=inline></i></div>"
    ));
    let x = |page: &mut Page, id: &str| page.lay_out().rect(id).x;
    assert_eq!((x(&mut page, "block"), x(&mut page, "inline")), (0.0, 0.0));
    for id in ["blocks", "line"] {
        page.change(|cx, document| {
            cx.set_attribute(
                find(cx, document, id),
                "style",
                "width: 300px; direction: rtl",
            )
        });
    }
    page.check();
    assert_eq!(
        (x(&mut page, "block"), x(&mut page, "inline")),
        (250.0, 250.0)
    );
    for id in ["block", "inline"] {
        page.change(|cx, document| {
            cx.set_attribute(find(cx, document, id), "style", "width: 60px")
        });
    }
    page.check();
    assert_eq!(
        (x(&mut page, "block"), x(&mut page, "inline")),
        (240.0, 240.0)
    );
    page.change(|cx, document| {
        cx.set_attribute(find(cx, document, "blocks"), "style", "width: 300px")
    });
    page.check();
    assert_eq!(
        (x(&mut page, "block"), x(&mut page, "inline")),
        (0.0, 240.0)
    );
}

/// An `<svg>` whose content changes, which makes its box's style again,
/// stays floated to its container's side.
#[test]
fn a_flow_relative_float_keeps_its_side_when_its_svg_changes() {
    let mut page = Page::new(&format!(
        "{RESET}<div style='width: 300px; direction: rtl'>
           <svg id=svg width=50 height=20 style='float: inline-end; direction: rtl'>
             <rect id=rect width=10 height=10 /></svg>
           <svg id=start width=40 height=20 style='float: inline-start; direction: ltr'>
             <rect id=other width=10 height=10 /></svg></div>"
    ));
    let x = |page: &mut Page| {
        let laid = page.lay_out();
        (laid.rect("svg").x, laid.rect("start").x)
    };
    assert_eq!(x(&mut page), (0.0, 260.0));
    for id in ["rect", "other"] {
        page.change(|cx, document| cx.set_attribute(find(cx, document, id), "width", "20"));
    }
    page.check();
    assert_eq!(x(&mut page), (0.0, 260.0));
}
