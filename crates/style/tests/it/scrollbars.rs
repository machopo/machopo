//! What an element's `::-webkit-scrollbar` rules come to
//! (`ComputedStyle::scrollbars`), as Chrome 159 draws such bars where there
//! are no buttons and no corner: which rules count for which bar, what of
//! them is taken, and when it is worked out again.

use std::sync::Arc;

use computed_style::ComputedStyle;
use dom::{Cx, NodeRef};
use gfx::{
    Color, ScrollbarBarStyle, ScrollbarStyle, ScrollbarThickness as Thickness, ScrollbarThumbStyle,
    SizeF,
};
use style::StylePool;

use crate::{Page, attach_shadow, find, styles};

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 128, 0);
const BLUE: Color = Color::rgb(0, 0, 255);

/// What `css` has the scrollbars of `#a`, a scroller, look like: its
/// `&`s are it.
fn scrollbars(css: &str) -> Option<ScrollbarStyle> {
    let css = css.replace('&', "#a");
    let page = format!("<style>#a {{ overflow: auto }} {css}</style><div id=a class=a></div>");
    styles(&page)["a"].scrollbars().as_deref().copied()
}

fn vertical(css: &str) -> ScrollbarBarStyle {
    scrollbars(css)
        .unwrap_or_else(|| panic!("the browser's own: {css}"))
        .vertical
}

fn horizontal(css: &str) -> ScrollbarBarStyle {
    scrollbars(css).expect("the page's").horizontal
}

fn thumb(css: &str) -> ScrollbarThumbStyle {
    vertical(&format!("&::-webkit-scrollbar {{ width: 8px }} {css}"))
        .thumb
        .unwrap_or_else(|| panic!("the browser's own thumb: {css}"))
}

/// A bar is as thick as its `width` says, a horizontal one as its `height`.
#[test]
fn how_thick_a_bar_is() {
    for (declarations, width) in [
        ("width: 8px", Thickness::Px(8.0)),
        ("width: 30px", Thickness::Px(30.0)),
        ("width: 0", Thickness::None),
        ("width: 10%", Thickness::None),
        ("width: calc(6px + 10%)", Thickness::Px(6.0)),
        ("width: calc(6px - 10px)", Thickness::None),
        ("width: 8px; display: none", Thickness::None),
        ("width: 8px; display: inline", Thickness::Px(8.0)),
        ("width: 8px; visibility: hidden", Thickness::Px(8.0)),
        ("width: 4px; min-width: 9px", Thickness::Px(9.0)),
        ("width: 20px; max-width: 5px", Thickness::Px(5.0)),
        ("width: 20px; max-width: 0", Thickness::None),
        (
            "width: 20px; max-width: 5px; min-width: 7px",
            Thickness::Px(7.0),
        ),
        ("width: auto", Thickness::Auto),
        ("width: fit-content", Thickness::Auto),
        ("background: red", Thickness::Auto),
        ("height: 8px", Thickness::Auto),
    ] {
        let css = format!("&::-webkit-scrollbar {{ {declarations} }}");
        assert_eq!(vertical(&css).thickness, width, "{declarations}");
    }
    let both = "&::-webkit-scrollbar { width: 5px; height: 7px; min-height: 9px }";
    assert_eq!(vertical(both).thickness, Thickness::Px(5.0));
    assert_eq!(horizontal(both).thickness, Thickness::Px(9.0));
    let max = "&::-webkit-scrollbar { width: 5px; height: 7px; max-height: 6px }";
    assert_eq!(vertical(max).thickness, Thickness::Px(5.0));
    assert_eq!(horizontal(max).thickness, Thickness::Px(6.0));
    // A bar that isn't there is the same whatever the rest says.
    assert_eq!(
        vertical("&::-webkit-scrollbar { width: 0; background: red }"),
        ScrollbarBarStyle {
            thickness: Thickness::None,
            ..ScrollbarBarStyle::default()
        }
    );
}

/// The browser's own bars stay unless a rule is for the bar itself, whatever
/// there is for its parts, or for a bar of one direction alone.
#[test]
fn only_a_rule_for_the_bar_replaces_it() {
    for css in [
        "&::-webkit-scrollbar-thumb { background: red }",
        "&::-webkit-scrollbar-track { background: red }",
        "&::-webkit-scrollbar-button { width: 8px }",
        "&::-webkit-scrollbar:vertical { width: 8px }",
        "&::-webkit-scrollbar:horizontal { height: 8px }",
        "&::-webkit-scrollbar:hover { width: 8px }",
        "&::-webkit-scrollbar:enabled { width: 8px }",
        "&::-webkit-scrollbar:not(:vertical) { width: 8px }",
        "&::-webkit-scrollbar:not(:hover) { width: 8px }",
        "&::-webkit-scrollbar:is(:vertical) { width: 8px }",
        "#b::-webkit-scrollbar { width: 8px }",
        "&::-webkit-scrollbar-foo { width: 8px }",
    ] {
        assert_eq!(scrollbars(css), None, "{css}");
    }
    let css = "&::-webkit-scrollbar { background: red }
               &::-webkit-scrollbar:vertical { width: 8px }
               &::-webkit-scrollbar:horizontal { height: 6px }";
    assert_eq!(vertical(css).thickness, Thickness::Px(8.0));
    assert_eq!(horizontal(css).thickness, Thickness::Px(6.0));
    let css = "&::-webkit-scrollbar { background: red }
               &::-webkit-scrollbar:not(:vertical) { width: 8px; height: 6px }";
    assert_eq!(vertical(css).thickness, Thickness::Auto);
    assert_eq!(horizontal(css).thickness, Thickness::Px(6.0));
}

/// `scrollbar-width` and `scrollbar-color` win over the rules, whatever
/// either says; `auto` doesn't.
#[test]
fn the_standard_properties_win() {
    let rules = "&::-webkit-scrollbar { width: 8px }
                 &::-webkit-scrollbar-thumb { background: red }";
    let with = |property: &str| vertical(&format!("{rules} & {{ {property} }}"));
    assert_eq!(with("scrollbar-width: thin").thickness, Thickness::Thin);
    assert_eq!(with("scrollbar-width: thin").thumb, None);
    let colors = with("scrollbar-color: blue green");
    assert_eq!(colors.thickness, Thickness::Auto);
    assert_eq!(colors.thumb, Some(ScrollbarThumbStyle::of_color(BLUE)));
    let auto = with("scrollbar-width: auto; scrollbar-color: auto");
    assert_eq!(auto.thickness, Thickness::Px(8.0));
    // The rules aren't even looked at, then.
    let page = "<style>div { overflow: auto }
                       ::-webkit-scrollbar { width: 8px }
                       #thin { scrollbar-width: thin }</style>
                <div id=thin></div><div id=auto></div>";
    let has = |id: &str| styles(page)[id].rare.webkit_scrollbars.is_some();
    assert!(has("auto") && !has("thin"));
}

/// Which elements have them: scrollers, and the two that give the viewport
/// its own, whether or not they scroll.
#[test]
fn which_elements_have_them() {
    let styles = styles(
        "<html id=html><style>
           ::-webkit-scrollbar { width: 8px }
           div { overflow: visible }
         </style><body id=body>
           <div id=visible></div>
           <div id=hidden style='overflow: hidden'></div>
           <div id=clip style='overflow: clip'></div>
           <div id=scroll style='overflow: scroll'></div>
           <div id=y style='overflow-y: auto'></div>
           <div id=x style='overflow-x: scroll; overflow-y: hidden'></div>
           <div id=none style='overflow: auto; display: none'></div>
           <textarea id=textarea></textarea>
           <select id=list size=3></select>
           <select id=menu></select>",
    );
    let having: Vec<&str> = styles
        .iter()
        .filter(|(_, style)| style.rare.webkit_scrollbars.is_some())
        .map(|(id, _)| &**id)
        .collect();
    assert_eq!(
        having,
        ["body", "html", "list", "scroll", "textarea", "x", "y"]
    );
    let of = |id: &str| -> &ComputedStyle { &styles[id] };
    assert!(ComputedStyle::viewport_scrollbars(of("html"), Some(of("body"))).is_some());
}

/// A thumb: its color, and the ones under the pointer and held by it. One no
/// rule fills isn't seen.
#[test]
fn a_thumbs_colors() {
    let colors = |css: &str| {
        let thumb = thumb(css);
        [thumb.color, thumb.hovered, thumb.active]
    };
    let none = Color::TRANSPARENT;
    for (css, expected) in [
        ("", [none; 3]),
        (
            "&::-webkit-scrollbar-thumb { border-radius: 3px }",
            [none; 3],
        ),
        ("&::-webkit-scrollbar-thumb { background: red }", [RED; 3]),
        (
            "&::-webkit-scrollbar-thumb { background: red; display: none }",
            [none; 3],
        ),
        (
            "&::-webkit-scrollbar-thumb { background: red; visibility: hidden }",
            [none; 3],
        ),
        (
            "&::-webkit-scrollbar-thumb { background: red }
             &::-webkit-scrollbar-thumb:hover { background: green }",
            [RED, GREEN, GREEN],
        ),
        (
            "&::-webkit-scrollbar-thumb { background: red }
             &::-webkit-scrollbar-thumb:hover { background: green }
             &::-webkit-scrollbar-thumb:active { background: blue }",
            [RED, GREEN, BLUE],
        ),
        (
            "&::-webkit-scrollbar-thumb { background: transparent }
             &::-webkit-scrollbar-thumb:hover { background: green }",
            [none, GREEN, GREEN],
        ),
        (
            "&::-webkit-scrollbar-thumb:not(:hover) { background: red }",
            [RED, none, none],
        ),
        (
            "&::-webkit-scrollbar-thumb:is(:hover, :active) { background: red }",
            [none, RED, RED],
        ),
        (
            "&::-webkit-scrollbar-thumb:hover:not(:active) { background: red }",
            [none, RED, none],
        ),
        // What a thumb never is here.
        (
            "&::-webkit-scrollbar-thumb:start { background: red }
             &::-webkit-scrollbar-thumb:end { background: red }
             &::-webkit-scrollbar-thumb:no-button { background: red }
             &::-webkit-scrollbar-thumb:corner-present { background: red }
             &::-webkit-scrollbar-thumb:window-inactive { background: red }
             &::-webkit-scrollbar-thumb:disabled { background: red }
             &::-webkit-scrollbar-thumb:horizontal { background: red }",
            [none; 3],
        ),
        (
            "&::-webkit-scrollbar-thumb:vertical:enabled { background: red }",
            [RED; 3],
        ),
    ] {
        assert_eq!(colors(css), expected, "{css}");
    }
    // The element's own states are its, not the thumb's.
    assert_eq!(
        colors("&:hover::-webkit-scrollbar-thumb { background: red }"),
        [none; 3]
    );
}

/// A thumb filled with what isn't read (an image, a shadow) and no color is
/// the browser's own: it would have none.
#[test]
fn a_thumb_of_an_image_is_the_browsers() {
    for (declarations, own) in [
        ("background: linear-gradient(red, blue)", true),
        ("box-shadow: inset 0 0 6px red", true),
        ("background: linear-gradient(red, blue) red", false),
        ("box-shadow: inset 0 0 6px red; background: red", false),
        (
            "background: linear-gradient(red, blue); display: none",
            false,
        ),
        ("background: none", false),
    ] {
        let css = format!(
            "&::-webkit-scrollbar {{ width: 8px }}
             &::-webkit-scrollbar-thumb {{ {declarations} }}"
        );
        assert_eq!(vertical(&css).thumb.is_none(), own, "{declarations}");
    }
}

/// How far a thumb is rounded, and how much narrower than its bar it is.
#[test]
fn a_thumbs_shape() {
    for (declarations, radius) in [
        ("", 0.0),
        ("border-radius: 4px", 4.0),
        ("border-radius: 4px 1px 1px 1px", 4.0),
        ("border-radius: 50%", f32::MAX),
        ("border-radius: 100%", f32::MAX),
        ("border-radius: 20%", 0.0),
        ("border-radius: 0.5px", 0.5),
    ] {
        let css = format!("&::-webkit-scrollbar-thumb {{ background: red; {declarations} }}");
        assert_eq!(thumb(&css).radius, Some(radius), "{declarations}");
    }
    for (declarations, [across_vertical, across_horizontal]) in [
        ("", [0.0, 0.0]),
        // The background is under a border no one sees.
        ("border: 2px solid transparent", [0.0, 0.0]),
        (
            "border: 2px solid transparent; background-clip: padding-box",
            [4.0, 4.0],
        ),
        (
            "border: 2px solid transparent; background-clip: content-box",
            [4.0, 4.0],
        ),
        (
            "border: 2px solid transparent; background-clip: border-box",
            [0.0, 0.0],
        ),
        ("border: 2px solid white", [4.0, 4.0]),
        (
            "border-style: solid; border-color: white; border-width: 1px 2px 3px 4px",
            [6.0, 4.0],
        ),
        (
            "border: solid white; border-width: 1px 2px 3px 4px; border-left-color: transparent;
             border-top-color: transparent",
            [2.0, 3.0],
        ),
    ] {
        let css = format!(
            "&::-webkit-scrollbar {{ width: 14px; height: 14px }}
             &::-webkit-scrollbar-thumb {{ background: red; {declarations} }}"
        );
        let bars = scrollbars(&css).unwrap();
        let insets = [bars.vertical, bars.horizontal].map(|bar| bar.thumb.unwrap().inset);
        assert_eq!(
            insets,
            [across_vertical, across_horizontal],
            "{declarations}"
        );
    }
}

/// What is behind the thumb: the track's piece, else the track, else the bar
/// itself, as each is under the pointer.
#[test]
fn a_bars_track() {
    for (css, color) in [
        ("&::-webkit-scrollbar { width: 8px }", Color::TRANSPARENT),
        ("&::-webkit-scrollbar { background: red }", RED),
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar:hover { background: green }",
            GREEN,
        ),
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar-track { background: green }",
            GREEN,
        ),
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar-track { border-radius: 3px }",
            RED,
        ),
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar-track { background: green; display: none }",
            RED,
        ),
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar-track:hover { background: green }",
            GREEN,
        ),
        (
            "&::-webkit-scrollbar { width: 8px }
             &::-webkit-scrollbar-track { background: green }
             &::-webkit-scrollbar-track-piece { background: blue }",
            BLUE,
        ),
        // The piece after the thumb is taken, where the pointer isn't.
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar-track-piece:end { background: green }
             &::-webkit-scrollbar-track-piece:start { background: blue }",
            GREEN,
        ),
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar-track-piece:increment:single-button { background: green }
             &::-webkit-scrollbar-track-piece:decrement { background: blue }
             &::-webkit-scrollbar-track-piece:double-button { background: blue }
             &::-webkit-scrollbar-track-piece:hover { background: blue }",
            GREEN,
        ),
        (
            "&::-webkit-scrollbar { background: red }
             &::-webkit-scrollbar-track:end { background: green }
             &::-webkit-scrollbar-button { background: green }
             &::-webkit-scrollbar-corner { background: green }
             &::-webkit-resizer { background: green }",
            RED,
        ),
    ] {
        assert_eq!(vertical(css).track, Some(color), "{css}");
    }
    let css = "&::-webkit-scrollbar { background: red }
               &::-webkit-scrollbar-track:horizontal { background: green }";
    assert_eq!(vertical(css).track, Some(RED));
    assert_eq!(horizontal(css).track, Some(GREEN));
}

/// Each part takes what it inherits, its variables and its font from the
/// element, not from the bar it is in.
#[test]
fn a_part_inherits_from_the_element() {
    let css = "& { color: green; font-size: 20px; --c: red; --w: 6px }
               &::-webkit-scrollbar { width: 0.5em; color: blue; --c: blue }
               &::-webkit-scrollbar-thumb { background: currentcolor; border-radius: var(--w) }
               &::-webkit-scrollbar-track { background: var(--c) }";
    let bar = vertical(css);
    assert_eq!(bar.thickness, Thickness::Px(10.0));
    assert_eq!(bar.thumb.unwrap().color, GREEN);
    assert_eq!(bar.thumb.unwrap().radius, Some(6.0));
    assert_eq!(bar.track, Some(RED));
    let own = "& { --c: red }
               &::-webkit-scrollbar { width: 8px }
               &::-webkit-scrollbar-thumb { --c: green; color: blue; background: var(--c) }
               &::-webkit-scrollbar-track { color: blue; background: currentcolor }";
    assert_eq!(vertical(own).thumb.unwrap().color, GREEN);
    assert_eq!(vertical(own).track, Some(BLUE));
}

/// `rem` is the root element's font size, in its own bars too; `vw` follows
/// the viewport.
#[test]
fn units_of_the_root_and_the_viewport() {
    let mut page = Page::new(
        "<html id=html><style>
           html { font-size: 20px }
           ::-webkit-scrollbar { width: 0.5rem; height: 10vw }
           div { overflow: auto }
         </style><div id=a></div>",
    );
    let bars = |page: &mut Page, id: &str| {
        let bars = page.style(id).scrollbars().unwrap();
        [bars.vertical.thickness, bars.horizontal.thickness]
    };
    for id in ["html", "a"] {
        assert_eq!(bars(&mut page, id)[0], Thickness::Px(10.0), "{id}");
    }
    page.set_viewport(SizeF::new(100.0, 100.0), 1.0);
    page.recalc();
    for id in ["html", "a"] {
        assert_eq!(
            bars(&mut page, id),
            [Thickness::Px(10.0), Thickness::Px(10.0)],
            "{id}"
        );
    }
    page.set_viewport(SizeF::new(50.0, 100.0), 1.0);
    page.recalc();
    for id in ["html", "a"] {
        assert_eq!(
            bars(&mut page, id),
            [Thickness::Px(10.0), Thickness::Px(5.0)],
            "{id}"
        );
    }
}

/// They cascade as any rules do.
#[test]
fn the_cascade() {
    for (css, width) in [
        (
            "&::-webkit-scrollbar { width: 1px } ::-webkit-scrollbar { width: 2px }",
            1.0,
        ),
        (
            "::-webkit-scrollbar { width: 1px } ::-webkit-scrollbar { width: 2px }",
            2.0,
        ),
        (
            "::-webkit-scrollbar { width: 1px !important } &::-webkit-scrollbar { width: 2px }",
            1.0,
        ),
        // A pseudo-class of the bar's counts as one.
        (
            "::-webkit-scrollbar:vertical { width: 1px } ::-webkit-scrollbar { width: 2px }",
            1.0,
        ),
        (
            ".a::-webkit-scrollbar, &::-webkit-scrollbar { width: 1px }
             .a.a::-webkit-scrollbar { width: 2px }",
            1.0,
        ),
        (
            "::-webkit-scrollbar { width: 1px }
             @layer l { &::-webkit-scrollbar { width: 2px } }",
            1.0,
        ),
        (
            "::-webkit-scrollbar { width: 1px }
             @media print { ::-webkit-scrollbar { width: 2px } }
             @supports selector(::-webkit-scrollbar) { ::-webkit-scrollbar { width: 3px } }",
            3.0,
        ),
        // The nearer scope's.
        (
            "@scope (.a) { :scope::-webkit-scrollbar { width: 1px } }
             @scope (body) { .a::-webkit-scrollbar { width: 2px } }",
            1.0,
        ),
        (
            "::-webkit-scrollbar { width: 1px }
             @scope (.b) { .a::-webkit-scrollbar { width: 2px } }",
            1.0,
        ),
    ] {
        let thickness = vertical(css).thickness;
        assert_eq!(thickness, Thickness::Px(width), "{css}");
    }
    // Nested in its element's rule.
    let nested = "<style>.a { overflow: auto; &::-webkit-scrollbar { width: 1px } }</style>
                  <div id=a class=a></div>";
    let bars = styles(nested)["a"].scrollbars().unwrap();
    assert_eq!(bars.vertical.thickness, Thickness::Px(1.0));
}

/// In a shadow tree, its sheets' rules, and the host's `:host` ones under the
/// rules of the tree it is in.
#[test]
fn in_a_shadow_tree() {
    let html = "<style>.out::-webkit-scrollbar { width: 9px }
                       .out::-webkit-scrollbar-thumb { background: red }
                       div { overflow: auto }</style>
                <div id=h class=out></div><div id=plain></div>";
    let shadow = "<style>:host { overflow: auto }
                    :host::-webkit-scrollbar { width: 5px; height: 6px }
                    :host(.out)::-webkit-scrollbar-track { background: green }
                    div::-webkit-scrollbar { width: 4px; height: 4px !important }
                    div { overflow: auto }</style><div id=in class=out></div>";
    let mut page = Page::with_shadows(html, &[("h", shadow), ("plain", "<slot></slot>")]);
    let host = page.style("h").scrollbars().unwrap();
    assert_eq!(host.vertical.thickness, Thickness::Px(9.0));
    assert_eq!(host.horizontal.thickness, Thickness::Px(6.0));
    assert_eq!(host.vertical.thumb.unwrap().color, RED);
    assert_eq!(host.vertical.track, Some(GREEN));
    let inside = page.style("in").scrollbars().unwrap();
    assert_eq!(inside.vertical.thickness, Thickness::Px(4.0));
    assert_eq!(inside.vertical.thumb.unwrap().color, Color::TRANSPARENT);
    assert_eq!(page.style("plain").scrollbars(), None);
}

/// In `@container`, by the containers around the element.
#[test]
fn in_a_container_query() {
    let mut page = Page::new(
        "<style>
           #c { container: c / inline-size }
           #a { overflow: auto }
           @container c (width >= 400px) { #a::-webkit-scrollbar { width: 8px } }
           @container c (width < 400px) { #a::-webkit-scrollbar { width: 1cqw } }
         </style><div id=c><div id=a></div></div>",
    );
    let mut at = |width: f32| {
        let document = page.document.clone();
        page.dom.mutate(|cx| {
            let document = document.get(cx.gc);
            let container = cx.node_id(find(cx, document, "c").unwrap());
            let (engine, token) = (&mut page.engine, &mut page.token);
            engine.recalc_container_subtree(cx, token, document, container, width, None, None);
        });
        page.style("a").scrollbars().unwrap().vertical.thickness
    };
    assert_eq!(at(500.0), Thickness::Px(8.0));
    assert_eq!(at(300.0), Thickness::Px(3.0));
    assert_eq!(at(200.0), Thickness::Px(2.0));
}

fn at<'gc>(cx: &Cx<'_, 'gc>, document: NodeRef<'gc>, id: &str) -> NodeRef<'gc> {
    find(cx, document, id).unwrap_or_else(|| panic!("no #{id}"))
}

/// A change styles again the scrollers whose rules ask it, and no other
/// element: a part's own states are no element's.
#[test]
fn what_styles_them_again() {
    let mut page = Page::new(
        "<body id=body><style>
           div { overflow: auto }
           ::-webkit-scrollbar { width: 8px }
           ::-webkit-scrollbar-thumb { background: red }
           ::-webkit-scrollbar-thumb:hover { background: blue }
           ::-webkit-scrollbar-thumb:not(:active, :window-inactive) { border-radius: 3px }
           #a:hover::-webkit-scrollbar-thumb { background: green }
           .p #c::-webkit-scrollbar { width: 3px }
           #b.x + #c::-webkit-scrollbar-thumb { background: green }
         </style><div id=a></div><div id=b></div><div id=c></div>",
    );
    let thumb = |page: &mut Page, id: &str| {
        let bars = page.style(id).scrollbars().unwrap();
        bars.vertical.thumb.unwrap().color
    };
    let restyled = page.change(|cx, document| {
        cx.set_hover_element(document, Some(at(cx, document, "a")));
    });
    assert_eq!(restyled, ["a"]);
    assert_eq!(thumb(&mut page, "a"), GREEN);
    let restyled = page.change(|cx, document| {
        cx.set_hover_element(document, Some(at(cx, document, "b")));
    });
    assert_eq!(restyled, ["a"]);
    assert_eq!(thumb(&mut page, "a"), RED);
    let restyled = page.change(|cx, document| {
        cx.set_active_element(document, Some(at(cx, document, "b")));
    });
    assert_eq!(restyled, Vec::<String>::new());

    let restyled = page.change_at("body", |cx, body| cx.set_attribute(body, "class", "p"));
    assert!(restyled.contains(&"c".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"a".to_owned()), "{restyled:?}");
    let bars = page.style("c").scrollbars().unwrap();
    assert_eq!(bars.vertical.thickness, Thickness::Px(3.0));

    let restyled = page.change_at("b", |cx, b| cx.set_attribute(b, "class", "x"));
    assert!(restyled.contains(&"c".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"a".to_owned()), "{restyled:?}");
    assert_eq!(thumb(&mut page, "c"), GREEN);

    // A sheet that comes, with its rules' elements alone.
    let restyled = page.change(|cx, document| {
        let style = cx.create_element(document, dom::QualName::html("style"));
        let text = cx.create_text(document, "#a::-webkit-scrollbar:not(.x, :hover) { } #a::-webkit-scrollbar-thumb:enabled { background: blue !important }");
        cx.append_child(style, text).unwrap();
        cx.append_child(at(cx, document, "body"), style).unwrap();
    });
    assert!(restyled.contains(&"a".to_owned()), "{restyled:?}");
    assert!(!restyled.contains(&"b".to_owned()), "{restyled:?}");
    assert_eq!(thumb(&mut page, "a"), BLUE);

    // An element that starts to scroll has them from then on.
    page.change_at("c", |cx, c| {
        cx.set_attribute(c, "style", "overflow: visible")
    });
    assert_eq!(page.style("c").scrollbars(), None);
    page.change_at("c", |cx, c| cx.set_attribute(c, "style", ""));
    assert!(page.style("c").scrollbars().is_some());
}

/// An animated scroller keeps them at each frame.
#[test]
fn through_an_animation() {
    for animated in ["opacity: 0", "font-size: 40px", "width: 10em"] {
        let mut page = Page::timed(&format!(
            "<style>
               @keyframes k {{ from {{ {animated} }} }}
               #t {{ overflow: auto; animation: k 1s linear }}
               #t::-webkit-scrollbar {{ width: 8px }}
             </style><div id=t></div>"
        ));
        for time in [0.0, 250.0, 500.0, 1000.0, 1100.0] {
            page.frame(time);
            let bars = page.style("t").scrollbars();
            let thickness = bars.map(|bars| bars.vertical.thickness);
            assert_eq!(thickness, Some(Thickness::Px(8.0)), "{animated} at {time}");
        }
    }
}

/// The workers' elements have them as the main thread's do, and an element
/// styled again with the same isn't taken for changed.
#[test]
fn of_elements_styled_by_workers() {
    let html = format!(
        "<html id=html><style>
           ::-webkit-scrollbar {{ width: 8px }}
           .s {{ overflow: auto }}
           .p .s::-webkit-scrollbar-thumb {{ background: red }}
           .q .s {{ color: green }}
           .s:nth-child(3n)::-webkit-scrollbar {{ width: 1vw }}
           .same * {{ opacity: 1 }}
           .all *::-webkit-scrollbar-thumb {{ background: blue }}
         </style><body id=body>{}",
        (0..400).fold(String::new(), |html, n| {
            html + &format!("<div id=d{n} class='{}'></div>", ["s", "", "s"][n % 3])
        })
    );
    let run = |workers: bool| {
        let mut page = Page::parsed(&html);
        if workers {
            page.engine.set_pool(Some(Arc::new(StylePool::new(4))));
            page.engine.set_parallel_threshold_for_testing(1);
        }
        let mut all = Vec::new();
        page.set_viewport(SizeF::new(500.0, 100.0), 1.0);
        page.recalc();
        all.push((page.styles(), flagged(&mut page)));
        for class in ["p", "p q", "p", ""] {
            page.change_at("html", |cx, html| cx.set_attribute(html, "class", class));
            all.push((page.styles(), flagged(&mut page)));
        }
        // All of them, by the workers.
        for class in ["same", "all"] {
            let walks = page.engine.parallel_walks_for_testing();
            page.change_at("body", |cx, body| cx.set_attribute(body, "class", class));
            all.push((page.styles(), flagged(&mut page)));
            let more = page.engine.parallel_walks_for_testing() > walks;
            assert_eq!(more, workers, "{class}");
        }
        page.set_viewport(SizeF::new(700.0, 100.0), 1.0);
        page.recalc();
        all.push((page.styles(), flagged(&mut page)));
        assert_eq!(page.engine.parallel_walks_for_testing() > 0, workers);
        all
    };
    let (alone, with_workers) = (run(false), run(true));
    for (step, (one, other)) in alone.iter().zip(&with_workers).enumerate() {
        for (id, style) in &one.0 {
            assert_eq!(style.scrollbars(), other.0[id].scrollbars(), "{step} {id}");
            assert_eq!(style, &other.0[id], "{step} {id}");
        }
        assert_eq!(one.1, other.1, "{step}");
    }
    let bars = with_workers[1].0["d0"].scrollbars().unwrap();
    assert_eq!(bars.vertical.thumb.unwrap().color, RED);
    assert!(with_workers[0].0["body"].scrollbars().is_some());
    assert_eq!(with_workers[0].0["d1"].scrollbars(), None);
    assert!(!with_workers[1].1.contains(&"d1".to_owned()));
    assert_eq!(with_workers[5].1, Vec::<String>::new());
    assert!(with_workers[6].1.contains(&"d0".to_owned()));
    assert!(!with_workers[6].1.contains(&"d1".to_owned()));
}

/// The elements whose style changed since the last call, by id.
fn flagged(page: &mut Page) -> Vec<String> {
    let mut flagged = Vec::new();
    page.with_document(|cx, document| {
        crate::each_element(cx, document, &mut |element| {
            let changed = cx
                .layout_tree_flags(element)
                .contains(dom::LayoutTreeFlags::STYLE_CHANGED);
            if changed && let Some(id) = crate::id_of(cx, element) {
                flagged.push(id);
            }
            cx.clear_layout_tree_flags(element);
        });
    });
    flagged
}

/// A host attached later has its shadow tree's rules.
#[test]
fn a_shadow_tree_that_comes() {
    let mut page = Page::new("<style>#h { overflow: auto }</style><div id=h></div>");
    assert_eq!(page.style("h").scrollbars(), None);
    page.change_at("h", |cx, h| {
        attach_shadow(
            cx,
            h,
            "<style>:host::-webkit-scrollbar { width: 5px }</style>",
        );
    });
    let bars = page.style("h").scrollbars().unwrap();
    assert_eq!(bars.vertical.thickness, Thickness::Px(5.0));
}
