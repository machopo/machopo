//! Raster invalidation: what a layer has to raster again when a page is
//! painted again after a change.

use std::sync::Arc;

use gfx::{RectF, SizeF};
use layout::BoxFragment;
use paint::PaintedLayer;

use crate::page::Page;

const VIEWPORT: SizeF = SizeF::new(800.0, 600.0);

thread_local! {
    /// One for every paint, as a renderer keeps one: the same fonts each
    /// time.
    static TEXT: std::cell::Cell<Option<layout::TextContext>> =
        const { std::cell::Cell::new(None) };
}

/// Each layer of `html`, painted.
fn painted(html: &str) -> Vec<PaintedLayer> {
    painted_view(&laid_out(html))
}

/// `html` laid out.
fn laid_out(html: &str) -> Arc<BoxFragment> {
    let text = TEXT
        .take()
        .unwrap_or_else(|| layout::TextContext::new(true));
    let mut page = Page::with_text(html, text, |_, _| {});
    let view = page.lay_out(VIEWPORT);
    TEXT.set(Some(page.text));
    view
}

/// Each layer of `view`, painted.
fn painted_view(view: &Arc<BoxFragment>) -> Vec<PaintedLayer> {
    let view = view.clone();
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let document = layout::document_size(&view);
    let artifact = Arc::new(paint::paint(
        &view,
        &pre,
        document,
        &(),
        &mut Default::default(),
    ));
    paint::layerize(&artifact, &pre.trees, document)
        .iter()
        .map(|layer| PaintedLayer::new(&artifact, &pre.trees, layer))
        .collect()
}

/// What the document's layer rasters again going from `old` to `new`,
/// merged into one rect (or none).
fn invalidated(old: &str, new: &str) -> Option<RectF> {
    let (old, new) = (painted(old), painted(new));
    new[0].invalidation(&old[0]).into_iter().reduce(union)
}

fn union(a: RectF, b: RectF) -> RectF {
    let (x0, y0) = (a.x.min(b.x), a.y.min(b.y));
    let (x1, y1) = (a.right().max(b.right()), a.bottom().max(b.bottom()));
    RectF::new(x0, y0, x1 - x0, y1 - y0)
}

fn covers(outer: RectF, inner: RectF) -> bool {
    outer.x <= inner.x
        && outer.y <= inner.y
        && outer.right() >= inner.right()
        && outer.bottom() >= inner.bottom()
}

const RESET: &str = "<style>html, body { margin: 0 } div { width: 100px; height: 50px }</style>";

fn page(boxes: &str) -> String {
    format!("{RESET}<body style='background-color: white'>{boxes}</body>")
}

#[test]
fn nothing_changed_rasters_nothing() {
    let html =
        page("<div style='background-color: green'></div><p style='font: 20px/1 Ahem'>Text</p>");
    assert_eq!(invalidated(&html, &html), None);
}

#[test]
fn a_box_that_changed_color_is_rastered_again_and_nothing_else() {
    let old = page(
        "<div style='background-color: green'></div><div style='background-color: blue'></div>",
    );
    let new = page(
        "<div style='background-color: green'></div><div style='background-color: red'></div>",
    );
    assert_eq!(
        invalidated(&old, &new),
        Some(RectF::new(0.0, 50.0, 100.0, 50.0))
    );
}

#[test]
fn a_box_that_moved_is_rastered_where_it_was_and_where_it_is() {
    let old = page("<div style='background-color: green'></div>");
    let new = page("<div style='margin-left: 200px; background-color: green'></div>");
    let (old, new) = (painted(&old), painted(&new));
    let mut rects = new[0].invalidation(&old[0]);
    rects.sort_by(|a, b| a.x.total_cmp(&b.x));
    assert_eq!(
        rects,
        [
            RectF::new(0.0, 0.0, 100.0, 50.0),
            RectF::new(200.0, 0.0, 100.0, 50.0)
        ]
    );
}

#[test]
fn a_box_that_came_or_went_is_rastered_where_it_is_or_was() {
    let one = page("<div style='background-color: green'></div>");
    let two = page(
        "<div style='background-color: green'></div><div style='background-color: blue'></div>",
    );
    let added = Some(RectF::new(0.0, 50.0, 100.0, 50.0));
    assert_eq!(invalidated(&one, &two), added);
    assert_eq!(invalidated(&two, &one), added);
}

/// The same items, but now under another opacity or transform: drawn
/// differently all the same.
#[test]
fn a_box_under_another_effect_or_transform_is_rastered_again() {
    let plain = page("<div style='background-color: green'></div>");
    let faded = page("<div style='background-color: green; opacity: 0.5'></div>");
    assert_eq!(
        invalidated(&plain, &faded),
        Some(RectF::new(0.0, 0.0, 100.0, 50.0))
    );
    // Its chunk the same but for the opacity.
    let fainter = page("<div style='background-color: green; opacity: 0.4'></div>");
    assert_eq!(
        invalidated(&faded, &fainter),
        Some(RectF::new(0.0, 0.0, 100.0, 50.0))
    );
    let turned = page(
        "<div style='background-color: green; transform: matrix(0.985, 0.174, -0.174, 0.985, 0, 0)'></div>",
    );
    let rect = invalidated(&plain, &turned).expect("rastered again");
    assert!(
        covers(rect, RectF::new(-1.0, -1.0, 102.0, 52.0)),
        "{rect:?}: where it was, and anti-aliased edges where it is"
    );
}

/// Two overlapping boxes that swap places in tree order, where they are
/// staying the same: the same items, but the other one is on top.
#[test]
fn boxes_painted_in_another_order_are_rastered_again() {
    let old = page(
        "<div id=a style='background-color: green'></div>
         <div id=b style='background-color: blue; margin-top: -25px'></div>",
    );
    let new = page(
        "<div id=b style='background-color: blue; margin-top: 25px'></div>
         <div id=a style='background-color: green; margin-top: -75px'></div>",
    );
    let rect = invalidated(&old, &new).expect("rastered again");
    assert!(covers(rect, RectF::new(0.0, 0.0, 100.0, 75.0)), "{rect:?}");
}

#[test]
fn text_that_changed_is_rastered_again_where_it_is() {
    let old =
        page("<div style='font: 20px/1 Ahem'>Ab</div><div style='font: 20px/1 Ahem'>Cd</div>");
    let new =
        page("<div style='font: 20px/1 Ahem'>Ab</div><div style='font: 20px/1 Ahem'>Ce</div>");
    // The second box's text, at 50 (each box is 50 high): its glyphs'
    // ink, which an Ahem glyph's em box is, 50 to 70.
    let rect = invalidated(&old, &new).expect("rastered again");
    assert_eq!(
        (rect.y, rect.bottom()),
        (50.0, 70.0),
        "only the second box's"
    );
}

/// The same two boxes, where they were and as they were, but the first now
/// paints after the second (a transform that moves nothing makes it a
/// stacking context): it is on top now, where they overlap. (It is in a
/// chunk of its own now, and the second in another than they shared: the
/// second went from one and came to the other.)
#[test]
fn the_same_items_painted_in_another_order_are_rastered_again() {
    let old = page(
        "<div style='background-color: green'></div>
         <div style='background-color: blue; margin-top: -25px'></div>",
    );
    let new = page(
        "<div style='background-color: green; transform: translate(0px, 0px)'></div>
         <div style='background-color: blue; margin-top: -25px'></div>",
    );
    let rect = invalidated(&old, &new).expect("rastered again");
    assert!(covers(rect, RectF::new(0.0, 25.0, 100.0, 25.0)), "{rect:?}");
}

/// Three boxes apart, the last now painted first: the two it was painted
/// after are each painted before one they were after, and rastered again
/// (where it were over them, it is now under them); it isn't (Blink's
/// `DisplayItemRasterInvalidator`).
#[test]
fn what_is_painted_before_one_it_was_after_is_rastered_again() {
    let boxes = |last: i32| {
        page(&format!(
            "<div style='position: absolute; left: 0; z-index: 1; background-color: green'></div>\
             <div style='position: absolute; left: 200px; z-index: 2; background-color: blue'></div>\
             <div style='position: absolute; left: 400px; z-index: {last}; \
             background-color: red'></div>"
        ))
    };
    let rect = invalidated(&boxes(3), &boxes(0)).expect("rastered again");
    assert_eq!(rect, RectF::new(0.0, 0.0, 300.0, 50.0));
}

/// Each line of an element's text is an item of its own: a change in the
/// second line rasters only it, not the first, which is the same.
#[test]
fn only_the_line_that_changed_is_rastered_again() {
    let text = |words: &str| {
        page(&format!(
            "<div style='width: 40px; font: 20px/1 Ahem'>{words}</div>"
        ))
    };
    // Two lines: 0 to 20 and 20 to 40, which Ahem's glyphs' ink fills.
    let rect = invalidated(&text("XX XX"), &text("XX XY")).expect("rastered again");
    assert_eq!((rect.y, rect.bottom()), (20.0, 40.0), "{rect:?}");
}

/// Under a transform that isn't a translation, anti-aliasing reaches a
/// pixel past the edges.
#[test]
fn a_scaled_box_is_rastered_again_with_a_pixel_around_it() {
    let box_ = |color: &str| {
        page(&format!(
            "<div style='background-color: {color}; transform: scale(2)'></div>"
        ))
    };
    // 100x50, scaled about its center (50, 25): -50, -25 to 150, 75.
    assert_eq!(
        invalidated(&box_("green"), &box_("red")),
        Some(RectF::new(-51.0, -26.0, 202.0, 102.0))
    );
}

/// What a clip cuts away isn't drawn, and isn't rastered again.
#[test]
fn what_is_clipped_away_is_not_rastered_again() {
    // `clip`: no scroller, in the document's layer.
    let clipped = |color: &str| {
        page(&format!(
            "<div style='overflow: clip'>
               <div style='width: 200px; height: 20px; background-color: {color}'></div>
             </div>"
        ))
    };
    assert_eq!(
        invalidated(&clipped("green"), &clipped("red")),
        Some(RectF::new(0.0, 0.0, 100.0, 20.0))
    );
}

/// A clip that changed shape in the same bounds (a `clip-path`'s path, a
/// rounded corner) rasters what it cuts again.
#[test]
fn a_clip_of_another_shape_in_the_same_bounds_is_rastered_again() {
    let clipped = |clip: &str| {
        page(&format!(
            "<div style='background-color: green; clip-path: {clip}'></div>"
        ))
    };
    let (box_, triangle) = (
        "polygon(0 0, 100% 0, 100% 100%, 0 100%)",
        "polygon(0 0, 100% 0, 0 100%)",
    );
    assert_eq!(
        invalidated(&clipped(box_), &clipped(triangle)),
        Some(RectF::new(0.0, 0.0, 100.0, 50.0))
    );
    assert_eq!(
        invalidated(&clipped("inset(0)"), &clipped("inset(0 round 10px)")),
        Some(RectF::new(0.0, 0.0, 100.0, 50.0))
    );
}

/// A filter that changed rasters what it made again, as far as it reaches
/// past what it filtered (three times a blur's sigma) and past the clips
/// A filter the compositor draws (around a scroller, in two layers) isn't
/// painted: changed, nothing is rastered again (its render surface is drawn
/// through the new one).
#[test]
fn a_changed_filter_the_compositor_draws_rasters_nothing_again() {
    let filtered = |filter: &str| {
        page(&format!(
            "<div style='margin: 40px; overflow: auto; height: 20px; filter: {filter}; background-color: green'>
               <div style='height: 40px; background-color: blue'></div></div>"
        ))
    };
    let (old, new) = (
        painted(&filtered("blur(1px)")),
        painted(&filtered("blur(2px)")),
    );
    assert_eq!(old.len(), new.len());
    assert!(old.len() > 2, "the page's layer, the filter's two");
    for (old, new) in old.iter().zip(&new) {
        assert_eq!(new.invalidation(old), []);
    }
}

/// inside it; another opacity, where it filters.
#[test]
fn a_changed_filter_is_rastered_again_as_far_as_it_reaches() {
    let filtered = |filter: &str| {
        page(&format!(
            "<div style='margin: 40px; overflow: clip; height: 20px; filter: {filter}'>
               <div style='height: 40px; background-color: green'></div></div>"
        ))
    };
    assert_eq!(
        invalidated(&filtered("blur(1px)"), &filtered("blur(2px)")),
        Some(RectF::new(34.0, 34.0, 112.0, 32.0))
    );
    assert_eq!(
        invalidated(&filtered("opacity(1)"), &filtered("opacity(0.5)")),
        Some(RectF::new(40.0, 40.0, 100.0, 20.0))
    );
    // A shadow's offset, and its blur's sigma (half its radius), the
    // larger of the two filters'.
    assert_eq!(
        invalidated(
            &filtered("drop-shadow(red 4px 0 2px)"),
            &filtered("drop-shadow(blue 4px 0 2px)")
        ),
        Some(RectF::new(33.0, 33.0, 114.0, 34.0))
    );
    // In the filter's space, scaled into the layer's (past the pixel of
    // anti-aliasing a scaled item gets): 6px twice.
    let scaled = |filter: &str| {
        page(&format!(
            "<div style='margin: 40px; height: 20px; transform: scale(2); filter: {filter}'>
               <div style='height: 20px; background-color: green'></div></div>"
        ))
    };
    assert_eq!(
        invalidated(&scaled("blur(1px)"), &scaled("blur(2px)")).map(|r| r.y),
        Some(30.0 - 1.0 - 12.0)
    );
}

/// Another blend mode, or none, rasters what is mixed again; as does what it is
/// mixed in becoming a group.
#[test]
fn what_is_mixed_otherwise_is_rastered_again() {
    let mixed = |mode: &str, around: &str| {
        page(&format!(
            "<div style='{around}'><div style='width: 20px; height: 10px; \
             background-color: green; mix-blend-mode: {mode}'></div></div>"
        ))
    };
    let at = Some(RectF::new(0.0, 0.0, 20.0, 10.0));
    let (hue, color) = (mixed("hue", ""), mixed("color", ""));
    assert_eq!(invalidated(&hue, &color), at);
    assert_eq!(invalidated(&hue, &mixed("normal", "")), at);
    assert_eq!(invalidated(&hue, &mixed("hue", "isolation: isolate")), at);
    assert_eq!(invalidated(&hue, &mixed("hue", "")), None);
}

/// A stacking context's chunk that came or went is rastered where it is or
/// was; two that swap places in paint order, where they overlap.
#[test]
fn chunks_that_came_went_or_swapped_are_rastered_again() {
    let one = page("<div style='background-color: green'></div>");
    let two = page(
        "<div style='background-color: green'></div>\
         <div style='background-color: blue; opacity: 0.5'></div>",
    );
    let added = Some(RectF::new(0.0, 50.0, 100.0, 50.0));
    assert_eq!(invalidated(&one, &two), added);
    assert_eq!(invalidated(&two, &one), added);
    let order = |first: i32, second: i32| {
        page(&format!(
            "<div style='background-color: green; opacity: 0.5; position: relative; z-index: {first}'></div>\
             <div style='background-color: blue; opacity: 0.5; position: relative; z-index: {second}; margin-top: -25px'></div>"
        ))
    };
    let rect = invalidated(&order(1, 2), &order(2, 1)).expect("rastered again");
    assert!(covers(rect, RectF::new(0.0, 25.0, 100.0, 25.0)), "{rect:?}");
}

/// An element's text in two chunks starting with it (in its own stacking
/// context, its lines go on after an inline block whose content is
/// clipped): each is told from the other, so nothing is rastered again when
/// nothing changed, and only the inline block's text when it changed.
#[test]
fn an_elements_items_in_two_chunks_are_told_apart() {
    let text = |inner: &str| {
        page(&format!(
            "<p style='font: 20px/1 Ahem; opacity: 0.9'>aaa <span style='display: inline-block; overflow: hidden; width: 60px; height: 20px'>{inner}</span> ccc</p>"
        ))
    };
    assert_eq!(invalidated(&text("bbb"), &text("bbb")), None);
    let rect = invalidated(&text("bbb"), &text("bbx")).expect("rastered again");
    assert!(rect.x >= 80.0 && rect.right() <= 140.0, "{rect:?}");
}

/// A box going from between an element's items, and its chunk with it: the
/// items on either side, now in one chunk, paint where they did, and only
/// what the box painted is rastered again.
#[test]
fn chunks_a_box_going_joins_raster_only_it_again() {
    let text = |hidden: &str| {
        page(&format!(
            "<p style='font: 20px/1 Ahem; margin: 0'>aaa<span style='display: block; \
             overflow: hidden; background-color: blue{hidden}'>bbb</span>ccc</p>"
        ))
    };
    assert_eq!(
        invalidated(&text(""), &text("; visibility: hidden")),
        Some(RectF::new(0.0, 20.0, 800.0, 20.0))
    );
}

/// An element's items in boxes of their own, each box's in a chunk of its
/// own (a clipped block between them, or the element's clip): text in the
/// anonymous blocks around a block, in a pseudo-element's box and the
/// anonymous block after it, the pseudo-element's background and the
/// element's, and an inline's background on either side of a block in it.
/// Each is told from the others, so nothing is rastered again when nothing
/// changed, and only the text that changed when it changed.
#[test]
fn an_elements_items_in_boxes_of_their_own_are_told_apart() {
    let text = |last: &str| {
        page(&format!(
            "<style>p {{ font: 20px/1 Ahem; margin: 0 }} \
             .clip {{ display: block; overflow: hidden; height: 20px }} \
             #pseudo {{ overflow: hidden; background-color: yellow }} \
             #pseudo::before {{ content: 'xx'; display: block; background-color: blue }}</style>\
             <p>aaa<span class=clip>bbb</span>ccc</p>\
             <p id=pseudo><span class=clip>bbb</span>ccc</p>\
             <p><span style='background-color: blue'>aaa<span class=clip>bbb</span>{last}</span></p>"
        ))
    };
    assert_eq!(invalidated(&text("ccc"), &text("ccc")), None);
    let rect = invalidated(&text("ccc"), &text("ccx")).expect("rastered again");
    // The third paragraph's last line, after its block.
    assert!(rect.y >= 160.0 && rect.bottom() <= 180.0, "{rect:?}");
}

/// A table's collapsed borders are told from its own background, both its
/// box's: in chunks of their own when its cells' backgrounds, under its
/// clip, are painted between them.
#[test]
fn a_tables_collapsed_borders_are_told_from_its_background() {
    let table = |color: &str| {
        page(&format!(
            "<table style='border-collapse: collapse; overflow: hidden; background-color: blue'>\
             <tr><td style='border: 2px solid {color}; background-color: green; width: 20px; \
             height: 20px; padding: 0'></td></tr></table>"
        ))
    };
    assert_eq!(invalidated(&table("red"), &table("red")), None);
}

/// `fragment`'s tree with each anonymous block numbered `number`, as
/// though one box.
fn anonymous_blocks_numbered(fragment: &Arc<BoxFragment>, number: u32) -> Arc<BoxFragment> {
    let mut fragment = BoxFragment::clone(fragment);
    if fragment.role == layout::BoxRole::AnonymousBlock {
        fragment.layout_box = number;
    }
    for child in &mut fragment.children {
        child.fragment = anonymous_blocks_numbered(&child.fragment, number);
    }
    Arc::new(fragment)
}

/// Two items of a layer with the same id are caught (debug builds): an
/// element's text in two anonymous blocks taken for one box, in chunks of
/// their own (a clipped block between them).
#[cfg(debug_assertions)]
#[test]
fn two_items_of_a_layer_with_the_same_id_are_caught() {
    use std::panic::{AssertUnwindSafe, catch_unwind};
    let view = laid_out(&page(
        "<p style='font: 20px/1 Ahem; margin: 0'>aaa<span style='display: block; \
         overflow: hidden'>bbb</span>ccc</p>",
    ));
    painted_view(&view);
    let same = anonymous_blocks_numbered(&view, 0);
    let message = catch_unwind(AssertUnwindSafe(|| painted_view(&same)))
        .err()
        .and_then(|panic| panic.downcast::<String>().ok());
    assert!(
        message
            .as_ref()
            .is_some_and(|m| m.contains("two items of the layer have the id")),
        "{message:?}"
    );
}

/// Flipping a `backface-visibility: hidden` card past 90deg omits its draw
/// commands in the display list and invalidates its old/new visual rect.
#[test]
fn backface_visibility_hidden_culls_display_list_and_invalidates_on_flip() {
    let front = page(
        "<div style='background-color: red; backface-visibility: hidden; transform: rotateY(0deg)'></div>",
    );
    let back = page(
        "<div style='background-color: red; backface-visibility: hidden; transform: rotateY(180deg)'></div>",
    );
    let mirror = page(
        "<div style='background-color: red; backface-visibility: hidden; transform: scaleX(-1)'></div>",
    );

    let count_red_rects = |html: &str| {
        let view = laid_out(html);
        let pre = paint::pre_paint(&view, &Default::default(), 1.0);
        let artifact = paint::paint(
            &view,
            &pre,
            layout::document_size(&view),
            &(),
            &mut Default::default(),
        );
        let list = paint::to_display_list(&artifact, &pre.trees);
        list.ops()
            .iter()
            .filter(|op| {
                matches!(
                    op,
                    compositor_paint::PaintOp::DrawRect { flags, .. }
                        if flags.color == gfx::Color::rgb(255, 0, 0)
                )
            })
            .count()
    };

    assert_eq!(count_red_rects(&front), 1);
    assert_eq!(count_red_rects(&back), 0);
    assert_eq!(count_red_rects(&mirror), 1);

    let flip_damage = invalidated(&front, &back).expect("flipping to hidden invalidates");
    assert!(covers(flip_damage, RectF::new(0.0, 0.0, 100.0, 50.0)));
    let unflip_damage = invalidated(&back, &front).expect("flipping back to visible invalidates");
    assert!(covers(unflip_damage, RectF::new(0.0, 0.0, 100.0, 50.0)));

    // Toggling `backface-visibility` while already rotated 180deg keeps the
    // exact same 2D matrix, so invalidation depends solely on backface culling.
    let visible_back = page(
        "<div style='background-color: red; backface-visibility: visible; transform: rotateY(180deg)'></div>",
    );
    let hide_damage = invalidated(&visible_back, &back)
        .expect("toggling backface-visibility to hidden invalidates");
    assert!(covers(hide_damage, RectF::new(0.0, 0.0, 100.0, 50.0)));
    let show_damage = invalidated(&back, &visible_back)
        .expect("toggling backface-visibility to visible invalidates");
    assert!(covers(show_damage, RectF::new(0.0, 0.0, 100.0, 50.0)));
}

/// Shapes copied by a single `<use>` share its `NodeId` as their display item
/// client; when they land in different chunks (e.g. via `transform`), each
/// `SvgNode` still has a distinct `ItemScope` so debug uniqueness checks pass
/// and raster invalidation matches each shape independently.
#[test]
fn svg_use_shapes_across_chunks_have_distinct_ids_and_invalidate_individually() {
    let svg = |color: &str| {
        page(&format!(
            "<svg width='100' height='50' style='display: block'>\
             <defs><g id='g'>\
             <rect width='10' height='10' fill='red'/>\
             <rect transform='translate(30, 0)' width='10' height='10' fill='{color}'/>\
             </g></defs>\
             <use href='#g'/>\
             </svg>"
        ))
    };
    assert_eq!(invalidated(&svg("blue"), &svg("blue")), None);
    let damage = invalidated(&svg("blue"), &svg("green")).expect("second rect rastered again");
    assert!(
        covers(damage, RectF::new(30.0, 0.0, 10.0, 10.0)),
        "{damage:?}"
    );
    assert!(
        damage.x >= 29.0,
        "first rect should not invalidate: {damage:?}"
    );

    // Verify each SvgShape item records the `<svg>` fragment's `layout_box`
    // and a distinct `ItemScopePart::SvgNode` index.
    let view = laid_out(&svg("blue"));
    let pre = paint::pre_paint(&view, &Default::default(), 1.0);
    let artifact = paint::paint(
        &view,
        &pre,
        layout::document_size(&view),
        &(),
        &mut Default::default(),
    );
    let svg_items: Vec<_> = artifact
        .items
        .iter()
        .filter(|item| item.kind == paint::DisplayItemKind::SvgShape)
        .collect();
    assert_eq!(svg_items.len(), 2);
    assert_ne!(svg_items[0].scope.layout_box, 0);
    assert_eq!(svg_items[0].scope.layout_box, svg_items[1].scope.layout_box);
    assert_ne!(svg_items[0].scope.part, svg_items[1].scope.part);
}

/// `<text>` nodes copied by a single `<use>` in different chunks have distinct
/// `ItemScope`s and invalidate independently.
#[test]
fn svg_use_text_across_chunks_has_distinct_ids_and_invalidates_individually() {
    let svg = |color: &str| {
        page(&format!(
            "<svg width='200' height='60' style='display: block'>\
             <defs><g id='t'>\
             <text y='20' font-family='Ahem' font-size='20' fill='black'>a</text>\
             <text transform='translate(80, 0)' y='20' font-family='Ahem' font-size='20' fill='{color}'>b</text>\
             </g></defs>\
             <use href='#t'/>\
             </svg>"
        ))
    };
    assert_eq!(invalidated(&svg("black"), &svg("black")), None);
    let damage = invalidated(&svg("black"), &svg("red")).expect("second text rastered again");
    assert!(
        damage.x >= 79.0,
        "first text should not invalidate: {damage:?}"
    );
}

/// Nested `<g>` outlines copied by a single `<use>` in different chunks keep
/// distinct `ItemScope`s (the parent container restores its own `SvgNode`
/// scope after painting its children).
#[test]
fn svg_use_nested_outlines_across_chunks_have_distinct_ids() {
    let svg = |color: &str| {
        page(&format!(
            "<svg width='200' height='100' style='display: block'>\
             <defs><g id='o' style='outline: 2px solid red'>\
             <rect width='10' height='10' fill='black'/>\
             <g transform='translate(50, 0)' style='outline: 2px solid {color}'>\
             <rect width='20' height='20' fill='blue'/>\
             </g>\
             </g></defs>\
             <use href='#o'/>\
             </svg>"
        ))
    };
    assert_eq!(invalidated(&svg("green"), &svg("green")), None);
    let damage = invalidated(&svg("green"), &svg("yellow")).expect("inner outline rastered again");
    assert!(
        damage.x >= 45.0,
        "outer outline should not invalidate: {damage:?}"
    );
}
