//! A stacking context's children, the stacking contexts and positioned
//! boxes it paints: found walking only the boxes on the way to them
//! (`BoxFragment::stacked_below`), as Blink walks its `PaintLayer` tree.
//! Debug builds check each answer against a walk into every box.

use std::collections::HashMap;
use std::sync::Arc;

use gfx::{NodeId, SizeF};
use layout::BoxFragment;

use crate::page::Page;

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);

/// The `id`s of `found`, as `ids` has them; `-` for a box without one.
fn named(found: &[Option<NodeId>], ids: &HashMap<String, NodeId>) -> Vec<String> {
    found
        .iter()
        .map(|node| {
            node.and_then(|node| ids.iter().find(|(_, id)| **id == node))
                .map_or_else(|| "-".to_owned(), |(name, _)| name.clone())
        })
        .collect()
}

/// `node`'s box in `fragment`'s tree.
fn box_of(fragment: &Arc<BoxFragment>, node: NodeId) -> Option<&Arc<BoxFragment>> {
    if fragment.node == Some(node) && fragment.pseudo.is_none() {
        return Some(fragment);
    }
    fragment
        .children
        .iter()
        .find_map(|child| box_of(&child.fragment, node))
}

/// In paint order: by `z-index`, in tree order among equal ones (flex
/// items in `order`-modified order); an out-of-flow box where its parent
/// places it, not where its containing block holds it; what is in a child
/// stacking context isn't its parent's, but what is in a positioned box
/// that isn't one is.
#[test]
fn a_stacking_contexts_children_are_in_paint_order() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 } div { height: 10px }</style>\
         <div id=top style='position: relative; z-index: 2'>\
         <div id=in-top style='position: relative'></div></div>\
         <div id=auto style='position: relative'></div>\
         <div id=under style='position: relative; z-index: -1'></div>\
         <div style='display: flex'><div id=second style='order: 2; position: relative'></div>\
         <div id=first style='order: 1; position: relative'></div></div>\
         <div id=block style='position: relative'>\
         <div id=parent><div id=out style='position: absolute'></div></div>\
         <div id=after style='position: relative'></div></div>",
    );
    let view = page.lay_out(VIEWPORT);
    let (found, _) = paint::stacking_children_walked_for_testing(&view);
    assert_eq!(
        named(&found, &page.ids()),
        [
            "under", "auto", "first", "second", "block", "out", "after", "top"
        ]
    );
    let top = box_of(&view, page.id("top")).expect("#top's box");
    let (found, _) = paint::stacking_children_walked_for_testing(top);
    assert_eq!(named(&found, &page.ids()), ["in-top"]);
}

/// Finding them walks into the boxes on the way to them, not into the
/// boxes with none below them, nor into a stacked box with none in it, nor
/// into a stacking context with none in it.
#[test]
fn finding_them_walks_only_the_way_to_them() {
    let mut page = Page::new(
        "<style>html, body { margin: 0 }</style>\
         <div><div><div id=deep style='position: relative'><div></div></div></div></div>\
         <div><div><div></div></div></div><div><div><div></div></div></div>\
         <div id=empty style='opacity: 0.5'><div><div></div></div></div>",
    );
    let view = page.lay_out(VIEWPORT);
    let (found, entered) = paint::stacking_children_walked_for_testing(&view);
    assert_eq!(named(&found, &page.ids()), ["deep", "empty"]);
    // The `LayoutView`, `html`, `body` and the two blocks around `deep`.
    assert_eq!(entered, 5);
    let empty = box_of(&view, page.id("empty")).expect("#empty's box");
    assert_eq!(
        paint::stacking_children_walked_for_testing(empty),
        (Vec::new(), 0)
    );
}
