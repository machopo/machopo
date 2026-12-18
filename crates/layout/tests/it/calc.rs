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
