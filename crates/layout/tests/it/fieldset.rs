//! `<fieldset>` and its rendered legend: which `<legend>` that is, where it
//! goes on the border and what it leaves the rest of the contents, and that
//! they stay so as the document changes.

use computed_style::{Overflow, ScrollBehavior};
use gfx::{PointF, SizeF};
use layout::{BoxFragment, BoxRole};

use crate::page::{Laid, Page, find, html, lay_out, r};

/// A 200px wide content box in 10px and 5px of padding and a 4px border, with
/// legends of 60×20: 16px past the border, so the rest starts at 25.
const STYLE: &str = "<style>
    body { margin: 0; font: 16px/20px sans-serif }
    fieldset { margin: 0; padding: 5px 10px; border: 4px solid; width: 200px }
    legend { padding: 0; width: 60px; height: 20px }
    p { margin: 0; height: 10px }
</style>";

fn laid(body: &str) -> Laid {
    lay_out(&format!("{STYLE}{body}"))
}

fn page(body: &str) -> Page {
    Page::new(&format!("{STYLE}{body}"))
}

#[test]
fn the_legend_goes_on_the_border_and_the_rest_below_it() {
    let laid = laid("<fieldset id=f><p id=a></p><legend id=l></legend><p id=b></p></fieldset>");
    assert_eq!(laid.rect("l"), r(14.0, 0.0, 60.0, 20.0));
    assert_eq!(laid.rect("a"), r(14.0, 25.0, 200.0, 10.0));
    assert_eq!(laid.rect("b"), r(14.0, 35.0, 200.0, 10.0));
    assert_eq!(laid.rect("f"), r(0.0, 0.0, 228.0, 54.0));
}

#[test]
fn a_fieldset_without_a_legend_is_a_flow_root() {
    let laid = laid(
        "<fieldset id=f><p id=a style='margin: 7px 0'></p></fieldset>
         <fieldset id=g><legend id=l></legend><p id=b style='margin: 7px 0'></p></fieldset>",
    );
    assert_eq!(laid.rect("a"), r(14.0, 16.0, 200.0, 10.0));
    assert_eq!(laid.rect("f").height, 42.0);
    assert_eq!(laid.children("f"), ["a"]);
    // Nor do margins get out of the contents under a legend.
    assert_eq!(laid.rect("b").y, 42.0 + 25.0 + 7.0);
    assert_eq!(laid.rect("g").height, 42.0 + 16.0);
}

#[test]
fn the_legend_is_the_first_that_is_a_child_in_flow() {
    let laid = laid(
        "<fieldset><legend id=float style='float: left'></legend>
           <legend id=abs style='position: absolute'></legend>
           <legend id=none style='display: none'></legend>
           <span><legend id=span></legend></span><div><legend id=div></legend></div>
           <section style='display: contents'><legend id=l></legend></section>
           <legend id=second></legend></fieldset>",
    );
    assert_eq!(laid.rect("l"), r(14.0, 0.0, 60.0, 20.0));
    assert_eq!(laid.rect("float").y, 25.0);
    assert_eq!(laid.rect("abs").y, 25.0);
    assert_eq!(laid.rect("span"), r(14.0, 25.0, 60.0, 20.0));
    assert_eq!(laid.rect("div").y, 45.0);
    assert_eq!(laid.rect("second").y, 65.0);
    // Nor is any other element's `<legend>` one.
    let laid = self::laid("<section style='border: 4px solid'><legend id=l></legend></section>");
    assert_eq!(laid.rect("l").y, 4.0);
}

#[test]
fn a_fieldset_in_a_legend_has_its_own() {
    let laid = laid(
        "<fieldset><legend id=outer style='width: auto; height: auto'>
           <fieldset style='width: 80px'><legend id=inner></legend><p></p></fieldset></legend>
           <p id=a></p></fieldset>",
    );
    assert_eq!(laid.rect("outer"), r(14.0, 0.0, 108.0, 44.0));
    assert_eq!(laid.rect("inner"), r(28.0, 0.0, 60.0, 20.0));
    assert_eq!(laid.rect("a").y, 49.0);
}

#[test]
fn a_legend_is_a_block_as_wide_as_its_content() {
    for display in [
        "inline",
        "block",
        "inline-block",
        "table-column",
        "flex",
        "list-item",
    ] {
        let laid = laid(&format!(
            "<fieldset><legend id=l style='width: auto; height: auto; display: {display}'>
               <p style='width: 30px'></p></legend><p id=a></p></fieldset>"
        ));
        assert_eq!(laid.rect("l"), r(14.0, 0.0, 30.0, 10.0), "{display}");
        assert_eq!(laid.rect("a").y, 15.0, "{display}");
    }
    // As wide as there is room for, and no wider if it can break.
    let laid = laid(
        "<fieldset><legend id=l style='width: auto; height: auto; font: 20px/20px Ahem'>
           XXXXXX XXXXXX</legend></fieldset>",
    );
    assert_eq!(laid.rect("l"), r(14.0, 0.0, 200.0, 40.0));
}

#[test]
fn a_fieldset_has_a_box_whatever_its_display() {
    for display in [
        "block",
        "table",
        "table-column",
        "table-cell",
        "list-item",
        "-webkit-box",
    ] {
        let laid = laid(&format!(
            "<fieldset id=f style='display: {display}'><legend id=l></legend><p id=a></p></fieldset>"
        ));
        assert_eq!(laid.rect("f"), r(0.0, 0.0, 228.0, 44.0), "{display}");
        assert_eq!(laid.rect("a"), r(14.0, 25.0, 200.0, 10.0), "{display}");
    }
    for display in [
        "inline",
        "inline-block",
        "inline-table",
        "inline-flex",
        "inline-grid",
    ] {
        let laid = laid(&format!(
            "<div>X<fieldset id=f style='display: {display}; width: auto; vertical-align: top'>
               <legend id=l></legend><p id=a></p></fieldset></div>"
        ));
        let f = laid.rect("f");
        assert!(f.x > 0.0, "{display}: {f:?}");
        assert_eq!((f.width, f.height), (88.0, 44.0), "{display}");
    }
    let laid = laid("<fieldset id=f style='display: contents'><legend id=l></legend></fieldset>");
    assert_eq!(laid.origin("l"), PointF::new(0.0, 0.0));
}

/// The left edge of a fieldset's legend, with `attributes`, in one with
/// `fieldset`'s.
fn legend_x(fieldset: &str, attributes: &str) -> f32 {
    laid(&format!(
        "<fieldset {fieldset}><legend id=l {attributes}></legend></fieldset>"
    ))
    .rect("l")
    .x
}

#[test]
fn the_legend_is_aligned_by_its_margins_and_justify_self() {
    let (start, centre, end) = (14.0, 84.0, 154.0);
    for (attributes, x) in [
        ("", start),
        ("align=left", start),
        ("align=center", centre),
        ("align=RIGHT", end),
        ("align=justify", start),
        ("style='justify-self: center'", centre),
        ("style='justify-self: end'", end),
        ("style='justify-self: flex-end'", end),
        ("style='justify-self: right'", end),
        ("style='justify-self: self-end; direction: rtl'", start),
        ("style='justify-self: self-start; direction: rtl'", end),
        ("style='margin: 0 auto'", centre),
        ("style='margin-left: auto'", end),
        ("style='margin-right: auto' align=right", start),
        ("style='margin-left: 10px'", start + 10.0),
        ("style='margin-right: 10px' align=right", end - 10.0),
        (
            "style='margin: 0 auto 0 20px; width: 100px' align=right",
            start + 20.0,
        ),
        // Not by its text's alignment.
        ("style='text-align: center'", start),
    ] {
        assert_eq!(legend_x("", attributes), x, "{attributes}");
    }
    // Wider than the room there is, it starts where the room does.
    for attributes in ["align=center", "style='margin: 0 auto'"] {
        let laid = laid(&format!(
            "<style>legend {{ width: 300px }}</style>
             <fieldset style='min-width: 0'><legend id=l {attributes}></legend></fieldset>"
        ));
        assert_eq!(laid.rect("l").x, start, "{attributes}");
    }
    // Nor by the fieldset's `text-align` or `justify-items`.
    assert_eq!(legend_x("style='text-align: right'", ""), start);
    assert_eq!(legend_x("style='justify-items: center'", ""), start);
    // In the fieldset's direction, whatever its own.
    for (attributes, x) in [
        ("", end),
        ("align=left", start),
        ("align=right", end),
        ("style='justify-self: end'", start),
        ("style='direction: ltr'", end),
        ("style='margin-left: 10px'", end),
        ("style='margin-right: 10px'", end - 10.0),
        ("style='margin-left: auto'", end),
        ("style='margin-right: auto'", start),
    ] {
        assert_eq!(legend_x("dir=rtl", attributes), x, "rtl {attributes}");
    }
}

#[test]
fn the_legends_margins_and_the_border_say_how_far_down_it_goes() {
    for (border, margin, legend, contents) in [
        // On a thin border it starts at the top, and the rest below it.
        (4, "0", 0.0, 25.0),
        (4, "7px 0 0", 7.0, 32.0),
        (4, "0 0 3px", 0.0, 28.0),
        (4, "-6px 0", -6.0, 13.0),
        // In the middle of a wide one, which it takes no room past,
        (40, "0", 10.0, 45.0),
        (40, "3px 0 7px", 10.0, 45.0),
        // or as near to it as its margins let it.
        (40, "0 0 15px", 5.0, 45.0),
        (40, "15px 0 0", 15.0, 45.0),
        (40, "18px 0 12px", 18.0, 55.0),
    ] {
        let laid = laid(&format!(
            "<fieldset id=f style='border-top-width: {border}px'>
               <legend id=l style='margin: {margin}'></legend><p id=a></p></fieldset>"
        ));
        let case = format!("border {border}, margin {margin}");
        assert_eq!(laid.rect("l").y, legend, "{case}");
        assert_eq!(laid.rect("a").y, contents, "{case}");
        assert_eq!(laid.rect("f").height, contents + 10.0 + 5.0 + 4.0, "{case}");
    }
}

#[test]
fn a_relative_legend_moves_and_the_rest_stays() {
    let laid = laid(
        "<fieldset id=f><legend id=l style='position: relative; top: 30px; left: 10%'></legend>
           <p id=a></p></fieldset>",
    );
    assert_eq!(laid.rect("l"), r(34.0, 30.0, 60.0, 20.0));
    assert_eq!(laid.rect("a").y, 25.0);
}

#[test]
fn a_fieldsets_height_is_the_borders_and_the_contents() {
    let fieldset = |style: &str, kid: &str| {
        let laid = laid(&format!(
            "<fieldset id=f style='{style}'><legend id=l></legend>
               <p id=a style='{kid}'></p></fieldset>"
        ));
        (laid.rect("f").height, laid.rect("a").height)
    };
    // The legend takes room from the height it has: 100px less 16px.
    assert_eq!(fieldset("height: 100px", "height: 100%"), (118.0, 84.0));
    assert_eq!(
        fieldset("height: 118px; box-sizing: border-box", "height: 50%"),
        (118.0, 42.0)
    );
    // Never less than the legend and its own edges take.
    assert_eq!(fieldset("height: 3px", "height: 100%"), (34.0, 0.0));
    assert_eq!(fieldset("max-height: 3px", ""), (34.0, 10.0));
    // A `min-height` is none for percentages, nor a `max-height` there is room
    // in.
    assert_eq!(fieldset("min-height: 100px", "height: 100%"), (118.0, 0.0));
    assert_eq!(fieldset("max-height: 50px", "height: 100%"), (34.0, 0.0));
    assert_eq!(fieldset("max-height: 50px", "height: 100px"), (68.0, 100.0));
    // The contents' box is never less than their padding.
    for display in ["block", "flex", "grid"] {
        let laid = laid(&format!(
            "<fieldset style='position: relative; height: 3px; display: {display}'><legend></legend>
               <p id=a style='position: absolute; inset: 0; height: auto'></p></fieldset>"
        ));
        assert_eq!(laid.rect("a"), r(4.0, 20.0, 220.0, 10.0), "{display}");
    }
    // The legend's percentages are of all of the height.
    let laid = self::laid(
        "<fieldset style='height: 100px'><legend id=l style='height: 40%'></legend>
           <p id=a></p></fieldset>",
    );
    assert_eq!(laid.rect("l").height, 40.0);
    assert_eq!(laid.rect("a").y, 45.0);
}

#[test]
fn contents_are_laid_out_in_what_a_max_height_leaves() {
    // The items shrink into the 30px the legend leaves.
    let laid = laid(
        "<fieldset id=f style='max-height: 46px; display: flex; flex-flow: column'>
           <legend></legend><p id=a></p><p></p><p id=c></p><p id=d></p></fieldset>",
    );
    assert_eq!(laid.rect("f").height, 64.0);
    assert_eq!(laid.rect("a"), r(14.0, 25.0, 200.0, 7.5));
    assert_eq!(laid.rect("d").bottom(), 55.0);
    // Or wrap there, and percentages are of it.
    let laid = self::laid(
        "<fieldset style='max-height: 46px; display: flex; flex-flow: column wrap;
                          align-content: flex-start'>
           <legend></legend><p style='width: 20px'></p><p style='width: 20px'></p>
           <p id=c style='width: 20px'></p><p id=d style='width: 20px; min-height: 5px; height: 50%'></p></fieldset>",
    );
    assert_eq!(laid.rect("c"), r(14.0, 45.0, 20.0, 10.0));
    assert_eq!(laid.rect("d"), r(34.0, 25.0, 20.0, 15.0));
}

#[test]
fn a_fieldset_is_as_wide_as_the_wider_of_the_legend_and_the_rest() {
    let width = |fieldset: &str, legend: u32, kid: u32| {
        laid(&format!(
            "<fieldset id=f style='{fieldset}'>
               <legend style='width: {legend}px; margin: 0 5px'></legend>
               <p style='width: {kid}px'></p></fieldset>"
        ))
        .rect("f")
        .width
    };
    for fieldset in [
        "float: left; width: auto",
        "width: min-content",
        "width: max-content",
    ] {
        assert_eq!(width(fieldset, 100, 50), 138.0, "{fieldset}");
        assert_eq!(width(fieldset, 30, 50), 78.0, "{fieldset}");
    }
    // `min-inline-size: min-content`, of which it can have less if told to.
    assert_eq!(width("width: 10px", 100, 50), 138.0);
    assert_eq!(width("width: 10px", 30, 50), 78.0);
    assert_eq!(width("width: 10px; min-width: 0", 100, 50), 38.0);
    // Between its narrowest and widest, all the room there is.
    let laid = laid(
        "<div style='width: 100px; font: 20px/20px Ahem'><fieldset id=f style='float: left;
           width: auto'><legend style='width: auto; height: auto'>XX XX XX</legend></fieldset></div>",
    );
    assert_eq!(laid.rect("f").width, 100.0);
}

#[test]
fn a_flex_or_grid_fieldsets_contents_are_its_items() {
    let laid = laid(
        "<fieldset style='display: flex; gap: 5px; justify-content: flex-end; align-items: end'>
           <legend id=l></legend><p id=a style='width: 20px'></p>
           <p id=b style='width: 30px; height: 30px'></p></fieldset>",
    );
    assert_eq!(laid.rect("l"), r(14.0, 0.0, 60.0, 20.0));
    assert_eq!(laid.rect("a"), r(159.0, 45.0, 20.0, 10.0));
    assert_eq!(laid.rect("b"), r(184.0, 25.0, 30.0, 30.0));
    // Whatever `order` the legend has.
    let laid = self::laid(
        "<fieldset id=all style='display: flex; flex-wrap: wrap; height: 116px; align-content: center;
                          row-gap: 20px'>
           <legend id=l style='order: 1'></legend><p id=a style='width: 150px'></p>
           <p id=b style='width: 150px'></p></fieldset>
         <fieldset style='display: inline-flex'><legend></legend><p id=c style='width: 20px'></p>
           <p id=d style='width: 20px'></p></fieldset>
         <fieldset style='display: grid; grid-template-columns: 30px 40px'><legend></legend>
           <p id=e></p><p id=f></p></fieldset>",
    );
    assert_eq!(laid.rect("l"), r(14.0, 0.0, 60.0, 20.0));
    assert_eq!(laid.children("all"), ["l", "-"]);
    assert_eq!(laid.rect("a").y, 55.0);
    assert_eq!(laid.rect("b").y, 85.0);
    assert_eq!(laid.rect("d").x, 34.0);
    assert_eq!((laid.rect("e").width, laid.rect("f").width), (30.0, 40.0));
    let laid = self::laid(
        "<fieldset style='display: grid; grid: \"x y\" 30px / 50px 1fr; align-items: center;
                          justify-items: end'>
           <legend id=l></legend><p id=a style='grid-area: y; width: 20px'></p></fieldset>
         <fieldset style='display: grid; grid-auto-flow: column; grid-auto-columns: 40px;
                          grid-auto-rows: 15px'>
           <legend></legend><p id=b></p><p id=c style='height: auto'></p></fieldset>
         <fieldset style='display: flex; flex-flow: column'><legend></legend><p></p>
           <p id=d></p></fieldset>",
    );
    assert_eq!(laid.rect("l"), r(14.0, 0.0, 60.0, 20.0));
    assert_eq!(laid.rect("a"), r(194.0, 35.0, 20.0, 10.0));
    let first = 25.0 + 30.0 + 9.0;
    assert_eq!(laid.rect("c"), r(54.0, first + 25.0, 40.0, 15.0));
    assert_eq!(laid.rect("d").y, first + 49.0 + 35.0);
    // A floated `<legend>` in a flex one is no legend, but an item.
    let laid = self::laid(
        "<fieldset style='display: flex'><legend id=l style='float: left'></legend>
           <p id=a style='width: 20px'></p></fieldset>",
    );
    assert_eq!(laid.rect("l").y, 9.0);
    assert_eq!(laid.origin("a"), PointF::new(74.0, 9.0));
}

#[test]
fn positioned_boxes_go_by_the_box_they_are_in() {
    let page = |fieldset: &str, position: &str| {
        laid(&format!(
            "<fieldset id=f style='margin: 100px; {fieldset}'>
               <legend id=l><p id=a style='position: {position}; inset: 0 auto auto 0; width: 5px'>
               </p></legend>
               <p id=b style='position: {position}; inset: 0; height: auto'></p><p></p></fieldset>"
        ))
    };
    for (fieldset, position) in [
        ("position: relative", "absolute"),
        ("transform: translate(0)", "absolute"),
        ("transform: translate(0)", "fixed"),
    ] {
        let laid = page(fieldset, position);
        // The legend's in the fieldset's padding box; the others in the
        // contents', which is below the legend.
        assert_eq!(laid.rect("a"), r(104.0, 104.0, 5.0, 10.0), "{fieldset}");
        assert_eq!(laid.rect("b"), r(104.0, 120.0, 220.0, 20.0), "{fieldset}");
    }
    // Where it would be, in the legend's contents.
    let laid = laid(
        "<fieldset style='position: relative'><legend id=l style='margin: 6px 0 0 30px'>
           <p id=a style='position: absolute; width: 5px'></p></legend></fieldset>",
    );
    assert_eq!(laid.origin("a"), laid.origin("l"));
    assert_eq!(laid.origin("a"), PointF::new(44.0, 6.0));
    for (fieldset, position) in [("", "absolute"), ("position: relative", "fixed")] {
        let laid = page(fieldset, position);
        assert_eq!(laid.rect("a"), r(0.0, 0.0, 5.0, 10.0), "{fieldset}");
        assert_eq!(laid.rect("b"), r(0.0, 0.0, 800.0, 600.0), "{fieldset}");
    }
}

#[test]
fn a_fieldsets_baseline_is_its_contents() {
    let laid = laid(
        "<div style='line-height: 0'><fieldset id=f style='display: inline-block'>
           <legend>L</legend><div style='font: 20px/20px Ahem'>X<br>X</div></fieldset
           ><span id=s style='display: inline-block; width: 1px; height: 50px'></span></div>",
    );
    // An inline block's is its last line's: Ahem's is 16px down a 20px line.
    assert_eq!(
        laid.rect("s").y + 50.0,
        laid.rect("f").y + 25.0 + 20.0 + 16.0
    );
    let laid = self::laid(
        "<div style='display: flex; align-items: baseline'><fieldset id=f>
           <legend>L</legend><div style='font: 20px/20px Ahem'>X<br>X</div></fieldset
           ><span id=s style='width: 1px; height: 50px'></span>
           <fieldset id=g style='contain: layout'><legend>L</legend>X</fieldset></div>",
    );
    // A flex item's its first's, and none with layout containment.
    assert_eq!(laid.rect("s").y + 50.0, laid.rect("f").y + 25.0 + 16.0);
    assert_eq!(laid.rect("g").bottom(), laid.rect("s").bottom());
}

#[test]
fn an_inline_fieldsets_baseline_goes_by_how_its_contents_are_laid_out() {
    let ahem = "font: 20px/20px Ahem";
    for (display, contents, baseline) in [
        (
            "inline-block",
            format!("<div style='{ahem}'>X<br>X</div>"),
            61.0,
        ),
        (
            "inline-flex",
            format!("<div style='{ahem}'>X<br>X</div>"),
            41.0,
        ),
        (
            "inline-grid",
            format!("<div style='{ahem}'>X<br>X</div>"),
            41.0,
        ),
        // Without a line in them, its bottom edge: the legend's isn't one.
        ("inline-block", String::new(), 34.0),
        ("inline-flex", String::new(), 34.0),
    ] {
        let laid = laid(&format!(
            "<div style='line-height: 0'><fieldset id=f style='display: {display}'>
               <legend style='line-height: 20px'>L</legend>{contents}</fieldset
               ><span id=s style='display: inline-block; width: 1px; height: 90px'></span></div>"
        ));
        let at = laid.rect("s").bottom() - laid.rect("f").y;
        assert_eq!(at, baseline, "{display} {contents}");
    }
}

#[test]
fn percentages_and_calc_in_a_fieldsets_padding() {
    let laid = laid(
        "<div style='width: 400px'><fieldset id=f style='width: auto;
           padding: 10% calc(5% + 1px)'><legend id=l style='margin-left: 10%'></legend>
           <p id=a></p></fieldset></div>",
    );
    // Of the width around the fieldset; the legend's of the fieldset's.
    assert_eq!(laid.rect("a"), r(25.0, 60.0, 350.0, 10.0));
    assert_eq!(laid.rect("l").x, 60.0);
    assert_eq!(laid.rect("f"), r(0.0, 0.0, 400.0, 114.0));
}

#[test]
fn size_containment_leaves_the_legend_out_of_the_size() {
    let laid = laid(
        "<fieldset id=f style='contain: size'><legend id=l></legend><p id=a></p></fieldset>
         <fieldset id=g style='contain: inline-size; float: left; width: auto; min-width: 0'>
           <legend></legend><p></p></fieldset>",
    );
    assert_eq!(laid.rect("f").height, 18.0);
    assert_eq!(laid.rect("l"), r(14.0, 0.0, 60.0, 20.0));
    assert_eq!(laid.rect("a").y, 25.0);
    assert_eq!(laid.rect("g").width, 28.0);
    assert_eq!(laid.rect("g").height, 44.0);
    // Nor what it is at least.
    let laid = self::laid(
        "<fieldset id=f style='contain: size; width: 20px; height: 1px'>
           <legend></legend><p></p></fieldset>",
    );
    assert_eq!(laid.rect("f"), r(0.0, 0.0, 48.0, 19.0));
}

#[test]
fn a_fieldsets_aspect_ratio_makes_it_no_less_than_its_contents() {
    // Its height, and what `100%` is in it.
    let fieldset = |style: &str| {
        let laid = laid(&format!(
            "<fieldset id=f style='aspect-ratio: 20 / 1; {style}'><legend></legend>
               <p id=a style='height: 100%'></p><p style='height: 20px'></p></fieldset>"
        ));
        (laid.rect("f").height, laid.rect("a").height)
    };
    assert_eq!(fieldset(""), (54.0, 20.0));
    assert_eq!(fieldset("padding-top: 45px"), (94.0, 20.0));
    assert_eq!(fieldset("aspect-ratio: 2 / 1"), (118.0, 84.0));
    // But for one that says how tall it is, at least or not, or scrolls.
    assert_eq!(fieldset("height: 20px"), (38.0, 4.0));
    assert_eq!(fieldset("min-height: 0"), (34.0, 0.0));
    assert_eq!(fieldset("overflow: hidden"), (34.0, 0.0));
}

#[test]
fn a_fieldset_is_as_wide_as_its_table_cell() {
    let laid = laid(
        "<table style='border-spacing: 0; width: 300px'><td style='padding: 0'>
           <fieldset id=f style='width: auto'><legend id=l align=right></legend><p id=a></p>
           </fieldset></table>",
    );
    assert_eq!(laid.rect("f"), r(0.0, 0.0, 300.0, 44.0));
    assert_eq!(laid.rect("l").x, 226.0);
}

/// `id`'s attribute `name` is `value` from now on; the update is checked
/// against building the tree again ([`Page::change`]).
fn set(page: &mut Page, id: &str, name: &str, value: &str) -> Laid {
    page.change(|cx, document| cx.set_attribute(find(cx, document, id), name, value));
    page.lay_out()
}

#[test]
fn legends_come_and_go() {
    for display in ["block", "flex", "inline-grid"] {
        let mut page = page(&format!(
            "<fieldset id=f style='display: {display}'><p id=a></p><legend id=l></legend>
               <legend id=m></legend></fieldset>"
        ));
        assert_eq!(page.lay_out().rect("l").y, 0.0);
        // Out of flow, the next one is the legend, and back.
        let laid = set(&mut page, "l", "style", "float: left");
        assert_eq!(laid.rect("m").y, 0.0, "{display}");
        assert!(laid.rect("l").y > 0.0, "{display}");
        let laid = set(&mut page, "l", "style", "");
        assert_eq!(laid.rect("l").y, 0.0, "{display}");
        assert!(laid.rect("m").y > 0.0, "{display}");
        // None left: the contents are the fieldset's own.
        page.change(|cx, document| cx.remove(find(cx, document, "l")));
        page.change(|cx, document| cx.remove(find(cx, document, "m")));
        assert_eq!(page.lay_out().rect("a").y, 9.0, "{display}");
        assert_eq!(page.lay_out().children("f"), ["a"], "{display}");
        // One put in.
        page.change(|cx, document| {
            let legend = cx.create_element(document, html("legend"));
            cx.set_attribute(legend, "id", "n");
            cx.append_child(find(cx, document, "f"), legend).unwrap();
        });
        assert_eq!(page.lay_out().rect("n").y, 0.0, "{display}");
        assert_eq!(page.lay_out().rect("a").y, 25.0, "{display}");
    }
}

#[test]
fn a_change_reaches_the_box_with_the_contents() {
    let mut page = page(
        "<div id=d><fieldset id=f>x<legend id=l>y</legend><p id=a style='width: 20px'></p>
           <p id=b style='width: 20px'></p></fieldset></div>",
    );
    let left = |laid: &Laid| laid.rect("b").x;
    assert_eq!(left(&page.lay_out()), 14.0);
    assert!(left(&set(&mut page, "f", "style", "display: flex")) > 34.0);
    let laid = set(
        &mut page,
        "f",
        "style",
        "display: grid; grid-auto-flow: column",
    );
    let grid = left(&laid);
    assert!(grid > 34.0);
    let laid = set(
        &mut page,
        "f",
        "style",
        "display: grid; grid-auto-flow: row",
    );
    assert_eq!(left(&laid), 14.0);
    let laid = set(&mut page, "f", "style", "padding: 30px");
    assert_eq!(laid.rect("a").y, 70.0);
    // What only paints, of the text in it too, builds nothing.
    for display in ["block", "flex"] {
        for paint in ["", "color: red", "color: red; transform: scale(2)"] {
            let style = format!("display: {display}; {paint}");
            let update = page.change(|cx, document| {
                cx.set_attribute(find(cx, document, "f"), "style", &style);
            });
            assert!(paint.is_empty() || update.built == 0, "{style}");
        }
    }
    // A legend whose `display` says otherwise is a block still.
    set(&mut page, "f", "style", "");
    set(&mut page, "l", "style", "display: inline-flex");
    let update = page.change(|cx, document| {
        cx.set_attribute(
            find(cx, document, "l"),
            "style",
            "display: inline-flex; color: blue",
        );
    });
    assert_eq!(update.built, 0);
    // Its text, its legend's text, and what the legend is as wide as.
    set(&mut page, "l", "style", "width: auto; padding: 0 3px");
    page.change(|cx, document| {
        let text = cx.first_child(find(cx, document, "l")).unwrap();
        cx.set_data(text, "a longer legend");
    });
    let laid = page.lay_out();
    assert!(laid.rect("l").width > 80.0);
}

#[test]
fn the_border_goes_by_the_legend_it_has() {
    let mut page = page("<fieldset id=f><p></p><legend id=l></legend></fieldset>");
    let on_border = |laid: &Laid| {
        let legend = laid.fragment("f").legend_on_border();
        legend.map(|legend| (legend.border_start, legend.cutout))
    };
    let usual = Some((8.0, r(14.0, 0.0, 60.0, 20.0)));
    assert_eq!(on_border(&page.lay_out()), usual);
    let laid = set(&mut page, "l", "style", "margin: 3px 5px 1px");
    assert_eq!(on_border(&laid), Some((11.0, r(19.0, 0.0, 60.0, 24.0))));
    // Its middle is the border's as far as its margins let it.
    let laid = set(&mut page, "l", "style", "margin-top: -15px; height: 40px");
    assert_eq!(on_border(&laid), Some((3.0, r(14.0, 0.0, 60.0, 25.0))));
    let laid = set(&mut page, "l", "style", "margin-top: -30px");
    assert_eq!(on_border(&laid), Some((0.0, r(14.0, 0.0, 60.0, 4.0))));
    let laid = set(
        &mut page,
        "l",
        "style",
        "position: relative; left: 5px; top: 5px",
    );
    assert_eq!(on_border(&laid), usual);
    assert_eq!(
        on_border(&set(&mut page, "l", "style", "float: left")),
        None
    );
    assert_eq!(on_border(&set(&mut page, "l", "style", "")), usual);
    // One the border has room for, below its middle, doesn't move it.
    set(&mut page, "l", "style", "margin-top: 15px; height: 10px");
    let laid = set(&mut page, "f", "style", "border-top-width: 30px");
    assert_eq!(on_border(&laid), Some((0.0, r(14.0, 0.0, 60.0, 30.0))));
    set(&mut page, "l", "style", "");
    // One that is skipped isn't on it.
    let laid = set(&mut page, "f", "style", "content-visibility: hidden");
    assert_eq!(on_border(&laid), None);
    assert_eq!(on_border(&set(&mut page, "f", "style", "")), usual);
    // Its states, and a look that lays nothing out, leave it there.
    assert_eq!(
        on_border(&set(&mut page, "f", "style", "color: red")),
        usual
    );
    assert_eq!(on_border(&set(&mut page, "f", "disabled", "")), usual);
}

#[test]
fn a_fieldset_becomes_inline_and_a_block_again() {
    let mut page = page(
        "<div>x<fieldset id=f style='display: block'><legend></legend><p></p></fieldset>y</div>",
    );
    assert_eq!(page.lay_out().rect("f").x, 0.0);
    assert!(
        set(&mut page, "f", "style", "display: inline-table")
            .rect("f")
            .x
            > 0.0
    );
    assert!(set(&mut page, "f", "style", "display: inline").rect("f").x > 0.0);
    assert_eq!(
        set(&mut page, "f", "style", "display: table").rect("f").x,
        0.0
    );
}

#[test]
fn positioned_contents_follow_the_fieldset_becoming_their_container() {
    let mut page = page(
        "<fieldset id=f style='margin-top: 50px'><legend id=l></legend><p></p>
           <p id=a style='position: absolute; top: 0'></p></fieldset>",
    );
    assert_eq!(page.lay_out().rect("a").y, 0.0);
    let laid = set(
        &mut page,
        "f",
        "style",
        "margin-top: 50px; position: relative",
    );
    assert_eq!(laid.rect("a").y, 70.0);
    let laid = set(&mut page, "f", "style", "margin-top: 50px");
    assert_eq!(laid.rect("a").y, 0.0);
}

/// The box `id`'s contents scroll in, and where it is in `id`'s.
fn scroller<'a>(laid: &'a Laid, id: &str) -> (&'a BoxFragment, PointF) {
    laid.fragment(id).scroller_and_offset()
}

#[test]
fn what_is_below_the_legend_scrolls() {
    let laid = laid(
        "<fieldset id=f style='min-width: 0; height: 40px; overflow: hidden scroll;
                  scroll-behavior: smooth; border-radius: 9px'>
           <legend id=l></legend><p id=a style='width: 300px; height: 90px'></p></fieldset>",
    );
    let id = laid.node("f");
    let (port, at) = scroller(&laid, "f");
    // Inside the border, from the legend's end down.
    assert_eq!(
        (at, port.size),
        (PointF::new(4.0, 20.0), SizeF::new(220.0, 34.0))
    );
    assert_eq!(port.scroll_element(), Some(id));
    let style = &port.style;
    assert_eq!(
        (style.overflow_x, style.overflow_y),
        (Overflow::Hidden, Overflow::Scroll)
    );
    assert_eq!(style.rare.scroll_behavior, ScrollBehavior::Smooth);
    let fieldset = laid.fragment("f");
    assert_eq!(style.rare.border_radius, fieldset.style.rare.border_radius);
    // Not the box around both.
    assert_eq!(fieldset.scroll_element(), None);
    assert_eq!(fieldset.style.overflow_y, Overflow::Visible);
    // The element's, though: 300 and 90 in the padding.
    let size = layout::scroll_size(&laid.view, id);
    assert_eq!(size, Some(SizeF::new(320.0, 100.0)));

    // Without a legend it is its own box that does.
    let laid = self::laid("<fieldset id=f style='overflow: auto'><p></p></fieldset>");
    let (port, at) = scroller(&laid, "f");
    assert_eq!((port.role, at), (BoxRole::Other, PointF::new(0.0, 0.0)));
    assert_eq!(port.scroll_element(), Some(laid.node("f")));
}

#[test]
fn the_legend_stays_as_the_rest_scrolls() {
    let page = page(
        "<fieldset id=f style='height: 40px; overflow: auto'><legend id=l></legend>
           <p id=a style='height: 90px'></p></fieldset>
         <fieldset id=g><legend></legend></fieldset>",
    );
    let view = page.view();
    let scroll = [(page.id("f"), PointF::new(3.0, 30.0))]
        .into_iter()
        .collect();
    let sticky = Default::default();
    let geometry = page
        .tree
        .geometry(&view, PointF::new(0.0, 0.0), &scroll, &sticky);
    let rect = |id| geometry.client_rects(page.id(id))[0];
    assert_eq!(rect("l"), r(14.0, 0.0, 60.0, 20.0));
    assert_eq!(rect("a"), r(11.0, -5.0, 200.0, 90.0));
    let offset = |id| {
        geometry
            .element_box(page.id(id))
            .unwrap()
            .block
            .unwrap()
            .scroll
    };
    assert_eq!(offset("f"), Some(PointF::new(3.0, 30.0)));
    assert_eq!(offset("g"), None);
    let walked = layout::element_box(&view, &scroll, &sticky, page.id("f"));
    assert_eq!(walked, geometry.element_box(page.id("f")));
}

/// A fieldset clips at its padding box whatever its `overflow-clip-margin`,
/// with a legend or without (Blink's anonymous box for the contents, which
/// clips them, doesn't have it).
#[test]
fn a_fieldset_has_no_clip_margin() {
    let mut page = page(
        "<fieldset id=f style='overflow: clip; overflow-clip-margin: 40px'><legend id=l></legend>
           <div style='width: 2000px; height: 10px'></div></fieldset>",
    );
    let margins = |laid: &Laid| {
        let outer = laid.fragment("f");
        let inner = scroller(laid, "f").0;
        [outer, inner].map(layout::overflow_clip_margin)
    };
    assert_eq!(margins(&page.lay_out()), [None, None]);
    let clip = "overflow: clip; overflow-clip-margin: 50px; min-width: 0";
    assert_eq!(margins(&set(&mut page, "f", "style", clip)), [None, None]);
    page.change(|cx, document| {
        let legend = find(cx, document, "l");
        cx.remove(legend);
    });
    assert_eq!(margins(&page.lay_out()), [None, None]);
    let clip = "overflow: clip; overflow-clip-margin: 60px";
    assert_eq!(margins(&set(&mut page, "f", "style", clip)), [None, None]);
}

#[test]
fn a_change_of_overflow_reaches_the_box_that_scrolls() {
    let mut page = page(
        "<fieldset id=f><legend id=l></legend>
           XXXXXXXXXXXXXXX</fieldset>",
    );
    let scrolls = |laid: &Laid| {
        let (port, _) = scroller(laid, "f");
        (port.role, port.scroll_element().is_some())
    };
    let laid = page.lay_out();
    let content = BoxRole::FieldsetContent(laid.node("f"));
    assert_eq!(scrolls(&laid), (content, false));
    let base = "min-width: 0; white-space: nowrap; font: 20px/20px Ahem;";
    let mut to = |style: &str| set(&mut page, "f", "style", &format!("{base}{style}"));
    assert_eq!(scrolls(&to("overflow: auto")), (content, true));
    // Its text ends with an ellipsis.
    let runs = |laid: &Laid| scroller(laid, "f").0.lines[0].runs.len();
    let cut = to("overflow: hidden; text-overflow: ellipsis");
    assert_eq!(scrolls(&cut), (content, true));
    assert_eq!((runs(&cut), runs(&to("overflow: hidden"))), (2, 1));
    // Only the box with the contents has what changed.
    for behavior in ["smooth", "auto"] {
        let laid = to(&format!("overflow: hidden; scroll-behavior: {behavior}"));
        let smooth = scroller(&laid, "f").0.style.rare.scroll_behavior == ScrollBehavior::Smooth;
        assert_eq!(smooth, behavior == "smooth");
    }
    assert_eq!(scrolls(&to("")), (content, false));
    to("overflow: auto");
    page.change(|cx, document| {
        let legend = find(cx, document, "l");
        cx.remove(legend);
    });
    assert_eq!(scrolls(&page.lay_out()), (BoxRole::Other, true));
}

#[test]
fn a_scrolling_fieldset_is_a_scrolling_item() {
    // It shrinks past its contents, as one without a legend does.
    for legend in ["", "<legend></legend>"] {
        let laid = laid(&format!(
            "<div style='display: flex; width: 50px'>
               <fieldset id=a style='width: auto; min-width: auto; overflow: auto'>{legend}
                 <p style='width: 200px'></p></fieldset></div>
             <div style='display: flex; width: 50px'>
               <fieldset id=b style='width: auto; min-width: auto; overflow: clip'>{legend}
                 <p style='width: 200px'></p></fieldset></div>"
        ));
        assert_eq!(laid.rect("a").width, 50.0, "{legend}");
        assert_eq!(laid.rect("b").width, 228.0, "{legend}");
    }
    // Nor is the height its ratio gives it at least theirs.
    let laid = laid(
        "<fieldset id=f style='aspect-ratio: 10; overflow: hidden'><legend></legend>
           <p style='height: 90px'></p></fieldset>",
    );
    assert_eq!(laid.rect("f").height, 38.0);
}

/// The flex container around it is laid out again when it starts to scroll, and
/// when it no longer does.
#[test]
fn a_fieldset_that_starts_to_scroll_may_shrink() {
    let mut page = page(
        "<div style='display: flex; width: 50px'><fieldset id=f><legend></legend>
           <p style='width: 200px'></p></fieldset></div>",
    );
    for (overflow, width) in [("auto", 50.0), ("visible", 228.0), ("hidden", 50.0)] {
        let style = format!("width: auto; min-width: auto; overflow: {overflow}");
        let laid = set(&mut page, "f", "style", &style);
        assert_eq!(laid.rect("f").width, width, "{overflow}");
    }
}

/// On a line, a scrolling fieldset's baseline is its contents', as Blink's and
/// Gecko's is.
#[test]
fn a_scrolling_fieldset_sits_on_its_contents_baseline() {
    for display in ["inline-block", "inline-flex"] {
        for overflow in ["visible", "auto", "clip"] {
            let laid = laid(&format!(
                "<div id=d style='font: 20px/20px Ahem'>
                   <fieldset id=f style='display: {display}; overflow: {overflow}'>
                     <legend></legend>X</fieldset><i id=i style='display: inline-block;
                     width: 1px; height: 50px'></i></div>"
            ));
            // Ahem's is 16 down its 20.
            let baseline = laid.rect("i").bottom() - laid.rect("f").y;
            assert_eq!(baseline, 25.0 + 16.0, "{display} {overflow}");
        }
    }
}
