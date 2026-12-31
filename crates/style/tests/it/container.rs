//! Stage 2 integration tests for CSS Container Queries in `style`:
//! container selection, `ContainerQueryEvaluator` O(1) skips, `cq*` units,
//! font-relative queries, ineligible containers, pseudo-elements, Shadow DOM,
//! `explain()`, `StylePool` delegation, `@keyframes` `cq*`, and safety drain.

use std::sync::Arc;

use computed_style::{Display, LengthPercentage, PseudoId, Size};
use dom::NodeKind;
use gfx::{Color, SizeF};
use style::StylePool;

use crate::{Page, find};

fn px_size(size: &Size) -> f32 {
    match size {
        Size::Px(px) => *px,
        other => panic!("expected px Size, got {other:?}"),
    }
}

fn color_rgb(style: &computed_style::ComputedStyle) -> (u8, u8, u8) {
    let Color { r, g, b, .. } = style.color.to_srgb();
    (r, g, b)
}

fn node_id_of(page: &Page, id: &str) -> gfx::NodeId {
    page.dom.read(|cx| {
        cx.node_id(find(cx, page.document.get(cx.gc), id).unwrap_or_else(|| panic!("no #{id}")))
    })
}

fn resolve_container(
    page: &mut Page,
    id: &str,
    inline: f32,
    block: Option<f32>,
) -> (bool, Vec<gfx::NodeId>) {
    let node_id = node_id_of(page, id);
    let doc_root = page.document.clone();
    let outcome = page.dom.mutate(|cx| {
        page.engine.recalc_container_subtree(
            cx,
            &mut page.token,
            doc_root.get(cx.gc),
            node_id,
            inline,
            block,
            None,
        )
    });
    (outcome.changed, outcome.newly_pending)
}

#[test]
fn container_query_selection_evaluator_skip_and_cq_units() {
    let mut page = Page::new(
        "<style>\
           #outer { container: outer / size; }\
           #inner { container: inner / inline-size; }\
           #name_only { container-name: tag; }\
           #target { color: rgb(1, 0, 0); width: 10cqw; height: 20cqh; margin-left: calc(5px + 10cqi); }\
           @container inner (width >= 400px) { #target { color: rgb(0, 128, 0); } }\
           @container outer (height >= 300px) { #target { opacity: 0.5; } }\
           @container outer (width >= 450px) { #target { margin-top: 12px; } }\
           @container nonexistent (width >= 1px) { #target { margin-top: 99px; } }\
           @container tag { #target { z-index: 7; position: relative; } }\
         </style>\
         <div id=outer>\
           <div id=name_only>\
             <div id=inner>\
               <div id=target></div>\
             </div>\
           </div>\
         </div>",
    );
    let outer_id = node_id_of(&page, "outer");
    let inner_id = node_id_of(&page, "inner");
    assert!(page.engine.has_size_containers());
    assert!(page.engine.is_container_pending(outer_id));

    // Step 1: resolve outer at 500x400 -> discovers and defers inner.
    let (changed, newly_pending) = resolve_container(&mut page, "outer", 500.0, Some(400.0));
    assert!(changed);
    assert_eq!(newly_pending, vec![inner_id]);
    assert!(!page.engine.is_container_pending(outer_id));
    assert!(page.engine.is_container_pending(inner_id));

    // Step 2: resolve inner at 300px (below 400px breakpoint).
    let (changed, _) = resolve_container(&mut page, "inner", 300.0, None);
    assert!(changed);
    assert!(!page.engine.has_pending_containers());

    let t = page.style("target");
    // Width < 400 -> red; outer height >= 300 -> opacity 0.5; name-only tag -> z-index 7.
    // `@container outer (width >= 450px)` skips `#inner` (300px, wrong name) and matches `#outer` (500px),
    // while `@container nonexistent (width >= 1px)` matches nothing.
    assert_eq!(color_rgb(&t), (1, 0, 0));
    assert_eq!(t.opacity, 0.5);
    assert_eq!(t.box_data.z_index, Some(7));
    assert_eq!(
        t.surround.margin.top,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(12.0))
    );
    // `10cqw` resolves against inner (300px -> 30px), `20cqh` skips inline-size
    // inner and resolves against size outer (400px -> 80px), `calc(5px + 10cqi)` -> 35px.
    assert_eq!(px_size(&t.box_data.width), 30.0);
    assert_eq!(px_size(&t.box_data.height), 80.0);
    assert_eq!(
        t.surround.margin.left,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(35.0))
    );

    // Step 3: resize inner across breakpoint to 450px -> turns green, updates cqw/cqi.
    let (changed, _) = resolve_container(&mut page, "inner", 450.0, None);
    assert!(changed);
    let t = page.style("target");
    assert_eq!(color_rgb(&t), (0, 128, 0));
    assert_eq!(px_size(&t.box_data.width), 45.0);
    assert_eq!(px_size(&t.box_data.height), 80.0);

    // Step 4: resize outer height to 200px (invalidates outer @container + cqh!) -> marks inner pending.
    let (changed, newly_pending) = resolve_container(&mut page, "outer", 500.0, Some(200.0));
    assert!(changed);
    assert_eq!(newly_pending, vec![inner_id]);
    let (changed, _) = resolve_container(&mut page, "inner", 450.0, None);
    assert!(changed);
    let t = page.style("target");
    assert_eq!(t.opacity, 1.0);
    assert_eq!(px_size(&t.box_data.height), 40.0);
}

#[test]
fn evaluator_skips_in_o1_when_no_breakpoint_crossed_and_no_cq_units() {
    let mut page = Page::new(
        "<style>\
           #c { container-type: inline-size; }\
           #t { color: rgb(1, 0, 0); }\
           @container (width >= 500px) { #t { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=c><div id=t></div></div>",
    );
    let (changed, _) = resolve_container(&mut page, "c", 300.0, None);
    assert!(changed);
    assert_eq!(color_rgb(&page.style("t")), (1, 0, 0));
    let skips_before = page.engine.container_evaluator_skips_for_testing();

    // Resizing 300 -> 420 does not cross 500px and nothing uses `cq*` units -> O(1) skip.
    let (changed, _) = resolve_container(&mut page, "c", 420.0, None);
    assert!(!changed);
    assert_eq!(
        page.engine.container_evaluator_skips_for_testing(),
        skips_before + 1
    );
    assert_eq!(color_rgb(&page.style("t")), (1, 0, 0));

    // Crossing 500px triggers restyle.
    let (changed, _) = resolve_container(&mut page, "c", 520.0, None);
    assert!(changed);
    assert_eq!(color_rgb(&page.style("t")), (0, 128, 0));
}

#[test]
fn ineligible_containers_yield_unknown_for_at_container_and_skip_for_cq_units() {
    let mut page = Page::new(
        "<style>\
           #outer { container-type: size; }\
           #contents { container-type: inline-size; display: contents; }\
           #inline { container-type: inline-size; display: inline; }\
           #none { container-type: inline-size; display: none; }\
           .child { color: rgb(1, 0, 0); width: 10cqw; height: 10cqh; }\
           @container (width > 100px) { .child { color: rgb(0, 128, 0); } }\
           @container not (width > 100px) { .child { opacity: 0.25; } }\
         </style>\
         <div id=outer>\
           <div id=contents><div id=t_contents class=child></div></div>\
           <span id=inline><span id=t_inline class=child></span></span>\
           <div id=none><div id=t_none class=child></div></div>\
         </div>",
    );
    let (changed, newly_pending) = resolve_container(&mut page, "outer", 500.0, Some(300.0));
    assert!(changed);
    // Ineligible inner containers are never deferred to layout.
    assert!(newly_pending.is_empty());
    assert!(!page.engine.has_pending_containers());

    for id in ["t_contents", "t_inline", "t_none"] {
        let s = page.style(id);
        // `@container` selects the ineligible container and evaluates both `(width > 100px)`
        // and `not (width > 100px)` to `unknown` (neither matches!).
        assert_eq!(color_rgb(&s), (1, 0, 0), "{id}");
        assert_eq!(s.opacity, 1.0, "{id}");
        // `cq*` skips the ineligible container and resolves against `#outer` (500x300).
        assert_eq!(px_size(&s.box_data.width), 50.0, "{id}");
        assert_eq!(px_size(&s.box_data.height), 30.0, "{id}");
    }
}

#[test]
fn pseudo_elements_query_originating_container_and_explain_reports_rules() {
    let mut page = Page::new(
        "<style>\
           #c { container-type: inline-size; color: rgb(1, 0, 0); }\
           @container (width >= 300px) {\
             #c { color: rgb(0, 0, 255); }\
             #c::before { content: 'ok'; width: 50cqw; color: rgb(0, 128, 0); }\
             #c::selection { color: rgb(10, 20, 30); }\
           }\
         </style>\
         <div id=c></div>",
    );
    let (changed, _) = resolve_container(&mut page, "c", 400.0, None);
    assert!(changed);

    // `#c` itself cannot match `@container` against itself (stays red).
    let own = page.style("c");
    assert_eq!(color_rgb(&own), (1, 0, 0));
    // `#c::selection` queries `#c` itself!
    assert_eq!(
        own.rare_inherited
            .highlight
            .as_ref()
            .expect("selection highlight")
            .color
            .resolve_css(&own.color)
            .to_srgb_u8(),
        Color::rgb(10, 20, 30)
    );
    // `#c::before` queries `#c` itself for both `@container` and `50cqw` (200px).
    let before = page
        .pseudo("c")
        .and_then(|p| p.get(PseudoId::Before).cloned())
        .expect("::before");
    assert_eq!(color_rgb(&before), (0, 128, 0));
    assert_eq!(px_size(&before.box_data.width), 200.0);

    // `explain()` must agree: 1 author rule on `#c` (base rule), 1 on `#c::before`.
    let doc_root = page.document.clone();
    let explained = page.dom.read(|cx| {
        let el = find(cx, doc_root.get(cx.gc), "c").expect("#c");
        page.engine.explain(cx, el).expect("explained")
    });
    assert_eq!(
        explained
            .rules
            .iter()
            .filter(|r| r.origin == css::stylesheet::Origin::Author)
            .count(),
        1,
        "only the base `#c` rule matches element itself"
    );
    assert_eq!(
        explained.pseudo[0].len(),
        1,
        "`#c::before` matches the `@container` rule"
    );

    // Shrinking `#c` below 300px clears both `::before` and `::selection` highlight.
    let (changed, _) = resolve_container(&mut page, "c", 200.0, None);
    assert!(changed);
    assert!(
        page.pseudo("c")
            .and_then(|p| p.get(PseudoId::Before).cloned())
            .is_none()
    );
    assert!(page.style("c").rare_inherited.highlight.is_none());
}

#[test]
fn font_relative_and_cq_units_in_at_container_prelude_update_dynamically() {
    let mut page = Page::new(
        "<style>\
           #outer { container-type: inline-size; }\
           #c { container: c / inline-size; font-size: 10px; }\
           #mid { font-size: 16px; }\
           #t_em { color: rgb(1, 0, 0); }\
           #t_cq { color: rgb(1, 0, 0); }\
           @container c (width >= 20em) { #t_em { color: rgb(0, 128, 0); } }\
           @container c (width > 50cqw) { #t_cq { color: rgb(0, 0, 255); } }\
         </style>\
         <div id=outer>\
           <div id=c>\
             <div id=mid><div id=t_em></div><div id=t_cq></div></div>\
           </div>\
         </div>",
    );
    let _ = resolve_container(&mut page, "outer", 500.0, None);
    // c = 300px, font-size = 10px -> 20em = 200px (<= 300: true), 50cqw of outer = 250px (< 300: true).
    let _ = resolve_container(&mut page, "c", 300.0, None);
    assert_eq!(color_rgb(&page.style("t_em")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_cq")), (0, 0, 255));

    // Change `#c`'s font-size to 20px (20em = 400px > 300px): must mark `#c` pending
    // via `font_query_dirty` and penetrate `#mid` (16px)!
    let c_id = node_id_of(&page, "c");
    page.with("c", |cx, el| {
        cx.set_attribute(el, "style", "font-size: 20px");
    });
    page.recalc();
    assert!(
        page.engine.is_container_pending(c_id),
        "font-size change on container with cached queries must defer via font_query_dirty"
    );
    let _ = resolve_container(&mut page, "c", 300.0, None);
    assert_eq!(color_rgb(&page.style("t_em")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_cq")), (0, 0, 255));

    // Grow `#outer` to 800px (50cqw = 400px > 300px) -> invalidates `#c` and flips `#t_cq`!
    let (changed, pending) = resolve_container(&mut page, "outer", 800.0, None);
    assert!(changed);
    assert_eq!(pending.len(), 1);
    let _ = resolve_container(&mut page, "c", 300.0, None);
    assert_eq!(color_rgb(&page.style("t_cq")), (1, 0, 0));
}

#[test]
fn shadow_dom_flat_tree_container_and_non_tree_scoped_name() {
    let mut page = Page::with_shadows(
        "<style>\
           #host { container: host-box / inline-size; }\
           #slotted { color: rgb(1, 0, 0); }\
           @container shadow-inner (width >= 200px) { #slotted { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=host><div id=slotted></div></div>",
        &[(
            "host",
            "<style>\
               #inner { container: shadow-inner / inline-size; }\
               #shadow_child { color: rgb(1, 0, 0); }\
               @container host-box (width >= 400px) { #shadow_child { color: rgb(0, 0, 255); } }\
               :host::before { content: 'h'; color: rgb(1, 0, 0); }\
               @container (width >= 400px) { :host::before { color: rgb(0, 128, 0); } }\
             </style>\
             <div id=inner><slot></slot><div id=shadow_child></div></div>",
        )],
    );

    let (changed, pending) = resolve_container(&mut page, "host", 450.0, None);
    assert!(changed);
    assert_eq!(pending.len(), 1);
    let inner_id = pending[0];
    let doc_root = page.document.clone();
    page.dom.mutate(|cx| {
        page.engine.recalc_container_subtree(
            cx,
            &mut page.token,
            doc_root.get(cx.gc),
            inner_id,
            250.0,
            None,
            None,
        );
    });

    // Light-DOM slotted child sees shadow-tree `shadow-inner` container across flat tree!
    assert_eq!(color_rgb(&page.style("slotted")), (0, 128, 0));
    // Shadow-tree child sees outer light-DOM `host-box` name (non-tree-scoped)!
    assert_eq!(color_rgb(&page.style("shadow_child")), (0, 0, 255));
    // `:host::before` queries `#host` itself!
    let host_before = page
        .pseudo("host")
        .and_then(|p| p.get(PseudoId::Before).cloned())
        .expect(":host::before");
    assert_eq!(color_rgb(&host_before), (0, 128, 0));
}

#[test]
fn parallel_style_pool_delegates_containers_cleanly() {
    let mut page = Page::parsed(
        "<style>\
           .c { container-type: inline-size; }\
           .item { color: rgb(1, 0, 0); }\
           @container (width >= 300px) { .item { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=wrap>\
           <div class=plain></div><div class=plain></div><div class=plain></div>\
           <div id=c class=c><div id=item class=item></div></div>\
         </div>",
    );
    page.engine.set_pool(Some(Arc::new(StylePool::new(2))));
    page.engine.set_parallel_threshold_for_testing(2);
    page.recalc();
    let c_id = node_id_of(&page, "c");
    assert!(
        page.engine.is_container_pending(c_id),
        "parallel FlatTree must delegate container to single-threaded Walk"
    );
    let (changed, _) = resolve_container(&mut page, "c", 350.0, None);
    assert!(changed);
    assert_eq!(color_rgb(&page.style("item")), (0, 128, 0));
}

#[test]
fn keyframes_with_cq_units_update_on_container_resize_and_safety_drain_cleans() {
    let mut page = Page::parsed(
        "<style>\
           @keyframes grow { from { width: 10cqw; } to { width: 50cqw; } }\
           #c { container-type: inline-size; }\
           #anim { animation: grow 10s linear paused; animation-delay: -5s; }\
           #unlaid { container-type: inline-size; }\
           #unlaid_child { color: rgb(1, 0, 0); }\
           @container (width > 0px) { #unlaid_child { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=c><div id=anim></div></div>\
         <div id=unlaid><div id=unlaid_child></div></div>",
    );
    page.set_viewport(SizeF::new(800.0, 600.0), 1.0);
    page.recalc();

    let _ = resolve_container(&mut page, "c", 200.0, None);
    // Midpoint between 10cqw (20px) and 50cqw (100px) = 60px.
    assert_eq!(px_size(&page.style("anim").box_data.width), 60.0);

    // Resize container to 400px -> midpoint between 40px and 200px = 120px!
    let (changed, _) = resolve_container(&mut page, "c", 400.0, None);
    assert!(changed);
    assert_eq!(px_size(&page.style("anim").box_data.width), 120.0);

    // Safety drain resolves `#unlaid` as Ineligible and leaves tree clean.
    assert!(page.engine.has_pending_containers());
    let doc_root = page.document.clone();
    let drained = page.dom.mutate(|cx| {
        page.engine
            .drain_pending_containers(cx, &mut page.token, doc_root.get(cx.gc), None)
    });
    assert!(drained);
    assert!(!page.engine.has_pending_containers());
    assert_eq!(color_rgb(&page.style("unlaid_child")), (1, 0, 0));
    assert_eq!(page.style("unlaid_child").display, Display::Block);
    assert_eq!(
        page.dom
            .read(|cx| cx.kind(find(cx, page.document.get(cx.gc), "unlaid_child").unwrap())),
        NodeKind::Element
    );
}

/// A size container and what is in it removed and put back before the page
/// is styled again: its child, styled later than it is (once its size is
/// known), doesn't transition from before, and does from what it has since.
#[test]
fn what_moved_inside_a_deferred_container_that_moved_transitions_afterwards() {
    let mut page = Page::timed(
        "<style>\
           #outer { container-type: inline-size; }\
           .t { width: 10px; transition: width 100s linear; }\
           .wide .t { width: 110px; }\
         </style>\
         <div id=outer><div id=t class=t></div></div>\
         <div id=q><div id=d class=t></div></div>",
    );
    page.set_time(0.0);
    let _ = resolve_container(&mut page, "outer", 200.0, None);
    page.set_class("q", "wide");
    for id in ["t", "outer"] {
        page.with(id, |cx, element| {
            let parent = cx.parent(element).unwrap();
            cx.remove(element);
            cx.append_child(parent, element).unwrap();
        });
    }
    page.set_class("outer", "wide");
    assert!(page.engine.is_container_pending(node_id_of(&page, "outer")));
    let _ = resolve_container(&mut page, "outer", 200.0, None);
    assert_eq!(page.value("t", "width"), "110px", "moved: no transition");

    page.set_class("outer", "");
    let _ = resolve_container(&mut page, "outer", 200.0, None);
    page.frame(50_000.0);
    let _ = resolve_container(&mut page, "outer", 200.0, None);
    assert_eq!(
        page.value("t", "width"),
        "60px",
        "styled since: transitions"
    );
}

#[test]
fn deferred_container_consumes_direct_child_animations_moved_on_and_propagates_viewport() {
    let mut page = Page::parsed(
        "<style>\
           @keyframes fade { from { opacity: 0.2; } to { opacity: 1.0; } }\
           #outer { container-type: inline-size; }\
           #inner { container-type: size; }\
           #anim { animation: fade 1s linear; }\
           #vp_cq { margin-top: 10cqh; color: rgb(255, 0, 0); }\
           @container (height = 25cqh) { #vp_cq { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=outer>\
           <div id=anim></div>\
           <div id=inner><div id=vp_cq></div></div>\
         </div>",
    );
    page.set_viewport(SizeF::new(800.0, 400.0), 1.0);
    let doc_root = page.document.clone();
    page.dom.mutate(|cx| {
        cx.start_timeline(doc_root.get(cx.gc), 0.0);
    });
    page.recalc();
    let _ = resolve_container(&mut page, "outer", 200.0, None);
    // `#inner` is 100x100; viewport height is 400 -> 25cqh = 100px == height -> green,
    // `#vp_cq` margin-top = 10cqh of `#inner` (10px). Also test small-viewport fallback
    // on `#outer` directly via `#anim` below after ticking animations.
    let _ = resolve_container(&mut page, "inner", 100.0, Some(100.0));
    assert_eq!(color_rgb(&page.style("vp_cq")), (0, 128, 0));

    // Start pending animations on `#anim`, tick timeline so `animations_moved_on` is set
    // on direct child `#anim` (leaving `#anim`'s StyleFlags::CLEAN), then dirty an outside
    // sibling/body so `#outer` is deferred with `below_mode == Clean`.
    page.dom.mutate(|cx| {
        let doc = doc_root.get(cx.gc);
        cx.start_pending_animations(doc);
        cx.tick_animations(doc, 500.0);
    });
    page.with("outer", |cx, el| {
        // Touch body outside `#outer` so `#outer` defers via `is_outside_dirty`.
        let body = cx.parent(el).unwrap();
        cx.set_attribute(body, "data-ping", "1");
    });
    page.recalc();
    assert!(page.engine.is_container_pending(node_id_of(&page, "outer")));
    // Resolve `#outer` at unchanged width 200px (`eval_changed == false`): must still visit
    // direct child `#anim` to consume `animations_moved_on`!
    let _ = resolve_container(&mut page, "outer", 200.0, None);
    let anim_moved_on = page
        .dom
        .read(|cx| cx.animations_moved_on(find(cx, doc_root.get(cx.gc), "anim").unwrap()));
    assert!(
        !anim_moved_on,
        "deferred container must consume direct child animations_moved_on"
    );
    // Subsequent recalc must pass debug `assert_tree_style_clean` cleanly.
    page.with("outer", |cx, el| {
        let body = cx.parent(el).unwrap();
        cx.set_attribute(body, "data-ping", "2");
    });
    page.recalc();

    // Now resize viewport height 400 -> 800 while `#outer` (200px) and `#inner` (100x100)
    // keep identical sizes: `PendingContainerWalk` must propagate `viewport_changed` through
    // `#outer` down into `#inner` so `@container (height = 25cqh)` flips from green to red!
    page.set_viewport(SizeF::new(800.0, 800.0), 1.0);
    page.recalc();
    assert!(page.engine.is_container_pending(node_id_of(&page, "outer")));
    let (_, newly_pending) = resolve_container(&mut page, "outer", 200.0, None);
    assert_eq!(newly_pending, vec![node_id_of(&page, "inner")]);
    let _ = resolve_container(&mut page, "inner", 100.0, Some(100.0));
    assert_eq!(
        color_rgb(&page.style("vp_cq")),
        (255, 0, 0),
        "viewport resize must propagate through unchanged outer container into inner @container"
    );
}

#[test]
fn style_query_unnamed_named_combined_root_and_display_contents() {
    let mut page = Page::new(
        "<style>\
           html { --root-flag: yes; color: rgb(1, 0, 0); }\
           body { color: rgb(2, 0, 0); }\
           #outer { container-name: outer; --theme: light; }\
           #mid { --theme: dark; }\
           #child { color: rgb(1, 0, 0); }\
           #grandchild { color: rgb(1, 0, 0); opacity: 1; }\
           #inelig { container-type: inline-size; display: contents; --ok: 1; }\
           #inelig_child { color: rgb(1, 0, 0); }\
           #dc { --dc-flag: on; }\
           #dc.as-contents { display: contents; --dc-flag: active; }\
           #dc_child { color: rgb(1, 0, 0); }\
           #dc_child.toggled { opacity: 0.5; }\
           @container style(--root-flag: yes) { html { color: rgb(255, 0, 0); } body { color: rgb(0, 128, 0); } }\
           @container style(--theme: dark) { #grandchild { color: rgb(0, 128, 0); } }\
           @container style(--theme: light) { #child { color: rgb(0, 128, 0); } #grandchild { opacity: 0.25; } }\
           @container outer style(--theme: light) { #grandchild { z-index: 9; position: relative; } }\
           @container outer not style(--theme: dark) { #grandchild { margin-top: 7px; } }\
           @container missing not style(--theme: dark) { #grandchild { margin-top: 99px; } }\
           @container (width >= 0px) or style(--ok: 1) { #inelig_child { color: rgb(0, 128, 0); } }\
           @container style(--dc-flag: active) { #dc_child { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=outer>\
           <div id=child></div>\
           <div id=mid><div id=grandchild></div></div>\
         </div>\
         <div id=inelig><div id=inelig_child></div></div>\
         <div id=dc><div id=dc_child></div></div>",
    );

    // `:root` (`<html>`) has no style container (stays rgb(1,0,0)); `<body>` queries `<html>`.
    let html_style = page.dom.read(|cx| {
        let doc = page.document.get(cx.gc);
        let html = cx.first_child(doc).unwrap();
        cx.computed_style(html, &page.token).unwrap().clone()
    });
    assert_eq!(color_rgb(&html_style), (1, 0, 0));
    let body_style = page.dom.read(|cx| {
        let doc = page.document.get(cx.gc);
        let html = cx.first_child(doc).unwrap();
        let body = cx.last_child(html).unwrap();
        cx.computed_style(body, &page.token).unwrap().clone()
    });
    assert_eq!(color_rgb(&body_style), (0, 128, 0));

    // Unnamed `style()` targets direct parent only (`#child` sees `#outer`, `#grandchild` sees `#mid`).
    assert_eq!(color_rgb(&page.style("child")), (0, 128, 0));
    let gc = page.style("grandchild");
    assert_eq!(color_rgb(&gc), (0, 128, 0));
    assert_eq!(
        gc.opacity, 1.0,
        "unnamed style(--theme: light) must not skip #mid"
    );
    assert_eq!(
        gc.box_data.z_index,
        Some(9),
        "named outer style() matches across #mid"
    );
    assert_eq!(
        gc.surround.margin.top,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(7.0)),
        "named negated style() matches outer, missing name fails container selection"
    );

    // Combined `(width >= 0px) or style(--ok: 1)` on ineligible `display: contents` container:
    // unknown OR true => true!
    assert_eq!(color_rgb(&page.style("inelig_child")), (0, 128, 0));

    // Dynamic `display: contents` + custom property toggle, then clean-ancestor descendant restyle.
    assert_eq!(color_rgb(&page.style("dc_child")), (1, 0, 0));
    page.with("dc", |cx, el| cx.set_attribute(el, "class", "as-contents"));
    page.recalc();
    assert_eq!(color_rgb(&page.style("dc_child")), (0, 128, 0));
    page.with("dc_child", |cx, el| {
        cx.set_attribute(el, "class", "toggled")
    });
    page.recalc();
    let dc_child = page.style("dc_child");
    assert_eq!(color_rgb(&dc_child), (0, 128, 0));
    assert_eq!(dc_child.opacity, 0.5);
}

#[test]
fn style_query_non_inherited_dynamic_and_named_evaluator_precision() {
    let mut page = Page::new(
        "<style>\
           @property --local { syntax: '<length>'; inherits: false; initial-value: 0px; }\
           @property --noise { syntax: '<number>'; inherits: false; initial-value: 0; }\
           #anon { --local: 10px; }\
           #named { container-name: box; --local: 10px; }\
           #sized { container: sz / inline-size; --flag: off; }\
           #anon_child, #named_child, #named_deep, #sized_deep { color: rgb(1, 0, 0); }\
           @container style(--local: 20px) { #anon_child { color: rgb(0, 128, 0); } #named_child { color: rgb(0, 128, 0); } }\
           @container box style(--local: 30px) { #named_deep { color: rgb(0, 128, 0); } }\
           @container sz (width >= 200px) and style(--flag: on) { #sized_deep { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=anon><div id=anon_child></div></div>\
         <div id=named><div id=named_child></div><div id=wrap><div id=named_deep></div></div></div>\
         <div id=sized><div id=sized_wrap><div id=sized_deep></div></div></div>",
    );
    let _ = resolve_container(&mut page, "sized", 300.0, None);
    assert_eq!(color_rgb(&page.style("anon_child")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("named_child")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("named_deep")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("sized_deep")), (1, 0, 0));

    // Non-inherited `@property` update on anonymous parent restyles direct child.
    page.with("anon", |cx, el| {
        cx.set_attribute(el, "style", "--local: 20px")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("anon_child")), (0, 128, 0));

    // Unrelated non-inherited custom property on named container must NOT restyle grandchild!
    let deep_before = page.style("named_deep");
    page.with("named", |cx, el| {
        cx.set_attribute(el, "style", "--noise: 42")
    });
    page.recalc();
    let deep_after_noise = page.style("named_deep");
    assert!(
        Arc::ptr_eq(&deep_before, &deep_after_noise),
        "unrelated non-inherited custom property must not invalidate grandchild via named evaluator"
    );

    // Setting `--local: 20px` on `#named` flips direct child's unnamed query (`Mode::Element`)
    // without flipping `#named`'s cached `box style(--local: 30px)` query on `#named_deep`!
    page.with("named", |cx, el| {
        cx.set_attribute(el, "style", "--local: 20px")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("named_child")), (0, 128, 0));
    assert!(
        Arc::ptr_eq(&deep_before, &page.style("named_deep")),
        "unnamed direct-child style() must not force Mode::Subtree on grandchildren"
    );

    // Setting `--local: 30px` flips `box style(--local: 30px)` -> updates `#named_deep`!
    page.with("named", |cx, el| {
        cx.set_attribute(el, "style", "--local: 30px")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("named_child")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("named_deep")), (0, 128, 0));

    // Changing `container-name` away from `box` stops matching `#named_deep`.
    page.with("named", |cx, el| {
        cx.set_attribute(el, "style", "--local: 30px; container-name: other")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("named_deep")), (1, 0, 0));

    // Toggling `--flag: on` on an already-sized eligible size container (`defer == false`)
    // flips combined `sz (width >= 200px) and style(--flag: on)` immediately!
    page.with("sized", |cx, el| {
        cx.set_attribute(el, "style", "--flag: on")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("sized_deep")), (0, 128, 0));

    // Also verify `linear_matching` mode agrees on style container queries.
    page.engine.set_linear_matching_for_testing(true);
    page.with("anon", |cx, el| {
        cx.set_attribute(el, "style", "--local: 20px")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("anon_child")), (0, 128, 0));
    page.with("anon", |cx, el| {
        cx.set_attribute(el, "style", "--local: 10px")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("anon_child")), (1, 0, 0));
}

#[test]
fn style_query_pseudos_shadow_dom_backdrop_and_explain() {
    let mut page = Page::with_shadows(
        "<style>\
           #plain { --theme: red; }\
           #plain.green { --theme: green; }\
           #plain::before { content: 'p'; color: rgb(1, 0, 0); }\
           @container style(--theme: green) {\
             #plain::before { color: rgb(0, 128, 0); }\
             #plain::selection { color: rgb(10, 20, 30); }\
             #plain::backdrop { background-color: rgb(0, 128, 0); }\
           }\
           #named { container-name: card; --accent: blue; }\
           #named_child { color: rgb(1, 0, 0); }\
           @container card style(--accent: blue) { #named_child { color: rgb(0, 0, 255); } }\
           #host { container-name: host-c; --host-var: yes; }\
           #slotted { color: rgb(1, 0, 0); }\
           #unassigned { color: rgb(1, 0, 0); }\
           @container style(--slot-var: hit) { #slotted { color: rgb(0, 128, 0); } }\
           @container style(--host-var: yes) { #unassigned { color: rgb(255, 0, 0); } }\
         </style>\
         <div id=plain><div id=plain_child></div></div>\
         <div id=named><div id=named_child></div></div>\
         <div id=host><div id=slotted slot=s></div><div id=unassigned></div></div>",
        &[(
            "host",
            "<style>\
               slot { --slot-var: hit; }\
               #shadow_target { color: rgb(1, 0, 0); }\
               @container host-c style(--host-var: yes) { #shadow_target { color: rgb(0, 0, 255); } }\
               :host::before { content: 'h'; color: rgb(1, 0, 0); }\
               @container style(--host-var: yes) { :host::before { color: rgb(0, 128, 0); } }\
             </style>\
             <slot name=s></slot><div id=shadow_target></div>",
        )],
    );

    // Plain element's `::before` queries `#plain` itself and updates dynamically on class toggle.
    let before = page
        .pseudo("plain")
        .and_then(|p| p.get(PseudoId::Before).cloned())
        .expect("::before");
    assert_eq!(color_rgb(&before), (1, 0, 0));
    assert!(page.style("plain").rare_inherited.highlight.is_none());

    page.with("plain", |cx, el| cx.set_attribute(el, "class", "green"));
    page.recalc();
    let before = page
        .pseudo("plain")
        .and_then(|p| p.get(PseudoId::Before).cloned())
        .expect("::before");
    assert_eq!(color_rgb(&before), (0, 128, 0));
    let plain_own = page.style("plain");
    assert_eq!(
        plain_own
            .rare_inherited
            .highlight
            .as_ref()
            .expect("selection highlight")
            .color
            .resolve_css(&plain_own.color)
            .to_srgb_u8(),
        Color::rgb(10, 20, 30)
    );

    // On-demand `backdrop_style_for` evaluates unnamed `style()` against originating element.
    let doc_root = page.document.clone();
    let backdrop = page.dom.read(|cx| {
        let el = find(cx, doc_root.get(cx.gc), "plain").expect("#plain");
        page.engine
            .backdrop_style_for(cx, el, &page.token, None)
            .expect("backdrop")
    });
    assert_eq!(
        backdrop
            .background_color
            .resolve_css(&backdrop.color)
            .to_srgb_u8(),
        Color::rgb(0, 128, 0)
    );

    // Shadow DOM: slotted sees `<slot>`'s style, shadow child sees named host, `:host::before`
    // sees `:host`, unassigned light-DOM child has no flat-tree parent so stays red.
    assert_eq!(color_rgb(&page.style("slotted")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("shadow_target")), (0, 0, 255));
    assert_eq!(color_rgb(&page.style("unassigned")), (1, 0, 0));
    let host_before = page
        .pseudo("host")
        .and_then(|p| p.get(PseudoId::Before).cloned())
        .expect(":host::before");
    assert_eq!(color_rgb(&host_before), (0, 128, 0));

    // `explain()` (without token) reports named container `style()` rules;
    // `explain_with_token()` additionally reports anonymous `style()` rules on pseudos.
    let explained_named = page.dom.read(|cx| {
        let el = find(cx, doc_root.get(cx.gc), "named_child").expect("#named_child");
        page.engine.explain(cx, el).expect("explained")
    });
    assert_eq!(
        explained_named
            .rules
            .iter()
            .filter(|r| r.origin == css::stylesheet::Origin::Author)
            .count(),
        2,
        "base rule + named @container style() rule"
    );
    let explained_plain = page.dom.read(|cx| {
        let el = find(cx, doc_root.get(cx.gc), "plain").expect("#plain");
        page.engine
            .explain_with_token(cx, el, &page.token)
            .expect("explained")
    });
    assert_eq!(
        explained_plain.pseudo[0].len(),
        2,
        "`#plain::before` matches base + anonymous `@container style(--theme: green)`"
    );
}

#[test]
fn style_query_units_color_scheme_inherit_and_property_removal() {
    let mut page = Page::parsed(
        "<style id=props>\
           @property --len { syntax: '<length>'; inherits: false; initial-value: 0px; }\
           @property --clr { syntax: '<color>'; inherits: false; initial-value: red; }\
           @property --ni { syntax: '<number>'; inherits: false; initial-value: 0; }\
         </style>\
         <style>\
           :root { font-size: 16px; line-height: 20px; container-name: root-c; }\
           #sz { container-type: inline-size; }\
           #c { font-size: 16px; line-height: 1.5; color-scheme: light; --len: 100px; --clr: light-dark(white, black); }\
           #gp { --ni: 5; }\
           #p { --ni: 5; }\
           #named_inh_parent { --ni: 7; }\
           #named_inh { container-name: inh-box; --ni: 7; }\
           #named_cs { container-name: cs-box; color-scheme: light; --clr: light-dark(white, black); }\
           #named_cs_q { container-name: cs-q; color-scheme: light; --clr: black; }\
           #outer_cq { container-type: inline-size; }\
           #inner_cq { container-type: inline-size; --len: 100px; }\
           #t_em, #t_rem, #t_rlh, #t_rlh_init, #t_lh, #t_vw, #t_cqi, #t_cs, #t_inh, #t_root_unset, #t_named_inh, #t_named_cs, #t_named_cs_q, #t_self_excl { color: rgb(1, 0, 0); }\
           @container style(--len: calc(10em)) { #t_em { color: rgb(0, 128, 0); } }\
           @container style(--len: 10rem) { #t_rem { color: rgb(0, 128, 0); } }\
           @container style(--len: 10rlh) { #t_rlh { color: rgb(0, 128, 0); } }\
           @container style(--len: 5rlh) { #t_rlh_init { color: rgb(0, 128, 0); } }\
           @container style(1lh > 40px) { #t_lh { color: rgb(0, 128, 0); } }\
           @container style(--len: 10vw) { #t_vw { color: rgb(0, 128, 0); } }\
           @container style(--len: 20cqi) { #t_cqi { color: rgb(0, 128, 0); } }\
           @container style(--clr: black) { #t_cs { color: rgb(0, 128, 0); } }\
           @container style(--ni: inherit) { #t_inh { color: rgb(0, 128, 0); } }\
           @container inh-box style(--ni: inherit) { #t_named_inh { color: rgb(0, 128, 0); } }\
           @container cs-box style(--clr: black) { #t_named_cs { color: rgb(0, 128, 0); } }\
           @container cs-q style(--clr: light-dark(white, black)) { #t_named_cs_q { color: rgb(0, 128, 0); } }\
           @container style(--len: 20cqi) { #t_self_excl { color: rgb(0, 128, 0); } }\
           @container root-c style(--unset-prop: unset) { #t_root_unset { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=sz><div id=c>\
           <div id=t_em></div><div id=t_rem></div><div id=t_rlh></div><div id=t_rlh_init></div><div id=t_lh></div>\
           <div id=t_vw></div><div id=t_cqi></div><div id=t_cs></div><div id=t_root_unset></div>\
         </div></div>\
         <div id=gp><div id=p><div id=t_inh></div></div></div>\
         <div id=named_inh_parent><div id=named_inh><div><div id=t_named_inh></div></div></div></div>\
         <div id=named_cs><div><div id=t_named_cs></div></div></div>\
         <div id=named_cs_q><div><div id=t_named_cs_q></div></div></div>\
         <div id=outer_cq><div id=inner_cq><div id=t_self_excl></div></div></div>",
    );
    page.set_viewport(SizeF::new(800.0, 600.0), 1.0);
    page.recalc();
    let _ = resolve_container(&mut page, "sz", 400.0, None);
    let _ = resolve_container(&mut page, "outer_cq", 500.0, None);
    let _ = resolve_container(&mut page, "inner_cq", 200.0, None);

    // Initial state: `5rlh` resolves live `:root { line-height: 20px }` => 100px == `--len`;
    // `--ni: inherit`, `:root` `unset`, named `inh-box` `inherit`, and `#t_self_excl`
    // (20cqi excludes `#inner_cq` 200px and resolves against `#outer_cq` 500px => 100px!).
    assert_eq!(color_rgb(&page.style("t_em")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_rem")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_rlh")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_rlh_init")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_lh")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_vw")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_cqi")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_cs")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_inh")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_named_inh")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_named_cs")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_named_cs_q")), (1, 0, 0));
    assert_eq!(color_rgb(&page.style("t_self_excl")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_root_unset")), (0, 128, 0));

    // Named container `color-scheme` change flips cached `style(--clr: black)` and
    // `style(--clr: light-dark(white, black))` (query-side `light-dark()` with unchanged `--clr`)!
    page.with("named_cs", |cx, el| {
        cx.set_attribute(el, "style", "color-scheme: dark")
    });
    page.with("named_cs_q", |cx, el| {
        cx.set_attribute(el, "style", "color-scheme: dark")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("t_named_cs")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_named_cs_q")), (0, 128, 0));

    // Named container parent `--ni` change flips cached `style(--ni: inherit)` for grandchild.
    page.with("named_inh_parent", |cx, el| {
        cx.set_attribute(el, "style", "--ni: 99")
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("t_named_inh")), (1, 0, 0));

    // 1. Container `em`, `lh`, and `color-scheme` changes.
    page.with("c", |cx, el| {
        cx.set_attribute(
            el,
            "style",
            "font-size: 10px; line-height: 5; color-scheme: dark",
        )
    });
    page.recalc();
    assert_eq!(color_rgb(&page.style("t_em")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_lh")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_cs")), (0, 128, 0));

    // 2. Root `font-size` (`rem`) and `line-height` (`rlh`) changes.
    let doc_root = page.document.clone();
    page.dom.mutate(|cx| {
        let html = cx.first_child(doc_root.get(cx.gc)).unwrap();
        cx.set_attribute(html, "style", "font-size: 10px; line-height: 10px");
    });
    page.recalc();
    let _ = resolve_container(&mut page, "sz", 400.0, None);
    assert_eq!(color_rgb(&page.style("t_rem")), (0, 128, 0));
    assert_eq!(color_rgb(&page.style("t_rlh")), (0, 128, 0));

    // 3. Viewport resize updates anonymous `style(--len: 10vw)` (1000px -> 10vw = 100px).
    page.set_viewport(SizeF::new(1000.0, 600.0), 1.0);
    page.recalc();
    let _ = resolve_container(&mut page, "sz", 400.0, None);
    assert_eq!(color_rgb(&page.style("t_vw")), (0, 128, 0));

    // 4. Outer size container resize updates anonymous `style(--len: 20cqi)` (500px -> 100px).
    let (changed, _) = resolve_container(&mut page, "sz", 500.0, None);
    assert!(changed);
    assert_eq!(color_rgb(&page.style("t_cqi")), (0, 128, 0));

    // 5. Changing non-inherited `--ni` on grandparent invalidates grandchild's `style(--ni: inherit)`.
    page.with("gp", |cx, el| cx.set_attribute(el, "style", "--ni: 9"));
    page.recalc();
    assert_eq!(color_rgb(&page.style("t_inh")), (1, 0, 0));

    // 6. Removing `<style id=props>` removes `@property --len` registration, so `100px` no longer
    //    matches `calc(10em)` (unregistered string comparison!).
    page.with("props", |cx, el| {
        cx.remove(el);
    });
    page.recalc();
    let _ = resolve_container(&mut page, "sz", 500.0, None);
    assert_eq!(color_rgb(&page.style("t_em")), (1, 0, 0));
}

#[test]
fn style_query_parallel_pool_falls_back_cleanly_while_non_style_stays_parallel() {
    let mut style_page = Page::parsed(
        "<style>\
           #wrap { --accent: on; }\
           .item { color: rgb(1, 0, 0); }\
           @container style(--accent: on) { .item { color: rgb(0, 128, 0); } }\
         </style>\
         <div id=wrap>\
           <div id=a class=item></div><div id=b class=item></div>\
           <div id=c class=item></div><div id=d class=item></div>\
         </div>",
    );
    style_page
        .engine
        .set_pool(Some(Arc::new(StylePool::new(4))));
    style_page.engine.set_parallel_threshold_for_testing(2);
    style_page.recalc();
    assert_eq!(
        style_page.engine.parallel_walks_for_testing(),
        0,
        "pages with @container style() must fall back to single-threaded Walk"
    );
    for id in ["a", "b", "c", "d"] {
        assert_eq!(color_rgb(&style_page.style(id)), (0, 128, 0));
    }
    drop(style_page);

    let mut plain_page = Page::parsed(
        "<style>.item { color: rgb(0, 0, 255); }</style>\
         <div id=wrap>\
           <div id=a class=item></div><div id=b class=item></div>\
           <div id=c class=item></div><div id=d class=item></div>\
         </div>",
    );
    plain_page
        .engine
        .set_pool(Some(Arc::new(StylePool::new(4))));
    plain_page.engine.set_parallel_threshold_for_testing(2);
    plain_page.recalc();
    assert!(
        plain_page.engine.parallel_walks_for_testing() > 0,
        "pages without @container style() must keep parallel StylePool path"
    );
}

#[test]
fn active_container_is_popped_before_following_sibling() {
    let mut page = Page::new(
        "<style>\
           #box { container-name: card; --flag: on; }\
           #inside, #sibling { color: rgb(1, 0, 0); }\
           @container card style(--flag: on) {\
             #inside { color: rgb(0, 128, 0); }\
             #sibling { color: rgb(255, 0, 0); }\
           }\
         </style>\
         <div id=box><div id=inside></div></div>\
         <div id=sibling></div>",
    );
    assert_eq!(color_rgb(&page.style("inside")), (0, 128, 0));
    assert_eq!(
        color_rgb(&page.style("sibling")),
        (1, 0, 0),
        "container state must be popped when leaving #box before styling #sibling"
    );
}
