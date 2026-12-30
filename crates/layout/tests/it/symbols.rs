//! The counter styles that are symbols: a bullet, or a `<summary>`'s
//! triangle, a box with a shape in it. The sizes and places are Chrome
//! 160's.

use std::sync::Arc;

use computed_style::{CounterSymbol, PseudoId};
use gfx::{PointF, RectF};
use layout::{BoxFragment, BoxRole};

use crate::page::{Page, find, r};

/// 20px text, whose ascent is 16px, in lines as high.
const AHEM: &str = "<style>body { margin: 0; font: 20px/1 Ahem }
    ol, ul { margin: 0; padding: 0 100px; width: 200px }</style>";

fn page(html: &str) -> Page {
    let mut page = Page::build(&format!("{AHEM}{html}"));
    page.check();
    page
}

const MARKER: Option<PseudoId> = Some(PseudoId::Marker);

/// The symbols in `view`: each one's shape, where it is.
fn symbols(view: &Arc<BoxFragment>) -> Vec<(CounterSymbol, RectF)> {
    fn collect(fragment: &BoxFragment, origin: PointF, out: &mut Vec<(CounterSymbol, RectF)>) {
        if let Some(symbol) = fragment.symbol {
            assert!(fragment.pseudo.is_some());
            let shape = fragment.object_rect.expect("where it is drawn");
            out.push((symbol, shape.offset(origin.x, origin.y)));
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

/// Whether two are the same, but for what adding floats up leaves.
#[track_caller]
fn assert_symbols(page: &Page, want: &[(CounterSymbol, RectF)]) {
    let got = symbols(&page.view());
    let same = |a: &RectF, b: &RectF| {
        [a.x - b.x, a.y - b.y, a.width - b.width, a.height - b.height]
            .iter()
            .all(|d| d.abs() < 0.001)
    };
    assert!(
        got.len() == want.len()
            && std::iter::zip(&got, want).all(|(a, b)| a.0 == b.0 && same(&a.1, &b.1)),
        "{got:?}, not {want:?}"
    );
}

/// Where the text of the box of `id` starts, or ends in a right-to-left
/// box, on its first line, and how high that line is.
fn text(page: &mut Page, id: &str) -> (f32, f32) {
    let laid = page.lay_out();
    let line = &laid.fragments[id].lines[0];
    let run = line.runs.iter().find(|run| run.pseudo.is_none());
    let (_, start) = run
        .expect("the element's text")
        .glyphs()
        .next()
        .expect("a glyph");
    (start.x + laid.origins[id].x, laid.lines(id)[0].height)
}

/// Outside, a bullet ends 11px before the content box and a triangle 8px,
/// on the first line's baseline; on the other side right to left, where a
/// closed triangle is as far from the text.
#[test]
fn an_outside_markers_symbol() {
    let items = "<li>X<li style='list-style-type: circle'>X
        <li style='list-style-type: square'>X
        <li style='list-style-type: disclosure-open'>X
        <li style='list-style-type: disclosure-closed'>X";
    let page = page(&format!("<ul>{items}</ul><ul dir=rtl>{items}</ul>"));
    use CounterSymbol::*;
    // 13.2 wide, 2.8 under the text's top.
    let of = |x: f32, triangle: f32, y: f32| {
        [
            (Disc, r(x, y + 9.0, 5.0, 5.0)),
            (Circle, r(x, y + 29.0, 5.0, 5.0)),
            (Square, r(x, y + 49.0, 5.0, 5.0)),
            (DisclosureOpen, r(triangle, y + 62.8, 13.2, 13.2)),
            (DisclosureClosed, r(triangle, y + 82.8, 13.2, 13.2)),
        ]
    };
    let mut want = Vec::from(of(100.0 - 17.0, 100.0 - 21.2, 0.0));
    want.extend(of(300.0 + 12.0, 300.0 + 8.0, 100.0));
    assert_symbols(&page, &want);
}

/// Inside, it is at the line's start, with room after it: 1em after a
/// bullet, 0.4em after a triangle.
#[test]
fn an_inside_markers_symbol() {
    let items = |p: &str| {
        format!(
            "<li id={p}a>X<li id={p}b style='list-style-type: disclosure-open'>X
             <li id={p}c style='list-style-type: disclosure-closed'>X"
        )
    };
    let mut page = page(&format!(
        "<ul style='list-style-position: inside'>{}</ul>
         <ul dir=rtl style='list-style-position: inside'>{}</ul>",
        items("l"),
        items("r")
    ));
    use CounterSymbol::*;
    assert_symbols(
        &page,
        &[
            (Disc, r(100.0, 9.0, 5.0, 5.0)),
            (DisclosureOpen, r(100.0, 22.8, 13.2, 13.2)),
            (DisclosureClosed, r(100.0, 42.8, 13.2, 13.2)),
            // Its symbol, 7px wide, ends 1px past the line's start.
            (Disc, r(295.0, 69.0, 5.0, 5.0)),
            (DisclosureOpen, r(286.8, 82.8, 13.2, 13.2)),
            (DisclosureClosed, r(286.8, 102.8, 13.2, 13.2)),
        ],
    );
    let starts = ["la", "lb", "lc", "ra", "rb", "rc"].map(|id| text(&mut page, id).0);
    let want = [126.0, 121.2, 121.2, 254.0, 258.8, 258.8];
    assert!(
        std::iter::zip(starts, want).all(|(a, b)| (a - b).abs() < 0.001),
        "{starts:?}"
    );
}

/// It is of the marker's font, whose line its box is as tall as: as a
/// marker's number is, on the baseline of a line of any height, and pushing
/// down one it is taller than. Nothing in a font of no size.
#[test]
fn a_symbol_is_as_big_as_its_font() {
    let mut page = page(
        "<style>#b::marker { font-size: 60px } #n::marker { font-size: 60px }
           #h::marker { line-height: 60px }</style>
         <ul><li id=b>X<li id=n style='list-style-type: decimal'>X<li id=h>X
           <li id=t style='line-height: 50px'>X<li id=e style='line-height: 30px'>
           <li id=l style='line-height: 0'>X<li style='font-size: 0'>X</ul>",
    );
    use CounterSymbol::*;
    let zero = 52.0 + 52.0 + 40.0 + 50.0 + 30.0;
    assert_symbols(
        &page,
        &[
            // An ascent of 48: 32 of it, 16 wide, 24 down; its line is 48
            // above the baseline and 4 below it.
            (Disc, r(100.0 - 39.0, 24.0, 16.0, 16.0)),
            // 20 over and under its text.
            (Disc, r(83.0, 104.0 + 29.0, 5.0, 5.0)),
            (Disc, r(83.0, 144.0 + 15.0 + 9.0, 5.0, 5.0)),
            (Disc, r(83.0, 194.0 + 5.0 + 9.0, 5.0, 5.0)),
            (Disc, r(83.0, zero - 10.0 + 9.0, 5.0, 5.0)),
            (Disc, r(100.0 - 7.0, zero, 0.0, 0.0)),
        ],
    );
    let heights = ["b", "n", "h", "t", "l"].map(|id| text(&mut page, id).1);
    assert_eq!(heights, [52.0, 52.0, 40.0, 50.0, 0.0]);
    assert_eq!(page.lay_out().rect("e").height, 30.0);
}

/// Each size a bullet has is rounded down; and one in a font of no size
/// takes no room (a pixel less than none in Chrome, whose margin is less).
#[test]
fn a_bullets_sizes_are_whole_pixels() {
    let mut page = page(
        "<ul><li style='font-size: 10px'>X
           <li id=a style='font-size: 0; list-style-position: inside'>             <span id=b style='font-size: 20px'>X</span></ul>",
    );
    let shapes = symbols(&page.view());
    // An ascent of 8: 5 of it, 3 wide, 4 down.
    assert_eq!(
        shapes[0],
        (CounterSymbol::Disc, r(100.0 - 12.0, 4.0, 3.0, 3.0))
    );
    assert_eq!(text(&mut page, "a").0, 100.0);
}

/// A circle's line is half outside its shape, which a line of no height
/// leaves outside its boxes.
#[test]
fn a_circles_line_is_in_its_ink() {
    let page = page("<ul><li style='list-style: circle; line-height: 0'>X</ul>");
    fn symbol(fragment: &BoxFragment) -> Option<&BoxFragment> {
        let children = fragment.children.iter();
        let mut inside = children.filter_map(|child| symbol(&child.fragment));
        fragment.symbol.map(|_| fragment).or_else(|| inside.next())
    }
    let view = page.view();
    let circle = symbol(&view).expect("a marker");
    // 9px down in a line of 20, of which none is left: 10 less.
    assert_eq!(circle.object_rect, Some(r(1.0, -1.0, 5.0, 5.0)));
    assert_eq!((circle.ink.y, circle.ink.bottom()), (-1.5, 4.5));
}

/// The symbol a counter shows in `content`, among text and images: a
/// triangle is a box as wide as it, a bullet a character.
#[test]
fn a_symbol_in_content() {
    let mut page = page(
        "<style>#a::before { content: 'A' counter(c, disclosure-closed) url(10x10.png) '▸' }
           #b { counter-reset: c } #b::before { content: counters(c, 'AB', disclosure-open) }
           #c::before { content: counter(c, disc) }
           #d::marker { content: counter(c, disclosure-closed) }
         </style><div style='counter-reset: c'><div id=a>X</div><div id=b>X</div><div id=c>X</div>
         <ul><li id=d>X</ul></div>",
    );
    use CounterSymbol::*;
    assert_symbols(
        &page,
        &[
            (DisclosureClosed, r(20.0, 2.8, 13.2, 13.2)),
            (DisclosureOpen, r(0.0, 22.8, 13.2, 13.2)),
            (DisclosureOpen, r(53.2, 22.8, 13.2, 13.2)),
            // With no room after it.
            (DisclosureClosed, r(86.8, 62.8, 13.2, 13.2)),
        ],
    );
    // The character after the image is one still, and the bullet.
    assert!((text(&mut page, "a").0 - 63.2).abs() < 0.001);
    assert!((text(&mut page, "b").0 - 66.4).abs() < 0.001);
    assert_eq!(text(&mut page, "c").0, 20.0);
}

/// Its marker's own `content`, or an image that isn't broken, takes its
/// place; and it is made again as the list item's style changes (`check`
/// compares it with a new tree's).
#[test]
fn a_symbol_follows_its_style() {
    let mut page = page(
        "<style>#c::marker { content: 'A' } #n::marker { content: none }</style>
         <ul><li id=a>X<li id=c>X<li id=n>X</ul>",
    );
    let first = |page: &Page| symbols(&page.view()).first().map(|(symbol, _)| *symbol);
    assert_eq!(symbols(&page.view()).len(), 1);
    use CounterSymbol::*;
    for (style, want) in [
        ("list-style-type: square", Some(Square)),
        ("list-style-type: disclosure-closed", Some(DisclosureClosed)),
        (
            "list-style-type: disclosure-open; list-style-position: inside",
            Some(DisclosureOpen),
        ),
        ("list-style-type: decimal", None),
        ("list-style-image: url(20x10.png)", None),
        ("list-style-image: url(failed.png)", Some(Disc)),
        ("list-style-type: none", None),
        ("", Some(Disc)),
        ("font-size: 40px", Some(Disc)),
        ("font-size: 40px; line-height: 2", Some(Disc)),
        ("font-size: 40px; direction: rtl", Some(Disc)),
        ("font-size: 40px; font-family: 'Test Sans'", Some(Disc)),
        ("color: red", Some(Disc)),
    ] {
        page.change(|cx, document| {
            cx.set_attribute(find(cx, document, "a"), "style", style);
        });
        page.check();
        assert_eq!(first(&page), want, "{style}");
    }
}

/// What it is a box of: its list item's marker itself outside, and a box in
/// the marker inside, which only what it shows is told by.
#[test]
fn a_symbols_box_is_its_markers() {
    fn roles(fragment: &BoxFragment, out: &mut Vec<BoxRole>) {
        if fragment.symbol.is_some() {
            assert_eq!(fragment.pseudo, MARKER);
            assert!(fragment.lines.is_empty());
            out.push(fragment.role);
        }
        for child in &fragment.children {
            roles(&child.fragment, out);
        }
    }
    let page = page("<ul><li>X<li style='list-style-position: inside'>X</ul>");
    let mut out = Vec::new();
    roles(&page.view(), &mut out);
    assert_eq!(out, [BoxRole::Other, BoxRole::GeneratedImage]);
}
