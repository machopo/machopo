//! End-to-end integration tests for CSS Cascade Layers (`@layer`):
//! named, dotted, nested, anonymous, and statement syntax; `!important`
//! inversion; inline style and presentational hints; `revert-layer` across
//! layers; cross-sheet and large-sheet `PinnedRuleIndex` sharing; duplicate
//! adopted sheets; invalidation; Shadow DOM isolation (`:host`, `::slotted()`);
//! `@keyframes` layer ordering; `@media` layer reordering; `explain()`; and
//! 4-thread parallel parity.

use std::sync::Arc;

use computed_style::{Display, LengthPercentage, Size, StyleColor};
use css::StyleSheetContents;
use dom::{RuleParent, Rules};
use gfx::{Color, SizeF};
use style::StylePool;

use crate::{Page, attach_shadow, find};

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

#[test]
fn cascade_layers_basic_nested_dotted_anonymous_and_statements() {
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @layer b, a.b, a.a;
            @layer a {
                #parent-beats-sub { color: green; }
                @layer a {
                    #parent-beats-sub { color: red; }
                    #stmt-order { color: green; }
                }
                @layer b {
                    #stmt-order { color: red; }
                }
            }
            @layer b {
                #stmt-order { color: red; }
                #b-vs-a { color: red; }
            }
            @layer a {
                #b-vs-a { color: green; }
            }
            @layer {
                #anon { color: red; }
            }
            @layer {
                #anon { color: green; }
            }
            #unlayered { color: green; }
            @layer z {
                #unlayered { color: red; }
            }
            @supports (not-a-real-prop: 1) {
                @layer dead, live;
            }
            @supports (display: block) {
                @layer live, dead;
            }
            @layer live { #supports-order { color: red; } }
            @layer dead { #supports-order { color: green; } }
        </style>
        <div id="parent-beats-sub"></div>
        <div id="stmt-order"></div>
        <div id="b-vs-a"></div>
        <div id="anon"></div>
        <div id="unlayered"></div>
        <div id="supports-order"></div>
        "#,
    );

    assert_eq!(page.style("parent-beats-sub").color, GREEN);
    assert_eq!(page.style("stmt-order").color, GREEN);
    assert_eq!(page.style("b-vs-a").color, GREEN);
    assert_eq!(page.style("anon").color, GREEN);
    assert_eq!(page.style("unlayered").color, GREEN);
    assert_eq!(page.style("supports-order").color, GREEN);
}

#[test]
fn cascade_layers_important_inline_hints_and_revert_layer() {
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @layer low, high;
            @layer high {
                #imp { color: red !important; }
                #imp-vs-inline { color: red !important; }
                #rl-chain { color: red; color: revert-layer; }
                #rl-imp { color: red; color: red !important; color: revert-layer !important; }
                #rl-var { --c: revert-layer; color: var(--c); }
                #rl-all { width: 200px; color: red; all: revert-layer; }
                ul > #marker-item::marker { color: red !important; }
                #sel-item::selection { color: green; }
            }
            @layer low {
                #imp { color: green !important; }
                #imp-vs-inline { color: red !important; }
                #rl-chain { color: green; }
                #rl-imp { color: green; }
                #rl-var { --c: green; }
                #rl-all { width: 75px; color: green; }
                #hint-vs-layer { width: 100px; }
                #hint-rl { width: revert-layer; }
                #hint-rev { width: revert; }
                #marker-item::marker { color: green !important; }
                #sel-item::selection { color: red; }
            }
            #imp { color: red !important; }
            #rl-chain { color: red; color: revert-layer; }
            #rl-imp { color: red !important; }
        </style>
        <div id="imp"></div>
        <div id="imp-vs-inline" style="color: green !important"></div>
        <div id="rl-chain"></div>
        <div id="rl-imp"></div>
        <div id="rl-var"></div>
        <div id="rl-all"></div>
        <img id="hint-vs-layer" width="200">
        <img id="hint-rl" width="44">
        <img id="hint-rev" width="44">
        <ul><li id="marker-item">a</li></ul>
        <p id="sel-item">b</p>
        "#,
    );

    assert_eq!(page.style("imp").color, GREEN);
    assert_eq!(page.style("imp-vs-inline").color, GREEN);
    assert_eq!(page.style("rl-chain").color, GREEN);
    assert_eq!(page.style("rl-imp").color, GREEN);
    assert_eq!(page.style("rl-var").color, GREEN);
    assert_eq!(page.style("rl-all").color, GREEN);
    assert_eq!(
        page.style("rl-all").box_data.width,
        Size::LengthPercentage(LengthPercentage::Px(75.0))
    );
    assert_eq!(
        page.style("hint-vs-layer").box_data.width,
        Size::LengthPercentage(LengthPercentage::Px(100.0))
    );
    assert_eq!(
        page.style("hint-rl").box_data.width,
        Size::LengthPercentage(LengthPercentage::Px(44.0))
    );
    assert_eq!(page.style("hint-rev").box_data.width, Size::Auto);
    assert_eq!(
        page.pseudo("marker-item")
            .and_then(|p| p.marker)
            .expect("::marker styled")
            .color,
        GREEN
    );
    assert_eq!(
        page.style("sel-item")
            .rare_inherited
            .highlight
            .as_ref()
            .expect("::selection styled")
            .color,
        StyleColor::Rgba(GREEN)
    );
}

#[test]
fn cascade_layers_large_sheet_pinned_index_sharing_and_invalidation() {
    // Build a large sheet (>= 512 rules) so it gets its own cached `PinnedRuleIndex`
    // in `StyleEngine::large_indexes`.
    let mut big_css = String::from("@layer first { ");
    for i in 0..300 {
        big_css.push_str(&format!(".pad-a-{i} {{ margin-top: 1px; }} "));
    }
    big_css.push_str("#target { color: red; } } @layer second { ");
    for i in 0..300 {
        big_css.push_str(&format!(".pad-b-{i} {{ margin-top: 2px; }} "));
    }
    big_css.push_str("#target { color: green; } }");

    let html = format!(
        r#"<!DOCTYPE html>
        <style id="order"></style>
        <style id="big">{big_css}</style>
        <style id="named">@layer second {{ #edit {{ color: red; }} }} #keep {{ color: blue; }}</style>
        <div id="target"></div>
        <div id="edit"></div>
        <div id="keep"></div>
        "#
    );
    let mut page = Page::new(&html);
    assert_eq!(page.style("target").color, GREEN);
    let (rules_before, indexes_before) = page.engine.document_rules_indexed_for_testing();
    assert!(rules_before >= 600);

    // Insert an empty `@layer second {}` block into the first `<style>` so `first`
    // now beats `second` (empty block has no style rules of its own, so only
    // `CascadeLayerMap` diff invalidation catches it!). The large sheet's
    // `PinnedRuleIndex` must be reused (0 additional large-sheet rules indexed).
    page.change(|cx, document| {
        let style = find(cx, document, "order").unwrap();
        let sheet = cx.owner_sheet(style).unwrap();
        let edited = cx
            .style_sheet_contents(sheet)
            .insert_rule("@layer second {}", 0)
            .unwrap();
        cx.css_rule_inserted(RuleParent::Sheet(sheet), Rules::Sheet(edited), 0);
    });
    assert_eq!(page.style("target").color, RED);
    let (rules_after, indexes_after) = page.engine.document_rules_indexed_for_testing();
    assert_eq!(
        rules_after, rules_before,
        "reordering layers via another sheet must not re-index the cached large sheet"
    );
    assert_eq!(
        indexes_after,
        indexes_before + 1,
        "only the edited small group should rebuild"
    );

    // Editing a rule inside an existing named `@layer` without changing layer structure
    // preserves fine-grained invalidation: `#edit` restyles, `#keep` does not.
    let restyled = page.change(|cx, document| {
        let style = find(cx, document, "named").unwrap();
        let sheet = cx.owner_sheet(style).unwrap();
        let layer_rule = cx.rule_at(RuleParent::Sheet(sheet), 0).unwrap();
        let edited = cx
            .css_rule(layer_rule)
            .insert_rule("#edit { color: green; }", 1)
            .unwrap();
        cx.css_rule_inserted(RuleParent::Rule(layer_rule), Rules::Rule(edited), 1);
    });
    assert_eq!(page.style("edit").color, GREEN);
    assert!(restyled.contains(&"edit".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"keep".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"target".to_owned()), "{restyled:?}");
}

#[test]
fn cascade_layers_duplicate_adopted_sheets_create_distinct_anonymous_layers() {
    let mut page = Page::new(r#"<!DOCTYPE html><div id="target"></div>"#);
    let document = &page.document;
    let (sheet_a, sheet_b) = page.dom.mutate(|cx| {
        let doc = document.get(cx.gc);
        let a = cx.create_style_sheet(
            doc,
            Arc::new(StyleSheetContents::parse(
                "@layer { #target { color: green; } }",
                None,
            )),
            "",
            false,
        );
        let b = cx.create_style_sheet(
            doc,
            Arc::new(StyleSheetContents::parse(
                "@layer { #target { color: red; } }",
                None,
            )),
            "",
            false,
        );
        (
            elise::Persistent::new(cx.gc, a),
            elise::Persistent::new(cx.gc, b),
        )
    });

    page.change(|cx, doc| {
        cx.set_adopted_style_sheet(doc, 0, sheet_a.get(cx.gc));
        cx.set_adopted_style_sheet(doc, 1, sheet_b.get(cx.gc));
        cx.set_adopted_style_sheet(doc, 2, sheet_a.get(cx.gc));
    });
    assert_eq!(page.style("target").color, GREEN);
}

#[test]
fn cascade_layers_shadow_dom_isolation_host_slotted_and_keyframes() {
    let mut page = Page::parsed(
        r#"<!DOCTYPE html>
        <style>
            @layer a, b;
            @layer b { #doc { color: green; } }
            @layer a { #doc { color: red; } }
            #slotted { background-color: revert-layer; }
            @keyframes k {
                from { color: green; }
                to { color: green; }
            }
            @layer a {
                @keyframes k {
                    from { color: red; }
                    to { color: red; }
                }
            }
            @layer b {
                @keyframes layered-anim {
                    from { color: green; }
                    to { color: green; }
                }
            }
            @layer a {
                @keyframes layered-anim {
                    from { color: red; }
                    to { color: red; }
                }
            }
            #anim-unlayered { animation: k 1s paused; }
            #anim-layered { animation: layered-anim 1s paused; }
        </style>
        <div id="doc"></div>
        <div id="host1"><span id="slotted"></span></div>
        <div id="host2"></div>
        <div id="anim-unlayered"></div>
        <div id="anim-layered"></div>
        "#,
    );

    // Two shadow roots adopt the EXACT same stylesheet contents (sharing one
    // `PinnedRuleIndex` in `ShadowScopes`) but declare opposite layer orders.
    let shared_css = "@layer a { #inner { color: green; } } @layer b { #inner { color: blue; } }";
    let shared_sheet = {
        let document = &page.document;
        page.dom.mutate(|cx| {
            let s = cx.create_style_sheet(
                document.get(cx.gc),
                Arc::new(StyleSheetContents::parse(shared_css, None)),
                "",
                false,
            );
            elise::Persistent::new(cx.gc, s)
        })
    };
    page.with("host1", |cx, host| {
        let root = attach_shadow(
            cx,
            host,
            r#"<style>
                @layer b, a;
                @layer { ::slotted(*) { background-color: green !important; } }
                ::slotted(*) { background-color: red !important; }
                @layer low { :host { color: green; } }
                @layer high { :host { color: revert-layer; } }
            </style><div id="inner"></div><slot></slot>"#,
        );
        cx.set_adopted_style_sheet(root, 0, shared_sheet.get(cx.gc));
    });
    page.with("host2", |cx, host| {
        let root = attach_shadow(
            cx,
            host,
            r#"<style id="s2-order">@layer a, b;</style><div id="inner"></div>"#,
        );
        cx.set_adopted_style_sheet(root, 0, shared_sheet.get(cx.gc));
    });
    page.recalc();

    assert_eq!(page.style("doc").color, GREEN);
    assert_eq!(page.style("host1").color, GREEN);
    assert_eq!(
        page.style("slotted").background_color,
        StyleColor::Rgba(GREEN)
    );
    // host1 has `@layer b, a` -> `a` (green) wins; host2 has `@layer a, b` -> `b` (blue) wins.
    let read_inner = |page: &mut Page, host_id: &str| {
        page.dom.read(|cx| {
            let doc = page.document.get(cx.gc);
            let root = cx.shadow_root(find(cx, doc, host_id).unwrap()).unwrap();
            let el = find(cx, root, "inner").unwrap();
            cx.computed_style(el, &page.token).unwrap().color.clone()
        })
    };
    assert_eq!(read_inner(&mut page, "host1"), GREEN);
    assert_eq!(read_inner(&mut page, "host2"), BLUE);

    // Dynamically reorder host2's shadow layers via an empty `@layer b {}` block
    // before `@layer a, b;` -> `a` (green) now wins inside host2.
    page.change(|cx, doc| {
        let root2 = cx.shadow_root(find(cx, doc, "host2").unwrap()).unwrap();
        let style = find(cx, root2, "s2-order").unwrap();
        let sheet = cx.owner_sheet(style).unwrap();
        let edited = cx
            .style_sheet_contents(sheet)
            .insert_rule("@layer b {}", 0)
            .unwrap();
        cx.css_rule_inserted(RuleParent::Sheet(sheet), Rules::Sheet(edited), 0);
    });
    assert_eq!(read_inner(&mut page, "host2"), GREEN);

    // `@keyframes`: unlayered overrides layered, and higher layer `b` overrides `a`.
    assert_eq!(page.style("anim-unlayered").color, GREEN);
    assert_eq!(page.style("anim-layered").color, GREEN);
}

#[test]
fn cascade_layers_media_query_reordering_and_explain_order() {
    let mut page = Page::parsed(
        r#"<!DOCTYPE html>
        <style>
            @media (max-width: 300px) { @layer b, a; }
            @media (min-width: 500px) { @layer a, b; }
            @layer a { #t { color: red; } }
            @layer b { .c { color: green; } }
        </style>
        <div id="t" class="c"></div>
        "#,
    );
    page.set_viewport(SizeF::new(250.0, 300.0), 1.0);
    page.recalc();
    assert_eq!(page.style("t").color, RED);

    // `explain()` must order matched rules by cascade priority (layer before specificity):
    // at 250px, `b` < `a`, so `.c` (layer b) comes before `#t` (layer a).
    let explained_narrow = page.dom.read(|cx| {
        let el = find(cx, page.document.get(cx.gc), "t").unwrap();
        page.engine.explain(cx, el).unwrap()
    });
    let narrow_sels: Vec<String> = explained_narrow
        .rules
        .iter()
        .filter(|r| r.origin == css::stylesheet::Origin::Author)
        .map(|r| r.rule.selector_text())
        .collect();
    assert_eq!(narrow_sels, [".c", "#t"]);

    // Flip viewport to 600px: now `a` < `b`, so `#t` (layer a, higher specificity)
    // comes BEFORE `.c` (layer b, lower specificity) and `.c` wins!
    page.set_viewport(SizeF::new(600.0, 300.0), 1.0);
    page.recalc();
    assert_eq!(page.style("t").color, GREEN);
    let explained_wide = page.dom.read(|cx| {
        let el = find(cx, page.document.get(cx.gc), "t").unwrap();
        page.engine.explain(cx, el).unwrap()
    });
    let wide_sels: Vec<String> = explained_wide
        .rules
        .iter()
        .filter(|r| r.origin == css::stylesheet::Origin::Author)
        .map(|r| r.rule.selector_text())
        .collect();
    assert_eq!(wide_sels, ["#t", ".c"]);
}

#[test]
fn cascade_layers_parallel_matches_single_threaded() {
    let mut html = String::from(
        r#"<!DOCTYPE html>
        <style>
            @layer base, mid, top;
            @layer top {
                .a, .b { color: red; }
                .m1 { color: green; }
                .rev { color: revert-layer; }
                .imp { background-color: red !important; }
                li::marker { color: green; }
            }
            @layer mid {
                .a { color: green; }
                .b { color: blue; }
                .imp { background-color: blue !important; }
                li::marker { color: red; }
            }
            @layer base {
                .m1, .m2 { color: red; }
                .imp { background-color: green !important; }
                .a, .b { display: inline-block; }
                .sel::selection { color: green; }
            }
            @layer {
                .anon { color: red; }
            }
            @layer {
                .anon { color: green; }
            }
        </style>
        <div id="root">"#,
    );
    for i in 0..32 {
        let cls = match i % 4 {
            0 => "a rev imp sel",
            1 => "b rev anon",
            2 => "a imp anon",
            _ => "b m1",
        };
        html.push_str(&format!(
            r#"<div id="e{i}" class="{cls}"><ul><li id="li{i}">x</li></ul></div>"#
        ));
    }
    html.push_str("</div>");

    let single_styles = {
        let mut single = Page::parsed(&html);
        single.recalc();
        assert_eq!(single.style("e0").color, GREEN);
        assert_eq!(single.style("e0").background_color, StyleColor::Rgba(GREEN));
        assert_eq!(single.style("e0").display, Display::InlineBlock);
        assert_eq!(single.style("e1").color, GREEN);
        assert_eq!(single.style("e3").color, GREEN);
        assert_eq!(
            single.pseudo("li0").and_then(|p| p.marker).unwrap().color,
            GREEN
        );
        single.styles()
    };

    let mut parallel = Page::parsed(&html);
    parallel.engine.set_pool(Some(Arc::new(StylePool::new(4))));
    parallel.engine.set_parallel_threshold_for_testing(4);
    parallel.recalc();
    assert!(
        parallel.engine.parallel_walks_for_testing() > 0,
        "expected parallel FlatTree walk to run"
    );
    assert_eq!(
        parallel.pseudo("li0").and_then(|p| p.marker).unwrap().color,
        GREEN
    );
    let parallel_styles = parallel.styles();
    assert_eq!(single_styles.len(), parallel_styles.len());
    for (id, single_style) in &single_styles {
        assert_eq!(
            **single_style, *parallel_styles[id],
            "parallel vs single-threaded mismatch on #{id}"
        );
    }
}
