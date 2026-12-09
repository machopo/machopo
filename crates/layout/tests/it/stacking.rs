//! What box fragments keep of the stacking contexts: whether each box is
//! stacked and a stacking context, as its style says, and whether a stacked
//! box is below it, where its stacking context finds the ones in it.

use crate::page::{Page, find, lay_out};

const PAGE: &str = "<style>html, body { margin: 0 } div { height: 10px }</style>";

/// A box is stacked if it is positioned or a stacking context; a
/// `z-index` makes one only where it applies (a positioned box, a flex
/// item), and a sticky box and one with paint containment are one.
#[test]
fn a_box_is_stacked_and_a_stacking_context_as_its_style_says() {
    let laid = lay_out(&format!(
        "{PAGE}<div id=plain></div>\
         <div id=relative style='position: relative'></div>\
         <div id=faded style='opacity: 0.5'></div>\
         <div id=index style='z-index: 1'></div>\
         <div style='display: flex'><div id=item style='z-index: 1'></div></div>\
         <div id=sticky style='position: sticky; top: 0'></div>\
         <div id=contained style='contain: paint'></div>"
    ));
    let bits = |id| {
        let fragment = laid.fragment(id);
        assert_eq!(fragment.stacked, fragment.style.is_stacked(), "#{id}");
        assert_eq!(
            fragment.stacking_context,
            fragment.style.is_stacking_context(),
            "#{id}"
        );
        (fragment.stacked, fragment.stacking_context)
    };
    assert_eq!(bits("plain"), (false, false));
    assert_eq!(bits("relative"), (true, false));
    assert_eq!(bits("faded"), (true, true));
    assert_eq!(bits("index"), (false, false));
    assert_eq!(bits("item"), (true, true));
    assert_eq!(bits("sticky"), (true, true));
    assert_eq!(bits("contained"), (true, true));
}

/// Each box on the way to a stacked box says one is below it, however it
/// is laid out (a float, a flex item, an atomic inline), and the stacked
/// box itself does if one is below it; the boxes off the way don't.
#[test]
fn the_boxes_on_the_way_to_a_stacked_box_say_one_is_below_them() {
    let laid = lay_out(&format!(
        "{PAGE}<div id=way><div id=on><div id=leaf style='position: relative'></div></div></div>\
         <div id=off><div id=under></div></div>\
         <div id=float style='float: left'><div style='position: relative'></div></div>\
         <div style='display: flex'><div id=item><div style='position: absolute'></div></div></div>\
         <div><span id=atomic style='display: inline-block'>\
         <div style='position: relative'></div></span></div>\
         <div id=positioned style='position: relative'><div id=nested style='position: relative'></div></div>"
    ));
    let below = |id| laid.fragment(id).stacked_below;
    assert!(laid.view.stacked_below);
    assert!(below("way"));
    assert!(below("on"));
    assert!(!below("leaf"));
    assert!(!below("off"));
    assert!(!below("under"));
    assert!(below("float"));
    assert!(below("item"));
    assert!(below("atomic"));
    assert!(below("positioned"));
    assert!(!below("nested"));
}

/// A stacking context says what is below it in its own stacking context:
/// the box around it has it below, stacked as it is, whatever is in it.
#[test]
fn a_stacking_context_says_what_is_below_it_in_its_own() {
    let laid = lay_out(&format!(
        "{PAGE}<div id=around><div id=context style='opacity: 0.5'>\
         <div id=inside><div style='position: relative'></div></div></div></div>\
         <div id=around-empty><div id=empty style='opacity: 0.5'><div></div></div></div>"
    ));
    let below = |id| laid.fragment(id).stacked_below;
    assert!(below("around"));
    assert!(below("context"));
    assert!(below("inside"));
    assert!(below("around-empty"));
    assert!(!below("empty"));
}

/// An out-of-flow box is below the box that places it, its parent, even
/// where its containing block is a box further out, which holds it.
#[test]
fn an_out_of_flow_box_is_below_its_parent() {
    let laid = lay_out(&format!(
        "{PAGE}<div id=block style='position: relative'>\
         <div id=parent><div id=out style='position: absolute'></div></div></div>"
    ));
    let parent = laid.fragment("parent");
    assert!(parent.children.is_empty());
    assert_eq!(parent.out_of_flow.len(), 1);
    assert!(parent.stacked_below);
    assert_eq!(laid.children("block"), ["parent", "out"]);
}

/// An SVG image's root `<svg>` is stacked and a stacking context as its
/// style says, and the view holding it has it below.
#[test]
fn an_svg_images_root_is_stacked_as_its_style_says() {
    let mut page = Page::build(&format!(
        "{PAGE}<svg id=faded width=10 height=10 style='opacity: 0.5'></svg>\
         <svg id=plain width=10 height=10></svg>"
    ));
    let Page {
        dom,
        token,
        text,
        document,
        ..
    } = &mut page;
    let mut view = |id: &str| {
        dom.read(|cx| {
            let root = layout::svg_element(cx, token, find(cx, document.get(cx.gc), id));
            layout::svg_image_fragment(root, text, gfx::SizeF::new(10.0, 10.0))
        })
    };
    let faded = view("faded");
    let root = &faded.children[0].fragment;
    assert!(root.stacked && root.stacking_context);
    assert!(faded.stacked_below);
    let plain = view("plain");
    let root = &plain.children[0].fragment;
    assert!(!root.stacked && !root.stacking_context);
    assert!(!plain.stacked_below);
}
