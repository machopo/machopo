//! End-to-end integration tests for `revert`, `revert-layer`, and the `all`
//! shorthand across UA rules, presentational hints, inline styles, Shadow DOM,
//! `@keyframes` animations, `::selection`, form controls, and parallel style
//! recalculation.

use computed_style::{
    Direction, Display, EffectiveAppearance, LengthPercentage, Size, StyleColor, UnicodeBidi,
};
use gfx::Color;
use style::StylePool;

use crate::Page;

const GREEN: Color = Color::rgb(0, 128, 0);
const RED: Color = Color::rgb(255, 0, 0);

#[test]
fn revert_and_revert_layer_with_ua_hints_inline_and_important() {
    let mut page = Page::parsed(
        r#"<!DOCTYPE html>
        <style>
            #div-revert { display: inline; display: revert; }
            #span-imp { display: block !important; }
            #span-imp { display: revert; }
            #img-revert { width: revert; height: revert; }
            #img-rl { width: revert-layer; height: revert-layer; }
            #inline-rl { color: green; }
            #inline-rl-imp { color: green !important; }
            #btn-revert { background-color: red; background-color: revert; }
            #btn-author { background-color: red; }
            #sel::selection { background-color: red; background-color: revert; }
        </style>
        <div id="div-revert"></div>
        <span id="span-imp"></span>
        <img id="img-revert" width="44" height="33">
        <img id="img-rl" width="44" height="33">
        <div id="inline-rl" style="color: red; color: revert-layer"></div>
        <div id="inline-rl-imp" style="color: red !important; color: revert-layer !important"></div>
        <button id="btn-revert">a</button>
        <button id="btn-author">b</button>
        <p id="sel">hello</p>
        "#,
    );
    page.recalc();

    assert_eq!(page.style("div-revert").display, Display::Block);
    assert_eq!(page.style("span-imp").display, Display::Block);
    // `revert` skips presentational hints -> `auto`; `revert-layer` lands on hints -> `44px x 33px`.
    assert_eq!(page.style("img-revert").box_data.width, Size::Auto);
    assert_eq!(page.style("img-revert").box_data.height, Size::Auto);
    assert_eq!(
        page.style("img-rl").box_data.width,
        Size::LengthPercentage(LengthPercentage::Px(44.0))
    );
    assert_eq!(
        page.style("img-rl").box_data.height,
        Size::LengthPercentage(LengthPercentage::Px(33.0))
    );
    assert_eq!(page.style("inline-rl").color, GREEN);
    assert_eq!(page.style("inline-rl-imp").color, GREEN);
    // Reverting author background on a `<button>` restores native button appearance.
    assert_eq!(
        page.style("btn-revert").effective_appearance,
        EffectiveAppearance::PushButton
    );
    assert_eq!(
        page.style("btn-author").effective_appearance,
        EffectiveAppearance::None
    );
    // Reverting `::selection` background keeps UA system highlight colors (`author_colors == false`).
    let sel_author_colors = page
        .style("sel")
        .rare_inherited
        .highlight
        .as_ref()
        .is_some_and(|h| h.author_colors);
    assert!(!sel_author_colors);
}

#[test]
fn revert_layer_shadow_dom_host_slotted_and_presentational_hints() {
    let mut page = Page::with_shadows(
        r#"<!DOCTYPE html>
        <style>
            #host { background-color: red; background-color: revert-layer; }
            #slotted { background-color: red; background-color: revert-layer; }
            #host-revert { background-color: revert; }
        </style>
        <div id="host"><span id="slotted"></span></div>
        <div id="host-revert"></div>
        <img id="host-hint" width="200">
        "#,
        &[
            (
                "host",
                "<style>:host { background-color: green; } ::slotted(*) { background-color: green; }</style><slot></slot>",
            ),
            (
                "host-revert",
                "<style>:host { background-color: red; }</style>",
            ),
            ("host-hint", "<style>:host { width: 100px; }</style>"),
        ],
    );

    // `revert-layer` in outer document rolls back to shadow `:host` and `::slotted(*)`.
    assert_eq!(page.style("host").background_color, StyleColor::Rgba(GREEN));
    assert_eq!(
        page.style("slotted").background_color,
        StyleColor::Rgba(GREEN)
    );
    // `revert` in outer document skips shadow `:host` too -> initial transparent.
    assert_eq!(
        page.style("host-revert").background_color,
        StyleColor::Rgba(Color::TRANSPARENT)
    );
    // Shadow `:host` author rule beats presentational hint `width="200"`.
    assert_eq!(
        page.style("host-hint").box_data.width,
        Size::LengthPercentage(LengthPercentage::Px(100.0))
    );
}

#[test]
fn all_shorthand_and_keyframe_revert_and_revert_layer() {
    let mut page = Page::parsed(
        r#"<!DOCTYPE html>
        <style>
            @keyframes to-ua {
                from, to { margin-top: revert; color: revert; }
            }
            @keyframes to-author {
                from, to { color: revert-layer; }
            }
            #parent { color: green; }
            #flex-parent { color: green; display: flex; }
            #child-initial {
                direction: rtl;
                unicode-bidi: bidi-override;
                --keep: ok;
                color: red;
                display: block;
                all: initial;
            }
            #child-inherit { all: inherit; }
            #child-revert { display: inline; color: red; all: revert; }
            #anim-revert {
                color: red;
                margin-top: 99px;
                animation: to-ua 2s linear -1s paused;
            }
            #anim-rl {
                color: green;
                animation: to-author 2s linear -1s paused;
            }
        </style>
        <div id="parent">
            <div id="child-initial"></div>
            <div id="child-revert"></div>
            <p id="anim-revert"></p>
            <div id="anim-rl"></div>
        </div>
        <div id="flex-parent">
            <div id="child-inherit"></div>
        </div>
        "#,
    );
    page.recalc();

    let ci = page.style("child-initial");
    assert_eq!(ci.display, Display::Inline);
    assert_eq!(ci.color, Color::BLACK);
    assert_eq!(ci.rare_inherited.direction, Direction::Rtl);
    assert_eq!(ci.unicode_bidi, UnicodeBidi::BidiOverride);
    assert_eq!(ci.variables.get("--keep").map(|s| &**s), Some("ok"));

    let inh = page.style("child-inherit");
    assert_eq!(inh.color, GREEN);
    assert_eq!(inh.display, Display::Flex);

    let rev = page.style("child-revert");
    assert_eq!(rev.display, Display::Block);
    assert_eq!(rev.color, GREEN);

    // `@keyframes` `revert` skips author (`red` / `99px`), landing on UA `<p>` `margin-top: 1em` (16px) & inherited `green`.
    let ar = page.style("anim-revert");
    assert_eq!(
        ar.surround.margin.top,
        computed_style::LengthPercentageOrAuto::LengthPercentage(LengthPercentage::Px(16.0))
    );
    assert_eq!(ar.color, GREEN);
    assert_ne!(ar.color, RED);

    // `@keyframes` `revert-layer` rolls back to author normal (`green`).
    assert_eq!(page.style("anim-rl").color, GREEN);
}

#[test]
fn parallel_style_matches_single_threaded_with_revert_and_all() {
    let mut items = String::new();
    for i in 0..48 {
        items.push_str(&format!(
            r#"<div class="box b{m}" id="n{i}"><span class="in">x</span><img id="im{i}" class="im" width="40" height="20"></div>"#,
            m = i % 4
        ));
    }
    let html = format!(
        r#"<!DOCTYPE html>
        <style>
            .box {{ color: red; padding: 8px; --c: revert; --k: revert; }}
            .b0 {{ color: revert; display: inline; display: revert; }}
            .b1 {{ color: var(--missing, revert); font-size: var(--missing, revert); width: 2em; }}
            .b2 {{ all: revert; }}
            .b3 {{ all: var(--missing, revert); }}
            .im {{ width: revert-layer; height: revert; }}
            .in {{ color: revert-layer; }}
        </style>
        <div id="root" style="color: green; font-size: 20px;">{items}</div>"#
    );

    let single_styles = {
        let mut single = Page::parsed(&html);
        single.recalc();

        // Spot-check expected semantics as well.
        let n0 = single.style("n0");
        assert_eq!(n0.color, GREEN);
        assert_eq!(n0.display, Display::Block);
        let n1 = single.style("n1");
        assert_eq!(n1.color, GREEN);
        assert_eq!(n1.font.size, 20.0);
        assert_eq!(
            n1.box_data.width,
            Size::LengthPercentage(LengthPercentage::Px(40.0))
        );
        let n2 = single.style("n2");
        assert_eq!(n2.color, GREEN);
        assert_eq!(n2.display, Display::Block);
        let n3 = single.style("n3");
        assert_eq!(n3.color, GREEN);
        assert_eq!(n3.display, Display::Block);

        // Confirm `<img id="im0">` width reverted to hint `40px` while height reverted to `auto`.
        let img_computed = single.style("im0");
        assert_eq!(
            img_computed.box_data.width,
            Size::LengthPercentage(LengthPercentage::Px(40.0))
        );
        assert_eq!(img_computed.box_data.height, Size::Auto);
        single.all_styles()
    };

    let parallel_styles = {
        let mut parallel = Page::parsed(&html);
        parallel
            .engine
            .set_pool(Some(std::sync::Arc::new(StylePool::new(4))));
        parallel.engine.set_parallel_threshold_for_testing(8);
        parallel.recalc();
        assert!(parallel.engine.parallel_walks_for_testing() > 0);
        parallel.all_styles()
    };

    // Every element's style must match bit-for-bit between single-threaded and parallel walks.
    assert_eq!(single_styles, parallel_styles);
}
