//! `ComputedStyle`'s shared groups: each inherited and non-inherited
//! property group is an `Arc` that styles share until a property in that
//! group differs from its starting value, and compares by value.

use std::sync::Arc;

use computed_style::{BorderData, BorderStyle, ComputedStyle, Sides};

use crate::Page;

/// `html` styled, and the computed style of each element with an id.
fn styles(html: &str) -> std::collections::BTreeMap<String, Arc<ComputedStyle>> {
    Page::new(html).styles()
}

/// Elements that set none of a group's properties share one copy of it,
/// however else they differ; one that sets one has its own.
#[test]
fn a_group_is_shared_until_one_of_its_properties_is_set() {
    let s = styles(
        "<!DOCTYPE html><div id=a style='width: 1px'></div><p id=b style='color: red'></p>\
         <div id=grid style='display: grid; grid-template-columns: 1px'></div>\
         <div id=bg style='background-image: linear-gradient(red, blue)'></div>\
         <div id=border style='border: 1px solid'></div>\
         <div id=image style='border: 1px solid; border-image-slice: 10'></div>",
    );
    assert!(Arc::ptr_eq(&s["a"].rare, &s["b"].rare));
    assert!(Arc::ptr_eq(&s["a"].backgrounds, &s["b"].backgrounds));
    assert!(!Arc::ptr_eq(&s["a"].rare, &s["grid"].rare), "its own grid");
    assert!(Arc::ptr_eq(&s["a"].backgrounds, &s["grid"].backgrounds));
    assert!(!Arc::ptr_eq(&s["a"].backgrounds, &s["bg"].backgrounds));
    assert!(Arc::ptr_eq(&s["a"].rare, &s["bg"].rare));
    // `border` resets `border-image` to what it is already.
    assert!(Arc::ptr_eq(&s["a"].rare, &s["border"].rare));
    assert!(!Arc::ptr_eq(&s["a"].rare, &s["image"].rare));
}

/// The inherited SVG properties share the parent's `Arc` even when the
/// parent sets non-inherited SVG geometry (`x`, `r`, `d`), while the child's
/// non-inherited SVG group stays shared with the initial copy.
#[test]
fn the_svg_properties_are_the_parents_if_the_same() {
    let s = styles(
        "<!DOCTYPE html><div id=a></div><div id=red style='fill: red; x: 10px'>\
         <span id=child></span><span id=geom style='r: 5px'></span>\
         <span id=x style='stroke: blue'></span></div>",
    );
    assert!(!Arc::ptr_eq(&s["a"].svg, &s["red"].svg), "its own fill");
    assert!(
        Arc::ptr_eq(&s["red"].svg, &s["child"].svg),
        "inherited SVG group shared with parent even when parent sets geometry"
    );
    assert!(
        Arc::ptr_eq(&s["red"].svg, &s["geom"].svg),
        "setting SVG geometry does not clone inherited SVG group"
    );
    assert!(
        Arc::ptr_eq(&s["a"].svg_non_inherited, &s["child"].svg_non_inherited),
        "child non-inherited SVG group shares INITIAL, not parent's geometry"
    );
    assert!(
        !Arc::ptr_eq(&s["a"].svg_non_inherited, &s["red"].svg_non_inherited),
        "parent has its own x"
    );
    assert!(
        !Arc::ptr_eq(&s["a"].svg_non_inherited, &s["geom"].svg_non_inherited),
        "child has its own r"
    );
    assert!(!Arc::ptr_eq(&s["red"].svg, &s["x"].svg), "its own stroke");
    assert_eq!(s["child"].svg.fill, s["red"].svg.fill);
}

/// The rare inherited properties are the parent's copy, through any
/// number of elements that set none of them, a text decoration's line
/// included (the decorations its box draws are among them); one that sets
/// one has its own, which its children share.
#[test]
fn the_rare_inherited_properties_are_the_parents_until_one_is_set() {
    let s = styles(
        "<!DOCTYPE html><div id=a><p id=b style='color: red'><span id=c></span></p>\
         <div id=indent style='text-indent: 5px'><span id=d></span>\
         <span id=under style='text-decoration: underline'></span>\
         <span id=float style='float: left'></span></div></div>",
    );
    assert!(Arc::ptr_eq(&s["a"].rare_inherited, &s["b"].rare_inherited));
    assert!(Arc::ptr_eq(&s["a"].rare_inherited, &s["c"].rare_inherited));
    assert!(!Arc::ptr_eq(
        &s["a"].rare_inherited,
        &s["indent"].rare_inherited
    ));
    assert!(Arc::ptr_eq(
        &s["indent"].rare_inherited,
        &s["d"].rare_inherited
    ));
    assert!(
        !Arc::ptr_eq(&s["indent"].rare_inherited, &s["under"].rare_inherited),
        "its line"
    );
    assert!(Arc::ptr_eq(
        &s["indent"].rare_inherited,
        &s["float"].rare_inherited
    ));
}

/// The font properties are the parent's copy until one is set to another
/// value: `font: inherit` and a size the same as the parent's keep it.
#[test]
fn the_font_is_the_parents_until_one_differs() {
    let s = styles(
        "<!DOCTYPE html><div id=a style='font-size: 20px'><p id=b style='color: red'></p>\
         <p id=c style='font: inherit'></p><p id=d style='font-size: 20px'></p>\
         <p id=e style='font-weight: bold'></p></div>",
    );
    assert!(Arc::ptr_eq(&s["a"].font, &s["b"].font));
    assert!(Arc::ptr_eq(&s["a"].font, &s["c"].font), "font: inherit");
    assert!(Arc::ptr_eq(&s["a"].font, &s["d"].font), "the same size");
    assert!(!Arc::ptr_eq(&s["a"].font, &s["e"].font), "its own weight");
}

/// Styles compare by the groups' values: a copy of a group made to set
/// nothing new is the same style.
#[test]
fn styles_compare_by_the_groups_values() {
    let initial = ComputedStyle::initial();
    let mut copied = initial.clone();
    copied.rare_mut();
    copied.backgrounds_mut();
    copied.svg_mut();
    copied.svg_non_inherited_mut();
    copied.rare_inherited_mut();
    copied.box_data_mut();
    copied.surround_mut();
    copied.border_mut();
    copied.flex_mut();
    copied.effects_mut();
    copied.transitions_mut();
    assert!(!Arc::ptr_eq(&initial.rare, &copied.rare));
    assert!(!Arc::ptr_eq(&initial.svg, &copied.svg));
    assert!(!Arc::ptr_eq(
        &initial.svg_non_inherited,
        &copied.svg_non_inherited
    ));
    assert!(!Arc::ptr_eq(
        &initial.rare_inherited,
        &copied.rare_inherited
    ));
    assert!(!Arc::ptr_eq(&initial.box_data, &copied.box_data));
    assert!(!Arc::ptr_eq(&initial.surround, &copied.surround));
    assert!(!Arc::ptr_eq(&initial.border, &copied.border));
    assert!(!Arc::ptr_eq(&initial.flex, &copied.flex));
    assert!(!Arc::ptr_eq(&initial.effects, &copied.effects));
    assert!(!Arc::ptr_eq(&initial.transitions, &copied.transitions));
    assert!(initial.same_inherited(&copied));
    assert_eq!(initial, copied);
    copied.svg_non_inherited_mut().x = computed_style::LengthPercentage::Px(4.0);
    assert!(
        initial.same_inherited(&copied),
        "non-inherited SVG change does not affect same_inherited"
    );
    assert_ne!(initial, copied);
    copied.svg_non_inherited_mut().x = computed_style::LengthPercentage::ZERO;
    assert_eq!(initial, copied);
    copied.rare_mut().counter_reset = Arc::new([]);
    assert_eq!(initial, copied, "the initial value again");
    copied.rare_mut().grid_row_start = computed_style::GridLine::Span(2);
    assert_ne!(initial, copied);
}

/// Every non-inherited group (`box_data`, `surround`, `border`, `flex`,
/// `effects`, `transitions`, `rare`) shares its initial `Arc` until one of
/// its own properties is set to a non-initial value, and setting one group
/// leaves all other groups shared (notably `transform` does not clone
/// `rare`).
#[test]
fn non_inherited_groups_share_initial_independently() {
    let s = styles(
        "<!DOCTYPE html>\
         <div id=a></div><div id=b style='color: red'></div>\
         <div id=sized style='width: 10px'></div>\
         <div id=margined style='margin-top: 4px'></div>\
         <div id=bordered style='border: 1px solid red'></div>\
         <div id=flexed style='flex-grow: 1'></div>\
         <div id=transformed style='transform: translateX(5px)'></div>\
         <div id=origin style='transform-origin: 0 0'></div>\
         <div id=shadowed style='box-shadow: 1px 1px black'></div>\
         <div id=transitioned style='transition-duration: 1s'></div>\
         <div id=outlined style='outline: 2px solid blue'></div>",
    );
    // Plain elements share every non-inherited group, and unbordered ones
    // point directly at the initial border singleton.
    assert!(Arc::ptr_eq(&s["a"].box_data, &s["b"].box_data));
    assert!(Arc::ptr_eq(&s["a"].surround, &s["b"].surround));
    assert!(Arc::ptr_eq(&s["a"].border, &s["b"].border));
    assert!(Arc::ptr_eq(&s["a"].border, &BorderData::initial_arc()));
    assert!(Arc::ptr_eq(&s["a"].flex, &s["b"].flex));
    assert!(Arc::ptr_eq(&s["a"].effects, &s["b"].effects));
    assert!(Arc::ptr_eq(&s["a"].transitions, &s["b"].transitions));
    assert!(Arc::ptr_eq(&s["a"].rare, &s["b"].rare));

    // Each group splits independently without disturbing siblings.
    assert!(!Arc::ptr_eq(&s["a"].box_data, &s["sized"].box_data));
    assert!(Arc::ptr_eq(&s["a"].surround, &s["sized"].surround));
    assert!(Arc::ptr_eq(&s["a"].border, &s["sized"].border));
    assert!(Arc::ptr_eq(&s["a"].flex, &s["sized"].flex));
    assert!(Arc::ptr_eq(&s["a"].effects, &s["sized"].effects));
    assert!(Arc::ptr_eq(&s["a"].transitions, &s["sized"].transitions));

    assert!(!Arc::ptr_eq(&s["a"].surround, &s["margined"].surround));
    assert!(Arc::ptr_eq(&s["a"].box_data, &s["margined"].box_data));

    assert!(!Arc::ptr_eq(&s["a"].border, &s["bordered"].border));
    assert!(Arc::ptr_eq(&s["a"].box_data, &s["bordered"].box_data));
    assert!(Arc::ptr_eq(&s["a"].rare, &s["bordered"].rare));

    assert!(!Arc::ptr_eq(&s["a"].flex, &s["flexed"].flex));
    assert!(Arc::ptr_eq(&s["a"].box_data, &s["flexed"].box_data));

    // `transform`, `transform-origin`, and `box-shadow` split `effects`,
    // keeping `rare` shared.
    for id in ["transformed", "origin", "shadowed"] {
        assert!(!Arc::ptr_eq(&s["a"].effects, &s[id].effects), "{id}");
        assert!(Arc::ptr_eq(&s["a"].rare, &s[id].rare), "{id} keeps rare");
        assert!(Arc::ptr_eq(&s["a"].box_data, &s[id].box_data), "{id}");
    }

    assert!(!Arc::ptr_eq(
        &s["a"].transitions,
        &s["transitioned"].transitions
    ));
    assert!(Arc::ptr_eq(&s["a"].rare, &s["transitioned"].rare));

    // `outline` lives in `rare`, keeping `effects` and `border` shared.
    assert!(!Arc::ptr_eq(&s["a"].rare, &s["outlined"].rare));
    assert!(Arc::ptr_eq(&s["a"].effects, &s["outlined"].effects));
    assert!(Arc::ptr_eq(&s["a"].border, &s["outlined"].border));
}

/// No-op CSS resets (`margin: 0`, `padding: 0`, `border: none`, `border: 0`,
/// `outline: none`, `box-sizing: content-box`) preserve shared `Arc`s, and
/// `finish` zeroes undrawn border sides while preserving `hidden` style.
#[test]
fn noop_resets_and_border_finish_preserve_sharing_and_widths() {
    let s = styles(
        "<!DOCTYPE html>\
         <div id=base></div>\
         <div id=reset style='margin: 0; padding: 0; border: none; outline: none; \
             box-sizing: content-box; transform: none; box-shadow: none; flex-grow: 0; \
             transition-duration: 0s'></div>\
         <div id=bzero style='border: 0'></div>\
         <div id=bwidth style='border-width: 5px'></div>\
         <div id=partial style='border-width: 5px; border-top-style: solid'></div>\
         <div id=hidden style='border: 4px hidden red'></div>",
    );
    assert!(Arc::ptr_eq(&s["base"].surround, &s["reset"].surround));
    assert!(Arc::ptr_eq(&s["base"].border, &s["reset"].border));
    assert!(Arc::ptr_eq(&s["base"].rare, &s["reset"].rare));
    assert!(Arc::ptr_eq(&s["base"].box_data, &s["reset"].box_data));
    assert!(Arc::ptr_eq(&s["base"].effects, &s["reset"].effects));
    assert!(Arc::ptr_eq(&s["base"].flex, &s["reset"].flex));
    assert!(Arc::ptr_eq(&s["base"].transitions, &s["reset"].transitions));

    // `border: 0` and undrawn `border-width: 5px` both finish back at the
    // shared initial `BorderData` singleton with zero width.
    for id in ["bzero", "bwidth"] {
        assert!(
            Arc::ptr_eq(&s[id].border, &BorderData::initial_arc()),
            "{id} shares initial border singleton"
        );
        assert_eq!(s[id].border.width, Sides::all(0.0), "{id}");
    }

    // Only drawn sides keep their width; undrawn sides zero out.
    assert_eq!(
        s["partial"].border.width,
        Sides {
            top: 5.0,
            right: 0.0,
            bottom: 0.0,
            left: 0.0,
        }
    );
    assert_eq!(s["partial"].border.style.top, BorderStyle::Solid);

    // `border-style: hidden` zeroes widths but preserves `BorderStyle::Hidden`
    // and color (cannot be collapsed into `BorderData::initial_arc()`).
    assert!(!Arc::ptr_eq(
        &s["hidden"].border,
        &BorderData::initial_arc()
    ));
    assert_eq!(s["hidden"].border.width, Sides::all(0.0));
    assert_eq!(s["hidden"].border.style, Sides::all(BorderStyle::Hidden));
}

/// Table and list properties moved into `RareInherited` (`list-style-position`,
/// `border-collapse`, `caption-side`, `empty-cells`) inherit by sharing the
/// parent's `Arc`, and re-declaring the same value keeps the `Arc` shared.
#[test]
fn table_and_list_rare_inherited_share_with_parent() {
    let s = styles(
        "<!DOCTYPE html>\
         <div id=parent style='border-collapse: collapse; list-style-position: inside; \
             caption-side: bottom; empty-cells: hide'>\
           <div id=child style='color: green'></div>\
           <div id=same style='border-collapse: collapse; list-style-position: inside; \
               caption-side: bottom; empty-cells: hide'></div>\
           <div id=diff style='caption-side: top'></div>\
         </div>",
    );
    assert!(Arc::ptr_eq(
        &s["parent"].rare_inherited,
        &s["child"].rare_inherited
    ));
    assert!(Arc::ptr_eq(
        &s["parent"].rare_inherited,
        &s["same"].rare_inherited
    ));
    assert!(!Arc::ptr_eq(
        &s["parent"].rare_inherited,
        &s["diff"].rare_inherited
    ));
}
