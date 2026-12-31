//! `calc()` of a length and a percentage in layout: each resolved against
//! the size its percentage is of, in block, flex and grid layout, and
//! through taffy's handles.

use std::collections::BTreeMap;

use gfx::RectF;

use crate::page::r;

/// Border boxes in LayoutView coordinates, by `id` attribute.
fn lay_out(html: &str) -> BTreeMap<String, RectF> {
    crate::page::lay_out(&format!("<style>html, body {{ margin: 0 }}</style>{html}")).rects
}

#[test]
fn in_block_layout() {
    let l = lay_out(
        "<div id=outer style='width: 400px; height: 200px'>
           <div id=a style='width: calc(50% - 20px); height: calc(10% + 5px);
                             margin-left: calc(10% + 2px); padding-right: calc(5% + 1px)'></div>
           <div id=b style='width: calc(100% + 10px); height: 1px'></div>
           <div id=c style='width: min(100px, 50px); height: clamp(1px, 3px, 2px)'></div>
         </div>",
    );
    // 50% of 400 less 20, and the padding, 5% of 400 and 1; 10% of 200
    // and 5; 10% of 400 and 2.
    assert_eq!(l["a"], r(42.0, 0.0, 201.0, 25.0));
    assert_eq!(l["b"].width, 410.0);
    assert_eq!(l["c"].width, 50.0);
    assert_eq!(l["c"].height, 2.0);
}

#[test]
fn a_negative_result_is_clamped_where_none_is_allowed() {
    let l = lay_out(
        "<div style='width: 100px'>
           <div id=a style='width: calc(10% - 50px); height: 1px'></div>
           <div id=b style='width: 50px; padding-left: calc(10% - 50px); height: 1px'></div>
         </div>",
    );
    assert_eq!(l["a"].width, 0.0);
    assert_eq!(l["b"].width, 50.0);
}

#[test]
fn in_flex_and_grid_layout() {
    let l = lay_out(
        "<div style='display: flex; width: 300px'>
           <div id=item style='flex-basis: calc(50% + 10px); height: 1px'></div>
         </div>
         <div style='display: grid; width: 300px;
                     grid-template-columns: calc(25% + 5px) minmax(calc(10% + 1px), 1fr)'>
           <div id=first style='height: 1px'></div>
           <div id=second style='height: 1px'></div>
         </div>",
    );
    assert_eq!(l["item"].width, 160.0);
    assert_eq!(l["first"].width, 80.0);
    assert_eq!(l["second"].width, 220.0);
}

#[test]
fn mixed_math_functions_in_block_layout() {
    let l = lay_out(
        "<div style='width: 400px; height: 200px'>
           <div id=min-small style='width: min(100%, 600px); height: 10px'></div>
           <div id=max-box style='width: max(calc(10% + 20px), 80px); height: clamp(20px, 25%, 40px)'></div>
           <div id=round-box style='width: round(up, 50%, 30px); height: 10px'></div>
           <div id=abs-box style='width: abs(50% - 150px); height: 10px'></div>
           <div id=hypot-box style='width: hypot(30%, 90px); height: 10px'></div>
           <div id=sign-box style='margin-left: calc(10px * sign(50% - 100px));
                                   width: calc(100px * cos(atan2(0%, 100px))); height: 10px'></div>
           <div id=pad-box style='width: 50px; padding-left: min(10%, 25px);
                                  margin-left: max(5%, 15px); height: 10px'></div>
           <div id=clamped style='width: min(10%, -20px); height: 10px'></div>
         </div>
         <div style='width: 800px'>
           <div id=min-large style='width: min(100%, 600px); height: 10px'></div>
         </div>",
    );
    assert_eq!(l["min-small"].width, 400.0);
    assert_eq!(l["min-large"].width, 600.0);
    // 10% of 400 + 20 = 60 < 80; clamp(20, 50, 40) = 40.
    assert_eq!(l["max-box"].width, 80.0);
    assert_eq!(l["max-box"].height, 40.0);
    // round(up, 200, 30) = 210.
    assert_eq!(l["round-box"].width, 210.0);
    // abs(200 - 150) = 50.
    assert_eq!(l["abs-box"].width, 50.0);
    // hypot(120, 90) = 150.
    assert_eq!(l["hypot-box"].width, 150.0);
    // sign(200 - 100) = 1 -> margin-left = 10; cos(atan2(0, 100)) = 1 -> width = 100.
    assert_eq!(l["sign-box"].x, 10.0);
    assert_eq!(l["sign-box"].width, 100.0);
    // padding-left = min(40, 25) = 25 -> border-box width = 75; margin-left = max(20, 15) = 20.
    assert_eq!(l["pad-box"].x, 20.0);
    assert_eq!(l["pad-box"].width, 75.0);
    // Negative width result is clamped to 0.
    assert_eq!(l["clamped"].width, 0.0);
}

/// Boxes measured by what is in them, not by their children: text, whatever
/// lays the box out, and tables.
#[test]
fn in_boxes_of_text() {
    let l = lay_out(
        "<style>div, p, span, table, td { font: 20px/20px Ahem } p { margin: 0 }
                td { padding: 0 } table { border-spacing: 0 }</style>
         <div style='width: 400px; height: 200px'>
           <p id=padded style='padding: calc(10px + 5%)'>XX</p>
           <p id=limited style='max-width: calc(50% - 160px); min-height: calc(25% + 10px)'>X X</p>
           <p id=tall style='height: calc(25% - 20px)'>X</p>
           <span id=inline style='display: inline-block; width: calc(50% - 20px)'>X</span>
           <span id=grown style='display: inline-block; padding: calc(10px + 5%)'>X</span>
         </div>
         <div style='width: 400px; height: 200px'>
           <div id=float style='float: left; width: min(50%, 150px)'>X</div>
           <div id=beside style='float: left; min-width: calc(10% + 1px)'>X</div>
         </div>
         <div style='position: relative; width: 400px; height: 200px'>
           <div id=out style='position: absolute; width: calc(50% - 20px); height: calc(50% + 1px);
                              padding: calc(1px + 1%)'>X</div>
         </div>
         <div style='display: flex; flex-direction: column; align-items: start; width: 400px'>
           <div id=item style='padding: calc(10px + 5%)'>X</div></div>
         <div style='display: grid; grid-template-columns: 200px; width: 400px'>
           <div id=area style='padding: calc(10px + 5%)'>X</div></div>
         <div style='width: 400px'>
           <table id=table style='padding: calc(5px + 5%)'>
             <tr><td id=cell style='padding: calc(1px + 1%)'>X</td></tr></table></div>",
    );
    // 5% of 400 and 10 on each side.
    assert_eq!(l["padded"], r(0.0, 0.0, 400.0, 80.0));
    assert_eq!(
        (l["limited"].width, l["limited"].height),
        (40.0, 60.0),
        "50% of 400 less 160; 25% of 200 and 10"
    );
    assert_eq!(l["tall"].height, 30.0);
    assert_eq!((l["inline"].width, l["inline"].height), (180.0, 20.0));
    assert_eq!((l["grown"].width, l["grown"].height), (80.0, 80.0));
    assert_eq!(l["float"].width, 150.0);
    assert_eq!(l["beside"].width, 41.0);
    assert_eq!((l["out"].width, l["out"].height), (190.0, 111.0));
    assert_eq!((l["item"].width, l["item"].height), (80.0, 80.0));
    assert_eq!((l["area"].width, l["area"].height), (200.0, 60.0));
    assert_eq!(l["cell"].x - l["table"].x, 25.0);
    assert_eq!(l["table"].width, l["cell"].width + 50.0);
    assert_eq!(l["table"].height, l["cell"].height + 50.0);
}

/// A percentage counts for nothing while how wide a box is by its content is
/// asked, the length beside it does.
#[test]
fn in_a_box_as_wide_as_its_content() {
    let l = lay_out(
        "<style>div { font: 20px/20px Ahem }</style>
         <div style='width: 400px'>
           <div id=text style='width: fit-content'>
             <div id=inner style='padding: calc(10px + 10%)'>XX</div></div>
           <fieldset id=f style='width: fit-content; margin: 0; border: 0;
                                 padding: calc(10px + 1%)'>
             <legend style='padding: 0'>X</legend>XXX</fieldset></div>",
    );
    assert_eq!(l["text"].width, 60.0);
    // 10% of 60 and 10.
    assert_eq!(l["inner"].height, 20.0 + 2.0 * 16.0);
    assert_eq!(l["f"].width, 60.0 + 2.0 * 14.0);
}

/// Boxes with nothing to measure, and those sized by themselves.
#[test]
fn in_empty_boxes_and_controls() {
    let l = lay_out(
        "<style>* { font: 20px/20px Ahem; border: 0 }</style>
         <div style='width: 400px; height: 200px'>
           <div id=empty style='padding: calc(1px + 1%)'></div>
           <div id=host contenteditable style='padding: calc(1px + 1%);
                                               max-height: calc(5% + 2px)'></div>
           <div id=short contenteditable style='height: calc(5% + 2px)'></div>
           <svg id=image viewBox='0 0 100 50' style='display: block; padding: calc(1px + 1%);
                                                     width: calc(50% - 10px)'></svg>
           <select id=list size=3 style='display: block; padding: calc(1px + 1%);
                                         height: calc(50% + 1px)'><option>X</select>
           <select id=rows size=3 style='display: block; padding: calc(1px + 1%);
                                         max-height: calc(10% + 1px)'><option>X</select>
           <button id=button style='display: block; padding: calc(1px + 1%);
                                    width: calc(50% - 10px); height: calc(50% - 10px)'>
             <div id=label>X</div></button>
         </div>",
    );
    assert_eq!(l["empty"].height, 10.0);
    // The line an empty host has, as high as 5% of 200 and 2, and its padding.
    assert_eq!(l["host"].height, 12.0 + 10.0);
    assert_eq!(l["short"].height, 12.0);
    assert_eq!((l["image"].width, l["image"].height), (200.0, 105.0));
    assert_eq!((l["list"].height, l["rows"].height), (101.0, 21.0));
    // In the middle of the button.
    assert_eq!((l["button"].width, l["button"].height), (190.0, 90.0));
    assert_eq!(l["label"].y - l["button"].y, 35.0);
}

/// The clamped box ends below its last line, by its own padding and limits.
#[test]
fn in_a_box_clamped_to_its_lines() {
    let l = lay_out(
        "<style>div { font: 20px/20px Ahem } .c { display: -webkit-box; -webkit-line-clamp: 1;
           -webkit-box-orient: vertical; overflow: hidden }</style>
         <div style='width: 400px; height: 200px'>
           <div id=clamped class=c style='padding: calc(10px + 1%)'>X<br>X</div>
           <div id=least class=c style='min-height: calc(50% + 1px)'>X<br>X</div>
           <div id=most class=c style='max-height: calc(5% + 2px)'>X<br>X</div>
           <div id=given class=c style='height: calc(50% - 1px)'>X<br>X</div>
         </div>",
    );
    assert_eq!(l["clamped"].height, 20.0 + 28.0);
    assert_eq!(l["least"].height, 101.0);
    assert_eq!(l["most"].height, 12.0);
    assert_eq!(l["given"].height, 99.0);
}

/// One side's, or one size's, counts though no other is a `calc()`.
#[test]
fn on_one_side_alone() {
    // Each is 5% of 200 and 10.
    for (property, width, height) in [
        ("padding-left", 70.0, 40.0),
        ("padding-right", 70.0, 40.0),
        ("padding-top", 50.0, 60.0),
        ("padding-bottom", 50.0, 60.0),
        ("width", 20.0, 40.0),
        ("height", 50.0, 20.0),
        ("max-width", 20.0, 40.0),
        ("max-height", 50.0, 20.0),
    ] {
        for text in ["X", ""] {
            let l = lay_out(&format!(
                "<div style='width: 200px; height: 200px; font: 10px/10px Ahem'>
                   <div id=a style='width: 50px; height: 40px; {property}: calc(10px + 5%)'>\
                   {text}</div></div>"
            ));
            let got = (l["a"].width, l["a"].height);
            assert_eq!(got, (width, height), "{property} {text:?}");
        }
    }
    for (property, width, height) in [("min-width", 20.0, 5.0), ("min-height", 5.0, 20.0)] {
        let l = lay_out(&format!(
            "<div style='width: 200px; height: 200px; font: 10px/10px Ahem'>
               <div id=a style='width: 5px; height: 5px; {property}: calc(10px + 5%)'>X</div></div>"
        ));
        let got = (l["a"].width, l["a"].height);
        assert_eq!(got, (width, height), "{property}");
    }
}

#[test]
fn mixed_math_functions_in_flex_grid_table_and_replaced() {
    let l = lay_out(
        "<div style='display: flex; width: 300px; column-gap: clamp(5px, 10%, 20px)'>
           <div id=flex-a style='flex: 0 0 min(50%, 120px); height: 10px'></div>
           <div id=flex-b style='flex: 0 0 50px; height: 10px'></div>
         </div>
         <div style='display: grid; width: 400px;
                     grid-template-columns: min(50%, 100px) minmax(max(20%, 90px), 1fr)'>
           <div id=grid-a style='height: 10px'></div>
           <div id=grid-b style='height: 10px'></div>
         </div>
         <div style='width: 400px'>
           <table id=tbl style='width: min(50%, 150px); border-collapse: collapse'>
             <tr><td style='padding: 0; height: 10px'></td></tr>
           </table>
         </div>
         <div style='width: 400px'>
           <svg id=rep viewBox='0 0 100 50'
                style='display: block; padding-left: min(10%, 20px); margin-left: clamp(5px, 5%, 15px)'></svg>
         </div>",
    );
    // flex: basis = min(150, 120) = 120, gap = clamp(5, 30, 20) = 20 -> flex-b starts at 140.
    assert_eq!(l["flex-a"].width, 120.0);
    assert_eq!(l["flex-b"].x, 140.0);
    // grid: first col = min(200, 100) = 100, second col = 300.
    assert_eq!(l["grid-a"].width, 100.0);
    assert_eq!(l["grid-b"].width, 300.0);
    // table: min(200, 150) = 150.
    assert_eq!(l["tbl"].width, 150.0);
    // replaced <svg> with viewBox fills remaining width: 400 - margin(15) - padding(20) = 365 content + 20 padding = 385 border box.
    assert_eq!(l["rep"].x, 15.0);
    assert_eq!(l["rep"].width, 385.0);
}
