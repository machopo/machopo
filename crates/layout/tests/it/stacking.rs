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

/// What is mixed with what is under it (`mix-blend-mode`) is told of up to the
/// stacking context it is in, however it is laid out, which is a group of its
/// own for it; the box itself isn't one for that, nor is one it isn't in.
#[test]
fn a_stacking_context_with_something_mixed_in_it_isolates_it() {
    let laid = lay_out(&format!(
        "{PAGE}<style>.mixed {{ mix-blend-mode: multiply }} .context {{ isolation: isolate }}</style>\
         <div id=outer class=context>\
         <div id=context class=context><div id=way><div id=leaf class=mixed></div></div></div>\
         </div>\
         <div id=empty class=context></div>\
         <div id=nested class=mixed><div class=mixed></div></div>\
         <div id=float class=context><div style='float: left'><div class=mixed></div></div></div>\
         <div id=line class=context><span><span class=mixed style='display: inline-block'></span>\
         </span></div>"
    ));
    let bits = |id| {
        let fragment = laid.fragment(id);
        let (below, isolates) = (fragment.blends_below, fragment.isolates());
        (fragment.blends, below, isolates)
    };
    assert_eq!(bits("leaf"), (true, false, false));
    assert_eq!(bits("way"), (true, true, false));
    assert_eq!(bits("context"), (false, true, true));
    assert_eq!(bits("outer"), (false, false, false));
    assert_eq!(bits("empty"), (false, false, false));
    assert_eq!(bits("nested"), (true, true, true));
    assert_eq!(bits("float"), (false, true, true));
    assert_eq!(bits("line"), (false, true, true));
    // `#nested` is mixed with the page.
    assert!(laid.view.blends_below);
}

/// An out-of-flow box is mixed with what is in the stacking context its
/// parent is in, though its containing block is a box further out.
#[test]
fn an_out_of_flow_box_is_mixed_where_its_parent_is() {
    let laid = lay_out(&format!(
        "{PAGE}<div id=block style='position: relative; z-index: 0'>\
         <div id=context style='isolation: isolate'><div id=parent>\
         <div style='position: absolute; mix-blend-mode: hue'></div></div></div></div>"
    ));
    let isolates = |id| laid.fragment(id).isolates();
    assert_eq!(laid.children("block").len(), 2);
    assert!(laid.fragment("parent").blends);
    assert!(isolates("context"));
    assert!(!isolates("block"));
    assert!(!laid.view.blends_below);
}

/// A box in the top layer is a stacking context of the page's, not of the box
/// it is in.
#[test]
fn a_top_layer_box_is_mixed_with_the_page() {
    let mut page = Page::build(&format!(
        "{PAGE}<div id=context style='isolation: isolate'>\
         <dialog open id=top><p style='mix-blend-mode: hue'></p></dialog>\
         <dialog open id=mixed style='mix-blend-mode: hue'></dialog></div>"
    ));
    let mut show = |id| {
        page.change(|cx, document| {
            cx.add_to_top_layer(document, find(cx, document, id));
        });
        page.lay_out()
    };
    // A group though its style makes it no stacking context.
    let laid = show("top");
    let isolates = |top: &std::sync::Arc<layout::BoxFragment>| top.isolates();
    assert!(laid.view.top_layer.iter().any(isolates));
    assert!(!laid.view.blends_below);
    // The other isn't in the top layer yet.
    assert!(laid.fragment("context").blends_below);
    let laid = show("mixed");
    assert!(!laid.fragment("context").blends_below);
    assert!(laid.view.blends_below);
}

/// What is mixed in an `<svg>` is, up to a container that is a group (faded,
/// clipped, a stacking context of its own in CSS's words): not one with
/// nothing that makes it one, nor what is never drawn.
#[test]
fn what_is_mixed_in_an_svg_is_isolated_by_its_groups() {
    let isolates = |inside: &str| {
        let laid = lay_out(&format!(
            "{PAGE}<svg id=svg style='isolation: isolate'>{inside}</svg>"
        ));
        let fragment = laid.fragment("svg");
        let first = &fragment.svg.as_ref().unwrap().children[0];
        (first.blends(), first.isolates(), fragment.isolates())
    };
    const MIXED: &str = "<rect width=1 height=1 style='mix-blend-mode: hue'/>";
    let group = |style: &str| isolates(&format!("<g style='{style}'><g>{MIXED}</g></g>"));
    assert_eq!(isolates(MIXED), (true, false, true));
    assert_eq!(group(""), (true, false, true));
    for style in [
        "opacity: 0.5",
        "filter: blur(1px)",
        "backdrop-filter: blur(1px)",
        "clip-path: inset(0)",
        "isolation: isolate",
        "mask: linear-gradient(red, red)",
    ] {
        assert_eq!(group(style), (false, true, false), "{style}");
    }
    assert_eq!(group("mix-blend-mode: hue"), (true, true, true));
    assert_eq!(
        isolates("<g style='opacity: 0.5'><rect width=1 height=1 /></g>"),
        (false, false, false)
    );
    let hidden = isolates(&format!("<defs>{MIXED}</defs>"));
    assert_eq!(hidden, (false, false, false));
}

/// An SVG image's root `<svg>` is stacked and a stacking context as its
/// style says, and the view holding it has it below; each is told of what is
/// mixed in it too.
#[test]
fn an_svg_images_root_is_stacked_as_its_style_says() {
    let mut page = Page::build(&format!(
        "{PAGE}<svg id=faded width=10 height=10 style='opacity: 0.5'></svg>\
         <svg id=plain width=10 height=10></svg>\
         <svg id=mixed width=10 height=10>\
         <rect width=1 height=1 style='mix-blend-mode: hue'/></svg>"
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
    assert!(!root.blends_below && !plain.blends_below);
    let mixed = view("mixed");
    assert!(mixed.children[0].fragment.blends_below && mixed.blends_below);
}
