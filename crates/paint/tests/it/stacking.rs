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

/// A video's controls are its pictures' to those around: no positioned box in
/// them is its stacking context's, whether that is the video or one around it.
#[test]
fn a_videos_controls_keep_what_is_in_them() {
    let mut page = Page::with(
        "<style>html, body { margin: 0 }</style>\
         <video id=plain controls></video>\
         <video id=own controls style='opacity: 0.5'></video>\
         <div id=after style='position: relative'></div>",
        crate::page::ensure_shadow_trees,
    );
    let view = page.lay_out(VIEWPORT);
    let (found, _) = paint::stacking_children_walked_for_testing(&view);
    assert_eq!(named(&found, &page.ids()), ["own", "after"]);
    for (id, stacked) in [("plain", false), ("own", true)] {
        let video = box_of(&view, page.id(id)).expect("a video's box");
        assert_eq!(video.stacked, stacked);
        assert!(!video.stacked_below);
        let controls = &video.children[0].fragment;
        assert!(!controls.stacked && controls.stacking_context);
        let (found, _) = paint::stacking_children_walked_for_testing(controls);
        assert!(!found.is_empty(), "{id}");
    }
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

/// Top-layer elements and their `::backdrop` boxes escape ancestor
/// `overflow: hidden` / `transform` / `opacity` / `z-index`, paint after the
/// entire root stacking context in top-layer order, hit-test in reverse order,
/// and let inert background elements pass hits through while the modal dialog
/// escapes ancestor `inert`.
#[test]
fn top_layer_paints_and_hit_tests_above_root_stacking_context_and_respects_inert() {
    let mut page = Page::with(
        "<style>
            html, body { margin: 0; }
            #behind { position: fixed; left: 0; top: 0; width: 200px; height: 200px; z-index: 2147483647; background: red; }
            #clip { width: 10px; height: 10px; overflow: hidden; opacity: 0.2; transform: translate(50px, 50px); }
            #d1 { position: fixed; inset: auto; left: 20px; top: 20px; width: 100px; height: 100px; margin: 0; padding: 0; border: 0; background: green; z-index: -100; }
            #d1::backdrop { background: rgba(0, 0, 255, 0.5); }
            #p2 { position: fixed; inset: auto; left: 40px; top: 40px; width: 40px; height: 40px; margin: 0; padding: 0; border: 0; background: yellow; z-index: -200; }
            #inert-cover { position: fixed; left: 300px; top: 0; width: 100px; height: 100px; background: purple; }
            #under-inert { position: fixed; left: 300px; top: 0; width: 100px; height: 100px; background: orange; }
        </style>
        <div id=behind></div>
        <div id=under-inert></div>
        <div id=inert-cover inert></div>
        <div id=clip inert>
            <dialog id=d1 open></dialog>
        </div>
        <div id=p2 popover></div>",
        |cx, doc| {
            let d1 = crate::page::find(cx, doc, "d1");
            let p2 = crate::page::find(cx, doc, "p2");
            cx.add_to_top_layer(doc, d1);
            cx.set_modal_dialog(doc, d1, true);
            cx.add_to_top_layer(doc, p2);
            cx.set_popover_open(p2, true);
        },
    );
    let view = page.lay_out(VIEWPORT);
    // `top_layer` holds `[d1::backdrop, d1, p2::backdrop, p2]` in order.
    assert_eq!(view.top_layer.len(), 4);
    assert_eq!(view.top_layer[0].node, Some(page.id("d1")));
    assert_eq!(
        view.top_layer[0].pseudo,
        Some(computed_style::PseudoId::Backdrop)
    );
    assert_eq!(view.top_layer[1].node, Some(page.id("d1")));
    assert_eq!(view.top_layer[1].pseudo, None);
    assert_eq!(view.top_layer[2].node, Some(page.id("p2")));
    assert_eq!(
        view.top_layer[2].pseudo,
        Some(computed_style::PseudoId::Backdrop)
    );
    assert_eq!(view.top_layer[3].node, Some(page.id("p2")));
    assert_eq!(view.top_layer[3].pseudo, None);

    // Top layer elements are completely outside `stacking_children(view)`.
    let (found, _) = paint::stacking_children_walked_for_testing(&view);
    let found_names = named(&found, &page.ids());
    assert!(!found_names.contains(&"d1".to_owned()));
    assert!(!found_names.contains(&"p2".to_owned()));

    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let artifact = paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        &(),
        &mut Default::default(),
    );
    // Paint order: `#behind` (z-index: 2147483647) comes BEFORE `#d1::backdrop`, `#d1`, `#p2`.
    let pos_of = |name: &str| {
        let id = page.id(name);
        artifact
            .items
            .iter()
            .position(|item| item.client == Some(id))
            .unwrap_or_else(|| panic!("painted item for #{name}"))
    };
    let last_pos_of = |name: &str| {
        let id = page.id(name);
        artifact
            .items
            .iter()
            .rposition(|item| item.client == Some(id))
            .unwrap_or_else(|| panic!("painted item for #{name}"))
    };
    assert!(pos_of("behind") < pos_of("d1"));
    assert!(last_pos_of("d1") < pos_of("p2"));

    // Hit testing:
    // - `(50, 50)`: `#p2` sits above `#d1` (even though `#p2` has lower `z-index`),
    //   Wait: `#p2` is inert because `#d1` is modal, so `#p2` is skipped and `#d1` is hit!
    let hit_name = |x: f32, y: f32| {
        paint::hit_test(&view, &pre, gfx::PointF::new(x, y))
            .node
            .and_then(|id| {
                page.ids()
                    .into_iter()
                    .find_map(|(k, v)| (v == id).then_some(k))
            })
    };
    let d1_hit = paint::hit_test(&view, &pre, gfx::PointF::new(50.0, 50.0));
    assert_eq!(
        hit_name(50.0, 50.0).as_deref(),
        Some("d1"),
        "modal dialog escapes ancestor inert; non-modal popover outside modal is inert"
    );
    assert!(
        !d1_hit.hit_backdrop,
        "hitting #d1's own box must not report hit_backdrop"
    );
    // - `(150, 150)`: hits `#d1::backdrop` -> originating element `#d1` with `hit_backdrop: true`!
    let backdrop_hit = paint::hit_test(&view, &pre, gfx::PointF::new(150.0, 150.0));
    assert_eq!(hit_name(150.0, 150.0).as_deref(), Some("d1"));
    assert!(
        backdrop_hit.hit_backdrop,
        "hitting #d1::backdrop must report hit_backdrop"
    );

    // Close modal `#d1` (leaving `#p2` in top layer): now `#p2` is interactive,
    // `#p2::backdrop` has `pointer-events: none !important`, and `#inert-cover`
    // passes clicks through to `#under-inert`!
    let d1_id = page.id("d1");
    let update = page.change(|cx, doc| {
        let d1 = cx.node_by_id(d1_id).unwrap();
        cx.remove_from_top_layer(doc, d1);
    });
    assert!(update.full);
    let view = page.lay_out(VIEWPORT);
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let hit_name2 = |x: f32, y: f32| {
        paint::hit_test(&view, &pre, gfx::PointF::new(x, y))
            .node
            .and_then(|id| {
                page.ids()
                    .into_iter()
                    .find_map(|(k, v)| (v == id).then_some(k))
            })
    };
    assert_eq!(hit_name2(50.0, 50.0).as_deref(), Some("p2"));
    assert_eq!(
        hit_name2(150.0, 150.0).as_deref(),
        Some("behind"),
        "popover ::backdrop has pointer-events: none !important"
    );
    assert_eq!(
        hit_name2(350.0, 50.0).as_deref(),
        Some("under-inert"),
        "inert element is hit-test transparent"
    );

    // Incremental update: changing `#p2`'s background repaints in place (not full rebuild).
    let p2_id = page.id("p2");
    let inc = page.change(|cx, _| {
        let p2 = cx.node_by_id(p2_id).unwrap();
        cx.set_attribute(
            p2,
            "style",
            "background: cyan; position: fixed; left: 40px; top: 40px; width: 40px; height: 40px;",
        );
    });
    assert!(!inc.full);
}

#[test]
fn top_layer_visibility_skips_iframe_and_table_column_but_keeps_svg_foreign_object() {
    let mut page = Page::new(
        r#"<!doctype html>
        <style>
          #col { display: table-column; }
          dialog { display: block; width: 40px; height: 40px; margin: 0; border: 0; padding: 0; }
        </style>
        <iframe id="fr"></iframe>
        <div id="col"><dialog id="d-col" open></dialog></div>
        <svg width="100" height="100">
          <foreignObject width="100" height="100">
            <dialog id="d-fo" open></dialog>
          </foreignObject>
        </svg>"#,
    );
    let d_col_id = page.id("d-col");
    let d_fo_id = page.id("d-fo");
    let fr_id = page.id("fr");
    let mut d_iframe_id = None;
    page.change(|cx, doc| {
        // Insert a `<dialog>` child directly inside `<iframe>` via DOM API
        // (HTML parser treats iframe contents as raw text).
        let fr = cx.node_by_id(fr_id).unwrap();
        let d_iframe = cx.create_element(doc, dom::QualName::html("dialog"));
        cx.set_attribute(d_iframe, "open", "");
        cx.append_child(fr, d_iframe).unwrap();
        d_iframe_id = Some(cx.node_id(d_iframe));

        let d_col = cx.node_by_id(d_col_id).unwrap();
        let d_fo = cx.node_by_id(d_fo_id).unwrap();
        cx.add_to_top_layer(doc, d_iframe);
        cx.set_modal_dialog(doc, d_iframe, true);
        cx.add_to_top_layer(doc, d_col);
        cx.set_modal_dialog(doc, d_col, true);
        cx.add_to_top_layer(doc, d_fo);
        cx.set_modal_dialog(doc, d_fo, true);
    });
    let d_iframe_id = d_iframe_id.unwrap();
    let view = page.lay_out(VIEWPORT);
    let top_ids: Vec<_> = view.top_layer.iter().filter_map(|f| f.node).collect();
    assert!(
        !top_ids.contains(&d_iframe_id),
        "top-layer dialog inside <iframe> must not generate a layout box"
    );
    assert!(
        !top_ids.contains(&d_col_id),
        "top-layer dialog inside display:table-column must not generate a layout box"
    );
    assert!(
        top_ids.contains(&d_fo_id),
        "top-layer dialog inside <svg><foreignObject> must still generate a layout box"
    );
}
