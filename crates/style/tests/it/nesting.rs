//! End-to-end integration tests for CSS Nesting 1 (`&`, relative selectors,
//! implicit nesting, `CSSNestedDeclarations`, nested `@media`/`@supports`/
//! `@layer`, Shadow DOM `:host`/`::slotted()`, invalidation, large nested
//! stylesheet index sharing, `explain()`, and 4-thread parallel parity).

use std::sync::Arc;

use computed_style::{PseudoId, StyleColor};
use dom::{RuleParent, Rules};
use gfx::Color;
use style::StylePool;

use crate::{Page, find};

const GREEN: Color = Color::rgb(0, 128, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

#[test]
fn nesting_cascade_order_specificity_pseudo_and_top_level_scope() {
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <html id=root>
        <style>
            /* Top-level `&` matches `:root` with specificity 0. */
            & { color: red; }
            :where(&) { color: green; }

            /* Mixed declarations and child rule preserve source order. */
            #order {
                color: red;
                & { color: blue; }
                color: green;
            }

            /* `CSSNestedDeclarations` preserves per-branch specificity (not `:is()` max). */
            #high-branch, .low-branch {
                @media all {
                    color: red;
                }
            }
            .low-branch.win { color: green; }

            /* Explicit `&` wraps parent in `:is()`, taking `#high-is` specificity. */
            #high-is, .low-is {
                & { color: green; }
            }
            .low-is.lose { color: red; }

            /* `CSSNestedDeclarations` keeps `::before`, while `&` strips pseudo-elements. */
            #pseudo::before {
                content: "a";
                color: red;
                & { color: blue; }
                @media all { color: green; }
            }

            /* Nested `@layer` block with `revert-layer` and custom properties;
               statement `@layer` inside nesting is ignored. */
            #layered {
                @layer second, first;
                --c: green;
                @layer first {
                    color: var(--c);
                }
                @layer second {
                    color: red;
                    color: revert-layer;
                }
            }
            @layer first, second;
        </style>
        <div id=order></div>
        <div id=low class="low-branch win"></div>
        <div id=is-win class="low-is lose"></div>
        <div id=pseudo></div>
        <div id=layered></div>
        </html>"#,
    );
    assert_eq!(page.style("root").color, GREEN);
    assert_eq!(page.style("order").color, GREEN);
    assert_eq!(page.style("low").color, GREEN);
    assert_eq!(page.style("is-win").color, GREEN);
    assert_eq!(
        page.pseudo("pseudo")
            .unwrap()
            .get(PseudoId::Before)
            .unwrap()
            .color,
        GREEN
    );
    assert_eq!(page.style("layered").color, GREEN);
    assert!(css::selector::supports_selector("&"));
    assert!(!css::selector::supports_selector("> .child"));
}

#[test]
fn nesting_shadow_dom_host_mixed_host_and_slotted_declarations() {
    let mut page = Page::with_shadows(
        r#"<!DOCTYPE html><div id=host><p id=light>slot</p></div>"#,
        &[(
            "host",
            r#"<style>
                :host {
                    color: red;
                    &::before { content: "ok"; color: green; }
                }
                :host, .inner {
                    & { color: green; }
                }
                ::slotted(p) {
                    color: red;
                    @media all { color: green; }
                }
            </style><span id=inner class=inner></span><slot></slot>"#,
        )],
    );
    assert_eq!(page.style("host").color, GREEN);
    assert_eq!(
        page.pseudo("host")
            .unwrap()
            .get(PseudoId::Before)
            .unwrap()
            .color,
        GREEN
    );
    assert_eq!(page.style("light").color, GREEN);
    assert_eq!(page.style("inner").color, GREEN);
}

#[test]
fn nesting_invalidation_selector_text_large_sheet_and_explain() {
    let mut page = Page::new(
        r#"<!DOCTYPE html>
        <style id=s>.a { padding-top: 4px; > #child { color: green; } @media all { background-color: rgb(0, 128, 0); } }</style>
        <div id=keep></div>
        <div id=outer class=b><span id=child></span></div>"#,
    );
    assert_eq!(page.style("child").color, Color::rgb(0, 0, 0));

    // Mutate outer `selectorText` from `.a` to `.b`: outer uses non-inherited
    // `padding-top`, so `#child` only restyles if invalidation recurses into nested rules;
    // unrelated `#keep` is not restyled.
    let restyled = page.change(|cx, document| {
        let style = find(cx, document, "s").unwrap();
        let sheet = cx.owner_sheet(style).unwrap();
        let outer_rule = cx.rule_at(RuleParent::Sheet(sheet), 0).unwrap();
        let renamed = cx
            .css_rule(outer_rule)
            .as_style()
            .unwrap()
            .with_selector_text_in_context(".b", css::ScopeContext::None)
            .unwrap();
        cx.set_css_rule(outer_rule, css::CssRule::Style(Arc::new(renamed)));
    });
    assert_eq!(page.style("child").color, GREEN);
    assert_eq!(
        page.style("outer").background_color,
        StyleColor::Rgba(GREEN)
    );
    assert!(restyled.contains(&"outer".to_owned()), "{restyled:?}");
    assert!(restyled.contains(&"child".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"keep".to_owned()), "{restyled:?}");

    // Mutate inner `selectorText` using nesting context (`ParseRelative::ForNesting`).
    page.change(|cx, document| {
        let style = find(cx, document, "s").unwrap();
        let sheet = cx.owner_sheet(style).unwrap();
        let outer_rule = cx.rule_at(RuleParent::Sheet(sheet), 0).unwrap();
        let child_rule = cx.rule_at(RuleParent::Rule(outer_rule), 0).unwrap();
        let renamed = cx
            .css_rule(child_rule)
            .as_style()
            .unwrap()
            .with_selector_text_in_context("span", css::ScopeContext::StyleRule)
            .unwrap();
        assert_eq!(renamed.selector_text(), "& span");
        cx.set_css_rule(child_rule, css::CssRule::Style(Arc::new(renamed)));
    });
    assert_eq!(page.style("child").color, GREEN);

    // `explain()` distinguishes the enclosing `StyleRule` from its `CSSNestedDeclarations`.
    let explained = {
        let Page {
            dom,
            document,
            engine,
            ..
        } = &mut page;
        dom.read(|cx| {
            let outer = find(cx, document.get(cx.gc), "outer").unwrap();
            engine.explain(cx, outer).unwrap()
        })
    };
    let author: Vec<_> = explained
        .rules
        .iter()
        .filter(|r| r.origin == css::stylesheet::Origin::Author)
        .collect();
    assert_eq!(author.len(), 2);
    assert!(author[0].nested_declarations.is_none());
    assert_eq!(author[0].selector_text(), ".b");
    assert_eq!(author[0].matching_selectors, vec![0]);
    assert!(author[1].nested_declarations.is_some());
    assert_eq!(author[1].selector_text(), ".b");
    assert_eq!(author[1].matching_selectors, vec![0]);
    drop(page);

    // Large stylesheet wrapping >= 512 nested rules under one top-level `StyleRule` reuses its cached index.
    let mut big = String::from("<!DOCTYPE html><style id=big>.root {\n");
    for i in 0..520 {
        big.push_str(&format!("  .item-{i} {{ color: blue; }}\n"));
    }
    big.push_str("}</style><style id=small>#keep { color: blue; }</style><div id=keep></div>");
    let mut large_page = Page::new(&big);
    let (rules_before, indexes_before) = large_page.engine.document_rules_indexed_for_testing();
    large_page.change(|cx, document| {
        let style = find(cx, document, "small").unwrap();
        let sheet = cx.owner_sheet(style).unwrap();
        let edited = cx
            .style_sheet_contents(sheet)
            .insert_rule("#keep { color: green; }", 1)
            .unwrap();
        cx.css_rule_inserted(RuleParent::Sheet(sheet), Rules::Sheet(edited), 1);
    });
    let (rules_after, indexes_after) = large_page.engine.document_rules_indexed_for_testing();
    assert_eq!(
        rules_after,
        rules_before + 2,
        "large nested stylesheet must not be re-indexed when a sibling small sheet edits"
    );
    assert_eq!(indexes_after, indexes_before + 1);
    assert_eq!(large_page.style("keep").color, GREEN);
}

#[test]
fn nesting_parallel_four_thread_parity() {
    let mut html = String::from(
        r#"<!DOCTYPE html><style>
        .wrap {
            .card {
                color: red;
                &:is(.alt) { color: blue; }
                @media all { color: green; }
                &.win, &.also-win { color: blue; }
            }
            li {
                &::marker { color: green; }
            }
        }
        </style><ul class=wrap>"#,
    );
    for i in 0..420 {
        let cls = match i % 3 {
            0 => "card",
            1 => "card alt",
            _ => "card win",
        };
        html.push_str(&format!("<li id=i{i} class='{cls}'>item {i}</li>"));
    }
    html.push_str("</ul>");

    let mut serial = Page::new(&html);
    let serial_colors: Vec<(Color, Color)> = (0..420)
        .map(|i| {
            let id = format!("i{i}");
            (
                serial.style(&id).color.to_srgb(),
                serial
                    .pseudo(&id)
                    .unwrap()
                    .get(PseudoId::Marker)
                    .unwrap()
                    .color
                    .to_srgb(),
            )
        })
        .collect();
    drop(serial);

    let mut parallel = Page::parsed(&html);
    parallel.engine.set_pool(Some(Arc::new(StylePool::new(4))));
    parallel.recalc();

    for (i, (s_color, s_marker)) in serial_colors.into_iter().enumerate() {
        let id = format!("i{i}");
        assert_eq!(parallel.style(&id).color, s_color, "color at #{id}");
        let p_marker = parallel
            .pseudo(&id)
            .unwrap()
            .get(PseudoId::Marker)
            .unwrap()
            .color
            .clone();
        assert_eq!(p_marker, GREEN, "::marker at #{id}");
        assert_eq!(p_marker, s_marker, "::marker parity at #{id}");
    }
    assert_eq!(parallel.style("i0").color, GREEN);
    // `&:is(.alt)` has specificity (0,3,0), beating `@media all { color: green; }` (0,2,0).
    assert_eq!(parallel.style("i1").color, BLUE);
    assert_eq!(parallel.style("i2").color, BLUE);
}
