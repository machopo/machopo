//! End-to-end integration tests for CSS `@scope` (CSS Cascade 6): basic &
//! donut evaluation, `:scope` & relative selectors, scoping proximity cascade
//! (normal, `!important`, `@layer`, multi-selector merge, linear parity),
//! nesting (`&`, `CSSNestedDeclarations`, deep 90-level nesting, implicit
//! sandwich), implicit scoping roots (shared `RuleIndex`, moving `<style>`,
//! `adoptedStyleSheets`), Shadow DOM (`:host`, `::slotted()`, UA parts,
//! shared shadow index), pseudo-elements, whole-index early rejection, and
//! DevTools `explain()`.

use std::sync::Arc;

use computed_style::{PseudoId, StyleColor};
use css::StyleSheetContents;
use dom::RuleParent;
use gfx::Color;
use style::StylePool;

use crate::{Page, find, give_link_sheet};

const BLACK: Color = Color::rgb(0, 0, 0);
const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

fn z_index(page: &mut Page, id: &str) -> Option<i32> {
    page.style(id).box_data.z_index
}

#[test]
fn scope_basic_self_donut_limit_and_relative_selectors() {
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @scope (.a) {
                /* Implicit `:scope ` descendant does not match `.a` itself. */
                .a { color: red; }
                :scope { color: blue; }
                > span { color: green; }
            }
            @scope (.donut) to (.limit) {
                /* `.donut.limit` itself is NOT excluded by `to (.limit)` because
                   `<scope-end>` parses as `:scope .limit`, whereas `to (.stop:scope)`
                   excludes the root itself. */
                :scope { background-color: rgb(0, 128, 0); }
                .inside { color: green; }
            }
            @scope (.donut) to (.stop:scope) {
                :scope { color: red; }
            }
            @scope (.direct) to (:scope > .cut) {
                .leaf { color: green; }
            }
            @scope (.empty) to (:scope) {
                :scope, * { color: red; }
            }
        </style>
        <div id=root class=a>
            <span id=direct-child></span>
            <div><span id=deep-child></span></div>
        </div>
        <div id=donut class="donut limit stop">
            <div id=in-donut class=inside></div>
            <div id=limit-el class=limit>
                <div id=below-limit class=inside></div>
            </div>
        </div>
        <div id=outer-direct class=direct>
            <div class=cut><span id=cut-direct class=leaf></span></div>
            <div><div class=cut><span id=cut-indirect class=leaf></span></div></div>
            <div class=direct>
                <div class=cut><span id=multi-act-leaf class=leaf></span></div>
            </div>
        </div>
        <div id=empty class=empty><span id=empty-child></span></div>"#,
    );

    assert_eq!(page.style("root").color, BLUE);
    assert_eq!(page.style("direct-child").color, GREEN);
    assert_eq!(page.style("deep-child").color, BLUE); // inherited from #root

    assert_eq!(
        page.style("donut").background_color,
        StyleColor::Rgba(GREEN)
    );
    assert_eq!(page.style("donut").color, BLACK);
    assert_eq!(page.style("in-donut").color, GREEN);
    assert_eq!(page.style("limit-el").color, BLACK);
    assert_eq!(page.style("below-limit").color, BLACK);

    // Direct child `.cut` limits the scope; indirect `.cut` does not;
    // in nested `.direct > .direct > .cut`, the inner activation is limited
    // but the outer activation still applies.
    assert_eq!(page.style("cut-direct").color, BLACK);
    assert_eq!(page.style("cut-indirect").color, GREEN);
    assert_eq!(page.style("multi-act-leaf").color, GREEN);

    // `to (:scope)` matches no elements at all.
    assert_eq!(page.style("empty").color, BLACK);
    assert_eq!(page.style("empty-child").color, BLACK);
}

#[test]
fn scope_proximity_cascade_normal_important_layer_and_multi_selector() {
    let html = r#"<!DOCTYPE html>
        <style>
            /* Closer scope wins over later source order (normal AND !important). */
            @scope (.inner) {
                .target { color: green; background-color: rgb(0, 128, 0) !important; }
            }
            @scope (.outer) {
                .target { color: red; background-color: rgb(255, 0, 0) !important; }
            }

            /* Specificity beats proximity. */
            @scope (.outer) {
                div.spec-target { color: blue; }
            }
            @scope (.inner) {
                .spec-target { color: red; }
            }

            /* Cascade layers beat proximity. */
            @layer low, high;
            @layer high {
                @scope (.outer) {
                    .layer-target { color: green; }
                }
            }
            @layer low {
                @scope (.inner) {
                    .layer-target { color: red; }
                }
            }

            /* Multiple activations from one `@scope`: must fall back to the
               outer activation when the closer activation does not satisfy the
               rule selector, and compute proximity from the matching activation.
               Both rules share specificity `(0, 1, 0)` so proximity decides. */
            @scope (.box) {
                :where(:scope.far) .pick { z-index: 1; }
                :where(:scope.far) .pick-far { z-index: 5; }
            }
            @scope (.mid) {
                .pick { z-index: 2; }
            }

            /* Multi-selector rule picks best `(specificity, proximity)`. */
            @scope (.outer) {
                .multi-a, .multi-b { z-index: 10; }
            }
            @scope (.inner) {
                .multi-a, .multi-b { z-index: 20; }
            }
            /* Multi-selector rule picks best `(specificity, proximity)`: the
               first selector matches at 3 hops (`.far`), the second at 1 hop
               (`.inner`), so merged proximity (1 hop) beats `.mid` (2 hops). */
            @scope (.box) {
                :where(:scope.far) .mprox, .mprox { z-index: 33; }
            }
            @scope (.mid) {
                .mprox { z-index: 44; }
            }
        </style>
        <div class="outer box far">
            <div class="mid">
                <div class="inner box">
                    <div id=t class=target></div>
                    <div id=st class=spec-target></div>
                    <div id=lt class=layer-target></div>
                    <div id=pk class=pick></div>
                    <div id=pkf class=pick-far></div>
                    <div id=m class="multi-a multi-b"></div>
                    <div id=mp class=mprox></div>
                </div>
            </div>
        </div>"#;

    // Verify both default bytecode path and linear testing path agree identically.
    for linear in [false, true] {
        let mut page = Page::parsed(html);
        page.engine.set_linear_matching_for_testing(linear);
        page.recalc();

        assert_eq!(page.style("t").color, GREEN, "linear={linear}");
        assert_eq!(
            page.style("t").background_color,
            StyleColor::Rgba(GREEN),
            "linear={linear}"
        );
        assert_eq!(page.style("st").color, BLUE, "linear={linear}");
        assert_eq!(page.style("lt").color, GREEN, "linear={linear}");
        // `.far` is 3 hops away; `.mid` is 2 hops away, so `.mid` wins (`z-index: 2`).
        assert_eq!(z_index(&mut page, "pk"), Some(2), "linear={linear}");
        // Outer activation fallback must still match `.pick-far`.
        assert_eq!(z_index(&mut page, "pkf"), Some(5), "linear={linear}");
        assert_eq!(z_index(&mut page, "m"), Some(20), "linear={linear}");
        assert_eq!(z_index(&mut page, "mp"), Some(33), "linear={linear}");
    }

    // Exercise `matched_multi` `needs_merge` (>16 multi-selector rules matching one element).
    let mut many = String::from("<!DOCTYPE html><style>");
    for i in 0..18 {
        many.push_str(&format!(
            "@scope (.outer) {{ .x, .y {{ --p{i}: 1; z-index: 1; }} }}\n"
        ));
    }
    many.push_str("@scope (.inner) { .x, .y { z-index: 99; } }");
    many.push_str(
        "</style><div class=outer><div class=inner><div id=el class='x y'></div></div></div>",
    );
    let mut merge_page = Page::new(&many);
    assert_eq!(z_index(&mut merge_page, "el"), Some(99));
}

#[test]
fn scope_nesting_specificity_deep_and_implicit_sandwich() {
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            /* `&` and bare declarations inside `@scope` have 0 specificity
               (`:where(:scope)`), so a `(0, 1, 0)` class wins, while among equal
               0-specificity rules closer proximity (0 hops) wins. */
            @scope (.zero-spec) {
                z-index: 1;
                & { color: red; }
            }
            :where(.zero-spec) { z-index: 99; }
            .zero-spec { color: green; }

            /* `@scope` nested inside a style rule inherits parent `&`. */
            .host-rule {
                @scope (.sub) {
                    &.hit { color: green; }
                    z-index: 7;
                }
            }

            /* Nested `@scope` with relative inner `<scope-start>` and inner
               explicit `@scope (:scope)` sharing the outer root (`ci == outer_ci`). */
            @scope (.outer-s) {
                @scope (> #rel-child) {
                    :scope { color: blue; }
                }
                @scope (:scope) {
                    .same-root-child { color: green; }
                }
            }
        </style>
        <div id=zs class=zero-spec></div>
        <div class=host-rule>
            <div id=sub class=sub>
                <div id=hit class="sub hit"></div>
                <div id=miss class=hit></div>
            </div>
        </div>
        <div id=outside-sub class="sub hit"></div>
        <div class=outer-s>
            <div id=rel-child></div>
            <div><div id=rel-grandchild></div></div>
            <span id=same-root-child class=same-root-child></span>
        </div>
        <!-- Implicit `@scope` sandwiched between explicit scopes -->
        <div id=sw-outer>
            <div class=sw-mid>
                <style>
                    @scope (#sw-outer) {
                        @scope {
                            @scope (#sw-inner) {
                                :scope { z-index: 42; }
                            }
                        }
                    }
                </style>
                <div id=sw-inner></div>
            </div>
        </div>
        <!-- Implicit `@scope` directly under matching explicit scope -->
        <div id=ie-outer>
            <style>
                @scope (#ie-outer) {
                    @scope {
                        :scope { z-index: 17; }
                    }
                }
            </style>
        </div>"#,
    );

    assert_eq!(z_index(&mut page, "zs"), Some(1));
    assert_eq!(page.style("zs").color, GREEN);
    assert_eq!(z_index(&mut page, "sub"), Some(7));
    assert_eq!(page.style("hit").color, GREEN);
    assert_eq!(page.style("miss").color, BLACK);
    assert_eq!(page.style("outside-sub").color, BLACK);
    assert_eq!(page.style("rel-child").color, BLUE);
    assert_eq!(page.style("rel-grandchild").color, BLACK);
    assert_eq!(page.style("same-root-child").color, GREEN);
    assert_eq!(z_index(&mut page, "sw-inner"), Some(42));
    assert_eq!(z_index(&mut page, "ie-outer"), Some(17));
    drop(page);

    // 90-level nested `@scope` (mirrors `scope-deep.html`, must evaluate iteratively).
    let mut deep_css = String::from("<!DOCTYPE html><style>");
    for i in 0..90 {
        deep_css.push_str(&format!("@scope (.d{i}) {{ "));
    }
    deep_css.push_str(":scope { color: green; }");
    for _ in 0..90 {
        deep_css.push('}');
    }
    deep_css.push_str("</style>");
    for i in 0..90 {
        deep_css.push_str(&format!("<div id=n{i} class=d{i}>"));
    }
    for _ in 0..90 {
        deep_css.push_str("</div>");
    }
    let mut deep_page = Page::new(&deep_css);
    assert_eq!(deep_page.style("n89").color, GREEN);
    assert_eq!(deep_page.style("n88").color, BLACK);
}

#[test]
fn scope_implicit_root_shared_index_move_link_and_adopted_sheets() {
    // Two identical `<style>@scope { ... }</style>` under different parents must
    // each scope strictly to their own parent without colliding in `ScopeFrame`.
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <div id=p1>
            <style id=s1>@scope { .a { color: green; } }</style>
            <div id=in1 class=a></div>
        </div>
        <div id=p2>
            <style id=s2>@scope { .a { color: green; } }</style>
            <div id=in2 class=a></div>
        </div>
        <div id=p3>
            <div id=in3 class=a></div>
        </div>
        <div id=link-host>
            <link id=lk rel=stylesheet href=a.css>
            <span id=in-link class=k></span>
        </div>
        <span id=out-link class=k></span>"#,
    );
    assert_eq!(page.style("in1").color, GREEN);
    assert_eq!(page.style("in2").color, GREEN);
    assert_eq!(page.style("in3").color, BLACK);

    // Move `#s2` from `#p2` into `#p3`: implicit root follows the new parent.
    page.change(|cx, document| {
        let s2 = find(cx, document, "s2").unwrap();
        let p3 = find(cx, document, "p3").unwrap();
        cx.append_child(p3, s2).unwrap();
    });
    assert_eq!(page.style("in1").color, GREEN);
    assert_eq!(page.style("in2").color, BLACK);
    assert_eq!(page.style("in3").color, GREEN);

    // `<link>` implicit `@scope` scopes to `<link>`'s parent element.
    give_link_sheet(&mut page, "lk", "@scope { .k { color: blue; } }");
    page.recalc();
    assert_eq!(page.style("in-link").color, BLUE);
    assert_eq!(page.style("out-link").color, BLACK);

    // `document.adoptedStyleSheets` implicit `@scope` scopes to `:root` (DocumentRoot).
    let doc_sheet = {
        let document = &page.document;
        page.dom.mutate(|cx| {
            let s = cx.create_style_sheet(
                document.get(cx.gc),
                Arc::new(StyleSheetContents::parse(
                    "@scope { :scope { z-index: 5; } #out-link { color: green; } }",
                    None,
                )),
                "",
                false,
            );
            elise::Persistent::new(cx.gc, s)
        })
    };
    page.change(|cx, document| {
        cx.set_adopted_style_sheet(document, 0, doc_sheet.get(cx.gc));
    });
    assert_eq!(page.style("out-link").color, GREEN);
    drop(doc_sheet);
    drop(page);

    // Two identical large `<style>` sheets (>=512 rules) under nested parents
    // share one compiled `RuleIndex` (`large_indexes`) with distinct
    // `implicit_roots`; `ScopeFrame` must distinguish them via `implicit_key`.
    let mut shared_css = String::from("@scope { > .direct { color: green; }");
    for i in 0..520 {
        shared_css.push_str(&format!(" .pad-{i} {{ z-index: {i}; }}"));
    }
    shared_css.push('}');
    let shared_html = format!(
        "<!DOCTYPE html><div id=lp1><style>{shared_css}</style>\
         <div id=lp2><style>{shared_css}</style><span id=gc class=direct></span></div></div>"
    );
    let mut shared_page = Page::new(&shared_html);
    assert_eq!(shared_page.style("gc").color, GREEN);
}

#[test]
fn scope_shadow_dom_host_slotted_parts_and_shared_shadow_index() {
    let shadow_markup = r#"
        <style>
            /* Unscoped `:is(:scope, .a)` must NOT match the featureless shadow host. */
            :is(:scope, .a) { z-index: 99; }
            /* Scoped `@scope (:host)` DOES match the featureless host with `:scope`. */
            @scope (:host) {
                :is(:scope, .a) { color: green; }
                :scope .inner { color: blue; }
            }
            @scope (.box) to (.cut) {
                ::slotted(.item) { color: green; }
            }
        </style>
        <div class=box><slot name=ok></slot></div>
        <div class=box><div class=cut><slot name=blocked></slot></div></div>
        <span id=inner class=inner></span>"#;

    let mut page = Page::with_shadows(
        r#"<!DOCTYPE html>
        <div id=host1>
            <span id=s1-ok class=item slot=ok></span>
            <span id=s1-no class=item slot=blocked></span>
        </div>
        <div id=host2>
            <span id=s2-ok class=item slot=ok></span>
        </div>"#,
        &[("host1", shadow_markup), ("host2", shadow_markup)],
    );

    // Both identical shadow trees share one compiled `RuleIndex`.
    assert_eq!(page.engine.shadow_indexes_for_testing(), 1);
    assert_eq!(page.style("host1").color, GREEN);
    assert_eq!(page.style("host2").color, GREEN);
    assert_eq!(z_index(&mut page, "host1"), None);
    assert_eq!(page.style("s1-ok").color, GREEN);
    assert_eq!(page.style("s1-no").color, GREEN); // inherited from host1, NOT matched by ::slotted? Check z-index!
    assert_eq!(page.style("s2-ok").color, GREEN);
    assert_eq!(page.style("inner").color, BLUE);
    drop(page);

    // Verify `::slotted()` with non-inherited `z-index` plus implicit shadow-root `@scope`
    // and `shadowRoot.adoptedStyleSheets`.
    let mut slotted_page = Page::with_shadows(
        r#"<!DOCTYPE html>
        <div id=h>
            <span id=ok class=item slot=ok></span>
            <span id=cut class=item slot=cut></span>
        </div>"#,
        &[(
            "h",
            r#"<style>
                @scope { :scope { z-index: 3; } }
                @scope (.box) to (.stop) { ::slotted(.item) { z-index: 11; } }
            </style>
            <div class=box><slot name=ok></slot><div class=stop><slot name=cut></slot></div></div>"#,
        )],
    );
    assert_eq!(z_index(&mut slotted_page, "h"), Some(3));
    assert_eq!(z_index(&mut slotted_page, "ok"), Some(11));
    assert_eq!(z_index(&mut slotted_page, "cut"), None);

    // `shadowRoot.adoptedStyleSheets` implicit `@scope` scopes to the shadow host.
    let adopted = {
        let document = &slotted_page.document;
        slotted_page.dom.mutate(|cx| {
            let s = cx.create_style_sheet(
                document.get(cx.gc),
                Arc::new(StyleSheetContents::parse(
                    "@scope { :scope { color: blue; } }",
                    None,
                )),
                "",
                false,
            );
            elise::Persistent::new(cx.gc, s)
        })
    };
    slotted_page.change(|cx, document| {
        let host = find(cx, document, "h").unwrap();
        let root = cx.shadow_root(host).unwrap();
        cx.set_adopted_style_sheet(root, 0, adopted.get(cx.gc));
    });
    assert_eq!(slotted_page.style("h").color, BLUE);
    drop(adopted);
    drop(slotted_page);

    // UA shadow part (`Which::Part`): `@scope (.form) { input::placeholder { ... } }`.
    let mut part_page = Page::with_ua_trees(
        r#"<!DOCTYPE html>
        <style>
            @scope (.form) {
                input::placeholder { color: green; }
            }
        </style>
        <div class=form><input id=in-form placeholder="a"></div>
        <input id=out-form placeholder="b">"#,
    );
    let ph_color = |p: &mut Page, id: &str| {
        let Page {
            dom,
            document,
            token,
            ..
        } = p;
        dom.read(|cx| {
            let input = find(cx, document.get(cx.gc), id).unwrap();
            let ph = cx.placeholder_element(input).expect("placeholder element");
            cx.computed_style(ph, token)
                .expect("styled")
                .color
                .to_srgb()
        })
    };
    assert_eq!(ph_color(&mut part_page, "in-form"), GREEN);
    assert_ne!(ph_color(&mut part_page, "out-form"), GREEN);
    assert_ne!(RED, GREEN);
}

#[test]
fn scope_pseudo_elements_early_reject_and_explain() {
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @scope (.card) {
                :scope::before { content: "hi"; color: green; }
                li::marker { color: blue; }
            }
        </style>
        <div id=card class=card>
            <ul><li id=item>one</li></ul>
        </div>
        <div id=outside><ul><li id=out-item>two</li></ul></div>"#,
    );
    assert_eq!(
        page.pseudo("card")
            .unwrap()
            .get(PseudoId::Before)
            .unwrap()
            .color,
        GREEN
    );
    assert!(
        page.pseudo("outside")
            .and_then(|p| p.get(PseudoId::Before).cloned())
            .is_none()
    );
    assert_eq!(
        page.pseudo("item")
            .unwrap()
            .get(PseudoId::Marker)
            .unwrap()
            .color,
        BLUE
    );
    assert_ne!(
        page.pseudo("out-item")
            .unwrap()
            .get(PseudoId::Marker)
            .unwrap()
            .color,
        BLUE
    );
    drop(page);

    // Whole-index early rejection (`RuleSet::single_outer_scope()`): a sheet
    // whose rules all live under one outer `@scope (.only)` skips bucket checks
    // for every element outside `.only`.
    let mut scoped_rules = String::from("<!DOCTYPE html><style>@scope (.only) {\n");
    for i in 0..40 {
        scoped_rules.push_str(&format!("  div {{ --v{i}: {i}; }}\n"));
    }
    scoped_rules.push_str("}</style>");
    for i in 0..50 {
        scoped_rules.push_str(&format!("<div id=o{i}></div>"));
    }
    let scoped_page = Page::new(&scoped_rules);
    let scoped_matches = scoped_page.engine.matched_selectors_for_testing();
    // Without early rejection, 50 divs * 40 rules = 2000 selector checks; with
    // `single_outer_scope()`, only UA rules run (well below 500).
    assert!(
        scoped_matches < 500,
        "expected whole-index early rejection, got {scoped_matches} selector matches"
    );
    drop(scoped_page);

    // `StyleEngine::explain()` reports proximity order and `:where(:scope)` for
    // bare `CSSNestedDeclarations` inside `@scope`.
    let mut explain_page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @scope (.inner) {
                z-index: 1;
                .x { color: green; }
            }
            @scope (.outer) {
                .x { color: red; }
            }
        </style>
        <div class=outer>
            <div id=inner class=inner>
                <div id=x class=x></div>
            </div>
        </div>"#,
    );
    let (inner_rules, x_rules) = {
        let Page {
            dom,
            document,
            engine,
            ..
        } = &mut explain_page;
        dom.read(|cx| {
            let inner = find(cx, document.get(cx.gc), "inner").unwrap();
            let x = find(cx, document.get(cx.gc), "x").unwrap();
            (
                engine.explain(cx, inner).unwrap(),
                engine.explain(cx, x).unwrap(),
            )
        })
    };
    let inner_author: Vec<_> = inner_rules
        .rules
        .iter()
        .filter(|r| r.origin == css::stylesheet::Origin::Author)
        .collect();
    assert_eq!(inner_author.len(), 1);
    assert!(inner_author[0].nested_declarations.is_some());
    assert_eq!(inner_author[0].selector_text(), ":where(:scope)");

    let x_author: Vec<_> = x_rules
        .rules
        .iter()
        .filter(|r| r.origin == css::stylesheet::Origin::Author)
        .collect();
    assert_eq!(x_author.len(), 2);
    // Higher-priority rule (`.inner` proximity) appears after lower-priority (`.outer`).
    assert_eq!(
        x_author[1]
            .rule
            .as_ref()
            .unwrap()
            .block
            .property_value("color"),
        "green"
    );
}

#[test]
fn scope_fine_grained_invalidation_descendant_sibling_has_nth_and_rule_set() {
    // 1. Fine-grained descendant invalidation for `<scope-start>` & `<scope-end>`:
    //    toggling `.a` or `.limit` restyles `.target` descendants and skips
    //    unrelated `.other` siblings.
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @scope (.a) to (.limit) {
                .target { background-color: rgb(0, 128, 0); }
            }
        </style>
        <div id=root>
            <div id=mid>
                <span id=t class=target></span>
                <p id=unrelated class=other></p>
            </div>
        </div>"#,
    );
    assert_eq!(
        page.style("t").background_color,
        StyleColor::Rgba(Color::rgba(0, 0, 0, 0))
    );

    let restyled = page.change(|cx, document| {
        let root = find(cx, document, "root").unwrap();
        cx.set_attribute(root, "class", "a");
    });
    assert_eq!(page.style("t").background_color, StyleColor::Rgba(GREEN));
    assert!(restyled.contains(&"t".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"unrelated".to_owned()), "{restyled:?}");

    let restyled = page.change(|cx, document| {
        let mid = find(cx, document, "mid").unwrap();
        cx.set_attribute(mid, "class", "limit");
    });
    assert_eq!(
        page.style("t").background_color,
        StyleColor::Rgba(Color::rgba(0, 0, 0, 0))
    );
    assert!(restyled.contains(&"t".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"unrelated".to_owned()), "{restyled:?}");
    drop(page);

    // 2. Fine-grained sibling invalidation (`+` in `<scope-start>`, `~` in
    //    `<scope-end>`).
    let mut sib_page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @scope (.prev + .host) {
                .hit { z-index: 10; }
            }
            @scope (.wrap) to (.trig ~ .cut) {
                .leaf { z-index: 20; }
            }
        </style>
        <div>
            <div id=p1></div>
            <div id=h1 class=host><span id=hit class=hit></span><p id=skip-sib></p></div>
            <div id=far-sib><span id=far-hit class=hit></span></div>
        </div>
        <div class=wrap>
            <div id=s1></div>
            <div id=s-mid><span id=keep-mid></span></div>
            <div id=c1 class=cut><span id=leaf class=leaf></span></div>
        </div>"#,
    );
    assert_eq!(z_index(&mut sib_page, "hit"), None);
    assert_eq!(z_index(&mut sib_page, "leaf"), Some(20));

    let restyled = sib_page.change(|cx, document| {
        let p1 = find(cx, document, "p1").unwrap();
        cx.set_attribute(p1, "class", "prev");
    });
    assert_eq!(z_index(&mut sib_page, "hit"), Some(10));
    assert!(restyled.contains(&"hit".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"far-hit".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"skip-sib".to_owned()), "{restyled:?}");

    let restyled = sib_page.change(|cx, document| {
        let s1 = find(cx, document, "s1").unwrap();
        cx.set_attribute(s1, "class", "trig");
    });
    assert_eq!(z_index(&mut sib_page, "leaf"), None);
    assert!(restyled.contains(&"leaf".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"keep-mid".to_owned()), "{restyled:?}");
    drop(sib_page);

    // 2b. Standalone `:nth-child(2n of .mark)` in `<scope-start>` with NO `+`
    //     or `~` combinators: requires `sibling_then_descendant = true` on
    //     ancestor `Component::NthOf` so descendant `.deep` restyles.
    let mut nth_page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @scope (:nth-child(2n of .mark)) {
                .deep { z-index: 30; }
            }
        </style>
        <div id=nth-wrap>
            <div class=mark><span id=n0 class=deep></span></div>
            <div id=n1-box><span id=n1 class=deep></span></div>
            <div class=mark><span id=n2 class=deep></span></div>
            <div class=mark><span id=n3 class=deep></span></div>
        </div>"#,
    );
    assert_eq!(z_index(&mut nth_page, "n2"), Some(30));
    assert_eq!(z_index(&mut nth_page, "n3"), None);
    nth_page.change(|cx, document| {
        let n1_box = find(cx, document, "n1-box").unwrap();
        cx.set_attribute(n1_box, "class", "mark");
    });
    assert_eq!(z_index(&mut nth_page, "n1"), Some(30));
    assert_eq!(z_index(&mut nth_page, "n2"), None);
    assert_eq!(z_index(&mut nth_page, "n3"), Some(30));
    drop(nth_page);

    // 3. `:has()` inside `<scope-start>` and `<scope-end>`.
    let mut has_page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            @scope (.a:has(.flag)) {
                .b { z-index: 5; }
            }
            @scope (.x) to (.y:has(.stop)) {
                .y { z-index: 9; }
            }
        </style>
        <div class=a><div id=hb class=b><div id=hflag></div></div></div>
        <div class=x><div id=hy class=y><div id=hstop></div></div></div>"#,
    );
    assert_eq!(z_index(&mut has_page, "hb"), None);
    assert_eq!(z_index(&mut has_page, "hy"), Some(9));
    has_page.change(|cx, document| {
        let f = find(cx, document, "hflag").unwrap();
        cx.set_attribute(f, "class", "flag");
        let s = find(cx, document, "hstop").unwrap();
        cx.set_attribute(s, "class", "stop");
    });
    assert_eq!(z_index(&mut has_page, "hb"), Some(5));
    assert_eq!(z_index(&mut has_page, "hy"), None);
    drop(has_page);

    // 4. Fine-grained `RuleSetInvalidation` for `@scope`: mutating inner
    //    `selectorText` only restyles elements matching old/new selectors.
    let mut rset_page = Page::new(
        r#"<!DOCTYPE html>
        <style id=s>@scope (.a) { .nomatch { z-index: 7; } }</style>
        <div class=a><div id=target class=b></div><div id=keep class=other></div></div>"#,
    );
    assert_eq!(z_index(&mut rset_page, "target"), None);
    let restyled = rset_page.change(|cx, document| {
        let style = find(cx, document, "s").unwrap();
        let sheet = cx.owner_sheet(style).unwrap();
        let scope_rule = cx.rule_at(RuleParent::Sheet(sheet), 0).unwrap();
        let inner = cx.rule_at(RuleParent::Rule(scope_rule), 0).unwrap();
        let renamed = cx
            .css_rule(inner)
            .as_style()
            .unwrap()
            .with_selector_text_in_context(".b", css::ScopeContext::Scope)
            .unwrap();
        cx.set_css_rule(inner, css::CssRule::Style(Arc::new(renamed)));
    });
    assert_eq!(z_index(&mut rset_page, "target"), Some(7));
    assert!(restyled.contains(&"target".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"keep".to_owned()), "{restyled:?}");
    drop(rset_page);

    // 5. UA shadow part (`::placeholder`) inside `@scope`: toggling `.form`
    //    restyles `<input>` (and its UA shadow tree) without restyling unrelated `<p>`.
    let mut part_page = Page::with_ua_trees(
        r#"<!DOCTYPE html>
        <style>@scope (.form) { input::placeholder { color: green; } }</style>
        <div id=box><input id=inp placeholder="hi"><p id=skip-form></p></div>"#,
    );
    let read_ph = |p: &mut Page| {
        let Page {
            dom,
            document,
            token,
            ..
        } = p;
        dom.read(|cx| {
            let inp = find(cx, document.get(cx.gc), "inp").unwrap();
            let ph = cx.placeholder_element(inp).unwrap();
            cx.computed_style(ph, token).unwrap().color.to_srgb()
        })
    };
    assert_ne!(read_ph(&mut part_page), GREEN);
    let restyled = part_page.change(|cx, document| {
        let b = find(cx, document, "box").unwrap();
        cx.set_attribute(b, "class", "form");
    });
    assert_eq!(read_ph(&mut part_page), GREEN);
    assert!(!restyled.contains(&"skip-form".to_owned()), "{restyled:?}");
    drop(part_page);

    // 6. Positional `@scope (:nth-child(2n))` still invalidates descendants
    //    when siblings are inserted, while ordinary non-`@scope` descended
    //    `:first-child` rules do NOT promote unrelated sibling mutations to
    //    whole-subtree restyles.
    let mut scope_nth_page = Page::new(
        r#"<!DOCTYPE html>
        <style>@scope (.row:nth-child(2n)) { .deep { z-index: 25; } }</style>
        <div id=wrap>
            <div class=row><span id=s0 class=deep></span></div>
            <div class=row><span id=s1 class=deep></span></div>
        </div>"#,
    );
    assert_eq!(z_index(&mut scope_nth_page, "s0"), None);
    assert_eq!(z_index(&mut scope_nth_page, "s1"), Some(25));
    scope_nth_page.change(|cx, document| {
        let wrap = find(cx, document, "wrap").unwrap();
        let first = cx.first_child(wrap).unwrap();
        let added = cx.create_element(document, dom::QualName::html("div"));
        cx.set_attribute(added, "class", "row");
        cx.insert(wrap, added, Some(first));
    });
    assert_eq!(z_index(&mut scope_nth_page, "s0"), Some(25));
    assert_eq!(z_index(&mut scope_nth_page, "s1"), None);
    drop(scope_nth_page);

    let mut non_scope_page = Page::new(
        r#"<!DOCTYPE html>
        <style>
            nav li:first-child a { z-index: 1; }
            .list > li:last-child { z-index: 2; }
        </style>
        <nav><ul><li><a id=nav-a></a></li></ul></nav>
        <ul id=ul class=list>
            <li id=item1><span id=keep-child></span></li>
        </ul>"#,
    );
    assert_eq!(z_index(&mut non_scope_page, "item1"), Some(2));
    let restyled = non_scope_page.change(|cx, document| {
        let ul = find(cx, document, "ul").unwrap();
        let added = cx.create_element(document, dom::QualName::html("li"));
        cx.set_attribute(added, "id", "item2");
        let _ = cx.append_child(ul, added);
    });
    assert_eq!(z_index(&mut non_scope_page, "item1"), None);
    assert_eq!(z_index(&mut non_scope_page, "item2"), Some(2));
    assert!(restyled.contains(&"item1".to_owned()), "{restyled:?}");
    assert!(
        !restyled.contains(&"keep-child".to_owned()),
        "non-@scope descended :first-child must not upgrade sibling invalidation to Mode::Subtree: {restyled:?}"
    );
}

#[test]
fn scope_parallel_four_thread_parity_and_implicit_out_of_tree() {
    // Exercises 4-thread `StylePool` with >400 elements across:
    // - proximity beating later source order (`.inner` declared BEFORE `.outer`),
    // - donut `<scope-end>`,
    // - multi-selector `(specificity, proximity)` merge beating a later mid rule,
    // - `:scope > .direct-child` (fails if `scope_element` is not set),
    // - nested `@scope`, `::marker`, ancestor sibling (`+`) in `<scope-start>`,
    // - `single_outer_scope()` whole-index early rejection,
    // - in-tree + context-ancestor implicit `@scope`, and
    // - an out-of-FlatTree sibling `<style>@scope { ... }</style>` verified via
    //   an incremental `StyleRecalcRoot`-rooted parallel recalc under `#list`.
    let mut html = String::from(
        r#"<!DOCTYPE html>
        <style>
            /* Whole-index early rejection sheet: never matches items under #wrap. */
            @scope (.never-present) {
                li { color: red; z-index: 999; }
            }
        </style>
        <style>
            /* Declared BEFORE `.outer` so `.inner` wins strictly via proximity. */
            @scope (.inner) to (.limit) {
                .card { color: green; z-index: 2; }
                li::marker { color: green; }
            }
            @scope (.outer) {
                .card { color: red; z-index: 1; }
                @scope (> .sub) {
                    .deep { color: blue; }
                }
            }
            /* Multi-selector proximity merge: first matches at 4 hops (`.far`),
               second at 2 hops (`.inner`), beating later `.sub` (3 hops, 44). */
            @scope (.box) {
                :where(:scope.far) .mprox, .mprox { z-index: 33; }
            }
            @scope (.sub) {
                .mprox { z-index: 44; }
            }
            /* Direct-child `:scope >` distinguishes real `scope_element` from `:root`. */
            @scope (#list) {
                :scope > .direct-only { opacity: 0.75; }
            }
            @scope (.flag + .outer) {
                .sib-hit { background-color: rgb(0, 128, 0); }
            }
            @scope (.trigger) {
                .card { z-index: 60; }
            }
        </style>
        <div id=other-branch>
            <div id=other-nested>
                <style>@scope { #i0 { z-index: 777; color: red; } }</style>
            </div>
            <span id=other-leaf></span>
        </div>
        <div class=flag></div>
        <div id=wrap class="outer box far">
            <style>@scope { .outer-imp { opacity: 0.5; } }</style>
            <div class=sub>
                <div class="inner box">
                    <ul id=list>
                        <style>@scope { .imp-hit { z-index: 55; } }</style>"#,
    );
    for i in 0..500 {
        let cls = match i % 5 {
            0 => "card sib-hit direct-only",
            1 => "card limit",
            2 => "card mprox",
            3 => "deep",
            _ => "card imp-hit outer-imp",
        };
        html.push_str(&format!("<li id=i{i} class='{cls}'>item {i}</li>"));
    }
    html.push_str("</ul></div></div></div>");

    let mut serial = Page::new(&html);
    let serial_results: Vec<(Color, Option<i32>, StyleColor, f32, Color)> = (0..500)
        .map(|i| {
            let id = format!("i{i}");
            let s = serial.style(&id);
            let marker = serial
                .pseudo(&id)
                .unwrap()
                .get(PseudoId::Marker)
                .unwrap()
                .color
                .to_srgb();
            (
                s.color.to_srgb(),
                s.box_data.z_index,
                s.background_color.clone(),
                s.opacity,
                marker,
            )
        })
        .collect();
    drop(serial);

    let mut parallel = Page::parsed(&html);
    parallel.engine.set_pool(Some(Arc::new(StylePool::new(4))));
    parallel.recalc();
    assert!(
        parallel.engine.parallel_walks_for_testing() > 0,
        "expected @scope stylesheet to execute on the 4-thread parallel StylePool"
    );
    assert!(
        parallel.engine.parallel_elements_for_testing() >= 400,
        "expected workers to style >= 400 elements, got {}",
        parallel.engine.parallel_elements_for_testing()
    );

    for (i, (sc, sz, sbg, sop, sm)) in serial_results.into_iter().enumerate() {
        let id = format!("i{i}");
        let p = parallel.style(&id);
        assert_eq!(p.color, sc, "color mismatch at #{id}");
        assert_eq!(p.box_data.z_index, sz, "z-index mismatch at #{id}");
        assert_eq!(p.background_color, sbg, "bg mismatch at #{id}");
        assert_eq!(p.opacity, sop, "opacity mismatch at #{id}");
        let pm = parallel
            .pseudo(&id)
            .unwrap()
            .get(PseudoId::Marker)
            .unwrap()
            .color
            .to_srgb();
        assert_eq!(pm, sm, "::marker mismatch at #{id}");
    }
    assert_eq!(parallel.style("i0").color, GREEN);
    assert_eq!(parallel.style("i0").opacity, 0.75);
    assert_eq!(
        parallel.style("i0").background_color,
        StyleColor::Rgba(GREEN)
    );
    assert_eq!(parallel.style("i1").color, RED);
    assert_eq!(z_index(&mut parallel, "i1"), Some(1));
    assert_eq!(z_index(&mut parallel, "i2"), Some(33));
    assert_eq!(parallel.style("i3").color, BLUE);
    assert_eq!(z_index(&mut parallel, "i4"), Some(55));
    assert_eq!(parallel.style("i4").opacity, 0.5);

    // Incremental parallel recalc rooted at `#list`: `#other-branch` is truly
    // outside `FlatTree`, so its implicit `@scope` (`z-index: 777`) MUST map to
    // `ImplicitScopeRoot::None` and never bleed into `#list`'s items.
    parallel.engine.set_verify_for_testing(false);
    let walks_before = parallel.engine.parallel_walks_for_testing();
    parallel.with("list", |cx, list| {
        cx.set_attribute(list, "class", "trigger");
    });
    parallel.recalc();
    assert!(
        parallel.engine.parallel_walks_for_testing() > walks_before,
        "expected incremental recalc under #list to run on parallel StylePool"
    );
    assert_eq!(z_index(&mut parallel, "i0"), Some(60));
    assert_eq!(z_index(&mut parallel, "i4"), Some(55));
}
