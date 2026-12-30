//! The images that `content` and `list-style-image` show (css-content 3,
//! css-lists 3): boxes among generated text and in list items' markers, and
//! in place of an element. The sizes are Chrome 160's.

use std::sync::Arc;

use computed_style::PseudoId;
use gfx::{PointF, RectF};
use layout::BoxFragment;

use crate::page::{Page, SVG_IMAGE, find, r, raster};

/// Lists as in Chrome's measurements: 20px text, lines 20px high, whose
/// baseline is 16px down.
const AHEM: &str = "<style>body { margin: 0; font: 20px/1 Ahem }
    ol, ul { margin: 0; padding-left: 100px }</style>";

fn page(html: &str) -> Page {
    let mut page = Page::build(&format!("{AHEM}{html}"));
    page.check();
    page
}

/// What a box shows as an image.
#[derive(Debug, Clone, PartialEq)]
enum Shown {
    Raster,
    Svg,
    Gradient,
}

/// The images in `view`, where they are, with the pseudo-element each is of.
fn images(view: &Arc<BoxFragment>) -> Vec<(Shown, Option<PseudoId>, RectF)> {
    fn collect(
        fragment: &BoxFragment,
        origin: PointF,
        out: &mut Vec<(Shown, Option<PseudoId>, RectF)>,
    ) {
        let shown = if fragment.image.is_some() {
            Some(Shown::Raster)
        } else if fragment.svg_image.is_some() {
            assert_eq!(fragment.svg_image, Some(SVG_IMAGE));
            Some(Shown::Svg)
        } else {
            fragment.gradient.is_some().then_some(Shown::Gradient)
        };
        if let Some(shown) = shown {
            let object = fragment.object_rect.expect("where it is drawn");
            out.push((shown, fragment.pseudo, object.offset(origin.x, origin.y)));
        }
        for child in &fragment.children {
            let at = PointF::new(origin.x + child.offset.x, origin.y + child.offset.y);
            collect(&child.fragment, at, out);
        }
    }
    let mut out = Vec::new();
    collect(view, PointF::new(0.0, 0.0), &mut out);
    out
}

/// Their rects alone.
fn rects(page: &Page) -> Vec<RectF> {
    let images = images(&page.view());
    images.into_iter().map(|(_, _, rect)| rect).collect()
}

/// Where the text of the box of `id` starts on its first line, and that
/// line.
fn first_line(page: &mut Page, id: &str) -> (f32, RectF) {
    let laid = page.lay_out();
    let line = &laid.fragments[id].lines[0];
    let run = line.runs.iter().find(|run| run.pseudo.is_none());
    let mut glyphs = run.expect("the element's text").glyphs();
    let (_, start) = glyphs.next().expect("a glyph");
    (start.x + laid.origins[id].x, laid.lines(id)[0])
}

const BEFORE: Option<PseudoId> = Some(PseudoId::Before);
const MARKER: Option<PseudoId> = Some(PseudoId::Marker);

/// An image of `::before`'s `content` is on the line among its text, on the
/// baseline, a box of its own that the pseudo-element's size, border and
/// padding are not.
#[test]
fn images_among_generated_text() {
    let mut page = page(
        "<style>#d::before { content: 'A' url(30x40.png) 'BC' url(10x10.svg); padding: 0 5px }
           #e::after { content: url(30x40.png); display: block; width: 100px; height: 50px }
         </style><div id=d>X</div><div id=e></div>",
    );
    let shown = images(&page.view());
    assert_eq!(
        shown,
        [
            (Shown::Raster, BEFORE, r(25.0, 0.0, 30.0, 40.0)),
            (Shown::Svg, BEFORE, r(95.0, 30.0, 10.0, 10.0)),
            // The baseline of the first line, 40 + 4 under the top.
            (
                Shown::Raster,
                Some(PseudoId::After),
                r(0.0, 44.0, 30.0, 40.0)
            ),
        ]
    );
    // After them, on a line down to the text's descent.
    let (x, line) = first_line(&mut page, "d");
    assert_eq!((x, line.height), (110.0, 44.0));
    assert_eq!(page.lay_out().rect("e").height, 50.0);
}

/// Next to a counter's text, which the counters' pass makes.
#[test]
fn images_among_counters() {
    let mut page = page(
        "<style>#d { counter-increment: c 12 }
           #d::before { content: url(30x10.png) counter(c) url(10x10.png) }
           #m::marker { content: counter(list-item) url(10x10.png) 'x' }</style>
         <div id=d>X</div><ol style='list-style-position: inside'><li>a<li id=m>X</ol>",
    );
    assert_eq!(
        rects(&page),
        [
            r(0.0, 6.0, 30.0, 10.0),
            r(70.0, 6.0, 10.0, 10.0),
            r(120.0, 46.0, 10.0, 10.0)
        ]
    );
    assert_eq!(first_line(&mut page, "d").0, 80.0);
    assert_eq!(first_line(&mut page, "m").0, 150.0);
}

/// The image goes where the pseudo-element's content does: straight into
/// the element's with `display: contents`, in an anonymous item of a flex
/// container.
#[test]
fn images_by_the_display_of_a_pseudo_element() {
    let page = page(
        "<style>#c::before { content: url(30x10.png); display: contents }
           #f::before { content: url(30x10.png) 'A' url(30x10.png); display: flex }
           #n::before { content: url(30x10.png); display: none }</style>
         <div id=c></div><div id=f></div><div id=n></div>",
    );
    assert_eq!(
        rects(&page),
        [
            r(0.0, 6.0, 30.0, 10.0),
            r(0.0, 26.0, 30.0, 10.0),
            r(50.0, 26.0, 30.0, 10.0)
        ]
    );
}

/// A gradient has no size: in a pseudo-element it fills the block it is in,
/// as high as that is set to be.
#[test]
fn a_generated_gradient_fills_its_block() {
    let page = page(
        "<style>div { width: 100px } div::before { content: linear-gradient(red, blue) }
           #own::before { display: block; width: 50px; height: 20px }</style>
         <div id=auto></div><div id=high style='height: 60px'></div><div id=own></div>",
    );
    // The text's descent is under the baseline.
    assert_eq!(
        images(&page.view()),
        [
            (Shown::Gradient, BEFORE, r(0.0, 16.0, 100.0, 0.0)),
            (Shown::Gradient, BEFORE, r(0.0, 20.0, 100.0, 60.0)),
            (Shown::Gradient, BEFORE, r(0.0, 80.0, 50.0, 20.0)),
        ]
    );
}

/// An `image-set()`'s is as many times smaller as its resolution says, and
/// another once the page is shown at another scale.
#[test]
fn an_image_set_follows_the_device_scale_factor() {
    let set = "image-set(url(30x10.png) 1x, url(80x40.png) 2x, url(90x60.svg) 3x)";
    // Each in a page without the others, which would have it made again.
    for html in [
        format!("<style>#d::before {{ content: {set} }}</style><div id=d></div>"),
        format!("<div style='content: {set}'></div>"),
        format!("<ul><li style='list-style-image: {set}'>X</ul>"),
    ] {
        let mut page = page(&html);
        let sizes = |page: &Page| -> Vec<(f32, f32)> {
            let rects = rects(page);
            rects.iter().map(|r| (r.width, r.height)).collect()
        };
        assert_eq!(sizes(&page), [(30.0, 10.0)], "{html}");
        page.device_scale_factor = 2.0;
        page.engine.set_viewport(page.viewport, 2.0);
        let update = page.update();
        assert!(update.full, "{html}");
        assert_eq!(sizes(&page), [(40.0, 20.0)], "{html}");
        page.device_scale_factor = 3.0;
        page.engine.set_viewport(page.viewport, 3.0);
        page.update();
        assert_eq!(sizes(&page), [(30.0, 20.0)], "{html}");
        // Made again for it once.
        assert!(!page.update().full, "{html}");
    }
}

/// Without an `image-set()`, another scale makes no box again.
#[test]
fn another_scale_makes_no_box_again_without_an_image_set() {
    let mut page = page(
        "<style>#d::before { content: url(30x10.png) }</style><div id=d></div>
         <ul><li style='list-style-image: url(30x10.png)'>X</ul>",
    );
    page.device_scale_factor = 2.0;
    assert_eq!(page.update().built, 0);
    // One that comes to show one later does then.
    page.change(|cx, document| {
        let d = find(cx, document, "d");
        cx.set_attribute(d, "style", "content: image-set(url(80x40.png) 2x)");
    });
    assert_eq!(rects(&page)[0], r(0.0, 0.0, 40.0, 20.0));
    page.device_scale_factor = 1.0;
    assert!(page.update().full);
}

/// An image is a box of no size while it loads, and once it failed.
#[test]
fn images_that_are_not_there() {
    let mut page = page(
        "<style>#d::before { content: url(loading.png) 'A' }
           #f::before { content: url(failed.png) 'A' }</style>
         <div id=d>X</div><div id=f>X</div><div id=e style='content: url(loading.png)'>X</div>
         <div id=g style='content: url(failed.png)'>X</div>",
    );
    assert_eq!(images(&page.view()), []);
    for id in ["d", "f"] {
        assert_eq!(first_line(&mut page, id).0, 20.0, "{id}");
    }
    let laid = page.lay_out();
    for id in ["e", "g"] {
        assert_eq!(laid.rect(id).height, 0.0, "{id}");
        assert!(laid.fragments[id].lines.is_empty(), "{id}");
    }
    // It comes: the boxes that show it are made again.
    page.images["loading.png"].settle(Some(raster(30, 10)));
    page.change(|cx, document| {
        cx.set_pseudo_styles_changed(find(cx, document, "d"));
        cx.set_needs_reattach(find(cx, document, "e"));
    });
    assert_eq!(first_line(&mut page, "d").0, 50.0);
    let laid = page.lay_out();
    assert_eq!(laid.rect("e").size(), gfx::SizeF::new(30.0, 10.0));
}

/// An element whose `content` is one image is replaced by it: its children
/// and pseudo-elements have no boxes, and the counters in it don't count.
#[test]
fn an_image_replaces_an_element() {
    let mut page = page(
        "<style>#s { content: url(30x10.png) } #s::before { content: 'ABC' }
           #b { content: url(30x10.png) / 'alt'; width: 60px } body { counter-reset: c }
           i { counter-increment: c 10 } #c::before { content: counter(c) }</style>
         <div>X<span id=s><b id=in>XX</b><i></i></span>X</div><div id=b>XX<p id=p>X</p></div>
         <div id=c>X</div><p id=two style='content: url(30x10.png) url(30x10.png)'>X</p>
         <p id=text style='content: \"abc\"'>X</p>",
    );
    assert_eq!(
        images(&page.view()),
        [
            // On the line, inline as it is.
            (Shown::Raster, None, r(20.0, 6.0, 30.0, 10.0)),
            // The other size follows the ratio.
            (Shown::Raster, None, r(0.0, 20.0, 60.0, 20.0)),
        ]
    );
    let laid = page.lay_out();
    assert_eq!(laid.rects.get("in"), None);
    assert_eq!(laid.rects.get("p"), None);
    // The counter is 0, one figure.
    assert_eq!(first_line(&mut page, "c").0, 20.0);
    // Not by more than one, nor by text, which do nothing.
    for id in ["two", "text"] {
        assert_eq!(laid.lines(id)[0].width, 20.0, "{id}");
    }
}

/// A gradient that replaces an element is as big as the style says.
#[test]
fn a_gradient_replaces_an_element() {
    let page = page(
        "<style>div { content: linear-gradient(red, blue) }</style><div style='width: 50px'></div>
         <div style='width: 50px; height: 30px'></div><div style='height: 10px'></div>",
    );
    assert_eq!(
        images(&page.view()),
        [
            (Shown::Gradient, None, r(0.0, 0.0, 50.0, 0.0)),
            (Shown::Gradient, None, r(0.0, 0.0, 50.0, 30.0)),
            (Shown::Gradient, None, r(0.0, 30.0, 0.0, 10.0)),
        ]
    );
}

/// The box of a pseudo-element is its own, not an image's in it: an inline
/// one has none (`getComputedStyle` then has no used size to give).
#[test]
fn a_pseudo_elements_box_is_not_its_image() {
    let mut page = page(
        "<style>#i::before, #b::before { content: url(30x10.png) }
           #b::before { display: block; width: 50px }</style><div id=i></div><div id=b></div>",
    );
    let laid = page.lay_out();
    let size = |id: &str| {
        let quads = layout::pseudo_box_quads(
            &laid.view,
            PointF::new(0.0, 0.0),
            &Default::default(),
            &Default::default(),
            laid.node(id),
            BEFORE,
        );
        let border = quads.expect("a box").border;
        (border[2].x - border[0].x, border[2].y - border[0].y)
    };
    // The inline box: the text's height, not the image's.
    assert_eq!(size("i"), (30.0, 20.0));
    assert_eq!(size("b"), (50.0, 20.0));
}

/// Whatever its `display`: neither a table part nor a list item with a
/// marker; `display: contents` and a table's column have no box to replace.
#[test]
fn a_replaced_element_of_any_display() {
    for display in [
        "block",
        "inline-block",
        "flex",
        "grid",
        "list-item",
        "table",
        "table-cell",
        "table-row",
        "table-caption",
        "inline-table",
        "flow-root",
    ] {
        let page = page(&format!(
            "<div id=d style='content: url(30x10.png); display: {display}; margin-left: 60px'>X</div>"
        ));
        let rects = rects(&page);
        assert_eq!(rects.len(), 1, "{display}");
        assert_eq!((rects[0].width, rects[0].height), (30.0, 10.0), "{display}");
        fn marker(fragment: &BoxFragment) -> bool {
            fragment.pseudo == MARKER || fragment.children.iter().any(|c| marker(&c.fragment))
        }
        assert!(!marker(&page.view()), "{display}");
    }
    let mut page = page(
        "<style>body { counter-reset: c } i { counter-increment: c 10 }
           #c::before { content: counter(c) }</style>
         <p id=p><b style='content: url(30x10.png); display: contents'>XX<i></i></b></p>
         <table><col style='content: url(30x10.png)'><tr><td>X</table><div id=c>X</div>",
    );
    assert_eq!(images(&page.view()), []);
    // Its children are there, and count.
    assert_eq!(first_line(&mut page, "p").1.width, 40.0);
    assert_eq!(first_line(&mut page, "c").0, 40.0);
}

/// An element in the top layer is shown in one that `content` doesn't
/// replace, for want of a box, and not in one that it does.
#[test]
fn the_top_layer_in_a_replaced_element() {
    for (display, shown) in [("contents", true), ("block", false)] {
        let mut page = page(&format!(
            "<div style='content: url(30x10.png); display: {display}'><b id=b>X</b></div>"
        ));
        page.change(|cx, document| {
            cx.add_to_top_layer(document, find(cx, document, "b"));
        });
        let on_top = page.view().top_layer.iter().any(|b| b.pseudo.is_none());
        assert_eq!(on_top, shown, "{display}");
    }
}

/// Not an element that is a box of its own kind whatever its style.
#[test]
fn elements_that_no_image_replaces() {
    let shown = |html: &str| images(&page(html).view()).len();
    let tags = "input textarea select button progress meter canvas iframe audio fieldset object";
    for tag in tags.split(' ') {
        let html = format!("<{tag} style='content: url(30x10.png)'></{tag}>");
        assert_eq!(shown(&html), 0, "{tag}");
    }
    let svg = "<svg style='content: url(30x10.png)'><rect width=10 height=10 /></svg>";
    assert_eq!(shown(svg), 0);
    // But these.
    for tag in [
        "details", "summary", "legend", "label", "br", "q", "video", "img",
    ] {
        let html = format!("<{tag} style='content: url(30x10.png)'>x");
        assert_eq!(shown(&html), 1, "{tag}");
    }
}

/// `content` coming to be an image, another, or none, on an element:
/// checked against building it all again, as every update is.
#[test]
fn content_changes_what_replaces_an_element() {
    let mut page = page("<ul><li id=e>XX<b>X</b><li>X</ul><div>X<span id=s>XX</span></div>");
    for (content, shown) in [
        ("url(30x10.png)", 2),
        ("url(50x10.png)", 2),
        ("linear-gradient(red, blue)", 2),
        ("normal", 0),
        ("url(30x10.png)", 2),
        ("url(30x10.png) 'x'", 0),
    ] {
        page.change(|cx, document| {
            for id in ["e", "s"] {
                let style = format!("content: {content}; width: 30px");
                cx.set_attribute(find(cx, document, id), "style", &style);
            }
        });
        assert_eq!(images(&page.view()).len(), shown, "{content}");
    }
}

/// Another `list-style-image`, which only the list has, makes its items'
/// markers again.
#[test]
fn list_style_image_changes_the_markers() {
    let mut page =
        page("<ul id=u style='width: 200px'><li>X<li style='list-style-position: inside'>X</ul>");
    for (image, widths) in [
        ("url(40x10.png)", vec![40.0, 40.0]),
        ("url(20x10.png)", vec![20.0, 20.0]),
        ("none", vec![]),
        ("url(40x10.png)", vec![40.0, 40.0]),
    ] {
        page.change(|cx, document| {
            let style = format!("width: 200px; list-style-image: {image}");
            cx.set_attribute(find(cx, document, "u"), "style", &style);
        });
        let shown: Vec<f32> = rects(&page).iter().map(|r| r.width).collect();
        assert_eq!(shown, widths, "{image}");
    }
}

/// An outside marker's image ends 7px before the content box, on the first
/// line's baseline; an inside one's is at the start of the line, 7px before
/// the text. On the other side right to left.
#[test]
fn a_marker_shows_its_image() {
    let mut page = page(
        "<ul style='width: 200px'><li id=o style='list-style-image: url(40x10.png)'>X
           <li id=i style='list-style: inside url(40x10.svg)'>X</ul>
         <ul style='width: 200px; padding: 0 100px 0 0' dir=rtl>
           <li id=ro style='list-style-image: url(40x10.png)'>X
           <li id=ri style='list-style: inside url(40x10.png)'>X</ul>",
    );
    let shown = images(&page.view());
    assert_eq!(
        shown,
        [
            (Shown::Raster, MARKER, r(53.0, 6.0, 40.0, 10.0)),
            (Shown::Svg, MARKER, r(100.0, 26.0, 40.0, 10.0)),
            (Shown::Raster, MARKER, r(207.0, 46.0, 40.0, 10.0)),
            (Shown::Raster, MARKER, r(160.0, 66.0, 40.0, 10.0)),
        ]
    );
    let start = |page: &mut Page, id| first_line(page, id).0;
    assert_eq!(start(&mut page, "o"), 100.0);
    assert_eq!(start(&mut page, "i"), 147.0);
    assert_eq!(start(&mut page, "ro"), 180.0);
    assert_eq!(start(&mut page, "ri"), 133.0);
}

/// An image with no size of its own, or without one side of it, is as if in
/// a square of half the marker's font's ascent.
#[test]
fn a_markers_image_has_a_default_size() {
    let size = |image: &str| {
        let page = page(&format!("<ul><li style='list-style-image: {image}'>X</ul>"));
        let rects = rects(&page);
        assert_eq!(rects.len(), 1, "{image}");
        (rects[0].width, rects[0].height)
    };
    assert_eq!(size("linear-gradient(red, blue)"), (8.0, 8.0));
    assert_eq!(size("url(none.svg)"), (8.0, 8.0));
    assert_eq!(size("url(2.svg)"), (8.0, 4.0));
    assert_eq!(size("url(24x0.svg)"), (24.0, 8.0));
    assert_eq!(size("url(0x24.svg)"), (8.0, 24.0));
    // Its own font's.
    let page = page(
        "<style>li::marker { font-size: 40px }</style>
         <ul><li style='list-style-image: linear-gradient(red, blue)'>X</ul>",
    );
    let rect = rects(&page)[0];
    assert_eq!((rect.width, rect.height), (16.0, 16.0));
}

/// While its image loads, a marker is only the room after it, and it is its
/// number or bullet again once it failed; nothing with no type.
#[test]
fn a_marker_whose_image_is_not_there() {
    let mut page = page(
        "<ol style='list-style-position: inside'><li id=l style='list-style-image: url(loading.png)'>X
           <li id=f style='list-style-image: url(failed.png)'>X
           <li id=n style='list-style: none url(failed.png) inside'>X
           <li id=s style='list-style-image: image-set(url(1x1.png) type(\"image/nope\"))'>X</ol>",
    );
    // `2. `, as wide as three letters.
    let starts = |page: &mut Page| ["l", "f", "n", "s"].map(|id| first_line(page, id).0);
    assert_eq!(starts(&mut page), [107.0, 160.0, 100.0, 115.0]);
    assert_eq!(images(&page.view()), []);
    page.images["loading.png"].settle(None);
    page.change(|cx, document| cx.set_pseudo_styles_changed(find(cx, document, "l")));
    assert_eq!(starts(&mut page)[0], 160.0);
}

/// `::marker`'s own `content` goes before the image; an image in it has no
/// room after it.
#[test]
fn a_markers_content_goes_before_its_image() {
    let mut page = page(
        "<style>#c::marker { content: url(30x10.png) } #t::marker { content: 'A' }
           #n::marker { content: none }</style>
         <ul style='list-style: inside url(40x10.png)'><li id=c>X<li id=t>X<li id=n>X</ul>",
    );
    assert_eq!(rects(&page), [r(100.0, 6.0, 30.0, 10.0)]);
    let starts = ["c", "t", "n"].map(|id| first_line(&mut page, id).0);
    assert_eq!(starts, [130.0, 120.0, 100.0]);
}

/// The items after one with an image are numbered on, and one whose image
/// goes is its number again.
#[test]
fn an_image_takes_no_number() {
    let mut page = page(
        "<ol style='list-style-position: inside'><li id=a style='list-style-image: url(30x10.png)'>X
         <li id=b>X</ol>",
    );
    let text = |page: &Page, id| {
        page.tree
            .counter_text_for_testing(page.id(id), PseudoId::Marker)
    };
    assert_eq!(text(&page, "b").as_deref(), Some("2. "));
    for (style, start) in [
        ("", 160.0),
        ("list-style-image: url(20x10.png)", 127.0),
        ("list-style-image: url(60x10.png)", 167.0),
        (
            "list-style-image: url(60x10.png); list-style-type: none",
            167.0,
        ),
        (
            "list-style-position: outside; list-style-image: url(20x10.png)",
            100.0,
        ),
    ] {
        page.change(|cx, document| {
            cx.set_attribute(find(cx, document, "a"), "style", style);
        });
        assert_eq!(first_line(&mut page, "a").0, start, "{style}");
    }
}

/// An image taller than the first line of an outside marker's list item
/// pushes the line down, no other; so does one of its `content`, and text
/// of a larger font.
#[test]
fn a_tall_marker_pushes_the_first_line_down() {
    let mut page = page(
        "<style>#c::marker { content: url(10x60.png) } #t::marker { content: 'A'; font-size: 60px }
         </style><ul><li id=o style='list-style-image: url(10x60.png)'>X<br>X
           <li id=e style='list-style-image: url(10x60.png)'><li id=c>X<li id=t>X
           <li id=s style='list-style-image: url(10x60.png); line-height: 100px'>X</ul>",
    );
    let laid = page.lay_out();
    let heights = |id: &str| -> Vec<f32> { laid.lines(id).iter().map(|l| l.height).collect() };
    // 60 above the baseline, 4 below it.
    assert_eq!(heights("o"), [64.0, 20.0]);
    assert_eq!(laid.rect("o").height, 84.0);
    assert_eq!(laid.rect("e").height, 64.0);
    assert_eq!(heights("c"), [64.0]);
    // 48 above it.
    assert_eq!(heights("t"), [52.0]);
    // One that is taller already: (100 - 20) / 2 + 16 above it, less than
    // 60, so 4 lower.
    assert_eq!(heights("s"), [104.0]);
    // Its image gone, or smaller, the line is as before.
    for (image, first) in [
        ("url(10x10.png)", 20.0),
        ("url(10x30.png)", 34.0),
        ("none", 20.0),
    ] {
        page.change(|cx, document| {
            let style = format!("list-style-image: {image}");
            cx.set_attribute(find(cx, document, "o"), "style", &style);
        });
        assert_eq!(page.lay_out().lines("o")[0].height, first, "{image}");
    }
}
