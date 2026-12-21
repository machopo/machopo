//! What a recalc styles again: nothing when nothing changed (every style
//! the same `Arc`), a changed element with its subtree and not its
//! siblings, everything when a sheet changed; the flags cleared.

use std::sync::Arc;

use dom::StyleFlags;
use gfx::Color;

use crate::Page;

const PAGE: &str = "<!doctype html><style>.a { color: rgb(0, 0, 255) } .a span { color: rgb(255, 0, 0) }</style>\
    <div id=d><span id=s>s</span></div><div id=o><span id=os>o</span></div>";

#[test]
fn nothing_changed_styles_nothing() {
    let mut page = Page::new(PAGE);
    let before = [page.style("d"), page.style("s"), page.style("o")];
    page.recalc();
    let after = [page.style("d"), page.style("s"), page.style("o")];
    for (a, b) in before.iter().zip(&after) {
        assert!(Arc::ptr_eq(a, b));
    }
    let clean = page.with("d", |cx, d| cx.style_flags(cx.document_of(d)));
    assert_eq!(clean, StyleFlags::CLEAN);
}

#[test]
fn a_changed_element_is_styled_again_with_its_subtree() {
    let mut page = Page::new(PAGE);
    let other = page.style("o");
    // Laid out since the first recalc.
    for id in ["d", "o"] {
        page.with(id, |cx, node| cx.clear_layout_tree_flags(node));
    }
    page.with("d", |cx, d| cx.set_attribute(d, "class", "a"));
    page.recalc();
    assert_eq!(page.style("d").color, Color::rgb(0, 0, 255));
    assert_eq!(page.style("s").color, Color::rgb(255, 0, 0), "its subtree");
    assert!(Arc::ptr_eq(&other, &page.style("o")), "not its sibling");
    let flags = page.with("d", |cx, d| cx.style_flags(d));
    assert_eq!(flags, StyleFlags::CLEAN);
    // Layout is told of the style that changed, not of the one that didn't.
    let changed = |page: &mut Page, id| {
        page.with(id, |cx, node| {
            let changed = cx
                .layout_tree_flags(node)
                .contains(dom::LayoutTreeFlags::STYLE_CHANGED);
            cx.clear_layout_tree_flags(node);
            changed
        })
    };
    assert!(changed(&mut page, "d"));
    assert!(!changed(&mut page, "o"));
    page.with("d", |cx, d| cx.set_attribute(d, "title", "same style"));
    page.recalc();
    assert!(!changed(&mut page, "d"), "styled again, the same");
}

#[test]
fn a_sheet_that_changed_styles_what_its_rules_match() {
    let mut page = Page::new(
        "<!doctype html><style id=sheet>p { color: rgb(255, 0, 0) }</style><p id=p>p</p>",
    );
    assert_eq!(page.style("p").color, Color::rgb(255, 0, 0));
    page.with("sheet", |cx, style| {
        let text = cx.first_child(style).unwrap();
        cx.set_data(text, "p { color: rgb(0, 128, 0) }");
    });
    page.recalc();
    assert_eq!(page.style("p").color, Color::rgb(0, 128, 0));
    // A sheet that went.
    page.with("sheet", |cx, style| cx.remove(style));
    page.recalc();
    assert_eq!(page.style("p").color, Color::rgb(0, 0, 0));
}

#[test]
fn an_inserted_element_is_styled() {
    let mut page = Page::new(PAGE);
    page.with("d", |cx, d| {
        let document = cx.document_of(d);
        let span = cx.create_element(document, dom::QualName::html("span"));
        cx.set_attribute(span, "id", "new");
        cx.append_child(d, span).unwrap();
        cx.set_attribute(d, "class", "a");
    });
    page.recalc();
    assert_eq!(page.style("new").color, Color::rgb(255, 0, 0));
}

#[test]
fn the_style_attribute_is_parsed_again_as_it_changes() {
    let mut page = Page::new("<!doctype html><p id=p style='color: rgb(255, 0, 0)'>p</p>");
    assert_eq!(page.style("p").color, Color::rgb(255, 0, 0));
    page.with("p", |cx, p| {
        cx.set_attribute(p, "style", "color: rgb(0, 0, 255)")
    });
    page.recalc();
    assert_eq!(page.style("p").color, Color::rgb(0, 0, 255));
    page.with("p", |cx, p| {
        cx.remove_attribute(p, "style");
    });
    page.recalc();
    assert_eq!(page.style("p").color, Color::rgb(0, 0, 0));
}

/// CSSOM's declarations are what style takes (the element's one copy),
/// the attribute stale until read; the attribute set again replaces them.
#[test]
fn cssoms_declarations_are_styled() {
    let mut page =
        Page::new("<!doctype html><p id=p style='color: rgb(255, 0, 0)'>p</p><span id=s>s</span>");
    page.with("p", |cx, p| {
        let mut block = cx.take_inline_style(p);
        std::sync::Arc::make_mut(&mut block).set_property("color", "rgb(0, 128, 0)", "");
        cx.set_inline_style(p, block);
    });
    page.recalc();
    assert_eq!(page.style("p").color, Color::rgb(0, 128, 0));
    assert_eq!(
        page.style("s").color,
        Color::rgb(0, 0, 0),
        "a sibling as it was"
    );
    page.with("p", |cx, p| {
        cx.set_attribute(p, "style", "color: rgb(0, 0, 255)")
    });
    page.recalc();
    assert_eq!(page.style("p").color, Color::rgb(0, 0, 255));
    // An element with no attribute.
    page.with("s", |cx, s| {
        let mut block = cx.take_inline_style(s);
        std::sync::Arc::make_mut(&mut block).set_property("color", "rgb(1, 2, 3)", "");
        cx.set_inline_style(s, block);
    });
    page.recalc();
    assert_eq!(page.style("s").color, Color::rgb(1, 2, 3));
}

#[test]
fn explain_clears_reused_bloom_for_following_recalc() {
    let mut page = Page::new(
        "<!doctype html><style>\
         .outer .inner span { color: rgb(255, 0, 0) }\
         .other span { color: rgb(0, 128, 0) }\
         </style>\
         <div class=outer><div class=inner><span id=a>a</span></div></div>\
         <div id=b><span id=c>c</span></div>",
    );
    assert_eq!(page.style("a").color, Color::rgb(255, 0, 0));
    // `explain` pushes `.outer` and `.inner` onto the reused `StyleBloom` and
    // must clear them before returning it to `StyleEngine`.
    let explained = {
        let Page {
            dom,
            document,
            engine,
            ..
        } = &mut page;
        dom.read(|cx| {
            let a = crate::find(cx, document.get(cx.gc), "a").unwrap();
            engine.explain(cx, a)
        })
    };
    assert!(explained.is_some());
    // Follow-up recalc reuses the same bloom filter without leaking `.outer`/`.inner`.
    page.with("b", |cx, b| cx.set_attribute(b, "class", "other"));
    page.recalc();
    assert_eq!(page.style("c").color, Color::rgb(0, 128, 0));
    page.with("b", |cx, b| cx.remove_attribute(b, "class"));
    page.recalc();
    assert_eq!(page.style("c").color, Color::rgb(0, 0, 0));
}

#[test]
fn noop_recalc_still_picks_up_body_link_and_adopted_sheet_changes() {
    let mut page = Page::new("<!doctype html><body id=b><a id=a href='#'>x</a></body>");
    // Clean noop recalc takes the fast early-exit path.
    let before = page.style("a");
    page.recalc();
    assert!(Arc::ptr_eq(&before, &page.style("a")));

    // Changing `<body link>` must not be skipped by the noop path.
    page.with("b", |cx, b| cx.set_attribute(b, "link", "#00ff00"));
    page.recalc();
    assert_eq!(page.style("a").color, Color::rgb(0, 255, 0));

    // Clean noop again, then an adopted stylesheet mutation must not be skipped.
    let before = page.style("a");
    page.recalc();
    assert!(Arc::ptr_eq(&before, &page.style("a")));
    page.with("b", |cx, b| {
        let doc = cx.document_of(b);
        let sheet = cx.create_style_sheet(
            doc,
            Arc::new(css::StyleSheetContents::parse(
                "a { background-color: rgb(1, 2, 3) }",
                None,
            )),
            "",
            false,
        );
        cx.set_adopted_style_sheet(doc, 0, sheet);
    });
    page.recalc();
    assert_eq!(
        page.style("a").background_color,
        computed_style::StyleColor::Rgba(Color::rgb(1, 2, 3))
    );
}

#[test]
fn cascade_merges_hints_rules_inline_and_animation_keyframe_in_order() {
    let mut page = Page::new(
        "<!doctype html><style>\
         @keyframes pulse { from { opacity: 0.25 } to { opacity: 0.75 } }\
         #t { color: rgb(0, 0, 255); background-color: rgb(10, 20, 30) !important; \
              animation: pulse 10s linear; }\
         #t::before { content: 'hi'; color: rgb(1, 2, 3) }\
         #t::selection { color: rgb(4, 5, 6) }\
         </style>\
         <table id=t bgcolor='#ff0000' style='color: rgb(0, 128, 0); background-color: rgb(99, 99, 99)'>\
         <tr><td>x</td></tr></table>",
    );
    // Inline normal beats author normal; author `!important` beats inline normal
    // and presentation `bgcolor` hint; animation keyframe cascades at animation origin.
    let style = page.style("t");
    assert_eq!(style.color, Color::rgb(0, 128, 0));
    assert_eq!(
        style.background_color,
        computed_style::StyleColor::Rgba(Color::rgb(10, 20, 30))
    );
    assert!((style.opacity - 0.25).abs() < 1e-3);
    assert_eq!(
        style
            .rare_inherited
            .highlight
            .as_ref()
            .expect("::selection")
            .color,
        computed_style::StyleColor::Rgba(Color::rgb(4, 5, 6))
    );
    let before = page.pseudo("t").and_then(|p| p.before).expect("::before");
    assert_eq!(before.color, Color::rgb(1, 2, 3));
}

#[test]
fn text_emptiness_only_invalidates_empty_and_not_nth_child() {
    let mut page = Page::new(
        "<!doctype html><style>\
         #box:empty { color: rgb(255, 0, 0) }\
         #box:empty + #sib { color: rgb(0, 255, 0) }\
         #list > span:nth-child(2) { color: rgb(0, 0, 255) }\
         </style>\
         <div id=box>hello</div><p id=sib>s</p>\
         <div id=list>hello<span id=c1>a</span><span id=c2>b</span></div>",
    );
    let box_before = page.style("box");
    let sib_before = page.style("sib");
    let c1_before = page.style("c1");
    let c2_before = page.style("c2");

    // Non-empty to non-empty text update must not restyle `:empty` or `:nth-child`.
    page.with("box", |cx, b| {
        let t = cx.first_child(b).unwrap();
        cx.set_data(t, "world");
    });
    page.with("list", |cx, l| {
        let t = cx.first_child(l).unwrap();
        cx.set_data(t, "world");
    });
    page.recalc();
    assert!(Arc::ptr_eq(&box_before, &page.style("box")));
    assert!(Arc::ptr_eq(&sib_before, &page.style("sib")));
    assert!(Arc::ptr_eq(&c1_before, &page.style("c1")));
    assert!(Arc::ptr_eq(&c2_before, &page.style("c2")));

    // Emptying text toggles `:empty` on `#box` and `#box:empty + #sib`,
    // while `#list`'s text becoming empty must NOT restyle `:nth-child` children.
    page.with("box", |cx, b| {
        let t = cx.first_child(b).unwrap();
        cx.set_data(t, "");
    });
    page.with("list", |cx, l| {
        let t = cx.first_child(l).unwrap();
        cx.set_data(t, "");
    });
    page.recalc();
    assert_eq!(page.style("box").color, Color::rgb(255, 0, 0));
    assert_eq!(page.style("sib").color, Color::rgb(0, 255, 0));
    assert!(Arc::ptr_eq(&c1_before, &page.style("c1")));
    assert!(Arc::ptr_eq(&c2_before, &page.style("c2")));

    // Restoring non-empty text flips `:empty` and `:empty + #sib` back.
    page.with("box", |cx, b| {
        let t = cx.first_child(b).unwrap();
        cx.set_data(t, "again");
    });
    page.recalc();
    assert_ne!(page.style("box").color, Color::rgb(255, 0, 0));
    assert_ne!(page.style("sib").color, Color::rgb(0, 255, 0));
}

#[test]
fn clean_sibling_fast_path_skips_untouched_siblings_and_preserves_viewport_and_animations() {
    let mut page = Page::new(
        "<!doctype html><style>\
         .red { color: rgb(255, 0, 0) }\
         #vw { width: 50vw }\
         #anim { width: 0px; transition: width 1s linear }\
         #anim.wide { width: 100px }\
         </style>\
         <div id=clean>a</div><div id=vw>b</div><div id=dirty>c</div><div id=anim>d</div>",
    );
    let clean_before = page.style("clean");
    let vw_before = page.style("vw");

    // Mutate `#dirty` only: clean siblings take the fast path and keep their `Arc`.
    page.with("dirty", |cx, d| cx.set_attribute(d, "class", "red"));
    page.recalc();
    assert!(Arc::ptr_eq(&clean_before, &page.style("clean")));
    assert!(Arc::ptr_eq(&vw_before, &page.style("vw")));
    assert_eq!(page.style("dirty").color, Color::rgb(255, 0, 0));

    // A fresh engine styling an already-styled document still records
    // `viewport_used` on clean `#vw` so a subsequent viewport resize updates it.
    page.engine = style::StyleEngine::new();
    page.engine.set_viewport(gfx::SizeF::new(400.0, 300.0), 1.0);
    page.recalc();
    page.with("dirty", |cx, d| cx.set_attribute(d, "class", ""));
    page.recalc();
    page.engine.set_viewport(gfx::SizeF::new(800.0, 300.0), 1.0);
    page.recalc();
    assert_eq!(
        page.style("vw").box_data.width,
        computed_style::Size::Px(400.0)
    );

    // Once animations are seen, a clean sibling whose animation moved on must
    // NOT be skipped by the fast path (and must not lose its `moved_on` bit).
    page.with("anim", |cx, a| cx.set_attribute(a, "class", "wide"));
    page.recalc();
    let clean_mid = page.style("clean");
    page.dom.mutate(|cx| {
        let doc = page.document.get(cx.gc);
        cx.start_pending_animations(doc);
        cx.tick_animations(doc, 500.0);
    });
    page.recalc();
    assert!(Arc::ptr_eq(&clean_mid, &page.style("clean")));
    assert_eq!(
        page.style("anim").box_data.width,
        computed_style::Size::Px(50.0)
    );
}

#[test]
fn clean_sibling_fast_path_respects_sibling_descendant_invalidation() {
    // Without debug verification (`verify == false`), an earlier sibling's
    // sibling-descendant invalidation set (`siblings_below`) must still
    // descend through a clean sibling element to restyle its matching child.
    let mut sib_page = Page::new(
        "<!doctype html><style>.on + .wrap .target { color: rgb(0, 128, 0) }</style>\
         <div id=trig></div><div class=wrap><span id=target class=target>x</span></div>",
    );
    sib_page.engine.set_verify_for_testing(false);
    assert_ne!(sib_page.style("target").color, Color::rgb(0, 128, 0));
    sib_page.with("trig", |cx, t| cx.set_attribute(t, "class", "on"));
    sib_page.recalc();
    assert_eq!(sib_page.style("target").color, Color::rgb(0, 128, 0));
}

#[test]
fn style_recalc_root_walks_deep_leaf_and_lca_with_bloom_and_siblings() {
    // Sibling `+` / `~` / `:empty +` propagation directly from `StyleRecalcRoot`
    // (without any `:nth-last-child` selector that would trigger a second pass).
    let mut page = Page::new(
        "<!doctype html><style>\
         .outer .inner span.on { color: rgb(255, 0, 0) }\
         .hit + .adj { color: rgb(0, 200, 0) }\
         .hit ~ .far { color: rgb(0, 0, 200) }\
         .empty-box:empty + .after-empty { color: rgb(120, 60, 0) }\
         </style>\
         <div id=untouched><p><span>clean</span></p></div>\
         <div class=outer id=outer>\
           <div class=inner id=inner>\
             <span id=s0>0</span>\
             <span id=s1>1</span>\
             <span id=s2 class=adj>2</span>\
             <span id=s3 class=far>3</span>\
           </div>\
           <div id=branch2>\
             <div id=eb class=empty-box>hi</div>\
             <span id=ae class=after-empty>ae</span>\
           </div>\
         </div>",
    );
    let untouched_before = page.style("untouched");
    let s0_before = page.style("s0");
    let walks_before = page.engine.recalc_root_walks_for_testing();

    // 1. Deep single-leaf mutation: takes `StyleRecalcRoot`, preserves `StyleBloom`
    //    for `.outer .inner span.on`, and propagates `+` and `~` to later siblings
    //    without touching `#s0` or `#untouched`.
    page.with("s1", |cx, s| cx.set_attribute(s, "class", "on hit"));
    page.recalc();
    assert_eq!(
        page.engine.recalc_root_walks_for_testing(),
        walks_before + 1
    );
    assert!(Arc::ptr_eq(&untouched_before, &page.style("untouched")));
    assert!(Arc::ptr_eq(&s0_before, &page.style("s0")));
    assert_eq!(page.style("s1").color, Color::rgb(255, 0, 0));
    assert_eq!(page.style("s2").color, Color::rgb(0, 200, 0));
    assert_eq!(page.style("s3").color, Color::rgb(0, 0, 200));

    // 2. Two sibling branches under `#outer` dirty together -> LCA is `#outer`
    //    (still takes `StyleRecalcRoot` without scanning `#untouched`).
    page.with("s0", |cx, s| cx.set_attribute(s, "class", "on"));
    page.with("eb", |cx, eb| {
        let t = cx.first_child(eb).unwrap();
        cx.set_data(t, "");
    });
    page.recalc();
    assert_eq!(
        page.engine.recalc_root_walks_for_testing(),
        walks_before + 2
    );
    assert!(Arc::ptr_eq(&untouched_before, &page.style("untouched")));
    assert_eq!(page.style("s0").color, Color::rgb(255, 0, 0));
    assert_eq!(page.style("ae").color, Color::rgb(120, 60, 0));

    // 3. Earlier-sibling invalidation (`:nth-last-child(2 of .hit)`) triggered
    //    from `StyleRecalcRoot`: second pass restyles `#a` even though `#c` was root.
    drop(page);
    let mut earlier_page = Page::new(
        "<!doctype html><style>\
         .nth:nth-last-child(2 of .hit) { background-color: rgb(90, 0, 90) }\
         </style>\
         <div id=wrap>\
           <span id=a class='nth hit'>a</span>\
           <span id=b class=nth>b</span>\
           <span id=c class=nth>c</span>\
         </div>",
    );
    let earlier_walks = earlier_page.engine.recalc_root_walks_for_testing();
    earlier_page.with("c", |cx, s| cx.set_attribute(s, "class", "nth hit"));
    earlier_page.recalc();
    assert_eq!(
        earlier_page.engine.recalc_root_walks_for_testing(),
        earlier_walks + 1
    );
    assert_eq!(
        earlier_page.style("a").background_color,
        computed_style::StyleColor::Rgba(Color::rgb(90, 0, 90))
    );
}

#[test]
fn style_recalc_root_preserves_display_none_and_display_contents_parents() {
    let mut page = Page::new(
        "<!doctype html><style>\
         #flex { display: flex }\
         #contents { display: contents }\
         #item { display: inline }\
         #item.on { color: rgb(10, 20, 30) }\
         #hidden { display: none }\
         #hid-child { width: 0px; transition: width 1s linear }\
         #hid-child.wide { width: 100px }\
         </style>\
         <div id=flex><div id=contents><span id=item>x</span></div></div>\
         <div id=hidden><div id=hid-child>y</div></div>",
    );
    assert_eq!(page.style("item").display, computed_style::Display::Block);
    let walks_before = page.engine.recalc_root_walks_for_testing();

    // Under `display: contents` inside `display: flex`, `layout_parent` must
    // still be `#flex` so `#item` stays blockified.
    page.with("item", |cx, el| cx.set_attribute(el, "class", "on"));
    page.recalc();
    assert_eq!(
        page.engine.recalc_root_walks_for_testing(),
        walks_before + 1
    );
    assert_eq!(page.style("item").display, computed_style::Display::Block);
    assert_eq!(page.style("item").color, Color::rgb(10, 20, 30));

    // Under `display: none`, `parents.rendered` must stay `false` so no
    // transition starts.
    page.with("hid-child", |cx, el| cx.set_attribute(el, "class", "wide"));
    page.recalc();
    assert_eq!(
        page.engine.recalc_root_walks_for_testing(),
        walks_before + 2
    );
    page.with("hid-child", |cx, el| {
        assert!(!cx.element_has_animations(el));
    });
}

#[test]
fn explicit_inheritance_bit_propagates_and_clears_lazily() {
    let mut page = Page::new(
        "<!doctype html><style>\
         #p { padding-left: 10px }\
         #p.wide { padding-left: 30px }\
         #p.wider { padding-left: 50px }\
         #c.inh { padding-left: inherit }\
         </style>\
         <div id=p><span id=c class=inh>x</span><span id=plain>y</span></div>",
    );
    assert_eq!(
        page.style("c").surround.padding.left,
        computed_style::LengthPercentage::Px(10.0)
    );
    page.with("p", |cx, p| assert!(cx.child_has_explicit_inheritance(p)));

    // Parent non-inherited property changes -> child with `inherit` updates.
    page.with("p", |cx, p| cx.set_attribute(p, "class", "wide"));
    page.recalc();
    assert_eq!(
        page.style("c").surround.padding.left,
        computed_style::LengthPercentage::Px(30.0)
    );

    // Child drops `inherit`: next parent change scans, sees none, clears the bit,
    // and leaves `#c` untouched.
    page.with("c", |cx, c| cx.set_attribute(c, "class", ""));
    page.recalc();
    let c_before = page.style("c");
    page.with("p", |cx, p| cx.set_attribute(p, "class", "wider"));
    page.recalc();
    assert!(Arc::ptr_eq(&c_before, &page.style("c")));
    page.with("p", |cx, p| assert!(!cx.child_has_explicit_inheritance(p)));
}

#[test]
fn leaf_and_single_text_child_elements_clear_text_flags_and_skip_bloom() {
    let mut page = Page::new(
        "<!doctype html><style>\
         .a { color: rgb(1, 2, 3) }\
         .parent .child { color: rgb(4, 5, 6) }\
         </style>\
         <div id=empty></div>\
         <div id=single>hello</div>\
         <div id=parent class=parent>text<span id=child class=child>world</span></div>",
    );
    page.with("empty", |cx, e| cx.set_attribute(e, "class", "a"));
    page.with("single", |cx, s| {
        cx.set_attribute(s, "class", "a");
        let text = cx.create_text(cx.document_of(s), "fresh");
        let old = cx.first_child(s).unwrap();
        cx.remove(old);
        cx.append_child(s, text).unwrap();
    });
    page.recalc();
    assert_eq!(page.style("empty").color, Color::rgb(1, 2, 3));
    assert_eq!(page.style("single").color, Color::rgb(1, 2, 3));
    assert_eq!(page.style("child").color, Color::rgb(4, 5, 6));
    page.with("single", |cx, s| {
        let text = cx.first_child(s).unwrap();
        assert_eq!(cx.style_flags(text), dom::StyleFlags::CLEAN);
    });
}

#[test]
fn pass1_pass2_decoupling_handles_subtree_earlier_slotted_and_block_slot_in_one_restyle() {
    // 1. Subtree invalidation + `:nth-last-child(2 of .hit)` widening to `flat_parent`
    //    without touching `#untouched` outside `flat_parent`.
    let mut page = Page::new(
        "<!doctype html><style>\
         .dark * { color: rgb(10, 20, 30) }\
         .nth:nth-last-child(2 of .hit) { background-color: rgb(90, 0, 90) }\
         </style>\
         <div id=untouched>keep</div>\
         <div id=theme><span id=t1>1</span><span id=t2>2</span></div>\
         <div id=wrap>\
           <span id=a class='nth hit'>a</span>\
           <span id=b class=nth>b</span>\
           <span id=c class=nth>c</span>\
         </div>",
    );
    let pool = Arc::new(style::StylePool::new(2));
    page.engine.set_pool(Some(Arc::clone(&pool)));
    let untouched = page.style("untouched");
    let walks = page.engine.recalc_root_walks_for_testing();

    // Toggling `.dark` on `#theme` uses `StyleRecalcRoot` and restyles subtree.
    page.with("theme", |cx, el| cx.set_attribute(el, "class", "dark"));
    page.recalc();
    assert_eq!(page.engine.recalc_root_walks_for_testing(), walks + 1);
    assert!(Arc::ptr_eq(&untouched, &page.style("untouched")));
    assert_eq!(page.style("t1").color, Color::rgb(10, 20, 30));
    assert_eq!(page.style("t2").color, Color::rgb(10, 20, 30));

    // `:nth-last-child(2 of .hit)` at `#c` widens Pass 2 to `#wrap` in one pass
    // without touching `#untouched`.
    page.with("c", |cx, el| cx.set_attribute(el, "class", "nth hit"));
    page.recalc();
    assert_eq!(page.engine.recalc_root_walks_for_testing(), walks + 2);
    assert!(Arc::ptr_eq(&untouched, &page.style("untouched")));
    assert_eq!(
        page.style("a").background_color,
        computed_style::StyleColor::Rgba(Color::rgb(90, 0, 90))
    );
    // Pool stays lazily uninitialized on the single-threaded path.
    assert!(!pool.is_initialized());
    drop(page);

    // 2. Slotted siblings where an earlier slot shows a later light-DOM sibling
    //    AND `:nth-last-child` across slots: Pass 1 marks across slots before
    //    Pass 2 so a single restyle pass converges.
    let mut shadow_page = Page::with_shadows(
        "<!doctype html><style>\
         .x ~ .y { color: rgb(1, 2, 3) }\
         .m:nth-last-child(2 of .hit) { color: rgb(4, 5, 6) }\
         </style>\
         <div id=host>\
           <span id=first class='m hit' slot=later>1</span>\
           <span id=second class='m y' slot=earlier>2</span>\
         </div>",
        &[(
            "host",
            "<style>\
             slot { display: block }\
             .flip ~ slot::slotted(span) { background-color: rgb(7, 8, 9) }\
             </style>\
             <p id=trigger></p>\
             <slot name=earlier></slot>\
             <slot name=later></slot>",
        )],
    );
    // Light sibling `#first` (in later slot) adds `.x` -> `#second` (in earlier slot) updates.
    shadow_page.with("first", |cx, el| {
        cx.set_attribute(el, "class", "m hit x");
    });
    shadow_page.recalc();
    assert_eq!(shadow_page.style("second").color, Color::rgb(1, 2, 3));

    // Light sibling `#second` (in earlier slot) adds `.hit` -> `#first` (in later slot) updates.
    shadow_page.with("second", |cx, el| {
        cx.set_attribute(el, "class", "m y hit");
    });
    shadow_page.recalc();
    assert_eq!(shadow_page.style("first").color, Color::rgb(4, 5, 6));

    // Even when `slot { display: block }` (not `display: contents`), `.flip ~ slot::slotted(span)`
    // still updates assigned `<span>` elements via Pass 1's `::slotted` propagation.
    shadow_page.with("trigger", |cx, el| cx.set_attribute(el, "class", "flip"));
    shadow_page.recalc();
    assert_eq!(
        shadow_page.style("first").background_color,
        computed_style::StyleColor::Rgba(Color::rgb(7, 8, 9))
    );
    assert_eq!(
        shadow_page.style("second").background_color,
        computed_style::StyleColor::Rgba(Color::rgb(7, 8, 9))
    );
}

/// Blink's `dom/deep-tree-clonenode` workload: 10,000 nested `<span>`s under
/// `display: none` cloned and appended, plus descendant invalidation across
/// all 10,000 levels on single-threaded `Walk` (Pass 1, Pass 2, and debug
/// `assert_tree_style_clean`) without stack overflow.
#[test]
fn deep_tree_10000_restyles_and_invalidates_without_stack_overflow() {
    const DEPTH: usize = 10_000;
    let mut page = Page::new(
        "<!doctype html><style>\
         .accent span { color: rgb(1, 2, 3); }\
         #leaf { font-size: 24px; }\
         </style>\
         <div id='source' style='display:none'><div id='inner'></div></div>\
         <div id='destination' style='display:none'></div>",
    );

    page.with("inner", |cx, inner| {
        let doc = cx.document_of(inner);
        let mut parent = inner;
        for level in 0..DEPTH {
            let span = cx.create_element(doc, dom::QualName::html("span"));
            if level + 1 == DEPTH {
                cx.set_attribute(span, "id", "leaf");
            }
            cx.append_child(parent, span).unwrap();
            parent = span;
        }
    });
    page.recalc();
    assert_eq!(page.style("leaf").font.size, 24.0);

    // Clone the 10,000-deep tree and append into `#destination`, then recalc.
    page.with("destination", |cx, dest| {
        let doc = cx.document_of(dest);
        let inner = cx.element_by_id(doc, "inner").expect("inner");
        let cloned = cx.clone_node(inner, None, true);
        cx.remove_attribute(cloned, "id");
        cx.append_child(dest, cloned).unwrap();
    });
    page.recalc();

    // Propagate an invalidation feature set down all 10,000 levels in Pass 1
    // and restyle all 10,000 levels in Pass 2.
    page.with("source", |cx, source| {
        cx.set_attribute(source, "class", "accent");
    });
    page.recalc();
    assert_eq!(page.style("leaf").color, Color::rgb(1, 2, 3));
}
