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
        Size::LengthPercentage(LengthPercentage::Px(px)) => *px,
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
