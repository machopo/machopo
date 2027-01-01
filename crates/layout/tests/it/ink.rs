//! Box fragments' ink: where they and what is in them paint, from their
//! border box's origin, kept as they are made.

use crate::page::{BASE_URL, Page, find, lay_out, r, raster};

const PAGE: &str = "<style>html, body { margin: 0 }</style>";

/// A box's ink is its border box with its outer shadows (moved, spread and
/// blurred by three standard deviations, half the radius each) and its
/// outline (`outline-offset` and its width out, a focus ring's 3px for
/// `auto`; turned inside out, twice its width around the middle); an inset
/// shadow is inside it, and one a negative spread empties isn't drawn,
/// however blurred.
#[test]
fn a_boxs_ink_is_its_border_box_shadows_and_outline() {
    let laid = lay_out(&format!(
        "{PAGE}<style>div {{ width: 100px; height: 50px }}</style>\
         <div id=plain></div>\
         <div id=shadow style='box-shadow: 10px 5px 4px 2px red'></div>\
         <div id=inset style='box-shadow: inset 0 0 30px 20px red'></div>\
         <div id=outline style='outline: 5px solid; outline-offset: 3px'></div>\
         <div id=ring style='outline: auto; outline-offset: 1px'></div>\
         <div id=inside-out style='width: 10px; height: 10px; outline: 20px solid; \
         outline-offset: -30px'></div>\
         <div id=gone style='box-shadow: 0 0 60px -60px red'></div>"
    ));
    let ink = |id| laid.fragment(id).ink;
    assert_eq!(ink("plain"), r(0.0, 0.0, 100.0, 50.0));
    // Moved 10 and 5 to (10, 5, 100, 50), spread 2, blurred 6.
    assert_eq!(ink("shadow"), r(0.0, -3.0, 118.0, 66.0));
    assert_eq!(ink("inset"), r(0.0, 0.0, 100.0, 50.0));
    assert_eq!(ink("outline"), r(-8.0, -8.0, 116.0, 66.0));
    assert_eq!(ink("ring"), r(-4.0, -4.0, 108.0, 58.0));
    assert_eq!(ink("inside-out"), r(-15.0, -15.0, 40.0, 40.0));
    assert_eq!(ink("gone"), r(0.0, 0.0, 100.0, 50.0));
}

/// A box takes in its children's ink where they are, a float's and one's
/// that overflows it too; not a stacked child's (a positioned one, a
/// stacking context), which paints in its stacking context's order and is
/// tested with its own, nor one's that layout hides (a row
/// `visibility: collapse` collapses).
#[test]
fn a_box_takes_in_its_childrens_ink_but_a_stacked_ones() {
    let laid = lay_out(&format!(
        "{PAGE}<style>#parent div {{ width: 100px; height: 20px }}</style>\
         <div id=parent style='width: 100px; height: 50px; padding: 10px'>\
           <div id=child style='margin-left: -30px; outline: 2px solid'></div>\
           <div style='float: left; width: 20px; margin-top: 60px'></div>\
           <div style='position: relative; left: 500px'></div>\
           <div style='margin-left: 500px; opacity: 0.5'></div>\
           <div style='margin-left: 500px; transform: scale(2)'></div>\
         </div>\
         <table id=table style='border-spacing: 0'>\
           <tr><td style='padding: 0; width: 10px; height: 10px'></td></tr>\
           <tr style='visibility: collapse'><td style='padding: 0'>\
           <div style='width: 10px; height: 10px; box-shadow: 0 500px red'></div></td></tr>\
         </table>"
    ));
    // The child's outline (-2, -2, 104, 24) at (-20, 10), the float at
    // (10, 90) for 20 × 20, around the parent's 120 × 70.
    assert_eq!(laid.fragment("child").ink, r(-2.0, -2.0, 104.0, 24.0));
    assert_eq!(laid.fragment("parent").ink, r(-22.0, 0.0, 142.0, 110.0));
    let table = laid.fragment("table");
    assert_eq!(table.ink, r(0.0, 0.0, table.size.width, table.size.height));
}

/// A box that clips what is in it takes that in where it shows: nothing
/// past its border box with `overflow: hidden` or `contain: paint`, past
/// it only on the axis `overflow: clip` leaves `visible`.
#[test]
fn a_clipping_boxs_ink_takes_in_its_content_where_it_shows() {
    let laid = lay_out(&format!(
        "{PAGE}<style>.clips {{ width: 100px; height: 50px; border: 5px solid }}\
         .big {{ width: 300px; height: 300px; margin: -40px }}</style>\
         <div id=hidden class=clips style='overflow: hidden'><div class=big></div></div>\
         <div id=clip-x class=clips style='overflow-x: clip'><div class=big></div></div>\
         <div id=clip-y class=clips style='overflow-y: clip'><div class=big></div></div>\
         <div id=contained class=clips style='contain: paint'><div class=big></div></div>"
    ));
    assert_eq!(laid.fragment("hidden").ink, r(0.0, 0.0, 110.0, 60.0));
    assert_eq!(laid.fragment("contained").ink, r(0.0, 0.0, 110.0, 60.0));
    // The child is at (-35, -35) for 300 × 300.
    assert_eq!(laid.fragment("clip-x").ink, r(0.0, -35.0, 110.0, 300.0));
    assert_eq!(laid.fragment("clip-y").ink, r(-35.0, 0.0, 300.0, 60.0));
}

/// With an `overflow-clip-margin`, as far as it clips, where that is past its
/// border box; the margin of a box that clips one axis, or scrolls, does
/// nothing.
#[test]
fn a_clip_margin_takes_a_boxs_ink_past_it() {
    let ink = |style: &str| {
        let laid = lay_out(&format!(
            "{PAGE}<div id=a style='width: 100px; height: 50px; border: 5px solid; padding: 10px;
             {style}'><div style='width: 300px; height: 300px; margin: -60px'></div></div>"
        ));
        laid.fragment("a").ink
    };
    let border_box = r(0.0, 0.0, 130.0, 80.0);
    // From the padding box (5, 5, 120, 70); the child is at (-45, -45).
    let margin = "overflow-clip-margin:";
    let clip = |value: &str| ink(&format!("overflow: clip; {margin} {value}"));
    assert_eq!(clip("20px"), r(-15.0, -15.0, 160.0, 110.0));
    assert_eq!(clip("border-box 20px"), r(-20.0, -20.0, 170.0, 120.0));
    assert_eq!(clip("content-box 20px"), r(-5.0, -5.0, 140.0, 90.0));
    assert_eq!(clip("3px"), border_box);
    assert_eq!(clip("-20px"), border_box);
    assert_eq!(clip("1000px"), r(-45.0, -45.0, 300.0, 300.0));
    let paint = ink(&format!("contain: paint; {margin} 20px"));
    assert_eq!(paint, r(-15.0, -15.0, 160.0, 110.0));
    assert_eq!(ink(&format!("overflow: hidden; {margin} 20px")), border_box);
    let one = ink(&format!("overflow-x: clip; {margin} 20px"));
    assert_eq!(one, r(0.0, -45.0, 130.0, 300.0));
}

/// A line's ink, in its block's: its text's (`TextFragment::ink`, where
/// its run is), its decorations' (a line's place from its font,
/// `text-underline-offset`, its thickness), its shadows', and where a
/// selection over its text draws: as tall as the line, and over the
/// glyphs `text-overflow` hides.
#[test]
fn a_lines_ink_is_its_texts_with_decorations_shadows_and_selection() {
    let laid = lay_out(&format!(
        "{PAGE}<style>div {{ font: 20px/1 Ahem; width: 200px }}</style>\
         <div id=plain>XX</div>\
         <div id=shadow style='text-shadow: 10px 300px 4px'>XX</div>\
         <div id=stroke style='-webkit-text-stroke: 10px; text-shadow: 10px 300px 4px'>XX</div>\
         <div id=under style='text-decoration: underline; text-underline-offset: 100px'>XX</div>\
         <div id=over style='text-decoration: overline wavy; text-decoration-thickness: 4px'>\
         XX</div>\
         <div id=tall style='line-height: 100px; height: 20px'>XX</div>\
         <div id=spaces style='white-space: pre; text-indent: -100px; width: 50px'>     X</div>\
         <div id=cut style='direction: rtl; width: 50px; white-space: nowrap; overflow-y: clip; \
         text-overflow: ellipsis'>XXXXXXXX</div>"
    ));
    let ink = |id| laid.fragment(id).ink;
    assert_eq!(ink("plain"), r(0.0, 0.0, 200.0, 20.0));
    // The text box (0, 0, 40, 20) moved 10 and 300, blurred 6.
    assert_eq!(ink("shadow"), r(0.0, 0.0, 200.0, 326.0));
    // The stroke 5px past the glyphs, 20px where a miter may go; its
    // shadow is the fill's.
    assert_eq!(ink("stroke"), r(-20.0, -20.0, 220.0, 346.0));
    // 2px thick (a tenth of the font), its top the ascent (16) and the
    // offset below the text's top.
    assert_eq!(ink("under"), r(0.0, 0.0, 200.0, 118.0));
    // A wave 4px thick, its middle 5px above an overline's top (4px above
    // the text) and half a pixel down: as high as 3 × 13.5 × 0.096225 + 2.
    let over = ink("over");
    let wave = 3.0 * 13.5 * 0.096_225 + 2.0;
    assert!((over.y - (-8.5 - wave)).abs() < 1e-4, "{over:?}");
    assert_eq!((over.x, over.width, over.bottom()), (0.0, 200.0, 20.0));
    // The line is 100px tall, its text in the middle of it: a selection
    // from the line's top to its bottom over the text's advance.
    assert_eq!(ink("tall"), r(0.0, 0.0, 200.0, 100.0));
    // The run from -100, its text box over the spaces past the box's
    // left; the X's glyph at 0.
    assert_eq!(ink("spaces"), r(-100.0, 0.0, 150.0, 20.0));
    // Truncated on its left, the run from -110: a selection over it draws
    // over the glyphs `text-overflow` hides too, there past the box as
    // `overflow-x` doesn't clip. Its line's end box from 50 to 70.
    assert_eq!(ink("cut"), r(-110.0, 0.0, 180.0, 20.0));
}

/// An inline element's part of a line is in its block's ink as a box's
/// own: its border box (its padding reaching past the line), its outer
/// shadows and its outline.
#[test]
fn an_inline_elements_box_is_in_its_blocks_ink() {
    let laid = lay_out(&format!(
        "{PAGE}<div id=d style='font: 20px/1 Ahem; width: 200px'>X<span \
         style='padding: 30px; outline: 2px solid'>X</span></div>"
    ));
    // The span from 20 to 100 across, -30 to 50 down; its outline 2px out.
    assert_eq!(laid.fragment("d").ink, r(0.0, -32.0, 200.0, 84.0));
}

/// A `filter` that moves pixels grows the ink by as far as it draws: three
/// standard deviations of a blur, a drop shadow's offset (the larger) and
/// blur; one that changes colors doesn't.
#[test]
fn a_filter_grows_the_ink_by_its_reach() {
    let laid = lay_out(&format!(
        "{PAGE}<style>div {{ width: 100px; height: 50px }}</style>\
         <div id=blur style='filter: blur(5px)'></div>\
         <div id=drop style='filter: drop-shadow(10px 4px 2px red)'></div>\
         <div id=both style='filter: blur(1px) drop-shadow(0 2px 0 red)'></div>\
         <div id=gray style='filter: grayscale(1)'></div>\
         <div id=empty style='width: 0; height: 0; filter: blur(5px)'></div>"
    ));
    let ink = |id| laid.fragment(id).ink;
    assert_eq!(ink("blur"), r(-15.0, -15.0, 130.0, 80.0));
    assert_eq!(ink("drop"), r(-13.0, -13.0, 126.0, 76.0));
    assert_eq!(ink("both"), r(-5.0, -5.0, 110.0, 60.0));
    assert_eq!(ink("gray"), r(0.0, 0.0, 100.0, 50.0));
    assert_eq!(ink("empty"), r(0.0, 0.0, 0.0, 0.0));
}

/// An `<svg>` that doesn't clip (as Font Awesome's icons) takes in where
/// its content paints through its `viewBox`, a stroke as far as paint
/// takes it to reach: `stroke-miterlimit` times half its width with a
/// miter join, past a rect's corners too, half its width with a round one;
/// one that clips, its content box only.
#[test]
fn an_svgs_ink_takes_in_its_content_unless_it_clips() {
    let laid = lay_out(&format!(
        "{PAGE}<style>svg {{ display: block }}</style>\
         <svg id=rect width=100 height=100 viewBox='0 0 50 50' style='overflow: visible'>\
         <rect x=-10 width=10 height=10 stroke=black stroke-width=2 /></svg>\
         <svg id=round width=100 height=100 viewBox='0 0 50 50' style='overflow: visible'>\
         <rect x=-10 width=10 height=10 stroke=black stroke-width=2 \
         stroke-linejoin=round /></svg>\
         <svg id=hidden width=100 height=100 viewBox='0 0 50 50'>\
         <rect x=-10 width=10 height=10 stroke=black stroke-width=2 /></svg>"
    ));
    let ink = |id| laid.fragment(id).ink;
    // Four times half the stroke past the rect, (-14, -4, 18, 18), twice
    // as big.
    assert_eq!(ink("rect"), r(-28.0, -8.0, 128.0, 108.0));
    // Half the stroke: (-11, -1, 12, 12).
    assert_eq!(ink("round"), r(-22.0, -2.0, 122.0, 102.0));
    assert_eq!(ink("hidden"), r(0.0, 0.0, 100.0, 100.0));
}

/// A replaced element's content where `object-fit` puts it past its
/// content box is in its ink if it doesn't clip it (`overflow: visible`
/// over the UA stylesheet's `clip`).
#[test]
fn a_replaced_elements_content_is_in_its_ink_unless_it_clips() {
    let ids = ["visible", "clipped", "margin", "hidden"];
    let mut page = Page::build(&format!(
        "{PAGE}<style>img {{ display: block; width: 50px; height: 50px; \
         object-fit: none }}</style>\
         <img id=visible style='overflow: visible'><img id=clipped>\
         <img id=margin style='overflow-clip-margin: 10px'>\
         <img id=hidden style='overflow: hidden; overflow-clip-margin: 10px'>"
    ));
    page.request_images();
    page.change(|cx, document| {
        for id in ids {
            cx.set_attribute(find(cx, document, id), "src", "big.png");
        }
    });
    page.request_images();
    page.update();
    page.change(|cx, _| {
        cx.image_fetched(&format!("{BASE_URL}big.png"), Some(raster(100, 100)), true)
    });
    let laid = page.lay_out();
    assert_eq!(laid.fragment("visible").ink, r(-25.0, -25.0, 100.0, 100.0));
    assert_eq!(laid.fragment("clipped").ink, r(0.0, 0.0, 50.0, 50.0));
    // It clips with `hidden` too, and doesn't scroll.
    for id in ["margin", "hidden"] {
        assert_eq!(laid.fragment(id).ink, r(-10.0, -10.0, 70.0, 70.0), "{id}");
        assert_eq!(laid.fragment(id).scroll_element(), None, "{id}");
    }
}

/// A table's collapsed borders are centered on its grid's lines, and its
/// own border is half the widest edge along each side: they are in its
/// border box, a wide one in a row past the first too.
#[test]
fn a_tables_collapsed_borders_are_in_its_border_box() {
    let laid = lay_out(&format!(
        "{PAGE}<table id=t style='border-collapse: collapse'>\
         <tr><td style='border-left: 2px solid; padding: 0; width: 10px; height: 10px'></td></tr>\
         <tr><td style='border-left: 20px solid; padding: 0; width: 10px; height: 10px'></td></tr>\
         </table>"
    ));
    let table = laid.fragment("t");
    let borders = table.collapsed_borders.as_ref().expect("collapsed");
    assert_eq!(borders.column_offsets[0], 10.0);
    assert_eq!(table.ink, r(0.0, 0.0, table.size.width, table.size.height));
}

/// How far each line reaches in the block direction, from its block's
/// border box: its box, the ink of what is on it (a shadow, an inline
/// element's padding), and that of the atomic inlines painted on it, not a
/// stacked one's (painted from its stacking context) or one `text-overflow`
/// hides; an empty line's box, where it is.
#[test]
fn each_line_reaches_as_far_as_what_is_painted_with_it() {
    let laid = lay_out(&format!(
        "{PAGE}<style>div {{ font: 20px/1 Ahem; width: 100px }}\
         i {{ display: inline-block; width: 10px; height: 10px }}</style>\
         <div id=d>X<br><span style='text-shadow: 0 300px'>X</span><br>\
         <span style='padding: 30px'>X</span><br><br>\
         <i style='box-shadow: 0 50px red'></i><br>\
         <i style='position: relative; box-shadow: 0 500px red'></i></div>\
         <div id=cut style='width: 40px; white-space: nowrap; overflow: hidden; \
         text-overflow: ellipsis'>XXXX<i style='box-shadow: 0 50px red'></i></div>"
    ));
    let reach = |id| {
        let lines = &laid.fragment(id).lines;
        lines
            .iter()
            .map(|line| (line.ink_top, line.ink_bottom))
            .collect::<Vec<_>>()
    };
    let d = laid.fragment("d");
    // The inline-block is the block's first child, on the fifth line.
    let atomic = d.children[0].offset.y;
    assert_eq!(
        reach("d"),
        [
            (0.0, 20.0),
            // The text's shadow 300px down.
            (20.0, 340.0),
            // The span's padding past the line.
            (10.0, 90.0),
            (60.0, 80.0),
            // The inline-block's shadow, 50px below it.
            (80.0, atomic + 60.0),
            (100.0, 120.0),
        ]
    );
    assert!(atomic + 60.0 > 100.0, "{atomic}");
    assert_eq!(reach("cut"), [(0.0, 20.0)]);
}

/// The lines a line clamp hides aren't painted: not in the ink. (The one
/// it shows reaches past the box by the space it wraps after, where a
/// selection over it draws.) One reaches only as far as its box, an
/// inline block's shadow on it too.
#[test]
fn lines_a_line_clamp_hides_are_not_in_the_ink() {
    let laid = lay_out(&format!(
        "{PAGE}<style>.clamp {{ display: -webkit-box; -webkit-box-orient: vertical; \
         -webkit-line-clamp: 1; font: 20px/1 Ahem; width: 40px }}</style>\
         <div id=d class=clamp>XX XXXXX</div>\
         <div id=e class=clamp>XX <i style='display: inline-block; width: 10px; height: 10px; \
         box-shadow: 0 50px red'></i></div>"
    ));
    let d = laid.fragment("d");
    assert_eq!(d.size.height, 20.0);
    assert_eq!(d.ink, r(0.0, 0.0, 60.0, 20.0));
    let e = laid.fragment("e");
    let reach: Vec<_> = e
        .lines
        .iter()
        .map(|line| (line.hidden, line.ink_top, line.ink_bottom))
        .collect();
    assert_eq!(reach, [(false, 0.0, 20.0), (true, 20.0, 40.0)]);
}

/// Each decoration line is where paint draws it, before it rounds to
/// device pixels: an underline the ascent and half its thickness (rounded
/// up) below the text's top, or as far as `text-underline-offset` moves it,
/// or where the font puts it (Ahem: 0.133em below the baseline, 0.02em
/// thick), or past the descent (`under`); an overline its thickness above
/// the text; a line through two thirds of the ascent down, centered there;
/// `double`'s second line its thickness and a pixel past the first; at
/// least a pixel thick.
#[test]
fn decorations_are_where_paint_draws_them() {
    let laid = lay_out(&format!(
        "{PAGE}<style>div {{ font: 20px/1 Ahem; width: 200px }}</style>\
         <div id=gap style='text-decoration: underline; text-decoration-thickness: 10px'>XX</div>\
         <div id=double style='text-decoration: underline double; \
         text-underline-offset: 100px'>XX</div>\
         <div id=font style='text-decoration: underline; text-underline-position: from-font; \
         text-underline-offset: 100px'>XX</div>\
         <div id=thin style='text-decoration: underline; text-decoration-thickness: from-font; \
         text-underline-offset: 100px'>XX</div>\
         <div id=under style='text-decoration: underline; text-underline-position: under'>XX</div>\
         <div id=over style='text-decoration: overline; text-decoration-thickness: 10px'>XX</div>\
         <div id=through style='text-decoration: line-through; \
         text-decoration-thickness: 30px'>XX</div>\
         <div id=small style='font-size: 5px; text-decoration: underline'>XX</div>"
    ));
    let ink = |id| laid.fragment(id).ink;
    // 10px thick, 16 + 5 down.
    assert_eq!(ink("gap"), r(0.0, 0.0, 200.0, 31.0));
    // 2px thick at 116, the second line from 119.
    assert_eq!(ink("double"), r(0.0, 0.0, 200.0, 121.0));
    // 2.66 below the baseline, and 100 more, 2px thick.
    let font = ink("font");
    assert!((font.bottom() - 120.66).abs() < 1e-3, "{font:?}");
    // The font's 0.4px is thinner than a pixel.
    assert_eq!(ink("thin"), r(0.0, 0.0, 200.0, 117.0));
    // Past the descent, scaled to the font size, and a pixel more.
    assert_eq!(ink("under"), r(0.0, 0.0, 200.0, 23.0));
    assert_eq!(ink("over"), r(0.0, -10.0, 200.0, 30.0));
    let through = ink("through");
    let top = 2.0 * 16.0 / 3.0 - 15.0;
    assert!((through.y - top).abs() < 1e-4, "{through:?}");
    assert!(
        (through.bottom() - (top + 30.0)).abs() < 1e-4,
        "{through:?}"
    );
    // A 0.5px line is a pixel, its own half rounded up below the ascent.
    assert_eq!(ink("small"), r(0.0, 0.0, 200.0, 6.0));
}

/// A run with no ink casts no shadow, however blurred. One painted as
/// selected takes in where the `::selection` style draws it: its own
/// shadows and decorations.
#[test]
fn a_runs_shadows_are_of_what_it_draws() {
    let laid = lay_out(&format!(
        "{PAGE}<style>div {{ font: 20px/1 Ahem; width: 200px }}\
         #shadow::selection {{ text-shadow: 0 300px }}\
         #decorated::selection {{ text-decoration: underline; text-underline-offset: 100px }}\
         </style>\
         <div id=nothing style='text-shadow: 0 0 20px'>\u{200b}</div>\
         <div id=shadow>XX</div><div id=decorated>XX</div>"
    ));
    let ink = |id| laid.fragment(id).ink;
    assert_eq!(ink("nothing"), r(0.0, 0.0, 200.0, 20.0));
    assert_eq!(ink("shadow"), r(0.0, 0.0, 200.0, 320.0));
    assert_eq!(ink("decorated"), r(0.0, 0.0, 200.0, 118.0));
}

/// What a selection draws past a line's end: a newline's box, a space
/// wide, past the white space hanging there, as tall as the line or the
/// font there, whichever reaches further.
#[test]
fn a_selected_line_ends_box_is_in_the_ink() {
    let laid = lay_out(&format!(
        "{PAGE}<style>div {{ font: 20px/1 Ahem; width: 40px }}</style>\
         <div id=br>XX<br>XX</div>\
         <div id=pre style='white-space: pre-wrap'>XX   \nXX</div>\
         <div id=big style='line-height: 4px'>XX<span style='font-size: 60px'><br></span>XX</div>"
    ));
    let ink = |id| laid.fragment(id).ink;
    // From the end of the text, 40, a space wide.
    assert_eq!(ink("br"), r(0.0, 0.0, 60.0, 40.0));
    // Past the three spaces hanging after the text, 100.
    assert_eq!(ink("pre"), r(0.0, 0.0, 120.0, 40.0));
    // The first line is 16px tall, its baseline 20 down, where the
    // `<br>`'s 60px font puts it: the box from 48 above that to 12 below,
    // 60 wide.
    let big = laid.fragment("big");
    assert_eq!(big.lines[0].rect, r(0.0, 0.0, 40.0, 16.0));
    assert_eq!(big.ink, r(0.0, -28.0, 100.0, 60.0));
}

/// An SVG element's ink, in its `<svg>`'s: a shape's without a stroke
/// (`stroke-width` aside); none of what `<defs>` holds; an outline's around
/// what it draws; moved by its `transform`, grown by its `filter`; a text's
/// glyphs and stroke; a nested `<svg>`'s content where its viewport puts
/// it, cut by that. From the `<svg>`'s content box.
#[test]
fn an_svg_elements_ink_is_what_it_draws() {
    let laid = lay_out(&format!(
        "{PAGE}<style>svg {{ display: block; overflow: visible }}</style>\
         <svg id=padded width=100 height=100 viewBox='0 0 50 50' style='padding: 10px'>\
         <rect x=-10 width=10 height=10 /></svg>\
         <svg id=unstroked width=100 height=100 viewBox='0 0 50 50'>\
         <path d='M -10 0 h 10 v 10 h -10 z' stroke-width=10 /></svg>\
         <svg id=defs width=100 height=100 viewBox='0 0 50 50'>\
         <defs><rect x=-100 width=10 height=10 /></defs></svg>\
         <svg id=outlined width=100 height=100 viewBox='0 0 50 50'>\
         <rect x=-10 width=10 height=10 style='outline: 2px solid' /></svg>\
         <svg id=moved width=100 height=100 viewBox='0 0 50 50'>\
         <rect width=10 height=10 transform='translate(-30 0)' /></svg>\
         <svg id=blurred width=100 height=100 viewBox='0 0 50 50'>\
         <rect x=-10 width=10 height=10 style='filter: blur(2px)' /></svg>\
         <svg id=text width=100 height=100 viewBox='0 0 50 50'>\
         <text x=-30 y=10 font-family=Ahem font-size=10 stroke=black stroke-width=4>X</text>\
         </svg>\
         <svg id=nested width=100 height=100 viewBox='0 0 50 50'>\
         <svg x=-20 width=10 height=10 style='overflow: hidden'>\
         <rect width=200 height=5 /></svg></svg>"
    ));
    let ink = |id| laid.fragment(id).ink;
    // (-20, 0, 20, 20) from the content box's origin, (10, 10).
    assert_eq!(ink("padded"), r(-10.0, 0.0, 130.0, 120.0));
    assert_eq!(ink("unstroked"), r(-20.0, 0.0, 120.0, 100.0));
    assert_eq!(ink("defs"), r(0.0, 0.0, 100.0, 100.0));
    // (-12, -2, 14, 14), twice as big.
    assert_eq!(ink("outlined"), r(-24.0, -4.0, 124.0, 104.0));
    assert_eq!(ink("moved"), r(-60.0, 0.0, 160.0, 100.0));
    // (-16, -6, 22, 22), twice as big.
    assert_eq!(ink("blurred"), r(-32.0, -12.0, 132.0, 112.0));
    // The glyph (-30, 2, 10, 10) and its stroke's half width times the
    // miter limit, (-38, -6, 26, 26), twice as big.
    assert_eq!(ink("text"), r(-76.0, -12.0, 176.0, 112.0));
    // The rect moved to the nested viewport and cut by it: (-20, 0, 10, 5).
    assert_eq!(ink("nested"), r(-40.0, 0.0, 140.0, 100.0));
}

/// An SVG image's root `<svg>`, laid out to fill the box it is drawn
/// into, has its ink as an `<svg>` in a page does, and so does the view
/// holding it.
#[test]
fn an_svg_images_boxes_have_their_ink() {
    let mut page = Page::build(&format!(
        "{PAGE}<svg id=s width=10 height=10 style='overflow: visible'>\
         <rect x=-10 width=10 height=10 /></svg>"
    ));
    let Page {
        dom,
        token,
        text,
        document,
        ..
    } = &mut page;
    let view = dom.read(|cx| {
        let root = layout::svg_element(cx, token, find(cx, document.get(cx.gc), "s"));
        layout::svg_image_fragment(root, text, gfx::SizeF::new(100.0, 50.0))
    });
    let ink = r(-10.0, 0.0, 110.0, 50.0);
    assert_eq!(view.children[0].fragment.ink, ink, "the root's");
    assert_eq!(view.ink, ink, "the view's");
}
